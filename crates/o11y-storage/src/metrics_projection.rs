//! Fixed raw-points projection, with official per-row protobufs rather than an attribute codec.
use std::sync::Arc;

use arrow_array::{
    ArrayRef, BinaryArray, BooleanArray, Float64Array, Int32Array, Int64Array, ListArray,
    RecordBatch, StringArray, UInt32Array, UInt64Array,
    types::{Float64Type, UInt64Type},
};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use o11y_model::{Signal, SinkSnapshot};
use o11y_telemetry::{
    Context, Metrics, annotations_identity, descriptor_identity,
    otlp::{
        common::v1::{KeyValue, any_value::Value as AttributeValue},
        metrics::v1::{
            DataPointFlags, Exemplar, ExponentialHistogram, ExponentialHistogramDataPoint, Gauge,
            Histogram, HistogramDataPoint, Metric, NumberDataPoint, Sum, Summary, SummaryDataPoint,
            metric::Data, number_data_point::Value,
        },
    },
    series_identity,
};
use prost::Message;

use crate::projection::{signal_timestamps, timestamp_type};
use crate::{StorageError, TIMESTAMP_COLUMN};
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_POINTS: usize = 10_000;

/// V1 point family discriminant. Decode `point_proto` using the corresponding official type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum MetricFamily {
    Gauge = 0,
    Sum = 1,
    Histogram = 2,
    ExponentialHistogram = 3,
    Summary = 4,
}

/// One stable Table for all names, series and point families. Native scalar columns support
/// bounded selection; typed distribution child columns support later kernels/statistics.
/// Official point protobufs also retain complete distributions, exemplars and attributes.
pub fn metrics_schema() -> SchemaRef {
    let fields = [
        ("service_name", DataType::Utf8),
        ("metric_name", DataType::Utf8),
        ("unit", DataType::Utf8),
        ("description", DataType::Utf8),
        ("family", DataType::Int32),
        ("aggregation_temporality", DataType::Int32),
        ("is_monotonic", DataType::Boolean),
        ("start_time_unix_nano", DataType::UInt64),
        ("time_unix_nano", DataType::UInt64),
        ("ingested_at_unix_nano", DataType::UInt64),
        ("flags", DataType::UInt32),
        ("value_int", DataType::Int64),
        ("value_double", DataType::Float64),
        ("count", DataType::UInt64),
        ("sum", DataType::Float64),
        ("min", DataType::Float64),
        ("max", DataType::Float64),
        ("series_key", DataType::Binary),
        ("descriptor_key", DataType::Binary),
        ("point_proto", DataType::Binary),
        ("metric_descriptor_proto", DataType::Binary),
        ("resource_proto", DataType::Binary),
        ("scope_proto", DataType::Binary),
        ("resource_schema_url", DataType::Utf8),
        ("scope_schema_url", DataType::Utf8),
        ("sink_id", DataType::Utf8),
        ("sink_revision", DataType::UInt64),
        ("schema_revision", DataType::Utf8),
        ("processor_revision", DataType::Utf8),
        (
            "bucket_counts",
            DataType::List(Arc::new(Field::new("item", DataType::UInt64, true))),
        ),
        (
            "explicit_bounds",
            DataType::List(Arc::new(Field::new("item", DataType::Float64, true))),
        ),
        (
            "positive_bucket_counts",
            DataType::List(Arc::new(Field::new("item", DataType::UInt64, true))),
        ),
        (
            "negative_bucket_counts",
            DataType::List(Arc::new(Field::new("item", DataType::UInt64, true))),
        ),
        (
            "quantiles",
            DataType::List(Arc::new(Field::new("item", DataType::Float64, true))),
        ),
        (
            "quantile_values",
            DataType::List(Arc::new(Field::new("item", DataType::Float64, true))),
        ),
        ("scale", DataType::Int32),
        ("zero_count", DataType::UInt64),
        ("zero_threshold", DataType::Float64),
        ("positive_offset", DataType::Int32),
        ("negative_offset", DataType::Int32),
        (TIMESTAMP_COLUMN, timestamp_type()),
    ]
    .into_iter()
    .map(|(name, dtype)| Field::new(name, dtype, true))
    .collect::<Vec<_>>();
    Arc::new(Schema::new(fields))
}

#[derive(Clone, Copy)]
enum Point<'a> {
    Number(&'a NumberDataPoint),
    Histogram(&'a HistogramDataPoint),
    Exponential(&'a ExponentialHistogramDataPoint),
    Summary(&'a SummaryDataPoint),
}
macro_rules! point_field {
    ($self:expr, $field:ident) => {
        match $self {
            Point::Number(p) => p.$field,
            Point::Histogram(p) => p.$field,
            Point::Exponential(p) => p.$field,
            Point::Summary(p) => p.$field,
        }
    };
}
impl<'a> Point<'a> {
    fn attributes(&self) -> &[KeyValue] {
        match self {
            Self::Number(p) => &p.attributes,
            Self::Histogram(p) => &p.attributes,
            Self::Exponential(p) => &p.attributes,
            Self::Summary(p) => &p.attributes,
        }
    }
    fn time(self) -> u64 {
        point_field!(self, time_unix_nano)
    }
    fn start(self) -> u64 {
        point_field!(self, start_time_unix_nano)
    }
    fn flags(self) -> u32 {
        point_field!(self, flags)
    }
    fn encoded_len(self) -> usize {
        match self {
            Self::Number(p) => p.encoded_len(),
            Self::Histogram(p) => p.encoded_len(),
            Self::Exponential(p) => p.encoded_len(),
            Self::Summary(p) => p.encoded_len(),
        }
    }
    fn encode(self) -> Vec<u8> {
        match self {
            Self::Number(p) => p.encode_to_vec(),
            Self::Histogram(p) => p.encode_to_vec(),
            Self::Exponential(p) => p.encode_to_vec(),
            Self::Summary(p) => p.encode_to_vec(),
        }
    }
    fn int(self) -> Option<i64> {
        match self {
            Self::Number(p) => match p.value {
                Some(Value::AsInt(v)) => Some(v),
                _ => None,
            },
            _ => None,
        }
    }
    fn double(self) -> Option<f64> {
        match self {
            Self::Number(p) => match p.value {
                Some(Value::AsDouble(v)) => Some(v),
                _ => None,
            },
            _ => None,
        }
    }
    fn count(self) -> Option<u64> {
        match self {
            Self::Number(_) => None,
            Self::Histogram(p) => Some(p.count),
            Self::Exponential(p) => Some(p.count),
            Self::Summary(p) => Some(p.count),
        }
    }
    fn sum(self) -> Option<f64> {
        match self {
            Self::Number(_) => None,
            Self::Histogram(p) => p.sum,
            Self::Exponential(p) => p.sum,
            Self::Summary(p) => Some(p.sum),
        }
    }
    fn min(self) -> Option<f64> {
        match self {
            Self::Histogram(p) => p.min,
            Self::Exponential(p) => p.min,
            _ => None,
        }
    }
    fn max(self) -> Option<f64> {
        match self {
            Self::Histogram(p) => p.max,
            Self::Exponential(p) => p.max,
            _ => None,
        }
    }
    fn explicit(self) -> Option<&'a HistogramDataPoint> {
        if let Self::Histogram(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn exponential(self) -> Option<&'a ExponentialHistogramDataPoint> {
        if let Self::Exponential(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn summary(self) -> Option<&'a SummaryDataPoint> {
        if let Self::Summary(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn validate(self, family: MetricFamily) -> Result<(), StorageError> {
        if self.time() == 0 || (family != MetricFamily::Gauge && self.start() > self.time()) {
            return Err(StorageError::Invalid);
        }
        // Staleness is a valid point, even with absent/ignored value and distribution fields.
        // Attributes/timestamps still pass identity/admission checks; never interpret its payload.
        if self.flags() & DataPointFlags::NoRecordedValueMask as u32 != 0 {
            return Ok(());
        }
        let exemplars = match self {
            Self::Number(p) => {
                if p.value.is_none() {
                    return Err(StorageError::Invalid);
                }
                &p.exemplars
            }
            Self::Histogram(p) => {
                if (!p.bucket_counts.is_empty()
                    && (p.bucket_counts.len() != p.explicit_bounds.len() + 1
                        || total(&p.bucket_counts)? != p.count))
                    || (p.bucket_counts.is_empty() && !p.explicit_bounds.is_empty())
                    || p.explicit_bounds.iter().any(|x| x.is_nan())
                    || p.explicit_bounds.windows(2).any(|x| x[0] >= x[1])
                {
                    return Err(StorageError::Invalid);
                }
                &p.exemplars
            }
            Self::Exponential(p) => {
                let count = total(
                    p.positive
                        .as_ref()
                        .map_or(&[], |b| b.bucket_counts.as_slice()),
                )?
                .checked_add(total(
                    p.negative
                        .as_ref()
                        .map_or(&[], |b| b.bucket_counts.as_slice()),
                )?)
                .and_then(|c| c.checked_add(p.zero_count));
                if count != Some(p.count) || !p.zero_threshold.is_finite() || p.zero_threshold < 0.0
                {
                    return Err(StorageError::Invalid);
                }
                &p.exemplars
            }
            Self::Summary(p) => {
                if p.quantile_values
                    .iter()
                    .any(|q| !(0.0..=1.0).contains(&q.quantile) || q.value < 0.0)
                    || p.quantile_values
                        .windows(2)
                        .any(|q| q[0].quantile >= q[1].quantile)
                {
                    return Err(StorageError::Invalid);
                }
                &[] as &[Exemplar]
            }
        };
        if self.count() == Some(0) && self.sum().is_some_and(|v| v != 0.0) {
            return Err(StorageError::Invalid);
        }
        if self
            .min()
            .zip(self.max())
            .is_some_and(|(min, max)| min.is_nan() || max.is_nan() || min > max)
        {
            return Err(StorageError::Invalid);
        }
        for e in exemplars {
            if e.value.is_none()
                || e.time_unix_nano == 0
                || (!e.trace_id.is_empty()
                    && (e.trace_id.len() != 16 || e.trace_id.iter().all(|v| *v == 0)))
                || (!e.span_id.is_empty()
                    && (e.span_id.len() != 8 || e.span_id.iter().all(|v| *v == 0)))
            {
                return Err(StorageError::Invalid);
            }
        }
        Ok(())
    }
}
fn total(values: &[u64]) -> Result<u64, StorageError> {
    values
        .iter()
        .try_fold(0_u64, |a, b| a.checked_add(*b).ok_or(StorageError::Invalid))
}
struct Prepared<'a> {
    context: Context<'a>,
    metric: &'a Metric,
    family: MetricFamily,
    temporality: Option<i32>,
    monotonic: Option<bool>,
    point: Point<'a>,
    series: Vec<u8>,
    descriptor_key: Vec<u8>,
    descriptor: Arc<Vec<u8>>,
}

/// Preserve raw duplicates, point order, exact numeric types and known official protobuf data.
/// Reject invalid values and bound both original input and repeated context/identity amplification.
pub fn project_metrics(
    metrics: &Metrics,
    snapshot: &SinkSnapshot,
    ingested_at_unix_nanos: u64,
) -> Result<RecordBatch, StorageError> {
    snapshot.validate().map_err(|_| StorageError::Invalid)?;
    let destination = snapshot
        .destinations
        .iter()
        .find(|v| v.signal == Signal::Metrics)
        .ok_or(StorageError::Invalid)?;
    if metrics.raw().len() > MAX_BYTES {
        return Err(StorageError::Invalid);
    }
    let mut rows = Vec::new();
    let mut bytes = 0_usize;
    for (context, metric) in metrics.metrics() {
        if metric.name.is_empty() || metric.name.len() > 1024 {
            return Err(StorageError::Invalid);
        }
        annotations_identity(metric).map_err(|_| StorageError::Invalid)?;
        let (family, temporality, monotonic, points, data): (
            MetricFamily,
            Option<i32>,
            Option<bool>,
            Vec<Point<'_>>,
            Data,
        ) = match metric.data.as_ref().ok_or(StorageError::Invalid)? {
            Data::Gauge(g) => (
                MetricFamily::Gauge,
                None,
                None,
                g.data_points
                    .iter()
                    .take(MAX_POINTS + 1)
                    .map(Point::Number)
                    .collect(),
                Data::Gauge(Gauge::default()),
            ),
            Data::Sum(s) => (
                MetricFamily::Sum,
                Some(s.aggregation_temporality),
                Some(s.is_monotonic),
                s.data_points
                    .iter()
                    .take(MAX_POINTS + 1)
                    .map(Point::Number)
                    .collect(),
                Data::Sum(Sum {
                    aggregation_temporality: s.aggregation_temporality,
                    is_monotonic: s.is_monotonic,
                    ..Default::default()
                }),
            ),
            Data::Histogram(h) => (
                MetricFamily::Histogram,
                Some(h.aggregation_temporality),
                None,
                h.data_points
                    .iter()
                    .take(MAX_POINTS + 1)
                    .map(Point::Histogram)
                    .collect(),
                Data::Histogram(Histogram {
                    aggregation_temporality: h.aggregation_temporality,
                    ..Default::default()
                }),
            ),
            Data::ExponentialHistogram(h) => (
                MetricFamily::ExponentialHistogram,
                Some(h.aggregation_temporality),
                None,
                h.data_points
                    .iter()
                    .take(MAX_POINTS + 1)
                    .map(Point::Exponential)
                    .collect(),
                Data::ExponentialHistogram(ExponentialHistogram {
                    aggregation_temporality: h.aggregation_temporality,
                    ..Default::default()
                }),
            ),
            Data::Summary(s) => (
                MetricFamily::Summary,
                None,
                None,
                s.data_points
                    .iter()
                    .take(MAX_POINTS + 1)
                    .map(Point::Summary)
                    .collect(),
                Data::Summary(Summary::default()),
            ),
        };
        if temporality.is_some_and(|v| v != 1 && v != 2)
            || points.len() > MAX_POINTS.saturating_sub(rows.len())
        {
            return Err(StorageError::Invalid);
        }
        let descriptor = Arc::new(
            Metric {
                name: metric.name.clone(),
                description: metric.description.clone(),
                unit: metric.unit.clone(),
                metadata: metric.metadata.clone(),
                data: Some(data),
            }
            .encode_to_vec(),
        );
        let descriptor_key = descriptor_identity(metric).map_err(|_| StorageError::Invalid)?;
        for point in points {
            point.validate(family)?;
            let series = series_identity(context, metric, point.attributes())
                .map_err(|_| StorageError::Invalid)?;
            let native_bytes = point
                .explicit()
                .map_or(0, |p| 8 * (p.bucket_counts.len() + p.explicit_bounds.len()))
                + point.exponential().map_or(0, |p| {
                    8 * (p.positive.as_ref().map_or(0, |b| b.bucket_counts.len())
                        + p.negative.as_ref().map_or(0, |b| b.bucket_counts.len()))
                })
                + point.summary().map_or(0, |p| 16 * p.quantile_values.len());
            let cost = native_bytes
                + point.encoded_len()
                + context.resource.map_or(0, Message::encoded_len)
                + context.scope.map_or(0, Message::encoded_len)
                + context.resource_schema_url.len()
                + context.scope_schema_url.len()
                + descriptor.len()
                + descriptor_key.len()
                + series.len()
                + metric.name.len()
                + metric.unit.len()
                + metric.description.len()
                + 256;
            bytes = bytes.checked_add(cost).ok_or(StorageError::Invalid)?;
            if bytes > MAX_BYTES {
                return Err(StorageError::Invalid);
            }
            rows.push(Prepared {
                context,
                metric,
                family,
                temporality,
                monotonic,
                point,
                series,
                descriptor_key: descriptor_key.clone(),
                descriptor: descriptor.clone(),
            });
        }
    }
    let count = rows.len();
    let point_bytes = rows.iter().map(|r| r.point.encode()).collect::<Vec<_>>();
    let resource_bytes = rows
        .iter()
        .map(|r| r.context.resource.map(Message::encode_to_vec))
        .collect::<Vec<_>>();
    let scope_bytes = rows
        .iter()
        .map(|r| r.context.scope.map(Message::encode_to_vec))
        .collect::<Vec<_>>();
    let columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from_iter(
            rows.iter().map(|r| service_name(r.context)),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.metric.name.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.metric.unit.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.metric.description.as_str()),
        )),
        Arc::new(Int32Array::from_iter_values(
            rows.iter().map(|r| r.family as i32),
        )),
        Arc::new(Int32Array::from_iter(rows.iter().map(|r| r.temporality))),
        Arc::new(BooleanArray::from_iter(rows.iter().map(|r| r.monotonic))),
        Arc::new(UInt64Array::from_iter_values(
            rows.iter().map(|r| r.point.start()),
        )),
        Arc::new(UInt64Array::from_iter_values(
            rows.iter().map(|r| r.point.time()),
        )),
        Arc::new(UInt64Array::from_iter_values(
            rows.iter().map(|_| ingested_at_unix_nanos),
        )),
        Arc::new(UInt32Array::from_iter_values(
            rows.iter().map(|r| r.point.flags()),
        )),
        Arc::new(Int64Array::from_iter(rows.iter().map(|r| r.point.int()))),
        Arc::new(Float64Array::from_iter(
            rows.iter().map(|r| r.point.double()),
        )),
        Arc::new(UInt64Array::from_iter(rows.iter().map(|r| r.point.count()))),
        Arc::new(Float64Array::from_iter(rows.iter().map(|r| r.point.sum()))),
        Arc::new(Float64Array::from_iter(rows.iter().map(|r| r.point.min()))),
        Arc::new(Float64Array::from_iter(rows.iter().map(|r| r.point.max()))),
        Arc::new(BinaryArray::from_iter_values(
            rows.iter().map(|r| r.series.as_slice()),
        )),
        Arc::new(BinaryArray::from_iter_values(
            rows.iter().map(|r| r.descriptor_key.as_slice()),
        )),
        Arc::new(BinaryArray::from_iter_values(
            point_bytes.iter().map(Vec::as_slice),
        )),
        Arc::new(BinaryArray::from_iter_values(
            rows.iter().map(|r| r.descriptor.as_slice()),
        )),
        Arc::new(BinaryArray::from_iter(
            resource_bytes.iter().map(Option::as_deref),
        )),
        Arc::new(BinaryArray::from_iter(
            scope_bytes.iter().map(Option::as_deref),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.context.resource_schema_url),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.context.scope_schema_url),
        )),
        Arc::new(StringArray::from(vec![
            snapshot.reference.id.to_string();
            count
        ])),
        Arc::new(UInt64Array::from(vec![
            snapshot.reference.revision.0.0;
            count
        ])),
        Arc::new(StringArray::from(vec![
            destination
                .processing
                .schema
                .to_string();
            count
        ])),
        Arc::new(StringArray::from(vec![
            destination
                .processing
                .processor
                .to_string();
            count
        ])),
        Arc::new(ListArray::from_iter_primitive::<UInt64Type, _, _>(
            rows.iter().map(|r| {
                r.point
                    .explicit()
                    .map(|p| p.bucket_counts.iter().copied())
                    .map(|v| v.map(Some))
            }),
        )),
        Arc::new(ListArray::from_iter_primitive::<Float64Type, _, _>(
            rows.iter().map(|r| {
                r.point
                    .explicit()
                    .map(|p| p.explicit_bounds.iter().copied())
                    .map(|v| v.map(Some))
            }),
        )),
        Arc::new(ListArray::from_iter_primitive::<UInt64Type, _, _>(
            rows.iter().map(|r| {
                r.point
                    .exponential()
                    .and_then(|p| p.positive.as_ref())
                    .map(|b| b.bucket_counts.iter().copied())
                    .map(|v| v.map(Some))
            }),
        )),
        Arc::new(ListArray::from_iter_primitive::<UInt64Type, _, _>(
            rows.iter().map(|r| {
                r.point
                    .exponential()
                    .and_then(|p| p.negative.as_ref())
                    .map(|b| b.bucket_counts.iter().copied())
                    .map(|v| v.map(Some))
            }),
        )),
        Arc::new(ListArray::from_iter_primitive::<Float64Type, _, _>(
            rows.iter().map(|r| {
                r.point
                    .summary()
                    .map(|p| p.quantile_values.iter().map(|q| q.quantile))
                    .map(|v| v.map(Some))
            }),
        )),
        Arc::new(ListArray::from_iter_primitive::<Float64Type, _, _>(
            rows.iter().map(|r| {
                r.point
                    .summary()
                    .map(|p| p.quantile_values.iter().map(|q| q.value))
                    .map(|v| v.map(Some))
            }),
        )),
        Arc::new(Int32Array::from_iter(
            rows.iter().map(|r| r.point.exponential().map(|p| p.scale)),
        )),
        Arc::new(UInt64Array::from_iter(
            rows.iter()
                .map(|r| r.point.exponential().map(|p| p.zero_count)),
        )),
        Arc::new(Float64Array::from_iter(
            rows.iter()
                .map(|r| r.point.exponential().map(|p| p.zero_threshold)),
        )),
        Arc::new(Int32Array::from_iter(rows.iter().map(|r| {
            r.point
                .exponential()
                .and_then(|p| p.positive.as_ref())
                .map(|b| b.offset)
        }))),
        Arc::new(Int32Array::from_iter(rows.iter().map(|r| {
            r.point
                .exponential()
                .and_then(|p| p.negative.as_ref())
                .map(|b| b.offset)
        }))),
        signal_timestamps(rows.iter().map(|row| row.point.time())),
    ];
    RecordBatch::try_new(metrics_schema(), columns).map_err(|_| StorageError::Invalid)
}

#[cfg(test)]
pub(crate) mod tests;

fn service_name(context: Context<'_>) -> Option<&str> {
    let mut attrs = context
        .resource?
        .attributes
        .iter()
        .filter(|a| a.key == "service.name");
    let first = attrs.next()?;
    if attrs.next().is_some() {
        return None;
    }
    match first.value.as_ref()?.value.as_ref()? {
        AttributeValue::StringValue(v) => Some(v),
        _ => None,
    }
}
