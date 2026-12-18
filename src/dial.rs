//! Each leg on this leased registration needs its own station grant.
use super::{Control, EXCHANGE, Grant, PhoneHost, json, sleep, timeout};
use rpt_advanced_phone_gateway::pcm::{Audio, Grant as Attachment, Worker, now_ns};
use rptadv_private_phone_host::{calls::PrivateCall, phone::Protocol};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{io::Interest, task::JoinSet};
use uuid::Uuid;
mod incoming;
mod media;
mod pending;
pub(super) use incoming::Decision;
pub(super) use pending::Advance;

// The station's existing SIP dial ownership lasts at most 35 s; Sofia still
// supplies its own native transaction termination. Keep the independent IAX
// window and a short, grant-bound terminal receipt grace for both transports.
fn dial_deadlines(now: u64, lease: u64, iax: bool) -> (u64, u64) {
    let seconds = if iax { 10 } else { 35 };
    let deadline = lease.min(now.saturating_add(seconds * 1_000_000_000));
    let retire = lease.min(deadline.saturating_add(3_000_000_000));
    (deadline, retire)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    endpoint: Uuid,
    progress: Uuid,
    sequence: u64,
    destination: String,
    expires: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Endpoint {
    endpoint: Uuid,
    sequence: u64,
    expires: u64,
}

#[derive(Default)]
pub(super) struct Calls {
    scheduled: bool,
    sequence: u64,
    live: JoinSet<()>,
    attempts: HashMap<u64, pending::Attempt>,
    pending: Option<std::sync::mpsc::Receiver<(u64, PrivateCall)>>,
}

impl Calls {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            scheduled: protocol == Protocol::Iax2,
            ..Self::default()
        }
    }

    pub async fn stop(&mut self) {
        self.pending = None;
        for (_, mut attempt) in self.attempts.drain() {
            attempt.task.shutdown().await;
        }
        self.live.shutdown().await;
    }

    fn reserve(&mut self, request: &Endpoint, now: u64) -> Option<()> {
        self.live.try_join_next();
        if request.endpoint.is_nil()
            || request.sequence != self.sequence.checked_add(1)?
            || request.expires <= now
            || request.expires > now + 600_000_000_000
        {
            return None;
        }
        self.sequence = request.sequence;
        Some(())
    }

    pub async fn start(
        &mut self,
        control: &mut Control,
        host: &Arc<PhoneHost>,
        grant: &Grant,
        request: Request,
        concurrent: bool,
    ) -> Option<()> {
        let now = now_ns();
        if request.progress.is_nil() || request.progress == request.endpoint {
            return None;
        }
        let endpoint = Endpoint {
            endpoint: request.endpoint,
            sequence: request.sequence,
            expires: request.expires,
        };
        self.reserve(&endpoint, now)?;
        let response = endpoint.response(grant);
        let available = if concurrent {
            self.attempts.try_reserve(1).is_ok()
        } else {
            self.live.is_empty()
        };
        if !available {
            return timeout(EXCHANGE, control.send(&response)).await.ok()?.ok();
        }
        let (deadline, retire) = dial_deadlines(now, endpoint.expires, self.scheduled);
        // A pending-dialog lease is separate from the account. Cancelling it
        // never withdraws another registration or authorizes answered media.
        let mut early_task = JoinSet::new();
        let (owner, early) = endpoint
            .attach(grant, control, response.clone(), Some(request.progress))
            .await?;
        early_task.spawn(owner.run());
        // Include SIP attach time in its existing station budget; do not
        // change the independently timed IAX native attempt.
        let start = if self.scheduled { now } else { now_ns() };
        let window = Duration::from_nanos(deadline.saturating_sub(start));
        if concurrent {
            let mut attempt = pending::Attempt::new(endpoint, retire);
            let ringing = Arc::clone(&attempt.ringing);
            let host = Arc::clone(host);
            let grant = grant.clone();
            attempt.task.spawn(async move {
                let answer = timeout(
                    window,
                    request.originate(&host, &grant, pending::Report::Queued(&ringing), early),
                )
                .await
                .unwrap_or(Some(Err(0)));
                early_task.shutdown().await;
                answer
            });
            self.attempts.insert(attempt.endpoint.sequence, attempt);
            return Some(());
        }
        let answer = timeout(
            window,
            request.originate(
                host,
                grant,
                pending::Report::Direct(control, &response),
                early,
            ),
        )
        .await
        .unwrap_or(Some(Err(0)))?;
        early_task.shutdown().await;
        self.finish(control, grant, endpoint, answer).await
    }

    async fn finish(
        &mut self,
        control: &mut Control,
        grant: &Grant,
        endpoint: Endpoint,
        answer: Result<PrivateCall, u32>,
    ) -> Option<()> {
        let mut response = endpoint.response(grant);
        let call = match answer {
            Ok(call) => call,
            Err(status) => {
                if status != 0 {
                    response["status"] = json!(status);
                }
                return timeout(EXCHANGE, control.send(&response)).await.ok()?.ok();
            }
        };
        response["state"] = json!("answered");
        response["source"] = json!(call.source());
        response["call"] = json!(call.generations().1);
        response["digits"] = json!(call.digit_capabilities());
        let (mut owner, audio) = endpoint.attach(grant, control, response, None).await?;
        let stream = self.stream(&mut owner, audio)?;
        self.start_media(call, owner, stream);
        Some(())
    }

    fn stream(&self, owner: &mut Worker, audio: Audio) -> Option<media::Stream> {
        let events = owner.events().ok()?;
        let scheduled = self
            .scheduled
            .then(|| owner.scheduled_sender())
            .transpose()
            .ok()?;
        Some(media::Stream::new(audio, events, scheduled))
    }
    fn start_media(&mut self, call: PrivateCall, owner: Worker, stream: media::Stream) {
        self.live.spawn(async move {
            tokio::select! {
                _ = owner.run() => {},
                _ = media::run(call,stream) => {},
            }
        });
    }
}

impl Endpoint {
    fn response(&self, grant: &Grant) -> Value {
        json!({"grant":grant,"endpoint":self.endpoint,"sequence":self.sequence,"state":"refused"})
    }

    async fn attach(
        &self,
        grant: &Grant,
        control: &mut Control,
        mut response: Value,
        early: Option<Uuid>,
    ) -> Option<(Worker, Audio)> {
        let attachment = Attachment {
            station: grant.station,
            worker: grant.worker,
            endpoint: early.unwrap_or(self.endpoint),
            generation: self.sequence,
            downlink: 0,
            uplink: 0,
            rate: 8000,
            expires: self.expires,
        };
        if early.is_some() {
            response["endpoint"] = json!(attachment.endpoint);
            response["state"] = json!("provisional");
        }
        timeout(EXCHANGE, control.send(&response))
            .await
            .ok()?
            .ok()?;
        let socket = control.as_ref();
        let (owner, audio) = timeout(
            EXCHANGE,
            socket.async_io(Interest::READABLE, || {
                Worker::accept_offer(socket, attachment.clone())
            }),
        )
        .await
        .ok()?
        .ok()?;
        response["state"] = json!("attached");
        timeout(EXCHANGE, control.send(&response))
            .await
            .ok()?
            .ok()?;
        Some((owner, audio))
    }
}
impl Request {
    async fn originate(
        &self,
        host: &PhoneHost,
        grant: &Grant,
        mut report: pending::Report<'_>,
        mut queue: Audio,
    ) -> Option<Result<PrivateCall, u32>> {
        let mut pending = host
            .begin_dial(
                *grant.port_id.as_bytes(),
                *grant.account_id.as_bytes(),
                grant.generation,
                &self.destination,
            )
            .ok()?;
        let mut rang = false;
        let mut next = 0;
        let call = loop {
            match pending.poll(host) {
                Err(_) => return Some(Err(pending.progress().1)),
                Ok(Some(call)) => break call,
                Ok(None) => {}
            }
            let now = now_ns();
            if !queue.active(now) {
                return Some(Err(0));
            }
            let (ring, _, block) = pending.progress();
            if ring && !rang {
                report.ringing().await?;
                rang = true;
            }
            if let Some((expires, pcm)) = block {
                for samples in pcm.chunks(960) {
                    queue.publish(now, next, expires, samples);
                    next += samples.len() as u64;
                }
            }
            report.next_turn().await?;
        };
        // A delivered SIP handle can still be waiting for its final ACK.
        let acknowledged = acknowledged(
            || call.established(),
            || call.live(),
            move || queue.active(now_ns()),
        )
        .await;
        Some(
            ((acknowledged, call.rate(), call.generations().0) == (true, 8000, grant.generation))
                .then_some(call)
                .ok_or(0),
        )
    }
}

pub(super) async fn acknowledged(
    mut ready: impl FnMut() -> bool,
    live: impl Fn() -> bool,
    leased: impl Fn() -> bool,
) -> bool {
    while live() && leased() {
        if ready() {
            return true;
        }
        sleep(Duration::from_millis(5)).await;
    }
    false
}
