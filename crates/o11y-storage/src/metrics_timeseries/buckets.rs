//! Pure bucket arithmetic: interval choice, per-series time aggregation and cross-series space
//! aggregation over the per-bucket statistics one aggregate scan returns.

use std::collections::BTreeMap;

use o11y_model::DomainError;

use super::{MetricSeriesError, SpaceAggregation, TimeAggregation};

const SECOND: u64 = 1_000_000_000;
/// Round intervals the server chooses from, smallest first. They start at the OTel SDKs'
/// default 60 s export interval: finer automatic buckets would mostly be empty.
const AUTO_INTERVALS: [u64; 12] = [
    60 * SECOND,
    120 * SECOND,
    300 * SECOND,
    600 * SECOND,
    900 * SECOND,
    1_800 * SECOND,
    3_600 * SECOND,
    7_200 * SECOND,
    14_400 * SECOND,
    21_600 * SECOND,
    43_200 * SECOND,
    86_400 * SECOND,
];
/// Most buckets of a server-chosen interval.
pub const AUTO_MAX_BUCKETS: u64 = 300;
/// Most buckets of a requested interval.
pub const MAX_BUCKETS: u64 = 1_000;
/// Smallest requested interval.
pub const MIN_INTERVAL_NANOS: u64 = SECOND;

/// Where the buckets fall. Bucket `i` covers `[start + i * interval, + interval)`; `start` is a
/// multiple of `interval` since the Unix epoch, so refreshes of a moving window keep their
/// bucket edges. The scan also reads `lead` buckets before `start`, so a counter's first
/// bucket has a predecessor; `lead` is 0 only when `start` is the epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BucketPlan {
    pub start: u64,
    pub interval: u64,
    pub buckets: u64,
    pub lead: u64,
}
impl BucketPlan {
    /// Plan `[start, end)` at `interval`, or at the smallest round interval giving at most
    /// [`AUTO_MAX_BUCKETS`] buckets.
    pub fn new(start: u64, end: u64, interval: Option<u64>) -> Result<Self, DomainError> {
        if start >= end {
            return Err(DomainError::Invalid);
        }
        match interval {
            Some(interval) if interval >= MIN_INTERVAL_NANOS => {
                Some(Self::aligned(start, end, interval)).filter(|p| p.buckets <= MAX_BUCKETS)
            }
            Some(_) => None,
            None => AUTO_INTERVALS
                .iter()
                .map(|interval| Self::aligned(start, end, *interval))
                .find(|p| p.buckets <= AUTO_MAX_BUCKETS),
        }
        .ok_or(DomainError::Invalid)
    }
    fn aligned(start: u64, end: u64, interval: u64) -> Self {
        let start = start - start % interval;
        Self {
            start,
            interval,
            buckets: (end - start).div_ceil(interval),
            lead: u64::from(start >= interval),
        }
    }
    /// First timestamp the scan reads.
    pub fn scan_start(&self) -> u64 {
        self.start - self.lead * self.interval
    }
    /// The output bucket of a scan bucket, `None` for the lead bucket or past the end.
    fn output(&self, scan_bucket: u64) -> Option<u32> {
        scan_bucket
            .checked_sub(self.lead)
            .filter(|b| *b < self.buckets)
            .and_then(|b| u32::try_from(b).ok())
    }
    /// Whether a scan bucket lies in the output window.
    pub fn in_window(&self, scan_bucket: u64) -> bool {
        self.output(scan_bucket).is_some()
    }
    fn seconds(&self) -> f64 {
        self.interval as f64 / SECOND as f64
    }
}

/// Number points or distribution points, and how their values accumulate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesShape {
    Gauge,
    Sum {
        is_monotonic: bool,
        temporality: Temporality,
    },
    /// Histograms, exponential histograms and summaries: observation count and sum.
    Distribution {
        temporality: Temporality,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Temporality {
    Delta,
    Cumulative,
    /// OTLP's unspecified (0) or an unknown value: no increase can be computed.
    Unspecified,
}
impl Temporality {
    pub fn from_otlp(value: i32) -> Self {
        match value {
            1 => Self::Delta,
            2 => Self::Cumulative,
            _ => Self::Unspecified,
        }
    }
}
impl SeriesShape {
    /// The family default: averages for gauges and non-monotonic sums, rates for counters and
    /// distributions; sums across series except for gauges.
    pub fn default_aggregations(self) -> (TimeAggregation, SpaceAggregation) {
        match self {
            Self::Gauge => (TimeAggregation::Avg, SpaceAggregation::Avg),
            Self::Sum {
                is_monotonic: false,
                ..
            } => (TimeAggregation::Avg, SpaceAggregation::Sum),
            Self::Sum { .. } | Self::Distribution { .. } => {
                (TimeAggregation::Rate, SpaceAggregation::Sum)
            }
        }
    }
    /// Refuse aggregations the shape has no meaning for: increases of a gauge, non-monotonic
    /// sum or unspecified temporality, and min or max of distributions, whose point extremes
    /// are not aggregated.
    pub fn check(self, aggregation: TimeAggregation) -> Result<(), MetricSeriesError> {
        let supported = match (self, aggregation) {
            (_, TimeAggregation::Rate | TimeAggregation::Increase) => matches!(
                self,
                Self::Sum {
                    is_monotonic: true,
                    temporality: Temporality::Delta | Temporality::Cumulative,
                } | Self::Distribution {
                    temporality: Temporality::Delta | Temporality::Cumulative,
                }
            ),
            (
                Self::Distribution { temporality },
                TimeAggregation::Avg | TimeAggregation::Sum | TimeAggregation::Count,
            ) => temporality != Temporality::Unspecified,
            (Self::Distribution { .. }, TimeAggregation::Min | TimeAggregation::Max) => false,
            _ => true,
        };
        if supported {
            Ok(())
        } else {
            Err(MetricSeriesError::Unsupported)
        }
    }
}

/// One series' points in one bucket, as the aggregate scan returns them. Number values merge
/// the integer and double columns; `None` marks a statistic with no values or an integer sum
/// that overflowed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BucketStats {
    /// Points with a number value.
    pub values: u64,
    pub value_sum: Option<f64>,
    pub value_min: Option<f64>,
    pub value_max: Option<f64>,
    /// Distribution points with an observation count.
    pub counts: u64,
    pub count_sum: Option<f64>,
    pub count_max: Option<f64>,
    /// Distribution points with an observation sum.
    pub sums: u64,
    pub sum_sum: Option<f64>,
    pub sum_max: Option<f64>,
}

/// Apply a checked time aggregation to one series' buckets, keyed by scan bucket. Returns the
/// finite points of the output window, renumbered from 0.
pub fn time_aggregate(
    buckets: &BTreeMap<u64, BucketStats>,
    shape: SeriesShape,
    aggregation: TimeAggregation,
    plan: &BucketPlan,
) -> Vec<(u32, f64)> {
    let mut out = Vec::new();
    let mut previous: Option<(u64, &BucketStats)> = None;
    for (scan_bucket, stats) in buckets {
        let value = bucket_value(stats, previous, *scan_bucket, shape, aggregation, plan);
        if let (Some(bucket), Some(value)) = (plan.output(*scan_bucket), value)
            && value.is_finite()
        {
            out.push((bucket, value));
        }
        // A counter's predecessor is the latest earlier bucket holding its points.
        if present(stats, shape) {
            previous = Some((*scan_bucket, stats));
        }
    }
    out
}

fn present(stats: &BucketStats, shape: SeriesShape) -> bool {
    match shape {
        SeriesShape::Distribution { .. } => stats.counts > 0,
        _ => stats.values > 0,
    }
}

fn bucket_value(
    stats: &BucketStats,
    previous: Option<(u64, &BucketStats)>,
    scan_bucket: u64,
    shape: SeriesShape,
    aggregation: TimeAggregation,
    plan: &BucketPlan,
) -> Option<f64> {
    if !present(stats, shape) {
        return None;
    }
    // A cumulative increase covers the time since the predecessor's bucket, which is more
    // than one interval when the buckets between hold no points; a delta covers its own bucket.
    let rate_seconds = |temporality: Temporality| match (temporality, previous) {
        (Temporality::Cumulative, Some((before, _))) => {
            plan.seconds() * (scan_bucket - before) as f64
        }
        _ => plan.seconds(),
    };
    let previous = previous.map(|(_, stats)| stats);
    match shape {
        SeriesShape::Gauge | SeriesShape::Sum { .. } => {
            let temporality = match shape {
                SeriesShape::Sum { temporality, .. } => temporality,
                _ => Temporality::Unspecified,
            };
            match aggregation {
                TimeAggregation::Avg => Some(stats.value_sum? / stats.values as f64),
                TimeAggregation::Min => stats.value_min,
                TimeAggregation::Max => stats.value_max,
                TimeAggregation::Sum => stats.value_sum,
                TimeAggregation::Count => Some(stats.values as f64),
                TimeAggregation::Increase => number_increase(stats, previous, temporality),
                TimeAggregation::Rate => {
                    Some(number_increase(stats, previous, temporality)? / rate_seconds(temporality))
                }
            }
        }
        SeriesShape::Distribution { temporality } => {
            let (count, sum) = distribution_increase(stats, previous, temporality)?;
            match aggregation {
                TimeAggregation::Count | TimeAggregation::Increase => Some(count),
                TimeAggregation::Rate => Some(count / rate_seconds(temporality)),
                TimeAggregation::Sum => sum,
                TimeAggregation::Avg if count == 0.0 => None,
                TimeAggregation::Avg => Some(sum? / count),
                TimeAggregation::Min | TimeAggregation::Max => None,
            }
        }
    }
}

/// A delta counter's increase is the sum of its points; a cumulative counter's is its last
/// value (the bucket maximum) less the predecessor's, or the last value after a reset.
fn number_increase(
    stats: &BucketStats,
    previous: Option<&BucketStats>,
    temporality: Temporality,
) -> Option<f64> {
    match temporality {
        Temporality::Delta => stats.value_sum,
        Temporality::Cumulative => {
            let last = stats.value_max?;
            let before = previous?.value_max?;
            Some(if last >= before { last - before } else { last })
        }
        Temporality::Unspecified => None,
    }
}

/// The observation count and sum added in the bucket. A drop in the cumulative count is a
/// reset: the bucket's own totals are the increase. The sum is `None` when absent.
fn distribution_increase(
    stats: &BucketStats,
    previous: Option<&BucketStats>,
    temporality: Temporality,
) -> Option<(f64, Option<f64>)> {
    match temporality {
        Temporality::Delta => Some((stats.count_sum?, stats.sum_sum.filter(|_| stats.sums > 0))),
        Temporality::Cumulative => {
            let previous = previous?;
            let (count, before) = (stats.count_max?, previous.count_max?);
            let sum = stats.sum_max.filter(|_| stats.sums > 0);
            if count < before {
                return Some((count, sum));
            }
            let before_sum = previous.sum_max.filter(|_| previous.sums > 0);
            Some((count - before, sum.zip(before_sum).map(|(a, b)| a - b)))
        }
        Temporality::Unspecified => None,
    }
}

/// Combine the series of one group bucket by bucket. Only series with a point in a bucket
/// contribute to it; non-finite results are dropped.
pub fn space_aggregate<'a>(
    series: impl IntoIterator<Item = &'a [(u32, f64)]>,
    aggregation: SpaceAggregation,
) -> Vec<(u32, f64)> {
    #[derive(Clone, Copy)]
    struct Acc {
        n: u64,
        sum: f64,
        min: f64,
        max: f64,
    }
    let mut buckets: BTreeMap<u32, Acc> = BTreeMap::new();
    for points in series {
        for (bucket, value) in points {
            let acc = buckets.entry(*bucket).or_insert(Acc {
                n: 0,
                sum: 0.0,
                min: f64::INFINITY,
                max: f64::NEG_INFINITY,
            });
            acc.n += 1;
            acc.sum += value;
            acc.min = acc.min.min(*value);
            acc.max = acc.max.max(*value);
        }
    }
    buckets
        .into_iter()
        .map(|(bucket, acc)| {
            let value = match aggregation {
                SpaceAggregation::Avg => acc.sum / acc.n as f64,
                SpaceAggregation::Min => acc.min,
                SpaceAggregation::Max => acc.max,
                SpaceAggregation::Sum => acc.sum,
            };
            (bucket, value)
        })
        .filter(|(_, value)| value.is_finite())
        .collect()
}
