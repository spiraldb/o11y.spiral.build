//! Official instant-vector evaluation over one complete immutable source.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use o11y_admission::AdmissionPermit;
use o11y_model::{TableId, VersionId};
use o11y_storage::{MetricsInputRequest, PinnedMetricsSource};
use prost::Message;
use spiral::Project;

use crate::{
    ENGINE, InstantSample, MAPPING, MAX_INPUT, MAX_OUTPUT, PROTOCOL_VERSION, QueryError, QueryHost,
    QuerySource, Result, input_error, input_limits, process, protocol,
};

/// One evaluation at exact signed Unix milliseconds. The caller supplies current authority;
/// native resource service selection is independent of PromQL's translated label matchers.
pub struct InstantQuery {
    pub raw_metric_name: String,
    pub service_name: Option<String>,
    pub query: String,
    /// Pinned worker domain: 0..=9_223_372_036_853, inclusive.
    pub time_ms: i64,
    pub deadline: Instant,
}
impl InstantQuery {
    fn validate(&self) -> Result<()> {
        if self.raw_metric_name.is_empty()
            || self.raw_metric_name.len() > 1024
            || self.raw_metric_name.contains('\0')
            || self
                .service_name
                .as_ref()
                .is_some_and(|name| name.is_empty() || name.len() > 1024)
            || self.query.is_empty()
            || self.query.len() > 16 * 1024
            || self.query.contains('\0')
            || !(0..=9_223_372_036_853).contains(&self.time_ms)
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
            "--time-ms".into(),
            self.time_ms.to_string(),
        ]
    }
}

/// Complete official vector, never a truncated result or a synthetic range evaluation.
/// Zero, negative zero, NaN and infinities remain present samples. Values have Prometheus
/// binary64 precision; timestamps are exact milliseconds, not raw OTLP nanosecond precision.
pub struct InstantResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub protocol_version: u32,
    pub engine: &'static str,
    pub mapping: &'static str,
    pub vector: Vec<InstantSample>,
    pub warnings: Vec<String>,
    pub infos: Vec<String>,
}
impl QueryHost {
    /// Evaluate one instant through the actual official worker and a complete pinned Table.
    /// As with range evaluation, the host must first authorize the supplied Project under its
    /// current caller/installation authority. No credential discovery or fallback occurs here.
    /// Scalar, string and matrix results are unsupported for this vector-only alert path.
    pub async fn execute_instant(
        &self,
        project: Project,
        source: QuerySource,
        mut request: InstantQuery,
    ) -> Result<InstantResult> {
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
        let plan = protocol::check_instant_plan(&plan_bytes, &request)?;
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
        let result = self
            .evaluate_instant(&request, input.request.encode_to_vec(), permit.clone())
            .await?;
        drop(permit);
        Ok(InstantResult {
            table_id: input.table_id,
            version_id: input.version_id,
            protocol_version: PROTOCOL_VERSION,
            engine: ENGINE,
            mapping: MAPPING,
            vector: result.vector,
            warnings: result.warnings,
            infos: result.infos,
        })
    }
    async fn evaluate_instant(
        &self,
        request: &InstantQuery,
        input: Vec<u8>,
        permit: Arc<AdmissionPermit>,
    ) -> Result<protocol::ParsedVector> {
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
            permit,
        )
        .await?;
        let result = protocol::vector(&output, request)?;
        if Instant::now() >= request.deadline {
            return Err(QueryError::DeadlineExceeded);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
