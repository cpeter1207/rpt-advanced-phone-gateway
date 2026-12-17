//! The native provider owns the socket, codec and source jitter. The station
//! owns conversion, sample placement, and whether a stream has any RF route.
use rpt_advanced_phone_gateway::pcm::{
    Audio, Block, Event, Events, Kind, ScheduledSender, Span, now_ns,
};
use rptadv_private_phone_host::{abi, calls::PrivateCall};
use std::{ffi::c_void, mem::size_of, time::Duration};

const PACKET: usize = 160;
const AGE: u64 = 200_000_000;

pub(super) struct Stream {
    admitted: Option<u64>,
    queue: Audio,
    scheduled: Option<ScheduledSender>,
    reset: bool,
    events: Events,
    sequence: u64,
    retained: Option<Event>,
    next: u64,
    now: u64,
}

// The native synchronous sink never retains the borrowed stream or samples.
// Missing and concealed media consume source time but cannot become original PCM.
unsafe extern "C" fn audio(
    ctx: *mut c_void,
    _: u64,
    pcm: *const f32,
    count: usize,
    concealed: u32,
    birth: *const abi::rptadv_source_birth_v1,
) -> usize {
    let stream = unsafe { &mut *ctx.cast::<Stream>() };
    if concealed == 0
        && !birth.is_null()
        && stream
            .admitted
            .is_some_and(|floor| unsafe { (*birth).born_ns } >= floor)
    {
        let expires = unsafe { (*birth).born_ns }.saturating_add(AGE);
        let samples = unsafe { std::slice::from_raw_parts(pcm, count) };
        if let Some(sender) = &mut stream.scheduled {
            // Native IAX2 retains an uncredited item. A full queue must
            // preserve its original birth, position and discontinuity.
            match sender.submit(
                stream.now,
                Span {
                    expires,
                    position: stream.next,
                    timestamp_ms: (stream.next / 8) as u32,
                    reset: stream.reset,
                    samples,
                },
            ) {
                Ok(Some(_)) => stream.reset = false,
                Ok(None) => return 0,
                Err(_) => {}
            }
        } else {
            stream
                .queue
                .publish(stream.now, stream.next, expires, samples);
        }
    }
    stream.next = stream.next.saturating_add(count as u64);
    count
}
unsafe extern "C" fn gap(ctx: *mut c_void, _: u64, count: u32) -> u32 {
    let stream = unsafe { &mut *ctx.cast::<Stream>() };
    stream.next = stream.next.saturating_add(u64::from(count));
    count
}
unsafe extern "C" fn cut(ctx: *mut c_void) -> i32 {
    unsafe { (*ctx.cast::<Stream>()).reset = true };
    0
}
unsafe extern "C" fn digit(ctx: *mut c_void, value: u32) -> i32 {
    let stream = unsafe { &mut *ctx.cast::<Stream>() };
    if stream.admitted.is_none() {
        return 0;
    }
    let Ok(symbol) = u8::try_from(value) else {
        return -1;
    };
    let frame = *stream.retained.get_or_insert(Event {
        kind: Kind::Digit(symbol),
        token: stream.sequence,
        expires: stream.now.saturating_add(AGE),
    });
    if stream.now < frame.expires {
        match stream.events.send(stream.now, frame) {
            Ok(true) => {}
            Ok(false) => return 1,
            Err(_) => return -1,
        }
    }
    stream.retained = None;
    stream.sequence += 1;
    0
}

impl Stream {
    pub(super) fn new(queue: Audio, events: Events, scheduled: Option<ScheduledSender>) -> Self {
        Self {
            admitted: Some(0),
            queue,
            events,
            scheduled,
            reset: false,
            sequence: 1,
            retained: None,
            next: 0,
            now: now_ns(),
        }
    }
    /// IAX2 authenticates a native peer before station admission. Drain
    /// buffered symbols locally, cap the work, then exclude earlier jitter
    /// output by its native birth. No callback here can publish to the station.
    pub(super) fn discard_pending(
        &mut self,
        mut pull: impl FnMut(&mut Self) -> Option<bool>,
    ) -> Option<()> {
        self.admitted = None;
        for _ in 0..64 {
            self.now = now_ns();
            if !pull(self)? {
                self.next = 0;
                self.admitted = Some(self.now);
                return Some(());
            }
        }
        None
    }
    pub(super) fn read(&mut self, call: &PrivateCall) -> Option<bool> {
        let sink = abi::rptadv_peer_source_sink_v1 {
            struct_size: size_of::<abi::rptadv_peer_source_sink_v1>() as u32,
            abi_version: 1,
            context: std::ptr::from_mut(self).cast(),
            audio: None,
            audio_timed: Some(audio),
            gap: Some(gap),
            digit: Some(digit),
            host_clock_epoch: call.generations().1,
            reference_now_ns: self.now,
            source_discontinuity: Some(cut),
            source_adaptation: None,
        };
        // All output fields are scalar and the private provider fills this record.
        let mut out = unsafe { std::mem::zeroed() };
        unsafe { call.read(0, &sink, &mut out) }.ok()?;
        (out.state == 1).then_some(out.progress != 0)
    }
}

fn wire_time(position: u64, samples: usize) -> Option<u32> {
    if samples != PACKET || position % 8 != 0 {
        return None;
    }
    u32::try_from(position / 8).ok()
}

fn complete(status: i32, result: &abi::rptadv_codec_encode_result_v1) -> bool {
    (status, result.consumed_frames, result.packet_frames) == (0, PACKET, PACKET as u32)
        && (1..=512).contains(&result.encoded_bytes)
}

struct Prepared {
    data: [u8; 512],
    length: usize,
    timestamp: u32,
    expires: u64,
    deadline: u32,
}
impl Prepared {
    fn new(call: &PrivateCall, block: Block<'_>) -> Option<Self> {
        let timestamp = wire_time(block.position(), block.samples().len())?;
        let mut data = [0; 512];
        // Sized output contains integers only.
        let mut result: abi::rptadv_codec_encode_result_v1 = unsafe { std::mem::zeroed() };
        result.struct_size = size_of_val(&result) as u32;
        let status = call
            .prepare(block.samples(), &mut data, 0, &mut result)
            .ok()?;
        complete(status, &result).then_some(())?;
        let elapsed = call.elapsed_ms().ok()?;
        let remaining = block.expires().saturating_sub(now_ns()).min(AGE) / 1_000_000;
        Some(Self {
            data,
            length: result.encoded_bytes,
            timestamp,
            expires: block.expires(),
            deadline: elapsed.wrapping_add(remaining as u32),
        })
    }

    fn submit(self, now: u64, send: impl FnOnce(&Self) -> Option<i32>) -> Option<Option<Self>> {
        // Retrying congestion never extends the wire timestamp or either deadline.
        if now >= self.expires {
            return Some(None);
        }
        match send(&self)? {
            0 | 2 => Some(None),
            1 => Some(Some(self)),
            _ => None,
        }
    }

    fn send(self, call: &PrivateCall, events: &mut Events) -> Option<Option<Self>> {
        self.submit(now_ns(), |packet| {
            let result = call
                .send(
                    &packet.data[..packet.length],
                    PACKET as u32,
                    packet.timestamp,
                    packet.deadline,
                )
                .ok()?;
            if matches!(result, 0 | 2) {
                // Keep send receipts best effort, as before. The native
                // packet was already sent; reporting cannot undo it.
                let _ = events.send(
                    now_ns(),
                    Event {
                        kind: Kind::Audio(result == 0),
                        token: u64::from(packet.timestamp) * 8,
                        expires: packet.expires,
                    },
                );
            }
            Some(result)
        })
    }
}

fn next_packet(
    pending: Option<Prepared>,
    receive: impl FnOnce() -> Option<Option<Prepared>>,
) -> Option<Option<Prepared>> {
    match pending {
        Some(packet) => Some(Some(packet)),
        None => receive(),
    }
}

fn transmit_digit(
    stream: &mut Stream,
    held: &mut Option<Event>,
    send: impl FnOnce(u8) -> Option<i32>,
) -> Option<()> {
    let event = match held.take() {
        Some(event) => Some(event),
        None => stream.events.receive(stream.now).ok()?,
    };
    let Some(event) = event else {
        return Some(());
    };
    if stream.now < event.expires
        && let Kind::Digit(symbol) = event.kind
    {
        let result = send(symbol)?;
        if result == 1 {
            *held = Some(event);
        } else {
            stream
                .events
                .send(
                    now_ns(),
                    Event {
                        kind: Kind::DigitReceipt(result == 0),
                        ..event
                    },
                )
                .ok()?;
        }
    }
    Some(())
}

pub(super) async fn run(call: PrivateCall, mut stream: Stream) -> Option<()> {
    // The native codec requires a fresh epoch before the first prepared unit.
    call.reset_encoder().ok()?;
    let mut pending = None;
    let mut command = None;
    while call.established() {
        stream.now = now_ns();
        stream.read(&call)?;
        transmit_digit(&mut stream, &mut command, |digit| {
            call.send_digit(digit).ok()
        })?;
        // A retained prepared packet takes priority over the next PCM block.
        let ready = next_packet(pending.take(), || {
            match stream.queue.receive(stream.now).ok()? {
                Some(block) => Some(Some(Prepared::new(&call, block)?)),
                None => Some(None),
            }
        })?;
        if let Some(packet) = ready {
            pending = packet.send(&call, &mut stream.events)?;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    Some(())
}

#[cfg(test)]
mod tests;
