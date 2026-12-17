//! The provider authenticates the native IAX2 transport before Product admission.
use super::*;
use pbx::{concurrent_iax_command, iax_pbx_with_mode};
use rpt_advanced_phone_gateway::pcm::{Event, Events, Grant, Kind, ScheduledReceiver, now_ns};
use std::time::Instant;

#[test]
fn authenticated_iax_requires_a_station_grant_before_media_or_digits() {
    for accept in [false, true] {
        let (mut pbx, mut lines, port) = iax_pbx_with_mode("--managed-call");
        let (worker, mut station, grant) = negotiate();
        let mut account = registration(&grant, port);
        account["op"] = json!("register_incoming_iax2");
        account["account"]["protocol"] = json!("iax2");
        account["account"]["username"] = json!("club-account");
        account["account"]["jitter_ms"] = json!([30, 85, 140]);
        command(&mut station, account);
        assert_eq!(
            receive(&mut station),
            json!({"state":"registered","grant":grant})
        );

        let mut step = move |name: &str| {
            let status = concurrent_iax_command(&mut pbx, &mut lines, name);
            assert!(status.starts_with(&format!("{name} IAX2/club-account-")));
        };
        step("dial");
        // A pre-grant command must never reach Product.
        if accept {
            step("attach");
        }
        let expires = now_ns() + 20_000_000_000;
        let endpoint = Uuid::new_v4();
        command(
            &mut station,
            json!({"grant":grant,"op":{"poll":{"sequence":1,"endpoint":endpoint,"expires":expires}}}),
        );
        let mut offer = receive(&mut station);
        let call = offer["call"].as_u64().unwrap();
        assert_ne!(call, 0);
        let source = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        assert_eq!(
            offer,
            json!({"grant":grant,"state":"offered","endpoint":endpoint,"sequence":1,"call":call,"source":source,"digits":0})
        );
        let pending = Grant {
            station: serde_json::from_value(grant["station"].clone()).unwrap(),
            worker: serde_json::from_value(grant["worker"].clone()).unwrap(),
            endpoint,
            generation: 1,
            rate: 8000,
            expires,
            downlink: 0,
            uplink: 0,
        }
        .offer(&station)
        .unwrap();
        offer["state"] = json!("attached");
        assert_eq!(receive(&mut station), offer);
        let (mut owner, audio) = pending.confirm().unwrap();
        let mut scheduled = owner.scheduled_receiver().unwrap();
        let mut events = owner.events().unwrap();
        // Keep the PBX alive through the authenticated withdrawal below.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _resident=runtime.block_on(async {
            let task=tokio::spawn(owner.run());
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert!(events.receive(now_ns()).unwrap().is_none());
            assert!(scheduled.receive(now_ns()).unwrap().is_none());
            command(&mut station,json!({"grant":grant,"op":{"decision":{"sequence":1,"endpoint":endpoint,"call":call,"accept":accept}}}));
            offer["state"]=if accept {json!("answered")}else{json!("declined")};
            assert_eq!(receive(&mut station),offer);
            if accept {
                step=exchange(step,&mut events,&mut scheduled).await;
            }
            drop(audio);
            assert!(tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap().is_err());
            step("channel-ended");
            step
        });
        command(&mut station, json!({"grant":grant,"op":"withdraw"}));
        assert_eq!(
            receive(&mut station),
            json!({"grant":grant,"state":"withdrawn"})
        );
        finish(worker, true);
    }
}

async fn exchange<F: FnMut(&str) + Send + 'static>(
    mut step: F,
    events: &mut Events,
    scheduled: &mut ScheduledReceiver,
) -> F {
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        events.receive(now_ns()).unwrap().is_none(),
        "pre-grant IAX2 commands must be discarded"
    );
    step("wait-digit");
    let now = now_ns();
    assert!(
        events
            .send(
                now,
                Event {
                    kind: Kind::Digit(b'9'),
                    token: 1,
                    expires: now + 180_000_000
                }
            )
            .unwrap()
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        assert!(Instant::now() < deadline);
        if let Some(event) = events.receive(now_ns()).unwrap() {
            assert_eq!(event.kind, Kind::DigitReceipt(true));
            assert_eq!(event.token, 1);
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    step("heard-digit");
    let mut frames = 0;
    let mut digits = Vec::new();
    let pbx = tokio::task::spawn_blocking(move || {
        step("wrong");
        step("beforeauth");
        step
    });
    let end = Instant::now() + Duration::from_secs(9);
    while digits.len() < 9 || frames < 320 {
        assert!(Instant::now() < end);
        while let Some(event) = events.receive(now_ns()).unwrap() {
            let Kind::Digit(digit) = event.kind else {
                panic!("unexpected native event")
            };
            digits.push(digit);
        }
        while let Some((_, unit)) = scheduled.receive(now_ns()).unwrap() {
            if unit.samples.iter().any(|x| x.abs() > 0.01) {
                frames += unit.samples.len();
            }
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(digits, b"741#0000#");
    pbx.await.unwrap()
}
