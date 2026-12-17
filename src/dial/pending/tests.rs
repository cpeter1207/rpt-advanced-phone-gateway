use super::*;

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
                now,
            ),
        );
    }
    let running = calls
        .attempts
        .get_mut(&2)
        .unwrap()
        .task
        .spawn(std::future::pending());
    calls.expire();
    assert!(!calls.attempts.contains_key(&1));
    assert!(calls.attempts.contains_key(&2));
    assert!(!running.is_finished());
    calls.stop().await;
    assert!(running.is_finished());
    assert!(calls.attempts.is_empty());
}
