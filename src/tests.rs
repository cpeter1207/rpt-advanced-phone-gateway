//! Check grant visibility and the private channel's reply boundaries.
use super::*;

#[tokio::test]
async fn final_ack_must_precede_the_answer_and_cannot_outlive_the_lease() {
    let mut readiness = [false, true].into_iter();
    assert!(dial::acknowledged(|| readiness.next().unwrap(), || true, || true).await);
    assert!(!dial::acknowledged(|| false, || false, || true).await);
    assert!(!dial::acknowledged(|| true, || true, || false).await);
}

#[test]
fn station_supplied_iax_username_survives_json_escaping() {
    let worker = Uuid::new_v4();
    let user = r"domain\desk";
    let body = json!({
        "op":"register", "grant":{
            "worker":worker,"station":Uuid::new_v4(),"request_id":Uuid::new_v4(),
            "port_id":Uuid::new_v4(),"account_id":Uuid::new_v4(),"generation":1
        },
        "account":{
            "protocol":"iax2","server":"127.0.0.1","port":4569,
            "username":user,"jitter_ms":[20,40,100],"credential_b64":"Zml4dHVyZQ=="
        }
    });
    let (_, row, _) = Registration::decode(&serde_json::to_vec(&body).unwrap(), worker).unwrap();
    assert_eq!(row.username(), user);
}

async fn channels() -> (Control, Control) {
    let uid = rptadv_station_ipc::service_uid();
    let (client, server) = tokio::net::UnixStream::pair().unwrap();
    let (client, server) = tokio::join!(
        Control::connect(client, uid, None),
        Control::negotiate(server, uid)
    );
    (client.unwrap(), server.unwrap())
}

#[tokio::test]
async fn an_oversized_reply_is_refused_before_the_next_frame() {
    let (mut client, mut server) = channels().await;
    let error = server
        .send(&json!({"padding":"x".repeat(8192)}))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    server.send(&json!([])).await.unwrap();
    assert_eq!(
        client.receive().await.unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    server.send(&json!({"state":"withdrawn"})).await.unwrap();
    assert_eq!(
        client.receive().await.unwrap(),
        json!({"state":"withdrawn"})
    );
}

#[tokio::test]
async fn a_retired_registration_produces_no_receipt() {
    let (mut client, mut server) = channels().await;
    let host = Arc::new(PhoneHost::new(
        NativePaths::installed(Path::new("/unused"), Path::new("/unused-provider")),
        Arc::new(drop),
    ));
    let grant = serde_json::from_value(json!({
        "worker":Uuid::new_v4(),"station":Uuid::new_v4(),"request_id":Uuid::new_v4(),
        "port_id":Uuid::new_v4(),"account_id":Uuid::new_v4(),"generation":1
    }))
    .unwrap();
    assert_eq!(
        lease(
            &mut server,
            &host,
            &grant,
            Mode::Outbound,
            &mut dial::Calls::default()
        )
        .await,
        None
    );
    drop(server);
    assert!(client.receive_bytes().await.is_err());
}

#[test]
fn only_the_explicit_outbound_registration_for_the_same_protocol_can_originate_calls() {
    let worker = Uuid::new_v4();
    let mut frame = json!({"op":"register","grant":{"worker":worker,"station":Uuid::new_v4(),"request_id":Uuid::new_v4(),"port_id":Uuid::new_v4(),"account_id":Uuid::new_v4(),"generation":7},"account":{"protocol":"sip","server":"127.0.0.1","port":5060,"username":"desk","jitter_ms":[20,40,100],"credential_b64":"Zml4dHVyZQ=="}});
    let mode = |value: &serde_json::Value| {
        Registration::decode(&serde_json::to_vec(value).unwrap(), worker).map(|(_, _, mode)| mode)
    };
    let decode = |value: &serde_json::Value| {
        mode(value).map(|mode| matches!(mode, Mode::Outbound | Mode::ConcurrentSip))
    };
    assert_eq!(decode(&frame), Some(false));
    frame["op"] = json!("register_outbound_sip");
    assert_eq!(decode(&frame), Some(true));
    frame["account"]["protocol"] = json!("iax2");
    assert_eq!(decode(&frame), None);
    frame["op"] = json!("register_outbound_sip_concurrent");
    assert_eq!(decode(&frame), None);
    frame["account"]["protocol"] = json!("sip");
    assert_eq!(decode(&frame), Some(true));
    assert!(matches!(mode(&frame), Some(Mode::ConcurrentSip)));
    frame["account"]["protocol"] = json!("iax2");
    frame["op"] = json!("register_outbound_iax2");
    assert_eq!(decode(&frame), Some(true));
    frame["account"]["protocol"] = json!("sip");
    assert_eq!(decode(&frame), None);
    frame["op"] = json!("register_incoming_sip");
    assert_eq!(decode(&frame), Some(false));
    assert!(matches!(mode(&frame), Some(Mode::Incoming(1))));
    frame["account"]["protocol"] = json!("iax2");
    assert_eq!(decode(&frame), None);
    frame["op"] = json!("register_incoming_iax2");
    assert_eq!(decode(&frame), Some(false));
    assert!(matches!(mode(&frame), Some(Mode::Incoming(1))));
    frame["account"]["protocol"] = json!("sip");
    assert_eq!(decode(&frame), None);
    frame["op"] = json!("register_incoming_sip_pair");
    assert_eq!(decode(&frame), Some(false));
    assert!(matches!(mode(&frame), Some(Mode::Incoming(2))));
    frame["account"]["protocol"] = json!("iax2");
    assert_eq!(decode(&frame), None);
    frame["op"] = json!("register_outbound");
    assert_eq!(decode(&frame), None);
}

#[test]
fn nested_dial_members_are_named_and_unique() {
    let grant:Grant=serde_json::from_value(json!({"worker":Uuid::new_v4(),"station":Uuid::new_v4(),"request_id":Uuid::new_v4(),"port_id":Uuid::new_v4(),"account_id":Uuid::new_v4(),"generation":7})).unwrap();
    let request = json!({"op":{"dial":[Uuid::new_v4(),1,"741",12345]},"grant":grant});
    assert!(
        grant
            .command(&serde_json::to_vec(&request).unwrap())
            .is_none()
    );
}

#[tokio::test]
async fn a_broken_lock_namespace_is_not_reported_as_existing_ownership() {
    let (mut client, mut server) = channels().await;
    let grant = serde_json::from_value(json!({
        "worker":Uuid::new_v4(),"station":Uuid::new_v4(),"request_id":Uuid::new_v4(),
        "port_id":Uuid::new_v4(),"account_id":Uuid::new_v4(),"generation":1
    }))
    .unwrap();
    refuse_claim(
        &mut server,
        &grant,
        std::io::ErrorKind::PermissionDenied.into(),
    )
    .await;
    drop(server);
    assert!(client.receive_bytes().await.is_err());
}

#[test]
fn live_policy_requires_a_confirmed_exact_account() {
    let host = PhoneHost::new(
        NativePaths::installed(Path::new("/unused"), Path::new("/unused-provider")),
        Arc::new(drop),
    );
    assert_eq!(
        host.prepare_gateway_policy(Uuid::new_v4(), 7, [20, 40, 100]),
        Err(Error::Retired),
    );
}
