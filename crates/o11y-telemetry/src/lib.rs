//! Lossless OTLP intake and borrowed, typed projections. No aggregation or storage adapter.

mod log_json;
pub mod self_trace;
mod series_key;
pub use log_json::{LogPayloadJson, LogPayloadJsonError, decode_log_payload_json};
pub use series_key::{
    DecodedSeries, SeriesFamily, SeriesKeyError, attribute_text, decode_series_identity,
};

use bytes::Bytes;
pub use opentelemetry_proto::tonic as otlp;
use otlp::collector::{
    logs::v1::ExportLogsServiceRequest, metrics::v1::ExportMetricsServiceRequest,
    trace::v1::ExportTraceServiceRequest,
};
use otlp::{
    common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
    metrics::v1::{Metric, metric::Data},
    resource::v1::Resource,
};
use prost::Message;

/// Immutable decoded request plus the original wire bytes, including unknown fields.
/// Re-encoding a prost message alone does not preserve unknown fields.
pub struct Request<T> {
    raw: Bytes,
    message: T,
}
impl<T: Message + Default> Request<T> {
    /// Decode uncompressed protobuf. Admission byte/decompression limits belong to the caller.
    pub fn decode(raw: Vec<u8>) -> Result<Self, prost::DecodeError> {
        Self::decode_bytes(raw.into())
    }
    /// Decode an owned buffer while keeping its original bytes for archival or replay.
    pub fn decode_bytes(raw: Bytes) -> Result<Self, prost::DecodeError> {
        let message = T::decode(raw.clone())?;
        Ok(Self { raw, message })
    }
    /// Exact received bytes; use these for replay and archival.
    pub fn raw(&self) -> &[u8] {
        &self.raw
    }
    /// Transfer the original buffer into an accepted message.
    pub fn into_raw(self) -> Bytes {
        self.raw
    }
    /// Typed projection. Unknown future fields remain in `raw()`.
    pub fn message(&self) -> &T {
        &self.message
    }
}
/// OTLP log export request.
pub type Logs = Request<ExportLogsServiceRequest>;
/// OTLP metric export request.
pub type Metrics = Request<ExportMetricsServiceRequest>;
/// OTLP trace export request.
pub type Traces = Request<ExportTraceServiceRequest>;

/// Borrowed source context, preserving absent resource/scope and both schema URLs.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    pub resource: Option<&'a Resource>,
    pub resource_schema_url: &'a str,
    pub scope: Option<&'a InstrumentationScope>,
    pub scope_schema_url: &'a str,
}

impl Logs {
    /// Traverse records without materializing row values or flattening attributes.
    pub fn records(&self) -> impl Iterator<Item = (Context<'_>, &otlp::logs::v1::LogRecord)> {
        self.message.resource_logs.iter().flat_map(|r| {
            r.scope_logs.iter().flat_map(move |s| {
                let c = Context {
                    resource: r.resource.as_ref(),
                    resource_schema_url: &r.schema_url,
                    scope: s.scope.as_ref(),
                    scope_schema_url: &s.schema_url,
                };
                s.log_records.iter().map(move |p| (c, p))
            })
        })
    }
}
impl Traces {
    /// Traverse spans; events, links, flags and status retain their protobuf types.
    pub fn spans(&self) -> impl Iterator<Item = (Context<'_>, &otlp::trace::v1::Span)> {
        self.message.resource_spans.iter().flat_map(|r| {
            r.scope_spans.iter().flat_map(move |s| {
                let c = Context {
                    resource: r.resource.as_ref(),
                    resource_schema_url: &r.schema_url,
                    scope: s.scope.as_ref(),
                    scope_schema_url: &s.schema_url,
                };
                s.spans.iter().map(move |p| (c, p))
            })
        })
    }
}
impl Metrics {
    /// Traverse descriptors. Each point family remains distinct in the generated `Data` enum.
    pub fn metrics(&self) -> impl Iterator<Item = (Context<'_>, &Metric)> {
        self.message.resource_metrics.iter().flat_map(|r| {
            r.scope_metrics.iter().flat_map(move |s| {
                let c = Context {
                    resource: r.resource.as_ref(),
                    resource_schema_url: &r.schema_url,
                    scope: s.scope.as_ref(),
                    scope_schema_url: &s.schema_url,
                };
                s.metrics.iter().map(move |p| (c, p))
            })
        })
    }
}

/// Invalid attribute maps cannot be assigned an unambiguous series identity.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IdentityError {
    #[error("duplicate attribute key: {0}")]
    DuplicateKey(String),
    #[error("metric has no point family")]
    MissingFamily,
    #[error("attribute nesting exceeds 64 levels")]
    NestingLimit,
    #[error(
        "string-table references require a profiles dictionary and are unsupported in signal identity"
    )]
    UnresolvedStringIndex,
}

fn bytes(out: &mut Vec<u8>, v: &[u8]) {
    out.extend_from_slice(&(v.len() as u64).to_be_bytes());
    out.extend_from_slice(v);
}
fn attrs(out: &mut Vec<u8>, a: &[KeyValue], depth: usize) -> Result<(), IdentityError> {
    if depth > 64 {
        return Err(IdentityError::NestingLimit);
    }
    if a.iter().any(|kv| kv.key_strindex != 0) {
        return Err(IdentityError::UnresolvedStringIndex);
    }
    let mut ordered: Vec<_> = a.iter().collect();
    ordered.sort_unstable_by(|a, b| a.key.cmp(&b.key));
    if let Some(w) = ordered.windows(2).find(|w| w[0].key == w[1].key) {
        return Err(IdentityError::DuplicateKey(w[0].key.clone()));
    }
    out.extend_from_slice(&(ordered.len() as u64).to_be_bytes());
    for kv in ordered {
        bytes(out, kv.key.as_bytes());
        value(out, kv.value.as_ref(), depth + 1)?;
    }
    Ok(())
}
fn value(out: &mut Vec<u8>, a: Option<&AnyValue>, depth: usize) -> Result<(), IdentityError> {
    if depth > 64 {
        return Err(IdentityError::NestingLimit);
    }
    // Distinguish absent message, empty AnyValue, and every OTLP oneof member.
    let Some(a) = a else {
        out.push(0);
        return Ok(());
    };
    match &a.value {
        None => out.push(1),
        Some(Value::StringValue(v)) => {
            out.push(2);
            bytes(out, v.as_bytes());
        }
        Some(Value::BoolValue(v)) => {
            out.extend_from_slice(&[3, u8::from(*v)]);
        }
        Some(Value::IntValue(v)) => {
            out.push(4);
            out.extend_from_slice(&v.to_be_bytes());
        }
        Some(Value::DoubleValue(v)) => {
            out.push(5);
            out.extend_from_slice(&v.to_bits().to_be_bytes());
        }
        Some(Value::BytesValue(v)) => {
            out.push(6);
            bytes(out, v);
        }
        Some(Value::ArrayValue(v)) => {
            out.push(7);
            out.extend_from_slice(&(v.values.len() as u64).to_be_bytes());
            for a in &v.values {
                value(out, Some(a), depth + 1)?;
            }
        }
        Some(Value::StringValueStrindex(_)) => return Err(IdentityError::UnresolvedStringIndex),
        Some(Value::KvlistValue(v)) => {
            out.push(8);
            attrs(out, &v.values, depth + 1)?;
        }
    }
    Ok(())
}

/// Versioned canonical series key, not a hash. Scope to an immutable sink identity externally.
/// Attribute ordering is irrelevant; array ordering and floating point bits are significant.
/// Non-identifying description/metadata are available separately with `annotations_identity`.
/// No point timestamps/values are included. This function neither deduplicates nor aggregates.
pub fn series_identity(
    c: Context<'_>,
    m: &Metric,
    point_attributes: &[KeyValue],
) -> Result<Vec<u8>, IdentityError> {
    let mut out = b"o11y/otel-series/v1\0".to_vec();
    attrs(
        &mut out,
        c.resource.map_or(&[], |r| r.attributes.as_slice()),
        0,
    )?;
    bytes(&mut out, c.scope.map_or("", |s| s.name.as_str()).as_bytes());
    bytes(
        &mut out,
        c.scope.map_or("", |s| s.version.as_str()).as_bytes(),
    );
    attrs(
        &mut out,
        c.scope.map_or(&[], |s| s.attributes.as_slice()),
        0,
    )?;
    bytes(&mut out, m.name.as_bytes());
    append_descriptor(&mut out, m)?;
    attrs(&mut out, point_attributes, 0)?;
    Ok(out)
}

fn append_descriptor(out: &mut Vec<u8>, m: &Metric) -> Result<(), IdentityError> {
    bytes(out, m.unit.as_bytes());
    match m.data.as_ref().ok_or(IdentityError::MissingFamily)? {
        Data::Gauge(_) => out.push(0),
        Data::Sum(s) => {
            out.extend_from_slice(&[1, u8::from(s.is_monotonic)]);
            out.extend_from_slice(&s.aggregation_temporality.to_be_bytes());
        }
        Data::Histogram(h) => {
            out.push(2);
            out.extend_from_slice(&h.aggregation_temporality.to_be_bytes());
        }
        Data::ExponentialHistogram(h) => {
            out.push(3);
            out.extend_from_slice(&h.aggregation_temporality.to_be_bytes());
        }
        Data::Summary(_) => out.push(4),
    }
    Ok(())
}

/// Identifying metric properties. Compare for an equal resource/scope/name origin
/// to detect incompatible stream declarations before considering any merge.
pub fn descriptor_identity(m: &Metric) -> Result<Vec<u8>, IdentityError> {
    let mut out = b"o11y/otel-descriptor/v1\0".to_vec();
    append_descriptor(&mut out, m)?;
    Ok(out)
}

/// Non-identifying description and metadata annotations. A change is an annotation
/// update, not a new series or semantic identity conflict. No winner is chosen here.
pub fn annotations_identity(m: &Metric) -> Result<Vec<u8>, IdentityError> {
    let mut out = b"o11y/otel-annotations/v1\0".to_vec();
    bytes(&mut out, m.description.as_bytes());
    attrs(&mut out, &m.metadata, 0)?;
    Ok(out)
}
