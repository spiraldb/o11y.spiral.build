use crate::{ENGINE, MAPPING, PROTOCOL_VERSION, QueryError, RangeQuery, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    version: u32,
    engine: String,
    translation: String,
    query_sha256: String,
    kind: String,
    #[serde(default)]
    time_ms: i64,
    #[serde(default)]
    start_ms: i64,
    #[serde(default)]
    end_ms: i64,
    #[serde(default)]
    step_ms: i64,
    pub source_min_ms: i64,
    pub source_max_ms: i64,
    selectors: Vec<Vec<Matcher>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Matcher {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
}
pub(crate) fn check_plan(bytes: &[u8], request: &RangeQuery) -> Result<Plan> {
    let p: Plan = serde_json::from_slice(bytes).map_err(|_| QueryError::Corrupt)?;
    if p.version != PROTOCOL_VERSION
        || p.engine != ENGINE
        || p.translation != MAPPING
        || p.query_sha256 != format!("{:x}", Sha256::digest(request.query.as_bytes()))
        || p.kind != "range"
        || p.time_ms != 0
        || p.start_ms != request.start_ms
        || p.end_ms != request.end_ms
        || p.step_ms != request.step_ms
        || p.source_min_ms > p.source_max_ms
        || i128::from(p.source_max_ms) - i128::from(p.source_min_ms) > 31 * 24 * 3600 * 1000
    {
        return Err(QueryError::Corrupt);
    }
    for selector in &p.selectors {
        if !selector
            .iter()
            .any(|m| m.name == "__name__" && m.kind == "=" && !m.value.is_empty())
            || selector
                .iter()
                .any(|m| !matches!(m.kind.as_str(), "=" | "!=" | "=~" | "!~"))
        {
            return Err(QueryError::Corrupt);
        }
    }
    Ok(p)
}

/// Prometheus binary64 value string, with an exactly parsed signed Unix millisecond timestamp.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatrixValue {
    pub timestamp_ms: i64,
    pub value: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatrixSeries {
    pub metric: BTreeMap<String, String>,
    pub values: Vec<MatrixValue>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    status: String,
    data: Matrix,
    #[serde(default)]
    warnings: Vec<String>,
    #[serde(default)]
    infos: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Matrix {
    #[serde(rename = "resultType")]
    result_type: String,
    result: Vec<Series>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Series {
    metric: BTreeMap<String, String>,
    values: Vec<(serde_json::Number, String)>,
}
#[derive(Debug)]
pub(crate) struct ParsedMatrix {
    pub matrix: Vec<MatrixSeries>,
    pub warnings: Vec<String>,
    pub infos: Vec<String>,
}
pub(crate) fn matrix(bytes: &[u8], request: &RangeQuery) -> Result<ParsedMatrix> {
    let r: Response = serde_json::from_slice(bytes).map_err(|_| QueryError::Corrupt)?;
    if r.status != "success" || r.data.result_type != "matrix" {
        return Err(QueryError::Corrupt);
    }
    // Complete-source admission is separate from legitimate evaluator annotations.
    if r.warnings.len() > 128
        || r.infos.len() > 128
        || r.warnings.iter().chain(&r.infos).any(|s| s.len() > 4096)
        || r.warnings
            .iter()
            .chain(&r.infos)
            .map(String::len)
            .sum::<usize>()
            > 64 * 1024
    {
        return Err(QueryError::BudgetExceeded);
    }
    if r.data.result.len() > 1000 {
        return Err(QueryError::BudgetExceeded);
    }
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    let mut samples = 0usize;
    for series in r.data.result {
        if !seen.insert(series.metric.clone()) {
            return Err(QueryError::Corrupt);
        }
        samples = samples
            .checked_add(series.values.len())
            .ok_or(QueryError::BudgetExceeded)?;
        if samples > 100_000 {
            return Err(QueryError::BudgetExceeded);
        }
        let mut values = Vec::new();
        let mut previous = None;
        for (timestamp, value) in series.values {
            let timestamp_ms = milliseconds(&timestamp.to_string())?;
            if timestamp_ms < request.start_ms
                || timestamp_ms > request.end_ms
                || (i128::from(timestamp_ms) - i128::from(request.start_ms))
                    % i128::from(request.step_ms)
                    != 0
                || previous.is_some_and(|v| v >= timestamp_ms)
                || !(matches!(value.as_str(), "NaN" | "+Inf" | "-Inf")
                    || value.parse::<f64>().is_ok_and(f64::is_finite))
            {
                return Err(QueryError::Corrupt);
            }
            previous = Some(timestamp_ms);
            values.push(MatrixValue {
                timestamp_ms,
                value,
            });
        }
        result.push(MatrixSeries {
            metric: series.metric,
            values,
        });
    }
    Ok(ParsedMatrix {
        matrix: result,
        warnings: r.warnings,
        infos: r.infos,
    })
}
fn milliseconds(seconds: &str) -> Result<i64> {
    let (negative, value) = seconds
        .strip_prefix('-')
        .map_or((false, seconds), |v| (true, v));
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || fraction
            .get(3..)
            .is_some_and(|v| v.bytes().any(|b| b != b'0'))
    {
        return Err(QueryError::Corrupt);
    }
    let whole: i128 = whole.parse().map_err(|_| QueryError::Corrupt)?;
    let fraction = format!("{fraction:0<3}");
    let sub: i128 = fraction[..3].parse().map_err(|_| QueryError::Corrupt)?;
    let ms = whole
        .checked_mul(1000)
        .and_then(|n| n.checked_add(sub))
        .ok_or(QueryError::Corrupt)?;
    i64::try_from(if negative { -ms } else { ms }).map_err(|_| QueryError::Corrupt)
}

/// Worker-supported families; raw storage supports additional families outside evaluator V1.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricFamily {
    Gauge,
    Sum,
    Histogram,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MetricDescriptor {
    pub raw_metric_name: String,
    pub unit: String,
    pub family: MetricFamily,
    pub aggregation_temporality: Option<String>,
    pub is_monotonic: Option<bool>,
    pub aliases: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Description {
    version: u32,
    engine: String,
    translation: String,
    raw_metric_name: String,
    unit: String,
    family: MetricFamily,
    aggregation_temporality: Option<String>,
    is_monotonic: Option<bool>,
    aliases: Vec<String>,
}
pub(crate) fn descriptor(bytes: &[u8], raw_name: &str) -> Result<MetricDescriptor> {
    let d: Description = serde_json::from_slice(bytes).map_err(|_| QueryError::Corrupt)?;
    if d.version != PROTOCOL_VERSION
        || d.engine != ENGINE
        || d.translation != MAPPING
        || d.raw_metric_name != raw_name
        || d.aliases.is_empty()
        || d.aliases.len() > 4098
        || d.aliases.iter().any(String::is_empty)
        || d.aliases.windows(2).any(|v| v[0] >= v[1])
    {
        return Err(QueryError::Corrupt);
    }
    let shape_ok = match d.family {
        MetricFamily::Gauge => d.aggregation_temporality.is_none() && d.is_monotonic.is_none(),
        MetricFamily::Sum => {
            d.aggregation_temporality.as_deref() == Some("cumulative") && d.is_monotonic.is_some()
        }
        MetricFamily::Histogram => {
            d.aggregation_temporality.as_deref() == Some("cumulative") && d.is_monotonic.is_none()
        }
    };
    if !shape_ok {
        return Err(QueryError::Corrupt);
    }
    Ok(MetricDescriptor {
        raw_metric_name: d.raw_metric_name,
        unit: d.unit,
        family: d.family,
        aggregation_temporality: d.aggregation_temporality,
        is_monotonic: d.is_monotonic,
        aliases: d.aliases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timestamp_decimal_exactness() {
        for (s, ms) in [
            ("1700000000.001", 1700000000001),
            ("-0.001", -1),
            ("-1700000000.123", -1700000000123),
            ("0", 0),
        ] {
            assert_eq!(milliseconds(s), Ok(ms));
        }
        for s in ["1.0001", "1e3", "9223372036854776"] {
            assert!(milliseconds(s).is_err());
        }
    }
}
