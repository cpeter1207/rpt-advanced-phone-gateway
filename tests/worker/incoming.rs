//! The native SIP dialog remains unanswered until station authorization.
use super::*;
use registrar::{header, receive_register, response};
use rpt_advanced_phone_gateway::pcm::{Grant, now_ns};

#[path = "../../rust/private-phone-host/tests/support/sip_dialog.rs"]
mod sip_dialog;

#[test]
fn an_inbound_offer_requires_the_exact_station_decision_before_answer_or_media() {
    for action in [
        "decline",
        "stale",
        "unexpected",
        "accept",
        "cancelled",
        "late",
    ] {
        check_offer(action)
    }
}

#[test]
fn bidirectional_uses_one_registration_for_inbound_and_outbound() {
    check_offer("bidirectional");
}

fn check_offer(action: &str) {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let authority = server.local_addr().unwrap();
    let (worker, mut station, grant) = negotiate();
    let mut body = registration(&grant, authority.port());
    if action == "bidirectional" {
        body["op"] = json!("register_bidirectional");
    } else if action != "wrong_mode" {
        body["op"] = json!("register_incoming_sip");
    }
    command(&mut station, body);
    let mut input = [0u8; 8192];
    let (initial, source) = receive_register(&server, &mut input).unwrap();
    authentication::authenticate(&server, &initial, source, &mut input, None);
    assert_eq!(
        receive(&mut station),
        json!({"grant":grant,"state":"registered"})
    );
    if action == "bidirectional" {
        for (jitter, state) in [
            ([50, 20, 100], "policy_rejected"),
            ([25, 45, 110], "policy_applied"),
        ] {
            command(
                &mut station,
                json!({"grant":grant,"op":{"policy":{"jitter_ms":jitter}}}),
            );
            assert_eq!(receive(&mut station), json!({"grant":grant,"state":state}));
        }
    }
    if action == "wrong_mode" {
        command(
            &mut station,
            json!({"grant":grant,"op":{"poll":{"sequence":1,"endpoint":Uuid::new_v4(),"expires":now_ns()+20_000_000_000}}}),
        );
        confirm_release(&server, source);
        return finish(worker, false);
    }

    let media = UdpSocket::bind("127.0.0.1:0").unwrap();
    let body = format!(
        "v=0\r\no=test 1 1 IN IP4 127.0.0.1\r\ns=policy\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\na=ptime:20\r\na=sendrecv\r\n",
        media.local_addr().unwrap().port()
    );
    let mut sequence = 0;
    let limit = std::time::Instant::now() + Duration::from_secs(4);
    let (endpoint, expires, mut offer) = loop {
        assert!(std::time::Instant::now() < limit);
        let endpoint = Uuid::new_v4();
        let expires = now_ns()
            + if action == "late" {
                400_000_000
            } else {
                20_000_000_000
            };
        sequence += 1;
        command(
            &mut station,
            json!({"grant":grant,"op":{"poll":{"sequence":sequence,"endpoint":endpoint,"expires":expires}}}),
        );
        let receipt = receive(&mut station);
        if receipt["state"] == "offered" {
            assert!(sequence > 1);
            break (endpoint, expires, receipt);
        }
        assert_eq!(
            receipt,
            json!({"grant":grant,"state":"idle","endpoint":endpoint,"sequence":sequence})
        );
        if sequence == 1 {
            sip_dialog::sdp_request(
                &server,
                source,
                "INVITE",
                "<sip:desk@fixture.invalid>",
                &body,
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let call = offer["call"].as_u64().unwrap();
    assert!(call > 0);
    assert_eq!(
        offer,
        json!({"grant":grant,"state":"offered","endpoint":endpoint,"sequence":sequence,"call":call,"source":authority,"digits":64})
    );
    let attachment = Grant {
        station: serde_json::from_value(grant["station"].clone()).unwrap(),
        worker: serde_json::from_value(grant["worker"].clone()).unwrap(),
        endpoint,
        generation: sequence,
        rate: 8000,
        expires,
        downlink: 0,
        uplink: 0,
    };
    let pending = attachment.offer(&station).unwrap();
    offer["state"] = json!("attached");
    assert_eq!(receive(&mut station), offer);
    let (pump, mut audio) = pending.confirm().unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(70)))
        .unwrap();
    while let Ok((wire, _)) = receive_register(&server, &mut input) {
        assert!(wire.starts_with("SIP/2.0 1"), "unsolicited final reply");
    }
    server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let answered = action == "accept";
    let identity = if action == "stale" {
        Uuid::new_v4()
    } else {
        endpoint
    };
    let authorized = !matches!(action, "unexpected" | "stale");
    let decision = if action == "unexpected" {
        json!({"grant":grant,"op":"observe"})
    } else {
        json!({"grant":grant,"op":{"decision":{"sequence":sequence,"call":call,"endpoint":identity,"accept":!matches!(action,"decline"|"bidirectional")}}})
    };
    if action == "cancelled" {
        sip_dialog::transaction_request(
            &server,
            source,
            "CANCEL",
            "INVITE",
            "<sip:desk@fixture.invalid>",
            "",
        );
    } else {
        if action == "late" {
            std::thread::sleep(Duration::from_nanos(expires.saturating_sub(now_ns())));
        }
        command(&mut station, decision.clone());
    }
    let mut cancelled = false;
    let reply = loop {
        let (wire, from) = receive_register(&server, &mut input).unwrap();
        assert_eq!(from, source);
        if header(&wire, "CSeq") == "1 CANCEL" {
            assert!(wire.starts_with("SIP/2.0 200 "));
            cancelled = true;
            continue;
        }
        if !wire.starts_with("SIP/2.0 1") {
            break wire;
        }
    };
    let to = header(&reply, "To");
    if answered {
        assert!(reply.starts_with("SIP/2.0 200 "));
        station
            .set_read_timeout(Some(Duration::from_millis(70)))
            .unwrap();
        assert!(
            station.read(&mut [0; 1]).is_err(),
            "receipt before final ACK"
        );
        station
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        sip_dialog::sdp_request(&server, source, "ACK", to, "");
        offer["state"] = json!("answered");
        assert_eq!(receive(&mut station), offer);
        let port = reply
            .lines()
            .find_map(|s| s.strip_prefix("m=audio "))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let task = tokio::spawn(pump.run());
                incoming(&media, port, &mut audio, 91).await;
                drop(audio);
                assert!(
                    tokio::time::timeout(Duration::from_secs(2), task)
                        .await
                        .unwrap()
                        .unwrap()
                        .is_err()
                );
            });
        let (bye, _) = receive_register(&server, &mut input).unwrap();
        assert!(bye.starts_with("BYE "));
        server
            .send_to(response(&bye, 200, false).as_bytes(), source)
            .unwrap();
    } else {
        assert!(reply.starts_with("SIP/2.0 4"), "unapproved native answer");
        sip_dialog::transaction_request(&server, source, "ACK", "INVITE", to, "");
        if action == "cancelled" {
            if !cancelled {
                let (cancel, _) = receive_register(&server, &mut input).unwrap();
                assert_eq!(header(&cancel, "CSeq"), "1 CANCEL");
                assert!(cancel.starts_with("SIP/2.0 200 "));
            }
            command(&mut station, decision);
        }
        if authorized {
            offer["state"] = json!("declined");
            assert_eq!(receive(&mut station), offer);
        }
    }
    if action == "bidirectional" {
        let next = sequence + 1;
        let endpoint = Uuid::new_v4();
        let monitor = Uuid::new_v4();
        let expires = now_ns() + 15_000_000_000;
        command(
            &mut station,
            json!({"op":{"dial":{"endpoint":endpoint,"progress":monitor,"sequence":next,"expires":expires,"destination":"741"}},"grant":grant}),
        );
        let early = super::progress_attachment(&mut station, &grant, monitor, expires, next);
        let (invite, address) = receive_register(&server, &mut input).unwrap();
        assert_eq!(address, source);
        assert!(invite.starts_with("INVITE sip:741@"));
        server
            .send_to(response(&invite, 486, false).as_bytes(), source)
            .unwrap();
        let (ack, _) = receive_register(&server, &mut input).unwrap();
        assert!(ack.starts_with("ACK "));
        await_refused(&mut station, &grant, endpoint, next);
        drop(early);
        command(&mut station, json!({"grant":grant,"op":"observe"}));
        assert_eq!(
            receive(&mut station),
            json!({"grant":grant,"state":"registered"})
        );
    }
    if authorized {
        command(&mut station, json!({"grant":grant,"op":"withdraw"}));
    }
    let (withdraw, _) = receive_register(&server, &mut input).unwrap();
    assert_eq!(header(&withdraw, "Expires"), "0");
    server
        .send_to(response(&withdraw, 200, false).as_bytes(), source)
        .unwrap();
    if authorized {
        assert_eq!(
            receive(&mut station),
            json!({"grant":grant,"state":"withdrawn"})
        );
    }
    finish(worker, authorized);
}

#[test]
fn registration_only_never_allows_a_station_offer_poll() {
    check_offer("wrong_mode");
}

#[test]
fn bidirectional_accounts_route_independently_for_one_station() {
    let station_identity = Uuid::new_v4();
    let registered = || {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let (worker, mut station, mut grant) = negotiate();
        grant["station"] = json!(station_identity);
        let mut body = registration(&grant, server.local_addr().unwrap().port());
        body["op"] = json!("register_bidirectional");
        command(&mut station, body);
        let mut input = [0; 8192];
        let (initial, source) = receive_register(&server, &mut input).unwrap();
        assert!(initial.starts_with("REGISTER "));
        authentication::authenticate(&server, &initial, source, &mut input, None);
        assert_eq!(
            receive(&mut station),
            json!({"grant":grant,"state":"registered"})
        );
        (worker, station, grant, server, source)
    };
    let (first, mut first_control, first_grant, first_server, first_source) = registered();
    let (second, mut second_control, second_grant, second_server, second_source) = registered();
    assert_ne!(first_grant["account_id"], second_grant["account_id"]);
    assert_ne!(first_grant["port_id"], second_grant["port_id"]);
    assert_ne!(first_grant["worker"], second_grant["worker"]);

    let endpoint = Uuid::new_v4();
    let monitor = Uuid::new_v4();
    let expires = now_ns() + 15_000_000_000;
    command(
        &mut second_control,
        json!({"op":{"dial":{"endpoint":endpoint,"progress":monitor,"sequence":1,"expires":expires,"destination":"742"}},"grant":second_grant}),
    );
    let early = super::provisional(&mut second_control, &second_grant, monitor, expires);
    let mut input = [0; 8192];
    let (invite, source) = receive_register(&second_server, &mut input).unwrap();
    assert_eq!(source, second_source);
    assert!(invite.starts_with("INVITE sip:742@"));
    second_server
        .send_to(response(&invite, 486, false).as_bytes(), source)
        .unwrap();
    assert!(
        receive_register(&second_server, &mut input)
            .unwrap()
            .0
            .starts_with("ACK ")
    );
    await_refused(&mut second_control, &second_grant, endpoint, 1);
    drop(early);

    first_server
        .set_read_timeout(Some(Duration::from_millis(70)))
        .unwrap();
    let observation = std::time::Instant::now() + Duration::from_millis(150);
    while std::time::Instant::now() < observation {
        let Ok((wire, from)) = receive_register(&first_server, &mut input) else {
            break;
        };
        assert_eq!(from, first_source);
        assert!(
            wire.starts_with("OPTIONS "),
            "unexpected call or registration on the first account"
        );
        first_server
            .send_to(response(&wire, 200, false).as_bytes(), from)
            .unwrap();
    }
    first_server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    command(
        &mut first_control,
        json!({"grant":first_grant,"op":"observe"}),
    );
    assert_eq!(
        receive(&mut first_control),
        json!({"grant":first_grant,"state":"registered"})
    );
    for (worker, mut station, grant, server, source) in [
        (
            first,
            first_control,
            first_grant,
            first_server,
            first_source,
        ),
        (
            second,
            second_control,
            second_grant,
            second_server,
            second_source,
        ),
    ] {
        command(&mut station, json!({"grant":grant,"op":"withdraw"}));
        confirm_release(&server, source);
        assert_eq!(
            receive(&mut station),
            json!({"grant":grant,"state":"withdrawn"})
        );
        finish(worker, true);
    }
}

fn await_refused(station: &mut UnixStream, grant: &Value, endpoint: Uuid, sequence: u64) {
    let until = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        assert!(std::time::Instant::now() < until, "dial did not retire");
        command(
            station,
            json!({"grant":grant,"op":{"advance":{"sequence":sequence,"endpoint":endpoint,"cancel":false}}}),
        );
        let receipt = receive(station);
        if receipt["state"] == "refused" {
            assert_eq!(
                receipt,
                json!({"grant":grant,"endpoint":endpoint,"sequence":sequence,"state":"refused","status":486})
            );
            break;
        }
        assert_eq!(
            receipt,
            json!({"grant":grant,"endpoint":endpoint,"sequence":sequence,"state":"pending"})
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn account_lock_survives_ambiguous_disconnect_and_excludes_new_generation_until_exit() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let port = server.local_addr().unwrap().port();
    let (old, mut old_control, old_grant) = negotiate();
    let mut old_body = registration(&old_grant, port);
    old_body["op"] = json!("register_bidirectional");
    command(&mut old_control, old_body);
    let mut input = [0; 8192];
    let (register, old_source) = receive_register(&server, &mut input).unwrap();
    authentication::authenticate(&server, &register, old_source, &mut input, None);
    assert_eq!(
        receive(&mut old_control),
        json!({"grant":old_grant,"state":"registered"})
    );

    let proc = std::path::PathBuf::from(format!("/proc/{}", old.id()));
    let lock = std::fs::read_dir(proc.join("fd"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            std::fs::read_link(entry.path()).is_ok_and(|target| {
                target == std::path::Path::new("/run/rpt-advanced-phone/owners.lock")
            })
        })
        .expect("worker owns the fixed-inode lease");
    let info = std::fs::read_to_string(proc.join("fdinfo").join(lock.file_name())).unwrap();
    let flags = info
        .lines()
        .find_map(|line| line.strip_prefix("flags:"))
        .map(|value| u32::from_str_radix(value.trim(), 8).unwrap())
        .unwrap();
    assert_ne!(flags & nix::libc::O_CLOEXEC as u32, 0);

    // A stopped worker cannot process EOF, but still owns its native lease.
    assert!(
        Command::new("kill")
            .args(["-STOP", &old.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    drop(old_control);
    let next_registration = |mut station: UnixStream, mut grant: Value| {
        grant["port_id"] = old_grant["port_id"].clone();
        grant["account_id"] = old_grant["account_id"].clone();
        grant["generation"] = json!(8);
        // Keep a fresh grant's worker/station/request identities.
        let mut body = registration(&grant, port);
        body["op"] = json!("register_bidirectional");
        command(&mut station, body);
        (station, grant)
    };
    let (blocked, blocked_control, blocked_grant) = negotiate();
    let (mut blocked_control, blocked_account) = next_registration(blocked_control, blocked_grant);
    assert_eq!(
        receive(&mut blocked_control),
        json!({"grant":blocked_account,"state":"busy"})
    );
    assert_eq!(blocked_control.read(&mut input).unwrap(), 0);
    finish(blocked, false);

    server
        .set_read_timeout(Some(Duration::from_millis(80)))
        .unwrap();
    let no_overlap = std::time::Instant::now() + Duration::from_millis(120);
    while std::time::Instant::now() < no_overlap {
        let Ok((wire, source)) = receive_register(&server, &mut input) else {
            break;
        };
        assert_eq!(source, old_source);
        assert!(
            wire.starts_with("OPTIONS "),
            "new registration while prior owner lives"
        );
    }

    let mut old = old;
    old.kill().unwrap();
    assert!(!old.wait().unwrap().success());
    server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let (replacement, next_control, next_grant) = negotiate();
    let (mut next_control, next_grant) = next_registration(next_control, next_grant);
    let (register, source) = receive_register(&server, &mut input).unwrap();
    assert!(register.starts_with("REGISTER "));
    authentication::authenticate(&server, &register, source, &mut input, None);
    assert_eq!(
        receive(&mut next_control),
        json!({"grant":next_grant,"state":"registered"})
    );
    command(
        &mut next_control,
        json!({"grant":next_grant,"op":"withdraw"}),
    );
    confirm_release(&server, source);
    assert_eq!(
        receive(&mut next_control),
        json!({"grant":next_grant,"state":"withdrawn"})
    );
    finish(replacement, true);
}

#[test]
fn account_lock_simultaneous_activation_has_exactly_one_owner() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let port = server.local_addr().unwrap().port();
    let (first, mut first_control, first_grant) = negotiate();
    let (second, mut second_control, mut second_grant) = negotiate();
    second_grant["port_id"] = first_grant["port_id"].clone();
    second_grant["account_id"] = first_grant["account_id"].clone();
    second_grant["generation"] = json!(8);
    for (control, grant) in [
        (&mut first_control, &first_grant),
        (&mut second_control, &second_grant),
    ] {
        let mut body = registration(grant, port);
        body["op"] = json!("register_bidirectional");
        command(control, body);
    }

    let mut input = [0; 8192];
    let (register, source) = receive_register(&server, &mut input).unwrap();
    assert!(register.starts_with("REGISTER "));
    authentication::authenticate(&server, &register, source, &mut input, None);
    let mut winner = None;
    let mut busy = 0;
    for (worker, mut control, grant) in [
        (first, first_control, first_grant),
        (second, second_control, second_grant),
    ] {
        let receipt = receive(&mut control);
        if receipt["state"] == "busy" {
            assert_eq!(receipt, json!({"grant":grant,"state":"busy"}));
            busy += 1;
            finish(worker, false);
        } else {
            assert_eq!(receipt, json!({"grant":grant,"state":"registered"}));
            assert!(winner.is_none(), "two simultaneous native owners");
            winner = Some((worker, control, grant));
        }
    }
    assert_eq!(busy, 1);
    let (worker, mut control, grant) = winner.unwrap();
    command(&mut control, json!({"grant":grant,"op":"withdraw"}));
    confirm_release(&server, source);
    assert_eq!(
        receive(&mut control),
        json!({"grant":grant,"state":"withdrawn"})
    );
    finish(worker, true);
}
