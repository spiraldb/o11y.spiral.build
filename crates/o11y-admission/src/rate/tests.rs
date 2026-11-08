use std::{
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use o11y_model::{ClientId, SinkId};
use uuid::Uuid;

use super::*;

fn rate(bytes_per_second: u64, burst_bytes: u64) -> ByteRate {
    ByteRate {
        bytes_per_second,
        burst_bytes,
    }
}
fn limits() -> ByteRateLimits {
    ByteRateLimits {
        global: rate(100, 100),
        per_installation: rate(40, 40),
        per_sink: Some(rate(20, 20)),
        max_installations: 4,
        max_sinks: 8,
    }
}
fn key(installation: u8, sink: Option<u128>) -> AdmissionKey {
    AdmissionKey::new(
        ClientId::from(format!("inst_{installation}")),
        sink.map(|id| SinkId(Uuid::from_u128(id))),
    )
    .unwrap()
}
fn at(
    gate: &ByteRateGate,
    key: &AdmissionKey,
    bytes: u64,
    now: Instant,
) -> Result<(), ByteRateError> {
    gate.shared
        .state
        .lock()
        .charge(gate.shared.limits, key, bytes, now)
}
fn start(gate: &ByteRateGate) -> Instant {
    gate.shared.state.lock().global.updated
}

#[test]
fn fractional_refill_survives_successes_and_rejections_at_exact_boundaries() {
    let gate = ByteRateGate::new(ByteRateLimits {
        global: rate(3, 3),
        per_installation: rate(3, 3),
        per_sink: Some(rate(3, 3)),
        ..limits()
    })
    .unwrap();
    let now = start(&gate);
    let key = key(1, Some(1));
    assert_eq!(at(&gate, &key, 3, now), Ok(()));
    assert_eq!(
        at(&gate, &key, 1, now + Duration::from_nanos(333_333_333)),
        Err(ByteRateError::Saturated)
    );
    assert_eq!(
        at(&gate, &key, 1, now + Duration::from_nanos(333_333_334)),
        Ok(())
    );
    assert_eq!(
        at(&gate, &key, 1, now + Duration::from_nanos(666_666_666)),
        Err(ByteRateError::Saturated)
    );
    assert_eq!(
        at(&gate, &key, 1, now + Duration::from_nanos(666_666_667)),
        Ok(())
    );
    assert_eq!(at(&gate, &key, 1, now + Duration::from_secs(1)), Ok(()));
    assert_eq!(
        at(&gate, &key, 1, now + Duration::from_secs(1)),
        Err(ByteRateError::Saturated)
    );
}

#[test]
fn rejected_charge_never_partially_debits_other_buckets_or_allocates_keys() {
    let gate = ByteRateGate::new(limits()).unwrap();
    let now = start(&gate);
    let first = key(1, Some(1));
    at(&gate, &first, 20, now).unwrap();
    assert_eq!(at(&gate, &first, 1, now), Err(ByteRateError::Saturated));
    let state = gate.shared.state.lock();
    assert_eq!(state.global.available, 80 * NANOS_PER_SECOND);
    assert_eq!(
        state.installations[&first.installation].available,
        20 * NANOS_PER_SECOND
    );
    drop(state);
    assert_eq!(
        at(&gate, &key(2, Some(2)), 21, now),
        Err(ByteRateError::Saturated)
    );
    let state = gate.shared.state.lock();
    assert_eq!(state.installations.len(), 1);
    assert_eq!(state.sinks.len(), 1);
    assert_eq!(state.global.available, 80 * NANOS_PER_SECOND);
}

#[test]
fn sink_is_global_and_optional_and_other_tenants_keep_their_capacity() {
    let gate = ByteRateGate::new(limits()).unwrap();
    let now = start(&gate);
    at(&gate, &key(1, Some(1)), 20, now).unwrap();
    assert_eq!(
        at(&gate, &key(2, Some(1)), 1, now),
        Err(ByteRateError::Saturated)
    );
    at(&gate, &key(2, Some(2)), 20, now).unwrap();
    at(&gate, &key(1, None), 20, now).unwrap();
    assert_eq!(
        at(&gate, &key(1, Some(3)), 1, now),
        Err(ByteRateError::Saturated)
    );
    assert!(
        !gate
            .shared
            .state
            .lock()
            .sinks
            .contains_key(&3_u128.to_be_bytes())
    );
    let disabled = ByteRateGate::new(ByteRateLimits {
        per_sink: None,
        ..limits()
    })
    .unwrap();
    at(&disabled, &key(1, Some(1)), 40, start(&disabled)).unwrap();
    assert!(disabled.shared.state.lock().sinks.is_empty());
}

#[test]
fn only_full_buckets_are_evicted_and_registry_failure_does_not_spend_credit() {
    let gate = ByteRateGate::new(ByteRateLimits {
        max_installations: 1,
        max_sinks: 1,
        ..limits()
    })
    .unwrap();
    let now = start(&gate);
    let first = key(1, Some(1));
    let second = key(2, Some(2));
    at(&gate, &first, 20, now).unwrap();
    assert_eq!(
        at(&gate, &second, 1, now + Duration::from_millis(999)),
        Err(ByteRateError::Saturated)
    );
    let state = gate.shared.state.lock();
    assert_eq!(state.global.available, 80 * NANOS_PER_SECOND);
    assert_eq!(state.installations.len(), 0); // Full installation safely reclaimed, sink still owes credit.
    assert_eq!(state.sinks.len(), 1);
    drop(state);
    assert_eq!(
        at(&gate, &first, 20, now + Duration::from_millis(999)),
        Err(ByteRateError::Saturated)
    );
    at(&gate, &second, 20, now + Duration::from_secs(1)).unwrap();
    let state = gate.shared.state.lock();
    assert_eq!(state.installations.len(), 1);
    assert_eq!(state.sinks.len(), 1);
    assert!(state.sinks.contains_key(&2_u128.to_be_bytes()));
}

#[test]
fn registry_cleanup_runs_only_under_new_key_pressure_and_stays_bounded() {
    let gate = ByteRateGate::new(ByteRateLimits {
        max_installations: 1,
        max_sinks: 1,
        ..limits()
    })
    .unwrap();
    let now = start(&gate);
    at(&gate, &key(1, Some(1)), 1, now).unwrap();
    at(&gate, &key(1, Some(1)), 1, now + Duration::from_secs(1)).unwrap();
    assert_eq!(gate.shared.state.lock().sinks.len(), 1);
    for i in 2..=200_u8 {
        at(
            &gate,
            &key(i, Some(u128::from(i))),
            1,
            now + Duration::from_secs(u64::from(i)),
        )
        .unwrap();
        let state = gate.shared.state.lock();
        assert_eq!(state.installations.len(), 1);
        assert_eq!(state.sinks.len(), 1);
    }
}

#[test]
fn clones_race_atomically_at_each_scope_without_refunds() {
    for (policy, same_installation, same_sink, expected) in [
        (
            ByteRateLimits {
                global: rate(1, 20),
                per_installation: rate(1, 20),
                per_sink: Some(rate(1, 20)),
                ..limits()
            },
            false,
            false,
            20,
        ),
        (
            ByteRateLimits {
                global: rate(1, 40),
                per_installation: rate(1, 10),
                per_sink: None,
                ..limits()
            },
            true,
            false,
            10,
        ),
        (
            ByteRateLimits {
                global: rate(1, 40),
                per_installation: rate(1, 40),
                per_sink: Some(rate(1, 5)),
                ..limits()
            },
            false,
            true,
            5,
        ),
    ] {
        let policy = ByteRateLimits {
            max_installations: 64,
            max_sinks: 64,
            ..policy
        };
        let gate = ByteRateGate::new(policy).unwrap();
        let now = start(&gate);
        let barrier = Arc::new(Barrier::new(33));
        let successes = Arc::new(AtomicUsize::new(0));
        thread::scope(|scope| {
            for i in 1..=32_u8 {
                let gate = gate.clone();
                let barrier = barrier.clone();
                let successes = successes.clone();
                scope.spawn(move || {
                    let key = key(
                        if same_installation { 1 } else { i },
                        Some(if same_sink { 1 } else { u128::from(i) }),
                    );
                    barrier.wait();
                    if at(&gate, &key, 1, now).is_ok() {
                        successes.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            barrier.wait();
        });
        assert_eq!(successes.load(Ordering::Relaxed), expected);
        assert_eq!(
            gate.shared.state.lock().global.available,
            u128::from(policy.global.burst_bytes - expected as u64) * NANOS_PER_SECOND
        );
    }
}

#[test]
fn zero_bytes_do_not_allocate_and_maximum_rates_bursts_and_charges_are_exact() {
    let maximum = rate(u64::MAX, u64::MAX);
    let gate = ByteRateGate::new(ByteRateLimits {
        global: maximum,
        per_installation: maximum,
        per_sink: Some(maximum),
        ..limits()
    })
    .unwrap();
    let now = start(&gate);
    let key = key(1, Some(1));
    assert_eq!(gate.try_charge(&key, 0), Ok(()));
    assert!(gate.shared.state.lock().installations.is_empty());
    assert!(gate.shared.state.lock().sinks.is_empty());
    assert_eq!(at(&gate, &key, u64::MAX, now), Ok(()));
    assert_eq!(at(&gate, &key, 1, now), Err(ByteRateError::Saturated));
    assert_eq!(
        at(&gate, &key, u64::MAX, now + Duration::from_secs(1)),
        Ok(())
    );
    // Long elapsed intervals clamp to capacity rather than accumulating unbounded credit.
    assert_eq!(
        at(&gate, &key, u64::MAX, now + Duration::from_secs(1_000_000)),
        Ok(())
    );
    assert_eq!(
        at(&gate, &key, 1, now + Duration::from_secs(1_000_000)),
        Err(ByteRateError::Saturated)
    );
    assert_eq!(
        ByteRateError::Saturated.to_string(),
        "intake byte capacity unavailable"
    );
}

#[test]
fn zero_and_unordered_limits_are_rejected() {
    let valid = limits();
    for invalid in [
        ByteRateLimits {
            global: rate(0, 100),
            ..valid
        },
        ByteRateLimits {
            global: rate(100, 0),
            ..valid
        },
        ByteRateLimits {
            per_installation: rate(0, 40),
            ..valid
        },
        ByteRateLimits {
            per_installation: rate(40, 0),
            ..valid
        },
        ByteRateLimits {
            per_installation: rate(101, 40),
            ..valid
        },
        ByteRateLimits {
            per_installation: rate(40, 101),
            ..valid
        },
        ByteRateLimits {
            per_sink: Some(rate(0, 20)),
            ..valid
        },
        ByteRateLimits {
            per_sink: Some(rate(20, 0)),
            ..valid
        },
        ByteRateLimits {
            per_sink: Some(rate(41, 20)),
            ..valid
        },
        ByteRateLimits {
            per_sink: Some(rate(20, 41)),
            ..valid
        },
        ByteRateLimits {
            max_installations: 0,
            ..valid
        },
        ByteRateLimits {
            max_sinks: 0,
            ..valid
        },
    ] {
        assert!(matches!(
            ByteRateGate::new(invalid),
            Err(ByteRateError::InvalidLimits)
        ));
    }
}

#[test]
fn enormous_elapsed_refill_and_public_clone_path_preserve_maximum_credit_bounds() {
    let maximum = rate(u64::MAX, u64::MAX);
    assert_eq!(
        maximum.refilled_credit(0, Duration::MAX.as_nanos()),
        maximum.capacity()
    );
    assert_eq!(
        rate(1, u64::MAX).refilled_credit(0, u128::MAX),
        maximum.capacity()
    );
    let slow = rate(1, u64::MAX);
    let policy = ByteRateLimits {
        global: slow,
        per_installation: slow,
        per_sink: Some(slow),
        ..limits()
    };
    let gate = ByteRateGate::new(policy).unwrap();
    let clone = gate.clone();
    let key = key(1, Some(1));
    assert_eq!(gate.try_charge(&key, u64::MAX), Ok(()));
    assert_eq!(
        clone.try_charge(&key, u64::MAX),
        Err(ByteRateError::Saturated)
    );
    // A separately constructed process-local gate has independent full bursts.
    assert_eq!(
        ByteRateGate::new(policy)
            .unwrap()
            .try_charge(&key, u64::MAX),
        Ok(())
    );
}
