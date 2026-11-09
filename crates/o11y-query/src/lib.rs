//! Trusted, credentialless Prometheus CLI execution over one complete pinned SDK source.
//! The caller supplies an already-authorized delegated Project; no credential discovery occurs.

mod instant;
mod process;
mod protocol;

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use o11y_admission::{AdmissionGate, AdmissionKey, AdmissionLimits, AdmissionPermit};
use o11y_model::{SinkSnapshot, TableId, VersionId};
use o11y_storage::{
    MetricsInputBinding, MetricsInputError, MetricsInputLimits, MetricsInputRequest,
    PinnedMetricsSource,
};
use prost::Message;
use spiral::Project;

pub use instant::{InstantQuery, InstantResult};
pub use protocol::{InstantSample, MatrixSeries, MatrixValue, MetricDescriptor, MetricFamily};

pub const PROTOCOL_VERSION: u32 = 1;
pub const ENGINE: &str = "prometheus-v0.316.0";
pub const MAPPING: &str = "otlp-underscore-suffix-v1";
const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_POINTS: usize = 20_000;
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// Static errors never retain a query, child output, SDK error, executable path or credential.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum QueryError {
    #[error("invalid query request")]
    Invalid,
    #[error("query or metric is unsupported")]
    Unsupported,
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("query exceeds execution budget")]
    BudgetExceeded,
    #[error("query execution unavailable")]
    Unavailable,
    #[error("query deadline exceeded")]
    DeadlineExceeded,
    #[error("inconsistent query input or worker protocol")]
    Corrupt,
}
type Result<T> = std::result::Result<T, QueryError>;

/// Host-resolved locator and immutable configuration, not an authorization grant.
pub struct QuerySource {
    pub branch: String,
    pub path: String,
    pub binding: MetricsInputBinding,
    pub snapshot: SinkSnapshot,
}

/// Explicit native input universe, independent of PromQL's translated labels.
#[derive(Clone, Debug)]
pub struct MetricQuerySelection {
    pub raw_metric_name: String,
    pub service_name: Option<String>,
}
impl MetricQuerySelection {
    fn validate(&self) -> Result<()> {
        if self.raw_metric_name.is_empty()
            || self.raw_metric_name.len() > 1024
            || self.raw_metric_name.contains('\0')
            || self
                .service_name
                .as_ref()
                .is_some_and(|name| name.is_empty() || name.len() > 1024)
        {
            return Err(QueryError::Invalid);
        }
        Ok(())
    }
}

/// Evaluation timestamps are signed Unix milliseconds, distinct from raw OTLP nanoseconds.
pub struct RangeQuery {
    pub raw_metric_name: String,
    /// Exact native resource `service.name` input scope, not an inferred PromQL matcher.
    pub service_name: Option<String>,
    pub query: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub step_ms: i64,
    pub deadline: Instant,
}
impl RangeQuery {
    fn validate(&self) -> Result<()> {
        if self.query.is_empty()
            || self.query.len() > 16 * 1024
            || self.query.contains('\0')
            || self.raw_metric_name.is_empty()
            || self.raw_metric_name.len() > 1024
            || self.raw_metric_name.contains('\0')
            || self
                .service_name
                .as_ref()
                .is_some_and(|name| name.is_empty() || name.len() > 1024)
            || self.start_ms < 0
            || self.start_ms > self.end_ms
            || self.step_ms <= 0
            || i128::from(self.end_ms) - i128::from(self.start_ms) > 7 * 24 * 3600 * 1000
            || (i128::from(self.end_ms) - i128::from(self.start_ms)) / i128::from(self.step_ms)
                >= 10_000
        {
            return Err(QueryError::Invalid);
        }
        if self.deadline <= Instant::now() {
            return Err(QueryError::DeadlineExceeded);
        }
        Ok(())
    }
    fn args(&self, mode: &str) -> Vec<String> {
        vec![
            mode.into(),
            "--query".into(),
            self.query.clone(),
            "--start-ms".into(),
            self.start_ms.to_string(),
            "--end-ms".into(),
            self.end_ms.to_string(),
            "--step-ms".into(),
            self.step_ms.to_string(),
        ]
    }
}

/// Typed standard Prometheus matrix, annotated with exact immutable source provenance.
pub struct RangeResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub protocol_version: u32,
    pub engine: &'static str,
    pub mapping: &'static str,
    pub matrix: Vec<MatrixSeries>,
    pub warnings: Vec<String>,
    pub infos: Vec<String>,
}

/// Official descriptor aliases and exact immutable source provenance.
pub struct MetricDefinition {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub protocol_version: u32,
    pub engine: &'static str,
    pub mapping: &'static str,
    pub descriptor: MetricDescriptor,
}

/// Long-lived shared host; clones share two global requests, one per installation/sink.
/// Admission is immediate and remains held through completion and child reaping.
/// `env_clear` prevents ambient credential forwarding; the trusted executable is not OS-sandboxed.
#[derive(Clone)]
pub struct QueryHost {
    executable: Arc<PathBuf>,
    admission: AdmissionGate,
}
impl QueryHost {
    pub fn new(executable: PathBuf) -> Result<Self> {
        if !executable.is_absolute() {
            return Err(QueryError::Invalid);
        }
        Ok(Self {
            executable: Arc::new(executable),
            admission: AdmissionGate::new(AdmissionLimits {
                global: 2,
                per_installation: 1,
                per_sink: Some(1),
            })
            .map_err(|_| QueryError::Invalid)?,
        })
    }

    /// Read complete bounded metadata from one pinned source; invoke official name translation.
    pub async fn describe(
        &self,
        project: Project,
        source: QuerySource,
        raw_metric_name: String,
        deadline: Instant,
    ) -> Result<MetricDefinition> {
        self.describe_selection(
            project,
            source,
            MetricQuerySelection {
                raw_metric_name,
                service_name: None,
            },
            deadline,
        )
        .await
    }

    /// Discover descriptors within an explicit native resource-service input universe.
    pub async fn describe_selection(
        &self,
        project: Project,
        source: QuerySource,
        selection: MetricQuerySelection,
        deadline: Instant,
    ) -> Result<MetricDefinition> {
        selection.validate()?;
        let MetricQuerySelection {
            raw_metric_name,
            service_name,
        } = selection;
        let deadline = deadline.min(Instant::now() + Duration::from_secs(20));
        let permit = self.acquire(&source, deadline)?;
        let pinned = PinnedMetricsSource::open(
            project,
            &source.branch,
            &source.path,
            source.binding,
            &source.snapshot,
            deadline,
        )
        .await
        .map_err(input_error)?;
        let input = pinned
            .read(
                MetricsInputRequest {
                    metric_name: raw_metric_name.clone(),
                    service_name,
                    start_time_unix_nanos: 0,
                    end_time_unix_nanos: 0,
                    deadline,
                },
                input_limits(),
            )
            .await
            .map_err(input_error)?;
        let descriptor = self
            .describe_input(
                &raw_metric_name,
                input.request.encode_to_vec(),
                deadline,
                permit,
            )
            .await?;
        Ok(MetricDefinition {
            table_id: input.table_id,
            version_id: input.version_id,
            protocol_version: PROTOCOL_VERSION,
            engine: ENGINE,
            mapping: MAPPING,
            descriptor,
        })
    }

    async fn describe_input(
        &self,
        raw_metric_name: &str,
        input: Vec<u8>,
        deadline: Instant,
        permit: Arc<AdmissionPermit>,
    ) -> Result<MetricDescriptor> {
        if input.len() > MAX_INPUT {
            return Err(QueryError::BudgetExceeded);
        }
        let output = process::run(
            self.executable.clone(),
            vec![
                "describe".into(),
                "--raw-metric-name".into(),
                raw_metric_name.into(),
                "--complete-input".into(),
            ],
            input,
            deadline,
            MAX_OUTPUT,
            permit,
        )
        .await?;
        let descriptor = protocol::descriptor(&output, raw_metric_name)?;
        if Instant::now() >= deadline {
            return Err(QueryError::DeadlineExceeded);
        }
        Ok(descriptor)
    }

    fn acquire(&self, source: &QuerySource, deadline: Instant) -> Result<Arc<AdmissionPermit>> {
        if deadline <= Instant::now() {
            return Err(QueryError::DeadlineExceeded);
        }
        let key = AdmissionKey::new(
            source.binding.installation.installation_id.clone(),
            Some(source.binding.sink_id.clone()),
        )
        .map_err(|_| QueryError::Invalid)?;
        self.admission
            .try_acquire(key)
            .map(Arc::new)
            .map_err(|_| QueryError::Unavailable)
    }

    pub async fn execute_range(
        &self,
        project: Project,
        source: QuerySource,
        mut request: RangeQuery,
    ) -> Result<RangeResult> {
        request.validate()?;
        request.deadline = request
            .deadline
            .min(Instant::now() + Duration::from_secs(20));
        let permit = self.acquire(&source, request.deadline)?;
        let plan_bytes = process::run(
            self.executable.clone(),
            request.args("plan"),
            Vec::new(),
            request.deadline,
            MAX_OUTPUT,
            permit.clone(),
        )
        .await?;
        let plan = protocol::check_plan(&plan_bytes, &request)?;
        let pinned = PinnedMetricsSource::open(
            project,
            &source.branch,
            &source.path,
            source.binding,
            &source.snapshot,
            request.deadline,
        )
        .await
        .map_err(input_error)?;
        let mut input_request = MetricsInputRequest::from_milliseconds(
            request.raw_metric_name.clone(),
            plan.source_min_ms,
            plan.source_max_ms,
            request.deadline,
        )
        .map_err(input_error)?;
        input_request.service_name = request.service_name.clone();
        let input = pinned
            .read(input_request, input_limits())
            .await
            .map_err(input_error)?;
        let matrix = self
            .evaluate(&request, input.request.encode_to_vec(), permit.clone())
            .await?;
        drop(permit);
        Ok(RangeResult {
            table_id: input.table_id,
            version_id: input.version_id,
            protocol_version: PROTOCOL_VERSION,
            engine: ENGINE,
            mapping: MAPPING,
            matrix: matrix.matrix,
            warnings: matrix.warnings,
            infos: matrix.infos,
        })
    }

    async fn evaluate(
        &self,
        request: &RangeQuery,
        input: Vec<u8>,
        permit: Arc<AdmissionPermit>,
    ) -> Result<protocol::ParsedMatrix> {
        if input.len() > MAX_INPUT {
            return Err(QueryError::BudgetExceeded);
        }
        let mut args = request.args("eval");
        args.extend([
            "--raw-metric-name".into(),
            request.raw_metric_name.clone(),
            "--complete-input".into(),
        ]);
        let output = process::run(
            self.executable.clone(),
            args,
            input,
            request.deadline,
            MAX_OUTPUT,
            permit.clone(),
        )
        .await?;
        let matrix = protocol::matrix(&output, request)?;
        if Instant::now() >= request.deadline {
            return Err(QueryError::DeadlineExceeded);
        }
        Ok(matrix)
    }
}
fn input_limits() -> MetricsInputLimits {
    MetricsInputLimits {
        max_points: MAX_POINTS,
        max_metadata_rows: MAX_POINTS,
        max_input_bytes: MAX_INPUT,
        max_context_bytes: MAX_INPUT,
        max_metadata_bytes: MAX_INPUT,
        ..MetricsInputLimits::default()
    }
}

fn input_error(error: MetricsInputError) -> QueryError {
    match error {
        MetricsInputError::Invalid => QueryError::Invalid,
        MetricsInputError::NotFound => QueryError::NotFound,
        MetricsInputError::Unavailable => QueryError::Unavailable,
        MetricsInputError::Corrupt => QueryError::Corrupt,
        MetricsInputError::BudgetExceeded => QueryError::BudgetExceeded,
        MetricsInputError::DeadlineExceeded => QueryError::DeadlineExceeded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use o11y_model::ClientId;
    use o11y_telemetry::otlp::{
        collector::metrics::v1::ExportMetricsServiceRequest,
        metrics::v1::{
            Gauge, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics, metric::Data,
            number_data_point::Value,
        },
    };
    fn request() -> RangeQuery {
        RangeQuery {
            raw_metric_name: "temperature".into(),
            service_name: None,
            query: "temperature".into(),
            start_ms: 1700000000001,
            end_ms: 1700000001001,
            step_ms: 1000,
            deadline: Instant::now() + Duration::from_secs(10),
        }
    }
    #[tokio::test]
    #[ignore = "requires O11Y_TEST_PROMETHEUS_WORKER built from the pinned Go module"]
    async fn real_worker_plan_and_complete_input_range() {
        let host = QueryHost::new(PathBuf::from(
            std::env::var("O11Y_TEST_PROMETHEUS_WORKER").expect("explicit worker path"),
        ))
        .unwrap();
        let req = request();
        let permit = Arc::new(
            host.admission
                .try_acquire(AdmissionKey::new(ClientId::from("inst_real_worker"), None).unwrap())
                .unwrap(),
        );
        let bytes = process::run(
            host.executable.clone(),
            req.args("plan"),
            vec![],
            req.deadline,
            MAX_OUTPUT,
            permit.clone(),
        )
        .await
        .unwrap();
        let plan = protocol::check_plan(&bytes, &req).unwrap();
        assert_eq!(plan.source_max_ms, req.end_ms);
        assert_eq!(plan.source_min_ms, req.start_ms - 300000 + 1);
        let mut tampered: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for (key, value) in [
            ("engine", serde_json::json!("other")),
            ("query_sha256", serde_json::json!("wrong")),
            ("step_ms", serde_json::json!(2)),
            ("version", serde_json::json!(2)),
        ] {
            let old = tampered[key].clone();
            tampered[key] = value;
            assert!(protocol::check_plan(&serde_json::to_vec(&tampered).unwrap(), &req).is_err());
            tampered[key] = old;
        }
        let input = ExportMetricsServiceRequest {
            resource_metrics: vec![ResourceMetrics {
                scope_metrics: vec![ScopeMetrics {
                    metrics: vec![Metric {
                        name: "temperature".into(),
                        data: Some(Data::Gauge(Gauge {
                            data_points: vec![NumberDataPoint {
                                time_unix_nano: 1700000000001000000,
                                value: Some(Value::AsDouble(-0.0)),
                                ..Default::default()
                            }],
                        })),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let result = host
            .evaluate(&req, input.encode_to_vec(), permit.clone())
            .await
            .unwrap();
        assert_eq!(result.matrix.len(), 1);
        assert_eq!(result.matrix[0].values[0].timestamp_ms, req.start_ms);
        assert_eq!(result.matrix[0].values[0].value, "-0");
        let mut metadata = input.clone();
        if let Some(Data::Gauge(gauge)) = metadata.resource_metrics[0].scope_metrics[0].metrics[0]
            .data
            .as_mut()
        {
            gauge.data_points.clear();
        }
        let descriptor = host
            .describe_input(
                "temperature",
                metadata.encode_to_vec(),
                req.deadline,
                permit.clone(),
            )
            .await
            .unwrap();
        assert_eq!(descriptor.family, MetricFamily::Gauge);
        assert_eq!(descriptor.aliases, vec!["temperature"]);
        assert_eq!(
            host.describe_input(
                "temperature",
                input.encode_to_vec(),
                req.deadline,
                permit.clone()
            )
            .await
            .unwrap_err(),
            QueryError::Corrupt
        );
        let mut bad = request();
        bad.query = "unrelated".into();
        assert_eq!(
            host.evaluate(&bad, input.encode_to_vec(), permit)
                .await
                .unwrap_err(),
            QueryError::Unsupported
        );
    }
    #[test]
    fn matrix_validation_and_request_bounds() {
        let req = request();
        let bytes=br#"{"status":"success","data":{"resultType":"matrix","result":[{"metric":{"__name__":"x"},"values":[[1700000000.001,"NaN"],[1700000001.001,"+Inf"]]}]}}"#;
        let result = protocol::matrix(bytes, &req).unwrap();
        assert_eq!(result.matrix[0].values[0].timestamp_ms, req.start_ms);
        assert!(
            protocol::matrix(
                br#"{"status":"success","data":{"resultType":"vector","result":[]}}"#,
                &req
            )
            .is_err()
        );
        let annotated=protocol::matrix(br#"{"status":"success","data":{"resultType":"matrix","result":[]},"warnings":["annotation"],"infos":["detail"]}"#, &req).unwrap();
        assert_eq!(annotated.warnings, vec!["annotation"]);
        assert_eq!(annotated.infos, vec!["detail"]);
        let mut bad = request();
        bad.step_ms = 0;
        assert_eq!(bad.validate(), Err(QueryError::Invalid));
    }
}

#[cfg(test)]
mod argument_tests {
    use super::{QueryError, RangeQuery};
    use std::time::{Duration, Instant};

    #[test]
    fn embedded_nul_cli_arguments_are_invalid_requests_not_dependency_failures() {
        for (name, query) in [
            ("temperature\0", "temperature"),
            ("temperature", "temperature\0"),
        ] {
            let request = RangeQuery {
                raw_metric_name: name.into(),
                service_name: None,
                query: query.into(),
                start_ms: 1,
                end_ms: 2,
                step_ms: 1,
                deadline: Instant::now() + Duration::from_secs(10),
            };
            assert_eq!(request.validate(), Err(QueryError::Invalid));
        }
    }
}

#[cfg(test)]
mod service_selection_tests {
    use super::*;

    #[test]
    fn native_service_universe_is_validated_but_does_not_rewrite_worker_promql() {
        let mut request = RangeQuery {
            raw_metric_name: "cpu".into(),
            service_name: None,
            query: "cpu{service_name=\"point-attribute\"}".into(),
            start_ms: 1,
            end_ms: 2,
            step_ms: 1,
            deadline: Instant::now() + Duration::from_secs(10),
        };
        let args = request.args("eval");
        request.service_name = Some("native.resource/checkout.v2[west]".into());
        request.validate().unwrap();
        assert_eq!(request.args("eval"), args);
        let mut selection = MetricQuerySelection {
            raw_metric_name: request.raw_metric_name.clone(),
            service_name: request.service_name.clone(),
        };
        selection.validate().unwrap();
        for value in [String::new(), "é".repeat(513)] {
            selection.service_name = Some(value.clone());
            request.service_name = Some(value);
            assert_eq!(selection.validate(), Err(QueryError::Invalid));
            assert_eq!(request.validate(), Err(QueryError::Invalid));
        }
        selection.service_name = Some("é".repeat(512));
        selection.validate().unwrap();
    }
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    use o11y_model::{
        ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
        SignalDestination, SinkId, SinkReference, SinkRevision,
    };
    use uuid::Uuid;

    fn source(installation: &str, sink: u128) -> QuerySource {
        let installation = InstallationScope {
            organization_id: OrgId::from("org_query"),
            installation_id: ClientId::from(installation),
        };
        let sink_id = SinkId(Uuid::from_u128(sink));
        let table_id = TableId(Uuid::from_u128(sink + 100));
        QuerySource {
            branch: "main".into(),
            path: "points".into(),
            binding: MetricsInputBinding {
                installation: installation.clone(),
                sink_id: sink_id.clone(),
                table_id: table_id.clone(),
            },
            snapshot: SinkSnapshot {
                version: ContractVersion::V1,
                reference: SinkReference {
                    id: sink_id,
                    revision: SinkRevision(1.into()),
                },
                installation,
                destinations: vec![SignalDestination {
                    signal: Signal::Metrics,
                    table_id,
                    processing: ProcessingRevision {
                        schema: Uuid::from_u128(200),
                        processor: Uuid::from_u128(201),
                    },
                }],
                allowed_producer_ids: vec![],
            },
        }
    }
    #[test]
    fn host_shares_immediate_capacity_by_installation_across_sinks_and_clones() {
        let host = QueryHost::new(PathBuf::from("/unused-worker")).unwrap();
        let clone = host.clone();
        let deadline = Instant::now() + Duration::from_secs(10);
        let first = host.acquire(&source("inst_one", 1), deadline).unwrap();
        assert!(matches!(
            clone.acquire(&source("inst_one", 2), deadline),
            Err(QueryError::Unavailable)
        ));
        let second = clone.acquire(&source("inst_two", 3), deadline).unwrap();
        assert!(matches!(
            host.acquire(&source("inst_three", 4), deadline),
            Err(QueryError::Unavailable)
        ));
        let supervisor = first.clone();
        drop(first);
        assert!(matches!(
            host.acquire(&source("inst_three", 4), deadline),
            Err(QueryError::Unavailable)
        ));
        drop(supervisor);
        let third = host.acquire(&source("inst_three", 4), deadline).unwrap();
        drop((second, third));
        assert!(host.acquire(&source("inst_one", 2), deadline).is_ok());
    }
    #[test]
    fn invalid_scope_or_expired_deadline_never_consumes_host_capacity() {
        let host = QueryHost::new(PathBuf::from("/unused-worker")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        for source in [source("", 1), source("inst_one", 0)] {
            assert!(matches!(
                host.acquire(&source, deadline),
                Err(QueryError::Invalid)
            ));
        }
        assert!(matches!(
            host.acquire(&source("inst_one", 1), Instant::now()),
            Err(QueryError::DeadlineExceeded)
        ));
        let first = host.acquire(&source("inst_one", 1), deadline).unwrap();
        let second = host.acquire(&source("inst_two", 2), deadline).unwrap();
        drop((first, second));
    }
}
