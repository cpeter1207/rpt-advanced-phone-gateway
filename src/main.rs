//! Single authenticated registration owner for an inherited Unix control stream.
//! Optional origination is scoped to the same station, protocol and registration.
mod account_claim;
mod dial;
mod registration;

use nix::unistd::User;
use registration::{Action, Grant, Mode, Registration};
use rptadv_private_phone_host::{
    Error,
    phone::{PreparedAccount, Protocol},
    selection::{NativePaths, PhoneHost},
};
use rptadv_station_ipc::Channel;
use serde_json::json;
use std::{
    env,
    os::{
        fd::AsFd,
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixDatagram, UnixStream},
        },
    },
    path::Path,
    process::ExitCode,
    sync::Arc,
    time::Duration,
};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

/// One account, with room for a base64-encoded 4096-byte credential.
type Control = Channel<8192>;
const EXCHANGE: Duration = Duration::from_secs(1);
const RENEWAL: Duration = Duration::from_secs(15);

/// Inherit the accepted connection only. The service supplies all three arguments,
/// independently of the peer. Never include received input in process output.
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    if run().await.is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn run() -> Option<()> {
    let mut args = env::args_os().skip(1);
    let uid = User::from_name(args.next()?.to_str()?).ok()??.uid.as_raw();
    let directory = args.next()?;
    let sip = args.next()?;
    let sip = Path::new(&sip);
    sip.is_absolute().then_some(())?;
    let socket = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().ok()?);
    socket.set_nonblocking(true).ok()?;
    let stream = tokio::net::UnixStream::from_std(socket).ok()?;
    let (mut control, grant, account, mode) =
        timeout(EXCHANGE, authorize(stream, uid)).await.ok()??;
    rpt_advanced_phone_gateway::pcm::sdk().ok()?;
    let mut claim = match account_claim::AccountClaim::acquire(grant.account_id) {
        Ok(claim) => claim,
        Err(error) => {
            refuse_claim(&mut control, &grant, error).await;
            return None;
        }
    };
    let mut calls = dial::Calls::new(account.protocol());
    let incoming = if matches!(mode, Mode::Incoming(_) | Mode::Bidirectional) {
        calls.listen(if mode == Mode::Bidirectional { 8 } else { 1 })
    } else {
        Arc::new(drop)
    };
    let host = Arc::new(PhoneHost::new(
        NativePaths::installed(Path::new(&directory), sip),
        incoming,
    ));
    let bidirectional_sip = mode == Mode::Bidirectional && account.protocol() == Protocol::Sip;
    claim.activating();
    if !select(&host, vec![account]).await.ok()? {
        // Only a confirmed reversal releases the ticket. A failed or interrupted
        // reversal still closes the channel without a terminal receipt.
        if !bidirectional_sip {
            return None;
        }
        calls.stop().await;
        retire(&host, &mut claim)?;
        drop(claim);
        reply(&mut control, &grant, "registration_rejected").await?;
        return None;
    }

    // Every exit from the lease, including a truncated frame, converges on
    // real provider withdrawal. No terminal receipt precedes worker retirement.
    let requested = lease(&mut control, &host, &grant, mode, &mut calls).await;
    calls.stop().await;
    select(&host, vec![]).await.ok()?.then_some(())?;
    retire(&host, &mut claim)?;
    requested?;
    reply(&mut control, &grant, "withdrawn").await
}

fn retire(host: &PhoneHost, claim: &mut account_claim::AccountClaim) -> Option<()> {
    host.stop_within(Duration::from_secs(2))
        .ok()?
        .then_some(())?;
    claim.retired();
    Some(())
}

/// Authenticate before parsing, then require a fresh worker incarnation. The
/// private frame is wiped before the native worker starts.
async fn authorize(
    stream: tokio::net::UnixStream,
    uid: u32,
) -> Option<(Control, Grant, PreparedAccount, Mode)> {
    let mut control = Control::negotiate(stream, uid).await.ok()?;
    let worker = Uuid::new_v4();
    control.send(&json!({"worker":worker})).await.ok()?;
    let frame = control.receive_bytes().await.ok()?;
    let (grant, account, mode) = Registration::decode(&frame, worker)?;
    Some((control, grant, account, mode))
}

/// Send from the control task itself. A stalled or stopped worker must
/// never have a separate timer still claiming progress on its behalf.
fn watchdog(starting: bool) -> std::io::Result<()> {
    let Some(path) = env::var_os("NOTIFY_SOCKET") else {
        return Ok(());
    };
    let target = match path.as_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(path)?,
    };
    let message: &[u8] = if starting {
        b"READY=1\nWATCHDOG=1"
    } else {
        b"WATCHDOG=1"
    };
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    socket.send_to_addr(message, &target)?;
    Ok(())
}

/// The station must keep confirming this exact grant. A stale identity, lost
/// registration or stalled station revokes it without admitting another effect.
async fn lease(
    control: &mut Control,
    host: &Arc<PhoneHost>,
    grant: &Grant,
    mode: Mode,
    calls: &mut dial::Calls,
) -> Option<()> {
    let mut observe = true;
    let mut starting = true;
    while host.observe(
        grant.port_id.as_bytes(),
        grant.account_id.as_bytes(),
        grant.generation,
    ) == Ok(2)
    {
        watchdog(starting).ok()?;
        starting = false;
        if observe {
            reply(control, grant, "registered").await?;
        }
        let frame = timeout(RENEWAL, control.receive_bytes()).await.ok()?.ok()?;
        calls.expire();
        observe = match (grant.command(&frame)?, mode) {
            (Action::Observe, _) => true,
            (Action::Withdraw, _) => return Some(()),
            (Action::Dial(request), Mode::Outbound | Mode::ConcurrentSip | Mode::Bidirectional) => {
                calls
                    .start(
                        control,
                        host,
                        grant,
                        request,
                        matches!(mode, Mode::ConcurrentSip | Mode::Bidirectional),
                    )
                    .await?;
                false
            }
            (Action::Advance(request), Mode::ConcurrentSip | Mode::Bidirectional) => {
                calls.advance(control, grant, request).await?;
                false
            }
            (Action::Policy(policy), Mode::Bidirectional) => {
                let changed = match host.prepare_gateway_policy(
                    grant.account_id,
                    grant.generation,
                    policy.jitter_ms,
                ) {
                    Ok(ticket) => apply_selection(host, ticket).await.ok()?,
                    Err(_) => false,
                };
                reply(
                    control,
                    grant,
                    if changed {
                        "policy_applied"
                    } else {
                        "policy_rejected"
                    },
                )
                .await?;
                false
            }
            (Action::Poll(endpoint), mode @ (Mode::Incoming(_) | Mode::Bidirectional)) => {
                let limit = if let Mode::Incoming(limit) = mode {
                    Some(limit)
                } else {
                    None
                };
                calls.offer(control, grant, endpoint, limit).await?;
                false
            }
            _ => return None,
        };
    }
    None
}

async fn refuse_claim(control: &mut Control, grant: &Grant, error: std::io::Error) {
    if error.kind() == std::io::ErrorKind::WouldBlock {
        let _ = reply(control, grant, "busy").await;
    }
}

async fn reply(control: &mut Control, grant: &Grant, state: &str) -> Option<()> {
    timeout(
        EXCHANGE,
        control.send(&json!({"grant":grant,"state":state})),
    )
    .await
    .ok()?
    .ok()
}

/// Retain the exact owner ticket while its bounded native operation is in
/// flight. Restore the old selection before releasing a failed transition.
async fn select(host: &PhoneHost, rows: Vec<PreparedAccount>) -> Result<bool, Error> {
    let ticket = host.prepare(rows)?;
    apply_selection(host, ticket).await
}

async fn apply_selection(host: &PhoneHost, ticket: usize) -> Result<bool, Error> {
    let committed = drive(host, ticket, false).await.is_ok();
    if !committed {
        drive(host, ticket, true).await?;
    }
    host.release(ticket)?;
    Ok(committed)
}

async fn drive(host: &PhoneHost, ticket: usize, reverse: bool) -> Result<(), Error> {
    while !host.drive(ticket, reverse)? {
        sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
