//! One unanswered native offer, bounded independently of the account lease.
use super::{Calls, Control, EXCHANGE, Endpoint, Grant, acknowledged, json, now_ns, timeout};
use crate::registration::Action;
use rptadv_private_phone_host::selection::Incoming;
use serde::Deserialize;
use std::sync::{Arc, mpsc};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    endpoint: Uuid,
    sequence: u64,
    call: u64,
    accept: bool,
}

impl Calls {
    pub fn listen(&mut self, capacity: usize) -> Incoming {
        let (send, receive) = mpsc::sync_channel(capacity);
        self.pending = Some(receive);
        Arc::new(move |call| {
            // An excess native handle is dropped unanswered. Never block
            // registration on station polling or use this callback for IPC.
            let _ = send.try_send((now_ns() + 2_000_000_000, call));
        })
    }

    pub async fn offer(
        &mut self,
        control: &mut Control,
        grant: &Grant,
        poll: Endpoint,
        limit: Option<usize>,
    ) -> Option<()> {
        let now = now_ns();
        self.reserve(&poll, now)?;
        let mut receipt =
            json!({"grant":grant,"state":"idle","endpoint":poll.endpoint,"sequence":poll.sequence});
        let pending = self
            .pending
            .as_ref()?
            .try_recv()
            .ok()
            .filter(|_| limit.is_none_or(|limit| self.live.len() < limit))
            .filter(|(expires, _)| now < *expires)
            .filter(|(_, call)| call.live())
            .filter(|(_, call)| {
                let (port, account, _) = call.identity();
                (call.rate(), call.generations().0, port, account)
                    == (
                        8000,
                        grant.generation,
                        grant.port_id.to_string().as_str(),
                        grant.account_id.to_string().as_str(),
                    )
            });
        let Some((expires, call)) = pending else {
            return timeout(EXCHANGE, control.send(&receipt)).await.ok()?.ok();
        };
        let native = call.generations().1;
        receipt["state"] = json!("offered");
        receipt["source"] = json!(call.source());
        receipt["call"] = json!(native);
        receipt["digits"] = json!(call.digit_capabilities());
        let (mut owner, audio) = poll.attach(grant, control, receipt.clone(), None).await?;
        // No socket pump or protocol answer runs until the station confirms
        // the exact offer through the authenticated registration channel.
        let frame = timeout(EXCHANGE, control.receive_bytes())
            .await
            .ok()?
            .ok()?;
        let Action::Decision(decision) = grant.command(&frame)? else {
            return None;
        };
        if (decision.endpoint, decision.sequence, decision.call)
            != (poll.endpoint, poll.sequence, native)
        {
            return None;
        }
        let approved = decision.accept && now_ns() < expires.min(poll.expires);
        let answer = || async {
            // Sofia's answer is synchronous. A remote cancellation can race
            // station admission without revoking the account registration.
            let permit = call.answer_permit();
            tokio::task::spawn_blocking(move || permit.answer())
                .await
                .ok()?
                .ok()?;
            acknowledged(
                || call.established(),
                || call.live(),
                || audio.active(now_ns()),
            )
            .await
            .then_some(())
        };
        let confirmed = approved
            && tokio::select! {
                biased;
                ()=control.interrupted()=>return None,
                ack=timeout(EXCHANGE,answer())=>matches!(ack,Ok(Some(()))),
            };
        let mut stream = self.stream(&mut owner, audio)?;
        let admitted = if confirmed && self.scheduled {
            stream.discard_pending(|stream| stream.read(&call))
        } else {
            confirmed.then_some(())
        };
        if admitted.is_none() {
            drop(call);
            receipt["state"] = json!("declined");
            return timeout(EXCHANGE, control.send(&receipt)).await.ok()?.ok();
        }
        receipt["state"] = json!("answered");
        timeout(EXCHANGE, control.send(&receipt)).await.ok()?.ok()?;
        self.start_media(call, owner, stream);
        Some(())
    }
}
