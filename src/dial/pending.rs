//! Advance concurrent SIP attempts on the existing runtime. Only control
//! turns requested by the station can return progress or transfer an answer.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Advance {
    sequence: u64,
    endpoint: Uuid,
    cancel: bool,
}

pub(super) struct Attempt {
    pub endpoint: Endpoint,
    pub ringing: Arc<AtomicBool>,
    pub task: JoinSet<Option<Result<PrivateCall, u32>>>,
    answer: Option<Result<PrivateCall, u32>>,
    deadline: u64,
}

impl Attempt {
    pub(super) fn new(endpoint: Endpoint, deadline: u64) -> Self {
        Self {
            deadline,
            endpoint,
            ringing: Arc::default(),
            task: JoinSet::new(),
            answer: None,
        }
    }
}

pub(super) enum Report<'a> {
    Direct(&'a mut Control, &'a Value),
    Queued(&'a AtomicBool),
}
impl Report<'_> {
    pub(super) async fn ringing(&mut self) -> Option<()> {
        match self {
            Self::Direct(control, response) => {
                let mut message = (*response).clone();
                message["state"] = json!("ringing");
                control.send(&message).await.ok()?;
            }
            Self::Queued(ringing) => ringing.store(true, Ordering::Release),
        }
        Some(())
    }

    pub(super) async fn next_turn(&mut self) -> Option<()> {
        let delay = sleep(Duration::from_millis(3));
        match self {
            Self::Direct(control, _) => tokio::select! {
                biased;
                ()=control.interrupted()=>return None,
                ()=delay=>{}
            },
            // Withdrawal cancels all outstanding tasks before retiring the account.
            Self::Queued(_) => delay.await,
        }
        Some(())
    }
}

impl Calls {
    pub fn expire(&mut self) {
        self.expire_at(now_ns());
    }

    fn expire_at(&mut self, now: u64) {
        self.attempts.retain(|_, attempt| now < attempt.deadline);
    }

    pub async fn advance(
        &mut self,
        control: &mut Control,
        grant: &Grant,
        turn: Advance,
    ) -> Option<()> {
        let mut attempt = self
            .attempts
            .remove(&turn.sequence)
            .filter(|item| item.endpoint.endpoint == turn.endpoint)?;
        let answer = if turn.cancel {
            attempt.task.shutdown().await;
            Err(0)
        } else {
            // Check completion first. A finished producer may have observed
            // ringing concurrently with this turn. Report it before the result.
            if let Some(result) = attempt.task.try_join_next() {
                attempt.answer = Some(result.ok()??);
            }
            let rang = attempt.ringing.swap(false, Ordering::AcqRel);
            if rang || attempt.answer.is_none() {
                let mut response = attempt.endpoint.response(grant);
                response["state"] = if rang {
                    json!("ringing")
                } else {
                    json!("pending")
                };
                self.attempts.insert(turn.sequence, attempt);
                return timeout(EXCHANGE, control.send(&response)).await.ok()?.ok();
            }
            attempt.answer?
        };
        self.finish(control, grant, attempt.endpoint, answer).await
    }
}

#[cfg(test)]
mod tests;
