//! Immediate process-local concurrency and byte-rate admission. This is not authorization, a durable
//! quota, billing, a distributed lease or a waiting queue. Callers supply already-checked
//! installation/sink identities. Concurrency permits live until admitted work has stopped;
//! byte-rate charges are spent immediately, without refunds or a retained permit.
mod rate;

pub use rate::{ByteRate, ByteRateError, ByteRateGate, ByteRateLimits};

use std::{collections::HashMap, sync::Arc};

use o11y_model::{ClientId, SinkId};
use parking_lot::Mutex;

/// Operator policy. All configured limits are positive; sink <= installation <= global.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionLimits {
    pub global: usize,
    pub per_installation: usize,
    /// None disables the sink cap. Installation-only operations still consume both other caps.
    pub per_sink: Option<usize>,
}
impl AdmissionLimits {
    fn validate(self) -> Result<(), AdmissionError> {
        if self.global == 0
            || self.per_installation == 0
            || self.per_installation > self.global
            || self
                .per_sink
                .is_some_and(|n| n == 0 || n > self.per_installation)
        {
            return Err(AdmissionError::InvalidLimits);
        }
        Ok(())
    }
}

/// A caller-supplied scope, not proof of an installation or a sink's ownership.
/// The globally unique installation ID determines the key; no duplicated Organization ID.
#[derive(Clone)]
pub struct AdmissionKey {
    installation: ClientId,
    sink: Option<SinkId>,
}
impl AdmissionKey {
    /// Accept an opaque installation ID of 1..=256 UTF-8 bytes without control characters.
    /// A supplied sink must be a non-nil UUID. Authentication and lifecycle checks belong
    /// to the caller; this constructor does not verify ID prefixes, grants or ownership.
    pub fn new(installation: ClientId, sink: Option<SinkId>) -> Result<Self, AdmissionError> {
        let id = installation.as_str();
        if id.is_empty()
            || id.len() > 256
            || id.chars().any(char::is_control)
            || sink.as_ref().is_some_and(|id| id.0.is_nil())
        {
            return Err(AdmissionError::InvalidKey);
        }
        Ok(Self { installation, sink })
    }
}

/// Static public failures never disclose which scope saturated, hidden IDs or active counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AdmissionError {
    #[error("invalid admission policy")]
    InvalidLimits,
    #[error("invalid admission scope")]
    InvalidKey,
    #[error("admission capacity unavailable")]
    Saturated,
}

/// Clones share a single bounded active registry. Separate gates have independent capacity.
#[derive(Clone)]
pub struct AdmissionGate {
    shared: Arc<Shared>,
}
struct Shared {
    limits: AdmissionLimits,
    active: Mutex<Active>,
}
#[derive(Default)]
struct Active {
    total: usize,
    installations: HashMap<ClientId, usize>,
    // Generated SinkId intentionally has no Hash; use its exact UUID bytes, not a parent pair.
    sinks: HashMap<[u8; 16], usize>,
}
impl AdmissionGate {
    pub fn new(limits: AdmissionLimits) -> Result<Self, AdmissionError> {
        limits.validate()?;
        Ok(Self {
            shared: Arc::new(Shared {
                limits,
                active: Mutex::new(Active::default()),
            }),
        })
    }

    /// Check and increment all applicable counters atomically. Saturation returns immediately
    /// without inserting a key or retaining work. There is no fairness or retry guarantee.
    pub fn try_acquire(&self, key: AdmissionKey) -> Result<AdmissionPermit, AdmissionError> {
        let limits = self.shared.limits;
        let mut active = self.shared.active.lock();
        let installation = active.installations.get(&key.installation);
        if active.total >= limits.global
            || installation.is_some_and(|count| *count >= limits.per_installation)
            || limits.per_sink.is_some_and(|limit| {
                key.sink.as_ref().is_some_and(|sink| {
                    active.sinks.get(sink.0.as_bytes()).copied().unwrap_or(0) >= limit
                })
            })
        {
            return Err(AdmissionError::Saturated);
        }
        active.total += 1;
        let installation = active
            .installations
            .entry(key.installation.clone())
            .or_default();
        *installation += 1;
        if let Some(sink) = &key.sink {
            *active.sinks.entry(*sink.0.as_bytes()).or_default() += 1;
        }
        Ok(AdmissionPermit {
            shared: self.shared.clone(),
            key,
        })
    }
}

/// Owned, Send + Sync capacity. Wrap in Arc to share one admission across supervised work;
/// capacity returns only when the last Arc drops. No credential or result is retained.
/// Drop releases on normal completion, errors, future cancellation and panic unwinding.
/// Process abort does not run destructors; this registry has no durable state to recover.
#[must_use = "keep the permit alive until admitted work, including child reaping, has stopped"]
pub struct AdmissionPermit {
    shared: Arc<Shared>,
    key: AdmissionKey,
}
impl AdmissionPermit {
    /// Attach a caller-verified visible sink after installation-only admission. Global and
    /// installation capacity is already held and is not incremented again. The same sink
    /// is idempotent; a different or nil sink is invalid. Failure leaves this permit unchanged.
    /// Establish resource visibility before calling, then Arc-share the completed permit.
    pub fn admit_sink(&mut self, sink: SinkId) -> Result<(), AdmissionError> {
        if sink.0.is_nil() {
            return Err(AdmissionError::InvalidKey);
        }
        if let Some(attached) = &self.key.sink {
            return if *attached == sink {
                Ok(())
            } else {
                Err(AdmissionError::InvalidKey)
            };
        }
        let mut active = self.shared.active.lock();
        let count = active.sinks.get(sink.0.as_bytes()).copied().unwrap_or(0);
        if self
            .shared
            .limits
            .per_sink
            .is_some_and(|limit| count >= limit)
        {
            return Err(AdmissionError::Saturated);
        }
        *active.sinks.entry(*sink.0.as_bytes()).or_default() += 1;
        self.key.sink = Some(sink);
        Ok(())
    }
}
impl Drop for AdmissionPermit {
    fn drop(&mut self) {
        let mut active = self.shared.active.lock();
        let installation = active
            .installations
            .get_mut(&self.key.installation)
            .expect("live permit has an installation counter");
        *installation -= 1;
        if *installation == 0 {
            active.installations.remove(&self.key.installation);
        }
        if let Some(sink) = &self.key.sink {
            let count = active
                .sinks
                .get_mut(sink.0.as_bytes())
                .expect("live permit has a sink counter");
            *count -= 1;
            if *count == 0 {
                active.sinks.remove(sink.0.as_bytes());
            }
        }
        active.total -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        },
        task::{Context, Poll, Waker},
        thread,
    };
    use uuid::Uuid;

    fn make_gate(global: usize, per_installation: usize, per_sink: Option<usize>) -> AdmissionGate {
        AdmissionGate::new(AdmissionLimits {
            global,
            per_installation,
            per_sink,
        })
        .unwrap()
    }
    fn key(installation: usize, sink: Option<usize>) -> AdmissionKey {
        AdmissionKey::new(
            ClientId::from(format!("inst_{installation}")),
            sink.map(|sink| SinkId(Uuid::from_u128(sink as u128 + 1))),
        )
        .unwrap()
    }
    fn empty(gate: &AdmissionGate) {
        let state = gate.shared.active.lock();
        assert_eq!(state.total, 0);
        assert!(state.installations.is_empty());
        assert!(state.sinks.is_empty());
    }
    // All attempts finish while successful permits remain held. This checks admission at
    // the contention boundary, not just sequential counter increments.
    fn race(gate: &AdmissionGate, keys: Vec<AdmissionKey>, expected: usize) {
        let start = Barrier::new(keys.len() + 1);
        let acquired = Barrier::new(keys.len() + 1);
        let release = Barrier::new(keys.len() + 1);
        let successes = AtomicUsize::new(0);
        thread::scope(|scope| {
            for key in keys {
                scope.spawn(|| {
                    start.wait();
                    let permit = gate.try_acquire(key);
                    if permit.is_ok() {
                        successes.fetch_add(1, Ordering::Relaxed);
                    } else {
                        assert!(matches!(permit, Err(AdmissionError::Saturated)));
                    }
                    acquired.wait();
                    release.wait();
                    drop(permit);
                });
            }
            start.wait();
            acquired.wait();
            assert_eq!(successes.load(Ordering::Relaxed), expected);
            assert_eq!(gate.shared.active.lock().total, expected);
            release.wait();
        });
        empty(gate);
    }
    #[test]
    fn global_installation_and_sink_caps_hold_under_competing_threads() {
        race(
            &make_gate(3, 3, Some(3)),
            (0..24).map(|i| key(i, Some(i))).collect(),
            3,
        );
        race(
            &make_gate(24, 3, Some(3)),
            (0..24).map(|i| key(1, Some(i))).collect(),
            3,
        );
        race(
            &make_gate(24, 24, Some(3)),
            (0..24).map(|_| key(1, Some(1))).collect(),
            3,
        );
    }
    #[test]
    fn scopes_are_isolated_and_rejections_do_not_consume_other_capacity() {
        let gate = make_gate(5, 2, Some(1));
        let a = gate.try_acquire(key(1, Some(1))).unwrap();
        assert!(matches!(
            gate.try_acquire(key(1, Some(1))),
            Err(AdmissionError::Saturated)
        ));
        let b = gate.try_acquire(key(1, Some(2))).unwrap();
        assert!(matches!(
            gate.try_acquire(key(1, Some(3))),
            Err(AdmissionError::Saturated)
        ));
        assert!(matches!(
            gate.try_acquire(key(2, Some(1))),
            Err(AdmissionError::Saturated)
        ));
        let c = gate.try_acquire(key(2, Some(3))).unwrap(); // Another installation has independent capacity.
        let d = gate.try_acquire(key(2, None)).unwrap();
        let e = gate.try_acquire(key(3, None)).unwrap();
        assert!(matches!(
            gate.try_acquire(key(4, None)),
            Err(AdmissionError::Saturated)
        ));
        assert_eq!(gate.shared.active.lock().installations.len(), 3);
        drop((a, b, c, d, e));
        empty(&gate);
        let no_sink_cap = make_gate(2, 2, None);
        let a = no_sink_cap.try_acquire(key(1, Some(1))).unwrap();
        let b = no_sink_cap.try_acquire(key(1, Some(1))).unwrap();
        drop((a, b));
        empty(&no_sink_cap);
    }
    #[test]
    fn clone_arc_cancellation_error_and_unwind_release_only_after_final_owner() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<AdmissionPermit>();
        send_sync::<AdmissionGate>();
        let gate = make_gate(1, 1, Some(1));
        let clone = gate.clone();
        let permit = Arc::new(gate.try_acquire(key(1, Some(1))).unwrap());
        let other = permit.clone();
        drop(permit);
        assert!(matches!(
            clone.try_acquire(key(1, None)),
            Err(AdmissionError::Saturated)
        ));
        thread::spawn(move || drop(other)).join().unwrap();
        empty(&gate);
        let permit = clone.try_acquire(key(2, None)).unwrap();
        let mut cancelled = Box::pin(async move {
            let _permit = permit;
            std::future::pending::<()>().await;
        });
        assert!(matches!(
            cancelled
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        assert!(matches!(
            gate.try_acquire(key(2, None)),
            Err(AdmissionError::Saturated)
        ));
        drop(cancelled); // A pending request releases its captured permit on cancellation.
        empty(&gate);
        let error = || -> Result<(), AdmissionError> {
            let _permit = gate.try_acquire(key(3, Some(1)))?;
            Err(AdmissionError::InvalidKey)
        };
        assert_eq!(error(), Err(AdmissionError::InvalidKey));
        empty(&gate);
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                let _permit = clone.try_acquire(key(4, Some(1))).unwrap();
                panic!("owned admission unwind fixture");
            }))
            .is_err()
        );
        empty(&gate);
        drop(gate);
        drop(clone.try_acquire(key(5, Some(1))).unwrap());
        empty(&clone);
    }
    #[test]
    fn many_sequential_scopes_leave_no_idle_registry() {
        let gate = make_gate(4, 2, Some(1));
        for i in 0..10_000 {
            let permit = gate.try_acquire(key(i, Some(i))).unwrap();
            {
                let state = gate.shared.active.lock();
                assert_eq!(state.installations.len(), 1);
                assert_eq!(state.sinks.len(), 1);
            }
            drop(permit);
            empty(&gate);
        }
    }
    #[test]
    fn concurrent_stress_keeps_registry_and_counts_consistent() {
        let gate = make_gate(16, 4, Some(2));
        let successes = AtomicUsize::new(0);
        thread::scope(|scope| {
            for worker in 0..12 {
                let gate = &gate;
                let successes = &successes;
                scope.spawn(move || {
                    for step in 0..1000 {
                        if let Ok(permit) =
                            gate.try_acquire(key((worker + step) % 5, Some(step % 3)))
                        {
                            successes.fetch_add(1, Ordering::Relaxed);
                            let state = gate.shared.active.lock();
                            assert!(state.total <= 16);
                            assert!(state.installations.len() <= state.total);
                            assert_eq!(state.installations.values().sum::<usize>(), state.total);
                            assert!(state.installations.values().all(|n| (1..=4).contains(n)));
                            assert!(state.sinks.values().all(|n| (1..=2).contains(n)));
                            assert!(state.sinks.len() <= state.total);
                            assert_eq!(state.sinks.values().sum::<usize>(), state.total);
                            drop(state);
                            thread::yield_now();
                            drop(permit);
                        }
                    }
                });
            }
        });
        assert!(successes.load(Ordering::Relaxed) > 0);
        empty(&gate);
    }
    #[test]
    fn staged_sink_upgrade_is_atomic_idempotent_and_preserves_initial_admission() {
        let gate = make_gate(24, 24, Some(2));
        let permits = (0..24)
            .map(|_| gate.try_acquire(key(1, None)).unwrap())
            .collect::<Vec<_>>();
        let upgraded = Barrier::new(25);
        let release = Barrier::new(25);
        let successes = AtomicUsize::new(0);
        let sink = SinkId(Uuid::from_u128(10));
        thread::scope(|scope| {
            for mut permit in permits {
                let sink = sink.clone();
                let upgraded = &upgraded;
                let release = &release;
                let successes = &successes;
                scope.spawn(move || {
                    match permit.admit_sink(sink.clone()) {
                        Ok(()) => {
                            successes.fetch_add(1, Ordering::Relaxed);
                            permit.admit_sink(sink).unwrap(); // Does not count twice.
                            assert_eq!(
                                permit.admit_sink(SinkId(Uuid::from_u128(11))),
                                Err(AdmissionError::InvalidKey)
                            );
                            assert_eq!(
                                permit.admit_sink(SinkId(Uuid::nil())),
                                Err(AdmissionError::InvalidKey)
                            );
                        }
                        Err(error) => {
                            assert_eq!(error, AdmissionError::Saturated);
                            assert!(permit.key.sink.is_none());
                        }
                    }
                    upgraded.wait();
                    release.wait();
                });
            }
            upgraded.wait();
            assert_eq!(successes.load(Ordering::Relaxed), 2);
            let state = gate.shared.active.lock();
            assert_eq!(state.total, 24);
            assert_eq!(
                state.installations.get(&ClientId::from("inst_1")),
                Some(&24)
            );
            assert_eq!(state.sinks.get(sink.0.as_bytes()), Some(&2));
            drop(state);
            release.wait();
        });
        empty(&gate);
        let mut permit = gate.try_acquire(key(1, None)).unwrap();
        assert_eq!(
            permit.admit_sink(SinkId(Uuid::nil())),
            Err(AdmissionError::InvalidKey)
        );
        assert!(permit.key.sink.is_none());
        permit.admit_sink(sink).unwrap();
        drop(permit);
        empty(&gate);
    }
    #[test]
    fn malformed_policies_and_keys_are_static_errors() {
        for limits in [
            AdmissionLimits {
                global: 0,
                per_installation: 1,
                per_sink: None,
            },
            AdmissionLimits {
                global: 1,
                per_installation: 0,
                per_sink: None,
            },
            AdmissionLimits {
                global: 1,
                per_installation: 2,
                per_sink: None,
            },
            AdmissionLimits {
                global: 2,
                per_installation: 1,
                per_sink: Some(0),
            },
            AdmissionLimits {
                global: 2,
                per_installation: 1,
                per_sink: Some(2),
            },
        ] {
            assert!(matches!(
                AdmissionGate::new(limits),
                Err(AdmissionError::InvalidLimits)
            ));
        }
        for id in [
            String::new(),
            "a".repeat(257),
            "inst_\nsecret".into(),
            "inst_\0secret".into(),
        ] {
            assert!(matches!(
                AdmissionKey::new(ClientId::from(id), None),
                Err(AdmissionError::InvalidKey)
            ));
        }
        assert!(AdmissionKey::new(ClientId::from("é".repeat(128)), None).is_ok());
        assert!(matches!(
            AdmissionKey::new(ClientId::from("inst_a"), Some(SinkId(Uuid::nil()))),
            Err(AdmissionError::InvalidKey)
        ));
        assert_eq!(
            AdmissionError::Saturated.to_string(),
            "admission capacity unavailable"
        );
        assert_eq!(
            AdmissionError::InvalidKey.to_string(),
            "invalid admission scope"
        );
        let gate = make_gate(1, 1, None);
        let permit = gate.try_acquire(key(1, None)).unwrap();
        assert!(matches!(
            gate.try_acquire(key(1, None)),
            Err(AdmissionError::Saturated)
        ));
        drop(permit);
        empty(&gate);
    }
}
