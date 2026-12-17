//! Independent provisional grants share a single SIP registration.
use super::*;
use registrar::{header, receive_register, response};
use rpt_advanced_phone_gateway::pcm::now_ns;

#[test]
fn simultaneous_invites_cancel_and_report_progress_under_their_own_grants() {
    concurrent_dials("register_outbound_sip_concurrent");
}

#[test]
fn bidirectional_registration_preserves_concurrent_native_dials() {
    concurrent_dials("register_bidirectional");
}

fn concurrent_dials(mode: &str) {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let (worker, mut station, grant) = negotiate();
    let mut body = registration(&grant, server.local_addr().unwrap().port());
    body["op"] = json!(mode);
    command(&mut station, body);
    let mut wire = [0; 8192];
    let (initial, source) = receive_register(&server, &mut wire).unwrap();
    authentication::authenticate(&server, &initial, source, &mut wire, None);
    assert_eq!(
        receive(&mut station),
        json!({"grant":grant,"state":"registered"})
    );

    let mut legs = vec![];
    let mut monitors = vec![];
    for sequence in 1..=2 {
        let endpoint = Uuid::new_v4();
        let progress = Uuid::new_v4();
        let expires = now_ns() + 20_000_000_000;
        let destination = format!("74{sequence}");
        command(
            &mut station,
            json!({"grant":grant,"op":{"dial":{"endpoint":endpoint,"progress":progress,"expires":expires,"sequence":sequence,"destination":destination}}}),
        );
        monitors.push(progress_attachment(
            &mut station,
            &grant,
            progress,
            expires,
            sequence,
        ));
        let (invite, address) = receive_register(&server, &mut wire).unwrap();
        assert_eq!(source, address);
        assert!(invite.starts_with(&format!("INVITE sip:{destination}@")));
        server
            .send_to(response(&invite, 100, false).as_bytes(), source)
            .unwrap();
        legs.push((endpoint, invite));
    }
    let mut next = |index: usize, cancel: bool, wanted: &str| {
        let endpoint = legs[index].0;
        let sequence = index + 1;
        let until = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            assert!(std::time::Instant::now() < until);
            command(
                &mut station,
                json!({"grant":grant,"op":{"advance":{"sequence":sequence,"endpoint":endpoint,"cancel":cancel}}}),
            );
            let value = receive(&mut station);
            let mut expected =
                json!({"grant":grant,"endpoint":endpoint,"sequence":sequence,"state":wanted});
            if index == 1 && wanted == "refused" {
                expected["status"] = json!(486);
            }
            if value == expected {
                break;
            }
            assert_eq!(
                value,
                json!({"grant":grant,"endpoint":endpoint,"sequence":sequence,"state":"pending"})
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    next(1, false, "pending");
    server
        .send_to(response(&legs[0].1, 180, false).as_bytes(), source)
        .unwrap();
    next(0, false, "ringing");
    next(0, false, "pending");
    server
        .send_to(response(&legs[1].1, 486, false).as_bytes(), source)
        .unwrap();
    let (ack, _) = receive_register(&server, &mut wire).unwrap();
    assert!(ack.starts_with("ACK "));
    assert_eq!(header(&ack, "Call-ID"), header(&legs[1].1, "Call-ID"));
    next(1, false, "refused");
    next(0, true, "refused");
    let (cancel, _) = receive_register(&server, &mut wire).unwrap();
    assert!(cancel.starts_with("CANCEL "));
    assert_eq!(header(&cancel, "Call-ID"), header(&legs[0].1, "Call-ID"));
    server
        .send_to(response(&cancel, 200, false).as_bytes(), source)
        .unwrap();
    server
        .send_to(response(&legs[0].1, 487, false).as_bytes(), source)
        .unwrap();
    let (ack, _) = receive_register(&server, &mut wire).unwrap();
    assert!(ack.starts_with("ACK "));
    command(
        &mut station,
        json!({"grant":grant,"op":{"advance":{"sequence":2,"endpoint":legs[1].0,"cancel":false}}}),
    );
    confirm_release(&server, source);
    finish(worker, false);
}
