//! Adapt Phone's existing domain callbacks to the shared provider, not its transport.
use rptadv_gateway_media_sdk as shared;
use rustix::time::{ClockId, clock_gettime};
use std::{io, os::fd::AsFd, path::Path, sync::OnceLock, time::Duration};
use uuid::Uuid;

pub use shared::{Audio, Block, Event, EventKind as Kind};

/// Load and verify the only PCM provider before accepting a registration.
pub fn sdk() -> io::Result<&'static shared::Sdk> {
    static SDK: OnceLock<Result<shared::Sdk, io::ErrorKind>> = OnceLock::new();
    SDK.get_or_init(|| {
        // SAFETY: this exact SONAME is supplied by the released neutral SDK.
        // The native systemd worker has no peer-controlled library-search path.
        let sdk = unsafe { shared::Sdk::load_verified(Path::new("librptadv_gateway_pcm.so.1")) }
            .map_err(|error| error.kind())?;
        sdk.require_worker().map_err(|error| error.kind())?;
        Ok(sdk)
    })
    .as_ref()
    .map_err(|kind| (*kind).into())
}

/// Phone leases and native source ages use Linux's monotonic clock.
pub fn now_ns() -> u64 {
    let time = clock_gettime(ClockId::Monotonic);
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

#[derive(Clone)]
pub struct Grant {
    pub station: Uuid,
    pub worker: Uuid,
    pub endpoint: Uuid,
    pub generation: u64,
    pub downlink: u64,
    pub uplink: u64,
    pub rate: u32,
    pub expires: u64,
}

impl Grant {
    fn record(&self) -> shared::PcmGrant {
        shared::PcmGrant {
            station: self.station.into_bytes(),
            worker: self.worker.into_bytes(),
            endpoint: self.endpoint.into_bytes(),
            generation: self.generation,
            downlink: self.downlink,
            uplink: self.uplink,
            rate: self.rate,
            expires: self.expires,
        }
    }
    pub fn offer(&self, control: &impl AsFd) -> io::Result<Offer> {
        sdk()?.offer(control.as_fd(), &self.record()).map(Offer)
    }
}

pub struct Offer(shared::Offer);
impl Offer {
    pub fn confirm(self) -> io::Result<(Worker, Audio)> {
        self.0.confirm().map(|(pump, audio)| (Worker(pump), audio))
    }
}

pub struct Worker(shared::Pump);
impl Worker {
    pub fn accept_offer(control: &impl AsFd, grant: Grant) -> io::Result<(Self, Audio)> {
        sdk()?
            .accept_offer(control.as_fd(), &grant.record())
            .map(|(pump, audio)| (Self(pump), audio))
    }

    /// Preserve Phone's existing cadence and terminate on failure or retirement.
    pub async fn run(mut self) -> io::Result<()> {
        loop {
            self.0.turn(now_ns())?;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    pub fn events(&mut self) -> io::Result<shared::Events> {
        self.0.open_events()
    }
    pub fn scheduled_sender(&mut self) -> io::Result<shared::ScheduledSend> {
        self.0.open_scheduled_send()
    }
    pub fn scheduled_receiver(&mut self) -> io::Result<shared::ScheduledReceive> {
        self.0.open_scheduled_receive()
    }
}

pub use shared::{
    Events, ScheduledReceive as ScheduledReceiver, ScheduledSend as ScheduledSender, Span,
};
