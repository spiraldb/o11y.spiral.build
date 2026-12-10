//! The inverse of [`series_identity`](crate::series_identity), and display text for attribute
//! values. Readers group stored points by their canonical series key and need its tags back.

use std::fmt::Write as _;

use serde_json::{Map, Number, Value as Json};

use crate::otlp::common::v1::{AnyValue, ArrayValue, KeyValue, KeyValueList, any_value::Value};

const SERIES_PREFIX: &[u8] = b"o11y/otel-series/v1\0";
/// The encoder's nesting bound: it rejects a value or map deeper than this.
const MAX_DEPTH: usize = 64;

/// A series key that [`series_identity`](crate::series_identity) cannot have produced.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("malformed series key")]
pub struct SeriesKeyError;

/// The point family and its identifying properties, as the series key frames them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SeriesFamily {
    Gauge,
    Sum {
        is_monotonic: bool,
        aggregation_temporality: i32,
    },
    Histogram {
        aggregation_temporality: i32,
    },
    ExponentialHistogram {
        aggregation_temporality: i32,
    },
    Summary,
}

/// Every component of one series key. Attribute lists are in canonical (sorted) key order;
/// an absent resource or scope decodes as the empty one, which the key does not distinguish.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedSeries {
    pub resource_attributes: Vec<KeyValue>,
    pub scope_name: String,
    pub scope_version: String,
    pub scope_attributes: Vec<KeyValue>,
    pub metric_name: String,
    pub unit: String,
    pub family: SeriesFamily,
    pub point_attributes: Vec<KeyValue>,
}

/// Decode a canonical V1 series key. Rejects unknown tags, unsorted or duplicate map keys,
/// invalid UTF-8, excess nesting and trailing bytes, so a decoded key re-encodes identically.
pub fn decode_series_identity(key: &[u8]) -> Result<DecodedSeries, SeriesKeyError> {
    let mut reader = Reader(key.strip_prefix(SERIES_PREFIX).ok_or(SeriesKeyError)?);
    let resource_attributes = reader.attributes(0)?;
    let scope_name = reader.string()?;
    let scope_version = reader.string()?;
    let scope_attributes = reader.attributes(0)?;
    let metric_name = reader.string()?;
    let unit = reader.string()?;
    let family = match reader.byte()? {
        0 => SeriesFamily::Gauge,
        1 => {
            let is_monotonic = match reader.byte()? {
                0 => false,
                1 => true,
                _ => return Err(SeriesKeyError),
            };
            SeriesFamily::Sum {
                is_monotonic,
                aggregation_temporality: reader.i32()?,
            }
        }
        2 => SeriesFamily::Histogram {
            aggregation_temporality: reader.i32()?,
        },
        3 => SeriesFamily::ExponentialHistogram {
            aggregation_temporality: reader.i32()?,
        },
        4 => SeriesFamily::Summary,
        _ => return Err(SeriesKeyError),
    };
    let point_attributes = reader.attributes(0)?;
    if !reader.0.is_empty() {
        return Err(SeriesKeyError);
    }
    Ok(DecodedSeries {
        resource_attributes,
        scope_name,
        scope_version,
        scope_attributes,
        metric_name,
        unit,
        family,
        point_attributes,
    })
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], SeriesKeyError> {
        if n > self.0.len() {
            return Err(SeriesKeyError);
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    fn byte(&mut self) -> Result<u8, SeriesKeyError> {
        Ok(self.take(1)?[0])
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], SeriesKeyError> {
        self.take(N)?.try_into().map_err(|_| SeriesKeyError)
    }
    fn i32(&mut self) -> Result<i32, SeriesKeyError> {
        Ok(i32::from_be_bytes(self.array()?))
    }
    /// A collection count. Each element takes at least `min_bytes`, so a count larger than the
    /// remaining bytes allow is rejected before anything is allocated for it.
    fn count(&mut self, min_bytes: usize) -> Result<usize, SeriesKeyError> {
        let n = usize::try_from(u64::from_be_bytes(self.array()?)).map_err(|_| SeriesKeyError)?;
        if n > self.0.len() / min_bytes {
            return Err(SeriesKeyError);
        }
        Ok(n)
    }
    fn bytes(&mut self) -> Result<&'a [u8], SeriesKeyError> {
        let n = usize::try_from(u64::from_be_bytes(self.array()?)).map_err(|_| SeriesKeyError)?;
        self.take(n)
    }
    fn string(&mut self) -> Result<String, SeriesKeyError> {
        std::str::from_utf8(self.bytes()?)
            .map(str::to_owned)
            .map_err(|_| SeriesKeyError)
    }
    fn attributes(&mut self, depth: usize) -> Result<Vec<KeyValue>, SeriesKeyError> {
        if depth > MAX_DEPTH {
            return Err(SeriesKeyError);
        }
        // A key's length frame and a value's tag.
        let n = self.count(9)?;
        let mut out: Vec<KeyValue> = Vec::with_capacity(n);
        for _ in 0..n {
            let key = self.string()?;
            if out.last().is_some_and(|previous| previous.key >= key) {
                return Err(SeriesKeyError);
            }
            let value = self.value(depth + 1)?;
            out.push(KeyValue {
                key,
                value,
                ..Default::default()
            });
        }
        Ok(out)
    }
    /// `None` for an absent value (tag 0), which only a map entry can hold.
    fn value(&mut self, depth: usize) -> Result<Option<AnyValue>, SeriesKeyError> {
        if depth > MAX_DEPTH {
            return Err(SeriesKeyError);
        }
        let value = match self.byte()? {
            0 => return Ok(None),
            1 => None,
            2 => Some(Value::StringValue(self.string()?)),
            3 => Some(Value::BoolValue(match self.byte()? {
                0 => false,
                1 => true,
                _ => return Err(SeriesKeyError),
            })),
            4 => Some(Value::IntValue(i64::from_be_bytes(self.array()?))),
            5 => Some(Value::DoubleValue(f64::from_bits(u64::from_be_bytes(
                self.array()?,
            )))),
            6 => Some(Value::BytesValue(self.bytes()?.to_vec())),
            7 => {
                let n = self.count(1)?;
                let mut values = Vec::with_capacity(n);
                for _ in 0..n {
                    values.push(self.value(depth + 1)?.ok_or(SeriesKeyError)?);
                }
                Some(Value::ArrayValue(ArrayValue { values }))
            }
            8 => Some(Value::KvlistValue(KeyValueList {
                values: self.attributes(depth + 1)?,
            })),
            _ => return Err(SeriesKeyError),
        };
        Ok(Some(AnyValue { value }))
    }
}

/// Display text of an attribute value: a string as-is; an integer in decimal; a boolean as
/// `true` or `false`; a double in its shortest round-trip form (`NaN`, `inf`, `-inf` when not
/// finite); bytes in lowercase hex; arrays and maps as compact JSON. An absent or empty value
/// is the empty string. Distinct values can share a text, such as the string `1` and integer 1.
pub fn attribute_text(value: Option<&AnyValue>) -> String {
    match value.and_then(|v| v.value.as_ref()) {
        None => String::new(),
        Some(Value::StringValue(v)) => v.clone(),
        Some(Value::BoolValue(v)) => v.to_string(),
        Some(Value::IntValue(v)) => v.to_string(),
        Some(Value::DoubleValue(v)) => v.to_string(),
        Some(Value::BytesValue(v)) => hex(v),
        Some(v @ (Value::ArrayValue(_) | Value::KvlistValue(_))) => json(Some(v)).to_string(),
        Some(Value::StringValueStrindex(v)) => v.to_string(),
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// JSON for a nested value. Bytes and non-finite doubles become their display strings; map keys
/// keep their order, which is canonical for a decoded key.
fn json(value: Option<&Value>) -> Json {
    match value {
        None => Json::Null,
        Some(Value::StringValue(v)) => Json::String(v.clone()),
        Some(Value::BoolValue(v)) => Json::Bool(*v),
        Some(Value::IntValue(v)) => Json::Number((*v).into()),
        Some(Value::DoubleValue(v)) => {
            Number::from_f64(*v).map_or_else(|| Json::String(v.to_string()), Json::Number)
        }
        Some(Value::BytesValue(v)) => Json::String(hex(v)),
        Some(Value::ArrayValue(v)) => {
            Json::Array(v.values.iter().map(|v| json(v.value.as_ref())).collect())
        }
        Some(Value::KvlistValue(v)) => Json::Object(
            v.values
                .iter()
                .map(|kv| {
                    (
                        kv.key.clone(),
                        json(kv.value.as_ref().and_then(|v| v.value.as_ref())),
                    )
                })
                .collect::<Map<_, _>>(),
        ),
        Some(Value::StringValueStrindex(v)) => Json::Number((*v).into()),
    }
}
