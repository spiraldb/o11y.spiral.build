//! Bounded native definition exploration, not a persistent catalog or complete metric stream.
//! One ScanDAL aggregate groups the matching points by metric name, so the scan returns each
//! distinct name once instead of every point. A name's units and families are a series search's
//! concern. Names are sorted; when more exist than one response holds, the listed ones are the
//! first by that order only if the aggregate kept every group.
use crate::expression::to_wire;

use std::time::{Duration, Instant};

use arrow_array::{Array, BooleanArray, RecordBatch, StringArray, StringViewArray};
use o11y_model::{
    DomainError, InstallationScope, Signal, SinkId, SinkSnapshot, TableId, VersionId,
};
use spiral::emit::{Aggregate, Emit, OTHER_COLUMN};
use spiral::{Error as SdkError, Project, ScanOptions};
use tokio::time::timeout_at;
use vortex_expr::{and, col, eq, gt_eq, lit, lt};
use vortex_functions::expr::like;

use crate::{MetricFamily, StorageError, storage_error};

const OVERHEAD: usize = 4096;
/// The groups the discovery aggregate keeps; further names fold into its other row.
/// Chosen: 50x the largest response (200 names), so a complete, sorted listing survives any
/// realistic metric catalog per window, while the aggregate state stays a few MiB. Raise it
/// only with evidence of sinks whose windows hold more distinct names.
const MAX_GROUPS: u32 = 10_000;
const NAME: &str = "metric_name";

#[derive(Clone, Debug)]
pub struct DiscoverMetricsRequest {
    /// Observation/end timestamp, inclusive start and exclusive end; must be nonempty.
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub service_name: Option<String>,
    /// Case-sensitive literal UTF-8 prefix, including literal %, _ and backslash characters.
    pub name_prefix: Option<String>,
    pub max_names: usize,
    /// Conservative JSON response estimate; hosts must also cap final serialized bytes.
    pub max_response_bytes: usize,
    pub deadline: Instant,
}
impl DiscoverMetricsRequest {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.start_time_unix_nanos >= self.end_time_unix_nanos
            || self.end_time_unix_nanos - self.start_time_unix_nanos > 7 * 24 * 3600 * 1_000_000_000
            || !(1..=200).contains(&self.max_names)
            || !(OVERHEAD..=1024 * 1024).contains(&self.max_response_bytes)
            || self
                .service_name
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > 1024)
            || self
                .name_prefix
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > 1024)
        {
            return Err(DomainError::Invalid);
        }
        check_deadline(self.deadline)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetricDefinitionRow {
    pub name: String,
    pub unit: String,
    pub family: MetricFamily,
    pub aggregation_temporality: Option<i32>,
    pub is_monotonic: Option<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricDiscoveryLimit {
    /// More distinct names matched than the request or the aggregate keeps.
    Names,
    /// Another name would exceed the response byte bound.
    ResponseBytes,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoverMetricsResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub names: Vec<String>,
    /// None means every matching name at this version is listed. A limit reports why
    /// the listing stopped; no cursor is implied.
    pub truncation: Option<MetricDiscoveryLimit>,
}
/// Supply the SAME currently admitted delegated user Project. Scope/IDs are host consistency
/// checks, not grants. No credential discovery, installation fallback or embedded engine.
pub struct SpiralMetricsDiscovery {
    project: Project,
    branch: String,
    path: String,
    installation: InstallationScope,
    table_id: TableId,
}
impl SpiralMetricsDiscovery {
    pub fn new(
        delegated_user_project: Project,
        branch: String,
        path: String,
        installation: InstallationScope,
        expected_table_id: TableId,
    ) -> Result<Self, DomainError> {
        if branch.is_empty() || path.is_empty() {
            return Err(DomainError::Invalid);
        }
        Ok(Self {
            project: delegated_user_project,
            branch,
            path,
            installation,
            table_id: expected_table_id,
        })
    }
    pub async fn discover(
        &self,
        snapshot: &SinkSnapshot,
        mut request: DiscoverMetricsRequest,
    ) -> Result<DiscoverMetricsResult, DomainError> {
        request.validate()?;
        validate_binding(snapshot, &self.installation, &self.table_id)?;
        request.deadline = request
            .deadline
            .min(Instant::now() + Duration::from_secs(20));
        timeout_at(
            request.deadline.into(),
            self.discover_before_deadline(snapshot, request),
        )
        .await
        .map_err(|_| DomainError::DeadlineExceeded)?
    }
    async fn discover_before_deadline(
        &self,
        snapshot: &SinkSnapshot,
        request: DiscoverMetricsRequest,
    ) -> Result<DiscoverMetricsResult, DomainError> {
        let head = self
            .project
            .branch(&self.branch)
            .await
            .map_err(query_error)?;
        let table = head.table(&self.path).await.map_err(query_error)?;
        let identity = table.identity();
        if identity.resource_id != self.table_id.0 {
            return Err(DomainError::NotFound);
        }
        let mut stream = table
            .scan(scan_options(&request, &snapshot.reference.id)?)
            .await
            .map_err(query_error)?
            .into_stream();
        // The merged aggregate may arrive in several batches, or none for an empty match.
        let mut groups = Groups::default();
        while let Some(batch) = stream.next_batch().await {
            groups.consume(&batch.map_err(query_error)?)?;
        }
        check_deadline(request.deadline)?;
        Ok(groups.finish(
            &request,
            self.table_id.clone(),
            VersionId(identity.version_id),
        ))
    }
}
pub(crate) fn validate_binding(
    snapshot: &SinkSnapshot,
    installation: &InstallationScope,
    table: &TableId,
) -> Result<(), DomainError> {
    snapshot.validate()?;
    if snapshot.installation != *installation
        || !snapshot
            .destinations
            .iter()
            .any(|d| d.signal == Signal::Metrics && d.table_id == *table)
    {
        return Err(DomainError::NotFound);
    }
    Ok(())
}
pub(crate) fn check_deadline(deadline: Instant) -> Result<(), DomainError> {
    if Instant::now() >= deadline {
        Err(DomainError::DeadlineExceeded)
    } else {
        Ok(())
    }
}
pub(crate) fn query_error(error: SdkError) -> DomainError {
    match storage_error(error) {
        StorageError::NotFound => DomainError::NotFound,
        _ => DomainError::Unavailable,
    }
}
fn prefix_pattern(prefix: &str) -> String {
    let mut pattern = String::with_capacity(prefix.len() + 1);
    for c in prefix.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}
fn scan_options(
    request: &DiscoverMetricsRequest,
    sink: &SinkId,
) -> Result<ScanOptions, DomainError> {
    let mut predicate = and(
        eq(col("sink_id"), lit(sink.to_string())),
        and(
            gt_eq(col("time_unix_nano"), lit(request.start_time_unix_nanos)),
            lt(col("time_unix_nano"), lit(request.end_time_unix_nanos)),
        ),
    );
    if let Some(service) = &request.service_name {
        predicate = and(predicate, eq(col("service_name"), lit(service.clone())));
    }
    if let Some(prefix) = &request.name_prefix {
        predicate = and(
            predicate,
            like(col("metric_name"), lit(prefix_pattern(prefix))),
        );
    }
    Ok(ScanOptions {
        columns: Some(vec![NAME.into()]),
        filter: Some(to_wire(predicate).map_err(|_| DomainError::Invalid)?),
        emit: Some(Emit::Aggregate(Aggregate {
            groups: vec![NAME.into()],
            aggregates: Vec::new(),
            max_groups: Some(MAX_GROUPS),
            limit: None,
            order_by: None,
        })),
        ..Default::default()
    })
}
/// The distinct names of the merged aggregate, and whether it folded any away.
#[derive(Default)]
struct Groups {
    names: Vec<String>,
    folded: bool,
}
impl Groups {
    fn consume(&mut self, batch: &RecordBatch) -> Result<(), DomainError> {
        let names = Strings::new(batch, NAME)?;
        let other: &BooleanArray = column(batch, OTHER_COLUMN)?;
        for row in 0..batch.num_rows() {
            if other.is_null(row) {
                return Err(DomainError::Unavailable);
            }
            if other.value(row) {
                // The name is null on the folded row; its names are unknown.
                self.folded = true;
                continue;
            }
            match names.value(row) {
                Some(name) if !name.is_empty() && name.len() <= 1024 => {
                    self.names.push(name.to_owned())
                }
                _ => return Err(DomainError::Unavailable),
            }
        }
        Ok(())
    }
    /// The first names in order that fit the request's count and byte bounds.
    fn finish(
        mut self,
        request: &DiscoverMetricsRequest,
        table_id: TableId,
        version_id: VersionId,
    ) -> DiscoverMetricsResult {
        self.names.sort_unstable();
        let mut truncation = self.folded.then_some(MetricDiscoveryLimit::Names);
        let mut bytes = OVERHEAD;
        let mut names = Vec::with_capacity(self.names.len().min(request.max_names));
        for name in self.names {
            if names.len() == request.max_names {
                truncation = Some(MetricDiscoveryLimit::Names);
                break;
            }
            // Every byte may escape to six JSON bytes; 8 covers quotes and the separator.
            let cost = name.len().saturating_mul(6).saturating_add(8);
            if cost > request.max_response_bytes.saturating_sub(bytes) {
                truncation = Some(MetricDiscoveryLimit::ResponseBytes);
                break;
            }
            bytes += cost;
            names.push(name);
        }
        DiscoverMetricsResult {
            table_id,
            version_id,
            names,
            truncation,
        }
    }
}
fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, DomainError> {
    batch
        .column_by_name(name)
        .and_then(|a| a.as_any().downcast_ref())
        .ok_or(DomainError::Unavailable)
}
/// A string group column, which the aggregate returns in its stored Arrow type.
enum Strings<'a> {
    Utf8(&'a StringArray),
    View(&'a StringViewArray),
}
impl<'a> Strings<'a> {
    fn new(batch: &'a RecordBatch, name: &str) -> Result<Self, DomainError> {
        let array = batch.column_by_name(name).ok_or(DomainError::Unavailable)?;
        if let Some(values) = array.as_any().downcast_ref() {
            return Ok(Self::Utf8(values));
        }
        if let Some(values) = array.as_any().downcast_ref() {
            return Ok(Self::View(values));
        }
        Err(DomainError::Unavailable)
    }
    fn value(&self, row: usize) -> Option<&'a str> {
        match self {
            Self::Utf8(values) => (!values.is_null(row)).then(|| values.value(row)),
            Self::View(values) => (!values.is_null(row)).then(|| values.value(row)),
        }
    }
}
#[cfg(test)]
mod tests;
