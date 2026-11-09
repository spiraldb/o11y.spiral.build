//! Immediate process-local byte-rate admission for already authenticated scopes.
//!
//! Charges represent attempted intake work, not published bytes or billable usage. There are
//! no refunds, permits or waiting queues. Clones share buckets; independent gates and process
//! restarts start with full bursts. The caller defines the byte unit and bounds each payload.
use std::{collections::HashMap, sync::Arc, time::Instant};

use o11y_model::ClientId;
use parking_lot::Mutex;

use crate::AdmissionKey;

const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// Integer bytes per second and the maximum immediately admissible burst.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRate {
    pub bytes_per_second: u64,
    pub burst_bytes: u64,
}
impl ByteRate {
    fn is_valid(self) -> bool {
        self.bytes_per_second > 0 && self.burst_bytes > 0
    }
    fn fits(self, parent: Self) -> bool {
        self.bytes_per_second <= parent.bytes_per_second && self.burst_bytes <= parent.burst_bytes
    }
    fn capacity(self) -> u128 {
        u128::from(self.burst_bytes) * NANOS_PER_SECOND
    }
    fn refilled_credit(self, available: u128, elapsed_nanos: u128) -> u128 {
        let missing = self.capacity() - available;
        let per_second = u128::from(self.bytes_per_second);
        // Clamp before multiplication: even Duration::MAX and u64::MAX rates cannot overflow.
        if elapsed_nanos >= missing.div_ceil(per_second) {
            self.capacity()
        } else {
            available + elapsed_nanos * per_second
        }
    }
}

/// Operator policy. Rates and bursts are positive and ordered sink <= installation <= global.
/// Registry caps are positive. Callers should ensure each burst fits their largest legal body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRateLimits {
    pub global: ByteRate,
    pub per_installation: ByteRate,
    pub per_sink: Option<ByteRate>,
    pub max_installations: usize,
    pub max_sinks: usize,
}
impl ByteRateLimits {
    fn validate(self) -> Result<(), ByteRateError> {
        if !self.global.is_valid()
            || !self.per_installation.is_valid()
            || !self.per_installation.fits(self.global)
            || self
                .per_sink
                .is_some_and(|rate| !rate.is_valid() || !rate.fits(self.per_installation))
            || self.max_installations == 0
            || self.max_sinks == 0
        {
            return Err(ByteRateError::InvalidLimits);
        }
        Ok(())
    }
}

/// Static failures do not disclose which scope or registry exhausted capacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ByteRateError {
    #[error("invalid byte-rate policy")]
    InvalidLimits,
    #[error("intake byte capacity unavailable")]
    Saturated,
}

/// Atomic global/installation/optional sink token buckets, without authorization or durability.
/// Charges count caller-defined attempted intake bytes, not delivered data or billable usage.
/// There is no waiting or refund. Clones share credit; independent gates and process restarts
/// start with full bursts. Callers must establish the key's current authority before charging.
/// Only fully replenished entries may be removed, and only when a new key needs registry space.
/// Registries retain at most the configured number of scoped keys; map allocations may retain
/// their bounded high-water capacity. Cleanup can inspect that full bounded registry on new-key
/// pressure, but existing-key charges do not scan it. No credentials, bodies or results are stored,
/// and no scoped diagnostics are exposed.
#[derive(Clone)]
pub struct ByteRateGate {
    shared: Arc<Shared>,
}
struct Shared {
    limits: ByteRateLimits,
    state: Mutex<State>,
}
struct State {
    global: Bucket,
    installations: HashMap<ClientId, Bucket>,
    // Sink UUIDs are globally unique; the caller establishes their trusted parent association.
    sinks: HashMap<[u8; 16], Bucket>,
}
#[derive(Clone, Copy)]
struct Bucket {
    // Fractional bytes in billionths avoid losing credit across subsecond requests.
    available: u128,
    updated: Instant,
}
impl Bucket {
    fn full(rate: ByteRate, now: Instant) -> Self {
        Self {
            available: rate.capacity(),
            updated: now,
        }
    }
    fn refilled(self, rate: ByteRate, now: Instant) -> Self {
        let elapsed = now.saturating_duration_since(self.updated).as_nanos();
        let available = rate.refilled_credit(self.available, elapsed);
        Self {
            available,
            updated: now.max(self.updated),
        }
    }
}
impl ByteRateGate {
    /// Validate the operator policy and initialize shared buckets with full bursts.
    pub fn new(limits: ByteRateLimits) -> Result<Self, ByteRateError> {
        limits.validate()?;
        Ok(Self {
            shared: Arc::new(Shared {
                limits,
                state: Mutex::new(State {
                    global: Bucket::full(limits.global, Instant::now()),
                    installations: HashMap::new(),
                    sinks: HashMap::new(),
                }),
            }),
        })
    }

    /// Charge all applicable buckets atomically, or leave every bucket's credit unchanged.
    /// Zero bytes succeeds without allocating keys. A missing sink skips that bucket. A supplied
    /// sink is also ignored when its cap is disabled. Rejected work does not reserve or refund
    /// bytes; later successful charges still see the full elapsed monotonic refill interval.
    pub fn try_charge(&self, key: &AdmissionKey, bytes: u64) -> Result<(), ByteRateError> {
        if bytes == 0 {
            return Ok(());
        }
        let mut state = self.shared.state.lock();
        state.charge(self.shared.limits, key, bytes, Instant::now())
    }
}
impl State {
    fn charge(
        &mut self,
        limits: ByteRateLimits,
        key: &AdmissionKey,
        bytes: u64,
        now: Instant,
    ) -> Result<(), ByteRateError> {
        if bytes == 0 {
            return Ok(());
        }
        let cost = u128::from(bytes) * NANOS_PER_SECOND;
        let mut global = self.global.refilled(limits.global, now);
        let mut installation = self
            .installations
            .get(&key.installation)
            .copied()
            .unwrap_or_else(|| Bucket::full(limits.per_installation, now))
            .refilled(limits.per_installation, now);
        let mut sink = key.sink.as_ref().zip(limits.per_sink).map(|(id, rate)| {
            let bucket = self
                .sinks
                .get(id.0.as_bytes())
                .copied()
                .unwrap_or_else(|| Bucket::full(rate, now))
                .refilled(rate, now);
            (*id.0.as_bytes(), bucket, rate)
        });
        if global.available < cost
            || installation.available < cost
            || sink
                .as_ref()
                .is_some_and(|(_, bucket, _)| bucket.available < cost)
        {
            return Err(ByteRateError::Saturated);
        }
        // Reclaim only at new-key capacity pressure. Forgetting a fully refilled bucket is
        // equivalent to keeping it; forgetting debt would incorrectly grant a fresh burst.
        if !self.installations.contains_key(&key.installation)
            && self.installations.len() >= limits.max_installations
        {
            self.installations.retain(|_, bucket| {
                bucket.refilled(limits.per_installation, now).available
                    < limits.per_installation.capacity()
            });
            if self.installations.len() >= limits.max_installations {
                return Err(ByteRateError::Saturated);
            }
        }
        if let Some((id, _, rate)) = &sink
            && !self.sinks.contains_key(id)
            && self.sinks.len() >= limits.max_sinks
        {
            self.sinks
                .retain(|_, bucket| bucket.refilled(*rate, now).available < rate.capacity());
            if self.sinks.len() >= limits.max_sinks {
                return Err(ByteRateError::Saturated);
            }
        }
        global.available -= cost;
        installation.available -= cost;
        if let Some((id, bucket, _)) = &mut sink {
            bucket.available -= cost;
            self.sinks.insert(*id, *bucket);
        }
        self.global = global;
        self.installations
            .insert(key.installation.clone(), installation);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
