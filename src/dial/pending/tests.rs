use super::*;

#[test]
fn sip_keeps_the_station_dial_window_and_bounded_terminal_grace() {
    let now = 1_000_000_000;
    let lease = now + 600_000_000_000;
    let (dial, retain) = dial_deadlines(now, lease, false);
    assert_eq!(dial - now, 35_000_000_000);
    assert_eq!(retain - dial, 3_000_000_000);

    // The station can still advance a queued dial after the old 13 s cap.
    let mut calls = Calls::default();
    let endpoint = Endpoint {
        endpoint: Uuid::new_v4(),
        sequence: 1,
        expires: lease,
    };
    calls.attempts.insert(1, Attempt::new(endpoint, retain));
    calls.expire_at(now + 15_000_000_000);
    assert!(calls.attempts.contains_key(&1));
    calls.expire_at(dial);
    assert!(calls.attempts.contains_key(&1));
    calls.expire_at(retain);
    assert!(calls.attempts.is_empty());
}

#[test]
fn shorter_leases_and_the_existing_iax_window_still_bound_dialing() {
    let now = 1_000_000_000;
    let short = now + 2_000_000_000;
    assert_eq!(dial_deadlines(now, short, false), (short, short));
    assert_eq!(dial_deadlines(now, short, true), (short, short));
    let lease = now + 600_000_000_000;
    assert_eq!(
        dial_deadlines(now, lease, true),
        (now + 10_000_000_000, now + 13_000_000_000)
    );
}

#[tokio::test]
async fn expired_attempts_are_collected_and_withdrawal_joins_each_pending_task() {
    let mut calls = Calls::default();
    let now = now_ns();
    for (sequence, expires) in [(1, now), (2, now + 10_000_000_000)] {
        calls.attempts.insert(
            sequence,
            Attempt::new(
                Endpoint {
                    endpoint: Uuid::new_v4(),
                    sequence,
                    expires,
                },
                expires,
            ),
        );
    }
    let running = calls
        .attempts
        .get_mut(&2)
        .unwrap()
        .task
        .spawn(std::future::pending());
    calls.expire_at(now);
    assert!(!calls.attempts.contains_key(&1));
    assert!(calls.attempts.contains_key(&2));
    assert!(!running.is_finished());
    calls.stop().await;
    assert!(running.is_finished());
    assert!(calls.attempts.is_empty());
}
