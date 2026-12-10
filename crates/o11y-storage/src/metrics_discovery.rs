//! Bounded native definition exploration, not a persistent catalog or complete metric stream.
//! Filters precede row limits; only descriptor scalars are projected. Sorted output describes
//! the observed subset, never global-first entries or a cursor. Arrow batches can allocate
//! beyond the accounted response budget; neither physical scan bytes nor hard RSS are bounded.
use crate::expression::to_wire;

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use arrow_array::{Array, BooleanArray, Int32Array, RecordBatch, StringArray};
use o11y_model::{
    DomainError, InstallationScope, Signal, SinkId, SinkSnapshot, TableId, VersionId,
};
use spiral::{Error as SdkError, Project, ScanOptions};
use tokio::time::timeout_at;
use vortex_expr::{and, col, eq, gt_eq, lit, lt};
use vortex_functions::expr::like;

use crate::{MetricFamily, StorageError, storage_error};

const OVERHEAD: usize = 4096;
const COLUMNS: &[&str] = &[
    "metric_name",
    "unit",
    "family",
    "aggregation_temporality",
    "is_monotonic",
];

#[derive(Clone, Debug)]
pub struct DiscoverMetricsRequest {
    /// Observation/end timestamp, inclusive start and exclusive end; must be nonempty.
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub service_name: Option<String>,
    /// Case-sensitive literal UTF-8 prefix, including literal %, _ and backslash characters.
    pub name_prefix: Option<String>,
    pub max_definitions: usize,
    pub max_rows: usize,
    /// Conservative JSON response estimate; hosts must also cap final serialized bytes.
    pub max_response_bytes: usize,
    pub deadline: Instant,
}
impl DiscoverMetricsRequest {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.start_time_unix_nanos >= self.end_time_unix_nanos
            || self.end_time_unix_nanos - self.start_time_unix_nanos > 7 * 24 * 3600 * 1_000_000_000
            || !(1..=200).contains(&self.max_definitions)
            || !(1..=100_000).contains(&self.max_rows)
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
    Rows,
    Definitions,
    ResponseBytes,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoverMetricsResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub definitions: Vec<MetricDefinitionRow>,
    /// Post-filter candidate rows decoded, including a descriptor rejected by definition/byte
    /// limits. Excludes the extra, undecoded N+1 row sentinel. Not physical rows scanned/total.
    pub inspected_rows: usize,
    /// None means the matching scan was exhausted at this version, not a global catalog or
    /// complete evaluation input. A limit reports why exploration stopped; no cursor is implied.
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
        let mut builder = Definitions::new();
        while let Some(batch) = stream.next_batch().await {
            if builder.consume(&batch.map_err(query_error)?, &request)? {
                break;
            }
        }
        check_deadline(request.deadline)?;
        builder.finish(self.table_id.clone(), VersionId(identity.version_id))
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
        columns: Some(COLUMNS.iter().map(|v| v.to_string()).collect()),
        filter: Some(to_wire(predicate).map_err(|_| DomainError::Invalid)?),
        limit: Some(request.max_rows as u64 + 1),
        batch_rows: Some(128),
        ..Default::default()
    })
}
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    name: String,
    unit: String,
    family: i32,
    temporality: Option<i32>,
    monotonic: Option<bool>,
}
struct Definitions {
    keys: BTreeSet<Key>,
    rows: usize,
    bytes: usize,
    truncation: Option<MetricDiscoveryLimit>,
}
impl Definitions {
    fn new() -> Self {
        Self {
            keys: BTreeSet::new(),
            rows: 0,
            bytes: OVERHEAD,
            truncation: None,
        }
    }
    fn consume(
        &mut self,
        batch: &RecordBatch,
        request: &DiscoverMetricsRequest,
    ) -> Result<bool, DomainError> {
        let view = Columns::new(batch)?;
        for row in 0..batch.num_rows() {
            check_deadline(request.deadline)?;
            if self.rows == request.max_rows {
                self.truncation = Some(MetricDiscoveryLimit::Rows);
                return Ok(true);
            }
            let DefinitionRef {
                name,
                unit,
                family,
                temporality,
                monotonic,
            } = view.row(row)?;
            self.rows += 1;
            // At most 200 retained keys; inspect borrowed cells before allocating/copying a new
            // distinct descriptor. A valid oversized unit therefore truncates rather than copying.
            if self.keys.iter().any(|k| {
                k.name == name
                    && k.unit == unit
                    && k.family == family
                    && k.temporality == temporality
                    && k.monotonic == monotonic
            }) {
                continue;
            }
            if self.keys.len() == request.max_definitions {
                self.truncation = Some(MetricDiscoveryLimit::Definitions);
                return Ok(true);
            }
            let cost = name
                .len()
                .checked_add(unit.len())
                .and_then(|n| n.checked_mul(6))
                .and_then(|n| n.checked_add(256))
                .ok_or(DomainError::Unavailable)?;
            if cost > request.max_response_bytes.saturating_sub(self.bytes) {
                self.truncation = Some(MetricDiscoveryLimit::ResponseBytes);
                return Ok(true);
            }
            self.bytes += cost;
            self.keys.insert(Key {
                name: name.into(),
                unit: unit.into(),
                family,
                temporality,
                monotonic,
            });
        }
        Ok(false)
    }
    fn finish(
        self,
        table_id: TableId,
        version_id: VersionId,
    ) -> Result<DiscoverMetricsResult, DomainError> {
        let definitions = self
            .keys
            .into_iter()
            .map(|k| {
                Ok(MetricDefinitionRow {
                    name: k.name,
                    unit: k.unit,
                    family: family(k.family)?,
                    aggregation_temporality: k.temporality,
                    is_monotonic: k.monotonic,
                })
            })
            .collect::<Result<Vec<_>, DomainError>>()?;
        Ok(DiscoverMetricsResult {
            table_id,
            version_id,
            definitions,
            inspected_rows: self.rows,
            truncation: self.truncation,
        })
    }
}
fn family(value: i32) -> Result<MetricFamily, DomainError> {
    match value {
        0 => Ok(MetricFamily::Gauge),
        1 => Ok(MetricFamily::Sum),
        2 => Ok(MetricFamily::Histogram),
        3 => Ok(MetricFamily::ExponentialHistogram),
        4 => Ok(MetricFamily::Summary),
        _ => Err(DomainError::Unavailable),
    }
}
fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, DomainError> {
    batch
        .column_by_name(name)
        .and_then(|a| a.as_any().downcast_ref())
        .ok_or(DomainError::Unavailable)
}
struct DefinitionRef<'a> {
    name: &'a str,
    unit: &'a str,
    family: i32,
    temporality: Option<i32>,
    monotonic: Option<bool>,
}
struct Columns<'a> {
    name: &'a StringArray,
    unit: &'a StringArray,
    family: &'a Int32Array,
    temporality: &'a Int32Array,
    monotonic: &'a BooleanArray,
}
impl<'a> Columns<'a> {
    fn new(batch: &'a RecordBatch) -> Result<Self, DomainError> {
        Ok(Self {
            name: column(batch, "metric_name")?,
            unit: column(batch, "unit")?,
            family: column(batch, "family")?,
            temporality: column(batch, "aggregation_temporality")?,
            monotonic: column(batch, "is_monotonic")?,
        })
    }
    fn row(&self, row: usize) -> Result<DefinitionRef<'_>, DomainError> {
        if self.name.is_null(row) || self.unit.is_null(row) || self.family.is_null(row) {
            return Err(DomainError::Unavailable);
        }
        let name = self.name.value(row);
        let unit = self.unit.value(row);
        let f = self.family.value(row);
        let t = (!self.temporality.is_null(row)).then(|| self.temporality.value(row));
        let m = (!self.monotonic.is_null(row)).then(|| self.monotonic.value(row));
        let shape = match family(f)? {
            MetricFamily::Gauge | MetricFamily::Summary => t.is_none() && m.is_none(),
            MetricFamily::Sum => matches!(t, Some(1 | 2)) && m.is_some(),
            MetricFamily::Histogram | MetricFamily::ExponentialHistogram => {
                matches!(t, Some(1 | 2)) && m.is_none()
            }
        };
        if name.is_empty() || name.len() > 1024 || !shape {
            return Err(DomainError::Unavailable);
        }
        Ok(DefinitionRef {
            name,
            unit,
            family: f,
            temporality: t,
            monotonic: m,
        })
    }
}

#[cfg(test)]
mod tests;
