use super::*;
use rpt_advanced_phone_gateway::pcm::{Grant, Worker};
use uuid::Uuid;

fn attachment() -> (Worker, Audio, Worker, Audio) {
    let (station, control) = std::os::unix::net::UnixStream::pair().unwrap();
    let grant = Grant {
        station: Uuid::new_v4(),
        worker: Uuid::new_v4(),
        endpoint: Uuid::new_v4(),
        generation: 1,
        rate: 8000,
        uplink: 0,
        downlink: 0,
        expires: now_ns() + 1_000_000_000,
    };
    let offer = grant.offer(&station).unwrap();
    let (worker, queue) = Worker::accept_offer(&control, grant).unwrap();
    let (owner, local) = offer.confirm().unwrap();
    (worker, queue, owner, local)
}

#[tokio::test]
async fn admission_discards_pregrant_commands_and_old_native_audio() {
    let (mut worker, queue, mut owner, _local) = attachment();
    let mut incoming = owner.scheduled_receiver().unwrap();
    let mut events = owner.events().unwrap();
    let mut stream = Stream::new(
        queue,
        worker.events().unwrap(),
        Some(worker.scheduled_sender().unwrap()),
    );
    assert!(stream.discard_pending(|_| Some(true)).is_none());
    let mut birth: abi::rptadv_source_birth_v1 = unsafe { std::mem::zeroed() };
    birth.born_ns = stream.now.saturating_sub(1);
    let pcm = [0.25; 160];
    let push = |s: &mut Stream, birth: &abi::rptadv_source_birth_v1| unsafe {
        audio(std::ptr::from_mut(s).cast(), 0, pcm.as_ptr(), 160, 0, birth)
    };
    let mut turn = 0;
    stream
        .discard_pending(|s| {
            turn += 1;
            assert_eq!(
                unsafe { digit(std::ptr::from_mut(s).cast(), u32::from(b'7')) },
                0
            );
            assert_eq!(push(s, &birth), 160);
            Some(turn < 3)
        })
        .unwrap();
    assert_eq!(turn, 3);
    assert_eq!(stream.sequence, 1);
    assert_eq!(stream.next, 0);
    assert_eq!(push(&mut stream, &birth), 160);
    birth.born_ns = stream.now;
    assert_eq!(push(&mut stream, &birth), 160);
    let _tx = tokio::spawn(worker.run());
    let _rx = tokio::spawn(owner.run());
    let current = tokio::time::timeout(Duration::from_millis(180), async {
        loop {
            if let Some((_, unit)) = incoming.receive(now_ns()).unwrap() {
                break (unit.expires, unit.position);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(current.0, birth.born_ns + AGE);
    assert_eq!(current.1, 160);
    assert_eq!(events.receive(now_ns()).unwrap(), None);
}

#[tokio::test]
async fn iax_retries_keep_epoch_position_and_birth_even_across_saturation() {
    let (mut worker, queue, mut owner, _local) = attachment();
    let mut incoming = owner.scheduled_receiver().unwrap();
    let mut stream = Stream::new(
        queue,
        worker.events().unwrap(),
        Some(worker.scheduled_sender().unwrap()),
    );
    let mut birth: abi::rptadv_source_birth_v1 = unsafe { std::mem::zeroed() };
    birth.born_ns = stream.now;
    let pcm = [0.1; 160];
    let push = |s: &mut Stream| unsafe {
        audio(
            std::ptr::from_mut(s).cast(),
            0,
            pcm.as_ptr(),
            160,
            0,
            &birth,
        )
    };
    assert_eq!(push(&mut stream), 160);
    assert_eq!(push(&mut stream), 160);
    assert_eq!(
        unsafe { gap(std::ptr::from_mut(&mut stream).cast(), 320, 16) },
        16
    );
    assert_eq!(unsafe { cut(std::ptr::from_mut(&mut stream).cast()) }, 0);
    assert_eq!(push(&mut stream), 0);
    assert_eq!(stream.next, 336);
    let _tx = tokio::spawn(worker.run());
    let _rx = tokio::spawn(owner.run());
    for token in 1..=3 {
        let packet = tokio::time::timeout(Duration::from_millis(180), async {
            loop {
                if let Some((token, unit)) = incoming.receive(now_ns()).unwrap() {
                    break (
                        token.get(),
                        unit.reset,
                        unit.expires,
                        unit.samples.to_vec(),
                        unit.position,
                        unit.timestamp_ms,
                    );
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(packet.0, token);
        assert_eq!(packet.1, token == 3);
        assert_eq!(packet.2, birth.born_ns + AGE);
        assert_eq!(packet.3, pcm);
        if token == 2 {
            assert_eq!(push(&mut stream), 160);
        }
        if token == 3 {
            assert_eq!((packet.4, packet.5), (336, 42));
        }
    }
    assert!(!stream.reset);
    stream.now += AGE;
    assert_eq!(push(&mut stream), 160);
    assert_eq!(stream.next, 656);
}

#[test]
fn concealed_and_unqualified_audio_and_gap_credit_never_become_original_audio() {
    let (mut worker, queue, _owner, mut local) = attachment();
    let mut stream = Stream::new(queue, worker.events().unwrap(), None);
    let context = std::ptr::from_mut(&mut stream).cast();
    // The real sinks run synchronously on this borrowed Stream.
    unsafe {
        assert_eq!(audio(context, 0, [0.5].as_ptr(), 1, 1, std::ptr::null()), 1);
        assert_eq!(audio(context, 1, [0.5].as_ptr(), 1, 0, std::ptr::null()), 1);
        assert_eq!(gap(context, 2, 8), 8);
        assert_eq!(cut(context), 0);
        assert_eq!(digit(context, 300), -1);
        assert_eq!(digit(context, b'3'.into()), 0);
        assert_eq!(digit(context, b'5'.into()), 0);
        assert_eq!(digit(context, b'8'.into()), 1);
        stream.now += AGE;
        assert_eq!(digit(context, b'8'.into()), 0);
        assert_eq!(stream.sequence, 4);
        assert_eq!(digit(context, b'Z'.into()), -1);
        assert_eq!(stream.sequence, 4);
    }
    assert_eq!(stream.next, 10);
    assert!(local.receive(now_ns()).unwrap().is_none());
    let event = Event {
        kind: Kind::Digit(b'4'),
        token: 2,
        expires: stream.now + AGE,
    };
    let mut held = Some(event);
    transmit_digit(&mut stream, &mut held, |digit| {
        assert_eq!(digit, b'4');
        Some(1)
    })
    .unwrap();
    assert_eq!(held, Some(event));
    stream.now = event.expires;
    transmit_digit(&mut stream, &mut held, |_| panic!("expired digit")).unwrap();
    assert!(held.is_none());
    stream.now -= 1;
    held = Some(Event {
        kind: Kind::RemoteKey(true),
        ..event
    });
    transmit_digit(&mut stream, &mut held, |_| panic!("invalid command")).unwrap();
    assert!(held.is_none());
}

#[test]
fn native_packet_boundaries_and_congestion_keep_original_time() {
    assert_eq!(wire_time(8, PACKET), Some(1));
    assert_eq!(wire_time(8, 1), None);
    assert_eq!(wire_time(9, PACKET), None);
    let mut result: abi::rptadv_codec_encode_result_v1 = unsafe { std::mem::zeroed() };
    assert!(!complete(0, &result));
    result.consumed_frames = PACKET;
    result.packet_frames = PACKET as u32;
    assert!(!complete(0, &result));
    result.encoded_bytes = PACKET;
    assert!(!complete(1, &result));
    assert!(complete(0, &result));
    let pending = Prepared {
        data: [0; 512],
        length: 160,
        timestamp: 1,
        deadline: 17,
        expires: 100,
    };
    let retained = pending.submit(10, |_| Some(1)).unwrap().unwrap();
    assert_eq!(
        (retained.timestamp, retained.deadline, retained.expires),
        (1, 17, 100)
    );
    let fatal = Prepared { ..retained };
    let fatal = next_packet(Some(fatal), || {
        panic!("retained packets must not read new PCM")
    })
    .flatten()
    .unwrap();
    assert!(
        retained
            .submit(100, |_| panic!("expired packet submitted"))
            .unwrap()
            .is_none()
    );
    assert!(fatal.submit(99, |_| Some(-1)).is_none());
}
