//! Run the actual worker as a separate process over one inherited Unix stream.
#[path = "../rust/private-phone-host/tests/support/authentication.rs"]
mod authentication;
#[path = "../rust/private-phone-host/tests/support/sip_digest.rs"]
mod digest;
#[path = "worker/iax_offers.rs"]
mod iax_offers;
#[path = "worker/incoming.rs"]
mod offers;
#[path = "worker/pending.rs"]
mod pending;
#[path = "../rust/private-phone-host/tests/support/sip_registrar.rs"]
mod registrar;
use base64::{Engine, engine::general_purpose::STANDARD};
use nix::unistd::{Uid, User};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::UdpSocket,
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    time::Duration,
};
use uuid::Uuid;

fn launch(peer: &str) -> (Child, UnixStream) {
    launch_service(peer, None)
}

fn launch_service(peer: &str, notify: Option<&str>) -> (Child, UnixStream) {
    let sip = std::env::var_os("RPTADV_SIP_TEST_PROVIDER").expect("explicit SIP test provider");
    launch_with_sip(peer, notify, &sip)
}

fn launch_with_sip(peer: &str, notify: Option<&str>, sip: &std::ffi::OsStr) -> (Child, UnixStream) {
    let (station, endpoint) = UnixStream::pair().unwrap();
    station
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let executable = std::env::var_os("PHONE_WORKER_UNDER_TEST")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_rpt-advanced-phone-gateway").into());
    let mut command = Command::new(executable);
    command.env_remove("NOTIFY_SOCKET");
    if let Some(address) = notify {
        command.env("NOTIFY_SOCKET", address);
    }
    let child = command
        .args([peer, &std::env::var("RPT_ADVANCED_LIBDIR").unwrap()])
        .arg(sip)
        .stdin(OwnedFd::from(endpoint))
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    (child, station)
}

fn send(station: &mut UnixStream, body: &[u8]) {
    station
        .write_all(&(body.len() as u32).to_be_bytes())
        .unwrap();
    station.write_all(body).unwrap();
}

fn receive(station: &mut UnixStream) -> Value {
    let mut prefix = [0; 4];
    station.read_exact(&mut prefix).unwrap();
    let n = u32::from_be_bytes(prefix);
    assert!((1..=8192).contains(&n));
    let mut bytes = vec![0; n as usize];
    station.read_exact(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn current_user() -> String {
    User::from_uid(Uid::current()).unwrap().unwrap().name
}

fn negotiate() -> (Child, UnixStream, Value) {
    negotiate_service(None)
}

fn negotiate_service(notify: Option<&str>) -> (Child, UnixStream, Value) {
    let (worker, mut station) = launch_service(&current_user(), notify);
    send(&mut station, br#"{"versions":[1]}"#);
    assert_eq!(receive(&mut station), json!({"version":1}));
    let welcome = receive(&mut station);
    let id: Uuid = serde_json::from_value(welcome["worker"].clone()).unwrap();
    assert!(!id.is_nil());
    (
        worker,
        station,
        json!({
            "worker":id, "station":Uuid::new_v4(), "port_id":Uuid::new_v4(),
            "account_id":Uuid::new_v4(), "generation":7, "request_id":Uuid::new_v4()
        }),
    )
}

fn registration(grant: &Value, port: u16) -> Value {
    json!({"op":"register","grant":grant, "account":{
        "protocol":"sip","server":"127.0.0.1","port":port,"username":"desk",
        "credential_b64":STANDARD.encode("fixture-only"),"jitter_ms":[20,40,100]
    }})
}

fn command(station: &mut UnixStream, body: Value) {
    send(station, &serde_json::to_vec(&body).unwrap());
}

fn finish(worker: Child, success: bool) {
    let output = worker.wait_with_output().unwrap();
    assert_eq!(output.status.success(), success);
    assert!(output.stdout.is_empty());
    for secret in [
        String::from("fixture-only"),
        STANDARD.encode("fixture-only"),
    ] {
        assert!(!String::from_utf8_lossy(&output.stderr).contains(&secret));
    }
}

#[test]
fn relative_sip_provider_is_rejected_before_station_handshake() {
    let (worker, _station) = launch_with_sip(
        &current_user(),
        None,
        std::ffi::OsStr::new("librptadv_sip_adapter.so.2"),
    );
    finish(worker, false);
}

#[test]
fn activation_requires_a_matching_preconnected_station_and_valid_protocol() {
    let other = if Uid::current().is_root() {
        "nobody"
    } else {
        "root"
    };
    let (worker, _peer) = launch(other);
    finish(worker, false);
    for frame in [
        br#"{"versions":[2]}"#.as_slice(),
        br#"{"versions":[1],"versions":[2]}"#,
        b"",
    ] {
        let (worker, mut station) = launch(&current_user());
        send(&mut station, frame);
        finish(worker, false);
    }
    let (worker, mut station) = launch(&current_user());
    station.write_all(&8193u32.to_be_bytes()).unwrap();
    finish(worker, false);
}

#[test]
fn stale_replayed_and_malformed_registrations_open_no_socket() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let (previous, first, prior) = negotiate();
    drop(first);
    finish(previous, false);
    for field in [
        "worker",
        "station",
        "request_id",
        "op",
        "credential_b64",
        "array",
        "account_array",
        "protocol",
        "duplicate",
        "unknown",
        "generation",
    ] {
        let (worker, mut station, grant) = negotiate();
        let mut body = registration(&grant, server.local_addr().unwrap().port());
        match field {
            "worker" => body["grant"]["worker"] = prior["worker"].clone(),
            "station" | "request_id" => body["grant"][field] = json!(Uuid::nil()),
            "op" => body[field] = json!("dial"),
            "credential_b64" => body["account"][field] = json!("!"),
            "protocol" => body["account"]["protocol"] = json!("unknown"),
            "array" => body = json!([]),
            "account_array" => body["account"] = json!([]),
            "unknown" => body[field] = json!(true),
            "generation" => body["grant"][field] = json!(0),
            _ => {}
        }
        if field == "duplicate" {
            let duplicate = body.to_string().replacen('{', r#"{"op":"register","#, 1);
            send(&mut station, duplicate.as_bytes());
        } else {
            command(&mut station, body);
        }
        finish(worker, false);
        assert!(server.recv(&mut [0; 16]).is_err());
    }
}

#[test]
fn watchdog_reports_only_a_live_registration_and_stops_with_the_worker() {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixDatagram},
    };
    for mode in ["file", "abstract", "stopped"] {
        let abstract_name = mode != "file";
        let unique = Uuid::new_v4().to_string();
        let path = std::env::temp_dir().join(&unique);
        let (address, listener) = if abstract_name {
            (
                format!("@{unique}"),
                UnixDatagram::bind_addr(
                    &SocketAddr::from_abstract_name(unique.as_bytes()).unwrap(),
                )
                .unwrap(),
            )
        } else {
            (
                path.to_str().unwrap().to_owned(),
                UnixDatagram::bind(&path).unwrap(),
            )
        };
        listener
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let (mut worker, mut station, grant) = negotiate_service(Some(&address));
        command(
            &mut station,
            registration(&grant, server.local_addr().unwrap().port()),
        );
        let mut input = [0; 8192];
        let (initial, source) = registrar::receive_register(&server, &mut input).unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.recv(&mut input).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        listener.set_nonblocking(false).unwrap();
        authentication::authenticate(&server, &initial, source, &mut input, None);
        let receipt = json!({"state":"registered","grant":grant});
        for expected in ["READY=1\nWATCHDOG=1", "WATCHDOG=1"] {
            assert_eq!(receive(&mut station), receipt);
            let n = listener.recv(&mut input).unwrap();
            assert_eq!(&input[..n], expected.as_bytes());
            if expected.starts_with("READY") {
                command(&mut station, json!({"op":"observe","grant":grant}));
            }
        }
        if mode != "stopped" {
            command(&mut station, json!({"op":"withdraw","grant":grant}));
            confirm_release(&server, source);
            assert_eq!(
                receive(&mut station),
                json!({"state":"withdrawn","grant":grant})
            );
            finish(worker, true);
            if !abstract_name {
                std::fs::remove_file(path).unwrap();
            }
            continue;
        }
        // Stop only this fixture's child. Always reap it before assertions.
        listener
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let body = serde_json::to_vec(&json!({"op":"observe","grant":grant})).unwrap();
        // SAFETY: the unreaped child owns this positive PID.
        let signal = unsafe { nix::libc::kill(worker.id() as i32, nix::libc::SIGSTOP) };
        let probe = station
            .write_all(&(body.len() as u32).to_be_bytes())
            .and_then(|()| station.write_all(&body));
        let heartbeat = listener.recv(&mut input);
        worker.kill().unwrap();
        finish(worker, false);
        assert_eq!(signal, 0);
        probe.unwrap();
        assert_eq!(
            heartbeat.unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

fn confirm_release(server: &UdpSocket, source: std::net::SocketAddr) {
    let (release, original) = registrar::receive_register(server, &mut [0; 8192]).unwrap();
    assert_eq!(source, original);
    assert_eq!(registrar::header(&release, "Expires"), "0");
    server
        .send_to(registrar::response(&release, 200, false).as_bytes(), source)
        .unwrap();
}

#[test]
fn the_exact_authenticated_socket_is_withdrawn_on_request_disconnect_or_revocation() {
    use registrar::receive_register;
    for ending in ["withdraw", "disconnect", "stale", "array", "grant_array"] {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let (worker, mut station, grant) = negotiate();
        command(
            &mut station,
            registration(&grant, server.local_addr().unwrap().port()),
        );
        let mut input = [0; 8192];
        let (initial, source) = receive_register(&server, &mut input).unwrap();
        assert!(initial.starts_with("REGISTER "));
        authentication::authenticate(&server, &initial, source, &mut input, None);
        let receipt = json!({"state":"registered","grant":grant});
        assert_eq!(receive(&mut station), receipt);
        command(&mut station, json!({"op":"observe","grant":grant}));
        assert_eq!(receive(&mut station), receipt);
        let mut end = json!({"op":"withdraw","grant":grant});
        match ending {
            "disconnect" => station.shutdown(std::net::Shutdown::Both).unwrap(),
            "array" => command(&mut station, json!([])),
            "grant_array" => command(&mut station, json!({"op":"observe","grant":[]})),
            "stale" => {
                end["grant"]["generation"] = json!(8);
                command(&mut station, end);
            }
            _ => command(&mut station, end),
        }
        confirm_release(&server, source);
        if ending == "withdraw" {
            assert_eq!(
                receive(&mut station),
                json!({"state":"withdrawn","grant":grant})
            );
        }
        finish(worker, ending == "withdraw");
    }
}

#[path = "../rust/private-phone-host/tests/support/pbx.rs"]
mod pbx;

#[test]
fn iax_registration_observes_native_ack_before_shutdown() {
    let (_pbx, port) = pbx::echo_pbx();
    let (worker, mut station, grant) = negotiate();
    let mut body = registration(&grant, port);
    body["account"]["protocol"] = json!("iax2");
    body["account"]["username"] = json!("club-account");
    body["account"]["jitter_ms"] = json!([30, 85, 140]);
    command(&mut station, body);
    assert_eq!(
        receive(&mut station),
        json!({"state":"registered","grant":grant})
    );
    command(&mut station, json!({"op":"withdraw","grant":grant}));
    assert_eq!(
        receive(&mut station),
        json!({"state":"withdrawn","grant":grant})
    );
    finish(worker, true);
}

#[test]
fn only_the_iax_trial_can_exchange_echo_media_and_completed_digits() {
    use rpt_advanced_phone_gateway::pcm::{Event, Kind, now_ns};
    let (_pbx, port) = pbx::echo_pbx();
    let (worker, mut station, grant) = negotiate();
    let mut body = registration(&grant, port);
    body["op"] = json!("register_outbound_iax2");
    body["account"]["protocol"] = json!("iax2");
    body["account"]["username"] = json!("club-account");
    body["account"]["jitter_ms"] = json!([30, 85, 140]);
    command(&mut station, body);
    assert_eq!(
        receive(&mut station),
        json!({"state":"registered","grant":grant})
    );
    let endpoint = Uuid::new_v4();
    let monitor = Uuid::new_v4();
    let expires = now_ns() + 20_000_000_000;
    command(
        &mut station,
        json!({"grant":grant,"op":{"dial":{"sequence":1,"destination":"999","endpoint":endpoint,"progress":monitor,"expires":expires}}}),
    );
    let _pending = provisional(&mut station, &grant, monitor, expires);
    let peer = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let (mut pump, mut audio) =
        answered_attachment(&mut station, &grant, endpoint, expires, peer, 0);
    let mut events = pump.events().unwrap();
    let mut incoming = pump.scheduled_receiver().unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let task = tokio::spawn(pump.run());
            let pcm: [f32; 160] = std::array::from_fn(|i| if i % 32 < 16 { 0.25 } else { -0.25 });
            let mut accepted = 0;
            let mut echoed = 0;
            let mut digit_ack = false;
            let mut digit_sent = false;
            let mut digit_echo = false;
            for index in 0..180 {
                let now = now_ns();
                assert!(audio.publish(now, index * 160, now + 190_000_000, &pcm));
                if !digit_sent && echoed >= 320 {
                    assert!(
                        events
                            .send(
                                now,
                                Event {
                                    kind: Kind::Digit(b'5'),
                                    token: 1,
                                    expires: now + 180_000_000
                                }
                            )
                            .unwrap()
                    );
                    digit_sent = true;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                while let Some(event) = events.receive(now_ns()).unwrap() {
                    match event.kind {
                        Kind::Audio(true) => accepted += 1,
                        Kind::DigitReceipt(true) => {
                            assert_eq!(event.token, 1);
                            digit_ack = true;
                        }
                        Kind::Digit(b'5') => {
                            assert!(!digit_echo);
                            digit_echo = true;
                        }
                        _ => panic!("unexpected IAX acknowledgment"),
                    }
                }
                while let Some((_, packet)) = incoming.receive(now_ns()).unwrap() {
                    if packet.samples.iter().any(|sample| sample.abs() > 0.01) {
                        echoed += packet.samples.len();
                    }
                }
                if digit_echo && digit_ack && accepted >= 2 {
                    break;
                }
            }
            assert!(
                accepted >= 2 && echoed >= 320 && digit_ack && digit_echo,
                "accepted={accepted} echoed={echoed} ack={digit_ack} digit={digit_echo}"
            );
            drop(audio);
            assert!(
                tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .is_err()
            );
        });
    command(&mut station, json!({"op":"withdraw","grant":grant}));
    assert_eq!(
        receive(&mut station),
        json!({"state":"withdrawn","grant":grant})
    );
    finish(worker, true);
}

#[test]
fn rejected_registration_returns_no_success_receipt() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let (worker, mut station, grant) = negotiate();
    command(
        &mut station,
        registration(&grant, server.local_addr().unwrap().port()),
    );
    let mut input = [0; 8192];
    let (request, source) = registrar::receive_register(&server, &mut input).unwrap();
    server
        .send_to(registrar::response(&request, 403, false).as_bytes(), source)
        .unwrap();
    assert_eq!(station.read(&mut input).unwrap(), 0);
    finish(worker, false);
}

#[test]
fn bidirectional_sip_rejection_reports_the_retired_grant_and_never_registers() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let (worker, mut station, grant) = negotiate();
    let mut body = registration(&grant, server.local_addr().unwrap().port());
    body["op"] = json!("register_bidirectional");
    command(&mut station, body);
    let mut input = [0; 8192];
    let (request, source) = registrar::receive_register(&server, &mut input).unwrap();
    server
        .send_to(registrar::response(&request, 401, true).as_bytes(), source)
        .unwrap();
    let (authenticated, peer) = registrar::receive_register(&server, &mut input).unwrap();
    assert_eq!(peer, source);
    digest::check(registrar::header(&authenticated, "Authorization"));
    server
        .send_to(
            registrar::response(&authenticated, 403, false).as_bytes(),
            source,
        )
        .unwrap();
    assert_eq!(
        receive(&mut station),
        json!({"grant":grant,"state":"registration_rejected"})
    );
    assert_eq!(station.read(&mut input).unwrap(), 0);
    finish(worker, false);
}

fn provisional(
    station: &mut UnixStream,
    grant: &Value,
    endpoint: Uuid,
    expires: u64,
) -> (
    rpt_advanced_phone_gateway::pcm::Worker,
    rpt_advanced_phone_gateway::pcm::Audio,
) {
    progress_attachment(station, grant, endpoint, expires, 1)
}

fn progress_attachment(
    station: &mut UnixStream,
    grant: &Value,
    endpoint: Uuid,
    expires: u64,
    sequence: u64,
) -> (
    rpt_advanced_phone_gateway::pcm::Worker,
    rpt_advanced_phone_gateway::pcm::Audio,
) {
    let mut response =
        json!({"state":"provisional","endpoint":endpoint,"sequence":sequence,"grant":grant});
    assert_eq!(receive(station), response);
    let offer = rpt_advanced_phone_gateway::pcm::Grant {
        station: serde_json::from_value(grant["station"].clone()).unwrap(),
        worker: serde_json::from_value(grant["worker"].clone()).unwrap(),
        endpoint,
        generation: sequence,
        rate: 8000,
        expires,
        downlink: 0,
        uplink: 0,
    }
    .offer(&*station)
    .unwrap();
    response["state"] = json!("attached");
    assert_eq!(receive(station), response);
    offer.confirm().unwrap()
}

#[test]
fn only_a_current_dial_grant_can_establish_a_real_sip_leg() {
    use registrar::{receive_register, response};
    for ending in [
        "refused",
        "expired",
        "excessive",
        "nil",
        "unselected",
        "same",
        "nil_monitor",
        "cancel",
    ] {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let (worker, mut station, grant) = negotiate();
        let authority = server.local_addr().unwrap();
        let mut body = registration(&grant, authority.port());
        if ending != "unselected" {
            body["op"] = json!("register_outbound_sip");
        }
        command(&mut station, body);
        let mut input = [0; 8192];
        let (initial, source) = receive_register(&server, &mut input).unwrap();
        authentication::authenticate(&server, &initial, source, &mut input, None);
        assert_eq!(
            receive(&mut station),
            json!({"state":"registered","grant":grant})
        );
        let endpoint = if ending == "nil" {
            Uuid::nil()
        } else {
            Uuid::new_v4()
        };
        let expires = match ending {
            "expired" => 0,
            "excessive" => u64::MAX,
            _ => rpt_advanced_phone_gateway::pcm::now_ns() + 15_000_000_000,
        };
        let monitor = match ending {
            "same" => endpoint,
            "nil_monitor" => Uuid::nil(),
            _ => Uuid::new_v4(),
        };
        let dial = json!({"op":{"dial":{"endpoint":endpoint,"progress":monitor,"sequence":1,"expires":expires,"destination":"741"}},"grant":grant});
        command(&mut station, dial.clone());
        if matches!(ending, "refused" | "cancel") {
            let early = provisional(&mut station, &grant, monitor, expires);
            let (invite, address) = receive_register(&server, &mut input).unwrap();
            assert_eq!(address, source);
            assert!(invite.starts_with("INVITE sip:741@"));
            let mut result =
                json!({"grant":grant,"endpoint":endpoint,"sequence":1,"state":"refused"});
            let code = if ending == "cancel" {
                server
                    .send_to(response(&invite, 100, false).as_bytes(), source)
                    .unwrap();
                drop(early);
                let (cancel, _) = receive_register(&server, &mut input).unwrap();
                assert!(cancel.starts_with("CANCEL "));
                server
                    .send_to(response(&cancel, 200, false).as_bytes(), source)
                    .unwrap();
                487
            } else {
                result["status"] = json!(486);
                486
            };
            server
                .send_to(response(&invite, code, false).as_bytes(), source)
                .unwrap();
            let (ack, _) = receive_register(&server, &mut input).unwrap();
            assert!(ack.starts_with("ACK "));
            assert_eq!(receive(&mut station), result);
            command(&mut station, dial);
        }
        let (withdraw, address) = receive_register(&server, &mut input).unwrap();
        assert_eq!(address, source);
        assert!(withdraw.starts_with("REGISTER "));
        assert_eq!(registrar::header(&withdraw, "Expires"), "0");
        server
            .send_to(response(&withdraw, 200, false).as_bytes(), source)
            .unwrap();
        finish(worker, false);
    }
}

#[test]
fn an_answered_native_peer_requires_both_matching_receipts_and_fresh_pcm() {
    for hangup in ["station", "remote"] {
        answered(hangup);
    }
}

async fn incoming(
    media: &UdpSocket,
    peer: u16,
    audio: &mut rpt_advanced_phone_gateway::pcm::Audio,
    ssrc: u32,
) {
    let mut packet = [0x99; 172];
    packet[..2].copy_from_slice(&[0x80, 0]);
    packet[8..12].copy_from_slice(&ssrc.to_be_bytes());
    for sequence in 1u16..=12 {
        packet[2..4].copy_from_slice(&sequence.to_be_bytes());
        packet[4..8].copy_from_slice(&(u32::from(sequence) * 160).to_be_bytes());
        media.send_to(&packet, ("127.0.0.1", peer)).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Some(block) = audio
            .receive(rpt_advanced_phone_gateway::pcm::now_ns())
            .unwrap()
        {
            assert!(block.samples().iter().any(|sample| *sample > 0.01));
            return;
        }
    }
    panic!("expected original RTP over the authorized attachment");
}

fn answered_attachment(
    station: &mut UnixStream,
    grant: &Value,
    endpoint: Uuid,
    expires: u64,
    authority: std::net::SocketAddr,
    digits: u32,
) -> (
    rpt_advanced_phone_gateway::pcm::Worker,
    rpt_advanced_phone_gateway::pcm::Audio,
) {
    let mut receipt = receive(station);
    assert!(receipt["call"].as_u64().unwrap() > 0);
    assert_eq!(
        receipt,
        json!({"grant":grant,"state":"answered","call":receipt["call"],"source":authority,"sequence":1,"endpoint":endpoint,"digits":digits})
    );
    let attachment = rpt_advanced_phone_gateway::pcm::Grant {
        station: serde_json::from_value(grant["station"].clone()).unwrap(),
        worker: serde_json::from_value(grant["worker"].clone()).unwrap(),
        endpoint,
        generation: 1,
        rate: 8000,
        expires,
        downlink: 0,
        uplink: 0,
    };
    let offer = attachment.offer(&*station).unwrap();
    receipt["state"] = json!("attached");
    assert_eq!(receive(station), receipt);
    offer.confirm().unwrap()
}

fn answered(hangup: &str) {
    use registrar::{receive_register, response};
    use rpt_advanced_phone_gateway::pcm::now_ns;
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let authority = server.local_addr().unwrap();
    let (worker, mut station, grant) = negotiate();
    let mut body = registration(&grant, authority.port());
    body["op"] = json!("register_outbound_sip");
    command(&mut station, body);
    let mut input = [0; 8192];
    let (initial, source) = receive_register(&server, &mut input).unwrap();
    authentication::authenticate(&server, &initial, source, &mut input, None);
    assert_eq!(
        receive(&mut station),
        json!({"state":"registered","grant":grant})
    );
    let media = UdpSocket::bind("127.0.0.1:0").unwrap();
    media
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let endpoint = Uuid::new_v4();
    let monitor = Uuid::new_v4();
    let expires = now_ns() + 20_000_000_000;
    command(
        &mut station,
        json!({"grant":grant,"op":{"dial":{"sequence":1,"destination":"741","endpoint":endpoint,"progress":monitor,"expires":expires}}}),
    );
    let (early, mut progress) = provisional(&mut station, &grant, monitor, expires);
    let (invite, address) = receive_register(&server, &mut input).unwrap();
    assert_eq!(source, address);
    assert!(invite.starts_with("INVITE sip:741@"));
    let peer: u16 = invite
        .lines()
        .find_map(|line| line.strip_prefix("m=audio "))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let mut sdp = format!(
        "v=0\r\no=fixture 1 1 IN IP4 127.0.0.1\r\ns=private\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\na=ptime:20\r\na=sendrecv\r\n",
        media.local_addr().unwrap().port()
    );
    let digits = if hangup == "station" {
        64
    } else {
        sdp = sdp.replace("RTP/AVP 0\r\n", "RTP/AVP 0 101\r\n").replace(
            "a=ptime:",
            "a=rtpmap:101 telephone-event/8000\r\na=fmtp:101 0-15\r\na=ptime:",
        );
        0
    };
    let answer=response(&invite,200,false).replace("Content-Length: 0\r\n\r\n",&format!("Contact: <sip:recipient@{authority}>\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{sdp}",sdp.len()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    if hangup == "station" {
        server
            .send_to(response(&invite, 180, false).as_bytes(), source)
            .unwrap();
        assert_eq!(
            receive(&mut station),
            json!({"grant":grant,"endpoint":endpoint,"sequence":1,"state":"ringing"})
        );
        server
            .send_to(
                answer
                    .replacen("SIP/2.0 200 ", "SIP/2.0 183 ", 1)
                    .as_bytes(),
                source,
            )
            .unwrap();
        runtime.block_on(async {
            tokio::spawn(early.run());
            incoming(&media, peer, &mut progress, 73).await;
        });
    }
    server.send_to(answer.as_bytes(), source).unwrap();
    let (ack, _) = receive_register(&server, &mut input).unwrap();
    assert!(ack.starts_with("ACK "));
    let (mut pump, mut audio) =
        answered_attachment(&mut station, &grant, endpoint, expires, authority, digits);
    let mut events = pump.events().unwrap();
    let competing = Uuid::new_v4();
    command(
        &mut station,
        json!({"grant":grant,"op":{"dial":{"sequence":2,"destination":"442","endpoint":competing,"progress":Uuid::new_v4(),"expires":expires}}}),
    );
    assert_eq!(
        receive(&mut station),
        json!({"grant":grant,"endpoint":competing,"sequence":2,"state":"refused"})
    );
    runtime.block_on(async {
        let task = tokio::spawn(pump.run());
        use rpt_advanced_phone_gateway::pcm::{Event,Kind};
        let expires=now_ns()+180_000_000;
        assert!(audio.publish(now_ns(), 0,expires, &[0.25; 160]));
        incoming(&media,peer,&mut audio,74).await;
        let (n, origin) = media.recv_from(&mut input).unwrap();
        assert_eq!((n, origin.port(), input[1] & 127), (172, peer, 0));
        assert!(input[12..n].iter().all(|b| *b >= 128 && *b < 240));
        assert_eq!(events.receive(now_ns()).unwrap(),Some(Event{kind:Kind::Audio(true),token:0,expires}));
        if digits==0 {
            let sent=Event{kind:Kind::Digit(b'5'),token:1,expires:now_ns()+190_000_000};
            assert!(events.send(now_ns(),sent).unwrap());
            let mut packet=[0x80,101,0,24,0,0,16,0,0,0,0,74,7,0x8c,0,160];
            let mut accepted=false;
            let mut observed=false;
            for index in 24..=33 {
                packet[3]=index;
                media.send_to(&packet,("127.0.0.1",peer)).unwrap();
                tokio::time::sleep(Duration::from_millis(12)).await;
                while let Some(event)=events.receive(now_ns()).unwrap(){
                    match event.kind {
                        Kind::Digit(b'7')=>{assert!(!observed);observed=true;}
                        Kind::DigitReceipt(true)=>{assert_eq!((event.token,event.expires),(sent.token,sent.expires));accepted=true;}
                        _=>panic!("unexpected signal"),
                    }
                }
            }
            assert!(accepted&&observed);
            let (n,origin)=media.recv_from(&mut input).unwrap();
            assert_eq!((n,origin.port(),input[1]&127,input[12]),(16,peer,101,5));
        }
        if hangup=="station"{
            drop(audio);
        }else{
            let bye=format!("BYE sip:desk@{source} SIP/2.0\r\nVia: SIP/2.0/UDP {authority};branch=z9hG4bK-remote;rport\r\nMax-Forwards: 70\r\nFrom: {}\r\nTo: {}\r\nCall-ID: {}\r\nCSeq: 2 BYE\r\nContent-Length: 0\r\n\r\n",registrar::header(&answer,"To"),registrar::header(&answer,"From"),registrar::header(&invite,"Call-ID"));
            server.send_to(bye.as_bytes(),source).unwrap();
            let (done,_)=receive_register(&server,&mut input).unwrap();
            assert!(done.starts_with("SIP/2.0 200"));
        }
        assert!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
    });
    if hangup == "station" {
        let (bye, _) = receive_register(&server, &mut input).unwrap();
        assert!(bye.starts_with("BYE "));
        server
            .send_to(response(&bye, 200, false).as_bytes(), source)
            .unwrap();
    }
    command(&mut station, json!({"op":"withdraw","grant":grant}));
    let (withdraw, _) = receive_register(&server, &mut input).unwrap();
    assert_eq!(registrar::header(&withdraw, "Expires"), "0");
    server
        .send_to(response(&withdraw, 200, false).as_bytes(), source)
        .unwrap();
    assert_eq!(
        receive(&mut station),
        json!({"state":"withdrawn","grant":grant})
    );
    finish(worker, true);
}
