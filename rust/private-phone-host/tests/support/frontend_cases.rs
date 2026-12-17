//! The independent gateway still exercises the original frontend ABI locally.
//! All handles stay in this process, including those consumed by a refusal.
#[path = "frontend_account.rs"]
mod account;

use super::{NativePaths, PhoneHost, PrivateCall, SipFixtureFrontend, abi};
use crate::frontend::{self, Frontend};
use std::{
    ffi::c_void,
    net::UdpSocket,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

type Owner = SipFixtureFrontend<true>;

/// Exercise actual callback deadlines shorter than the registrar's background
/// service interval, then synchronously stop the exact SIP registration.
fn check_step(call: &PrivateCall) {
    struct Step<'a> {
        call: &'a PrivateCall,
        turns: AtomicUsize,
    }
    unsafe extern "C" fn advance(context: *mut c_void) -> i32 {
        // SAFETY: the owner below detaches before the callback data expires.
        let step = unsafe { &*context.cast::<Step<'_>>() };
        if step.call.set_deadline(1_000_000).is_ok() {
            step.turns.fetch_add(1, Ordering::Release);
        }
        0
    }
    let step = Step {
        call,
        turns: AtomicUsize::new(0),
    };
    let lease = unsafe { call.attach(advance, ptr::from_ref(&step).cast_mut().cast()) }.unwrap();
    lease.wake();
    let deadline = Instant::now() + Duration::from_secs(4);
    while step.turns.load(Ordering::Acquire) < 10 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    lease.request_stop();
    drop(lease);
}

fn paths() -> NativePaths {
    let directory = std::env::var_os("RPT_ADVANCED_LIBDIR").unwrap_or_default();
    NativePaths::installed(
        std::path::Path::new(&directory),
        std::path::Path::new(
            &std::env::var_os("RPTADV_SIP_TEST_PROVIDER").expect("explicit SIP test provider"),
        ),
    )
}

#[test]
fn phone_callbacks_keep_local_registration_media_and_deadline_ownership() {
    unsafe extern "C" fn destroy(_: *mut c_void, peer: *mut c_void) {
        unsafe { Owner::discard(peer) }
    }
    let host = PhoneHost::new(paths(), Arc::new(|_| panic!("outbound account only")));
    let context = ptr::from_ref(&host).cast_mut().cast();
    let operations = frontend::operations::<Owner>();
    // SAFETY: The original frontend fixture owns the context until shutdown and
    // transfers exactly one peer whose native call outlives all its buffers.
    unsafe {
        account::register(context, &operations);
        account::originate_and_release(
            context,
            &operations,
            |peer, info| {
                let call = Owner::call(peer).unwrap();
                let read = |output| frontend::read(call, 0, ptr::null(), output);
                let mut source: abi::rptadv_peer_source_result_v1 = std::mem::zeroed();
                let source_size = std::mem::size_of_val(&source) as u32;
                source.state = u32::MAX;
                for (size, version) in [(source_size - 1, 1), (source_size, 2)] {
                    source.struct_size = size;
                    source.abi_version = version;
                    assert_eq!(read(&mut source), -1);
                    assert_eq!(source.state, u32::MAX);
                }
                assert_eq!(read(std::ptr::null_mut()), -1);
                source.struct_size = source_size;
                source.abi_version = 1;
                assert_eq!(read(&mut source), 0);
                assert_eq!((source.state, source.progress), (1, 0));
                let prepare = |(pcm, count), (bytes, capacity), result| {
                    frontend::prepare_audio(call, pcm, count, bytes, capacity, 0, result)
                };
                let pcm = [0.25_f32; 160];
                let mut bytes = [0xa5u8; 160];
                let input = (pcm.as_ptr(), pcm.len());
                let output = (bytes.as_mut_ptr(), bytes.len());
                let mut encoded: abi::rptadv_codec_encode_result_v1 = std::mem::zeroed();
                let result_size = std::mem::size_of_val(&encoded) as u32;
                encoded.struct_size = result_size - 1;
                encoded.encoded_bytes = usize::MAX;
                assert_eq!(prepare(input, output, &mut encoded), -1);
                assert_eq!(prepare(input, output, std::ptr::null_mut()), -1);
                encoded.struct_size = result_size;
                assert_eq!(prepare((std::ptr::null(), 1), output, &mut encoded), -1);
                assert_eq!(prepare(input, (std::ptr::null_mut(), 1), &mut encoded), -1);
                // An empty buffer reaches the owner, which requires a reset before encoding.
                assert_eq!(
                    prepare(
                        (std::ptr::null(), 0),
                        (std::ptr::null_mut(), 0),
                        &mut encoded
                    ),
                    -1
                );
                assert_eq!(encoded.encoded_bytes, usize::MAX);
                call.reset_encoder().unwrap();

                // The common codec's released OutputFull status does not consume PCM.
                const OUTPUT_FULL: i32 = 2;
                assert_eq!(
                    prepare(input, (bytes.as_mut_ptr(), bytes.len() - 1), &mut encoded),
                    OUTPUT_FULL
                );
                assert_eq!(encoded.status, OUTPUT_FULL as u32);
                assert_eq!(encoded.required_capacity, bytes.len());
                assert_eq!((encoded.consumed_frames, encoded.encoded_bytes), (0, 0));
                assert_eq!(bytes, [0xa5; 160]);

                let output = (bytes.as_mut_ptr(), bytes.len());
                assert_eq!(prepare(input, output, &mut encoded), 0);
                assert_eq!(encoded.encoded_bytes, bytes.len());
                assert_eq!(encoded.consumed_frames, pcm.len());
                assert_eq!(encoded.source_start_frames, 0);
                assert_eq!((encoded.source_frames, encoded.packet_frames), (160, 160));

                let send = operations.send_prepared_timed.unwrap();
                // An already-expired deadline prevents any native socket write.
                let submit_expired =
                    |count, frames| send(context, peer, bytes.as_ptr(), count, frames, 0, 0);
                assert_eq!(
                    submit_expired(encoded.encoded_bytes, encoded.packet_frames),
                    2
                );
                assert_eq!(
                    submit_expired(encoded.encoded_bytes, encoded.packet_frames - 1),
                    -1
                );
                assert_eq!(
                    submit_expired(encoded.encoded_bytes - 1, encoded.packet_frames),
                    -1
                );
                let result = frontend::info(call, info);
                check_step(call);
                result
            },
            destroy,
            || host.stop_within(Duration::from_secs(2)).unwrap(),
        );
    }
    assert_eq!(host.stop(), Ok(true));
}

#[test]
fn three_refusal_paths_preserve_the_authenticated_registration() {
    use crate::test_sip_registrar::{header, receive_register};
    let attempts = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&attempts);
    let host = PhoneHost::new(
        paths(),
        Arc::new(move |call| {
            let index = observed.fetch_add(1, Ordering::SeqCst);
            frontend::incoming::<Owner>(
                call,
                |_, _| i32::from(index == 0),
                |_, peer| match index {
                    1 => 1,
                    2 => {
                        // SAFETY: Terminal rejection consumes the peer before returning.
                        unsafe { Owner::discard(peer) };
                        -1
                    }
                    _ => panic!("unauthorized or duplicate offer"),
                },
            );
        }),
    );
    let context = ptr::from_ref(&host).cast_mut().cast();
    // SAFETY: The complete host table and its worker live through withdrawal.
    unsafe {
        account::while_registered(
            context,
            &frontend::operations::<Owner>(),
            |server, registered| {
                let media = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
                let local = server.local_addr().unwrap();
                let sdp = format!(
                    "v=0\r\no=caller 1 1 IN IP4 127.0.0.1\r\ns=fixture\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {} RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\na=sendrecv\r\n",
                    media.local_addr().unwrap().port()
                );
                let send = |method: &str, dialog: &str, branch: &str, to: &str, body: &str| {
                    let content = if body.is_empty() {
                        ""
                    } else {
                        "Content-Type: application/sdp\r\n"
                    };
                    let message = format!(
                        "{method} sip:desk@{registered} SIP/2.0\r\nVia: SIP/2.0/UDP {local};branch=z9hG4bK-{dialog}-{branch};rport\r\nMax-Forwards: 70\r\nFrom: <sip:caller@fixture.invalid>;tag={dialog}\r\nTo: {to}\r\nCall-ID: {dialog}@fixture.invalid\r\nCSeq: 1 {method}\r\nContact: <sip:caller@{local}>\r\n{content}Content-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    server.send_to(message.as_bytes(), registered).unwrap();
                };
                let invite = |dialog, status, ack_branch| {
                    send(
                        "INVITE",
                        dialog,
                        "invite",
                        "<sip:desk@fixture.invalid>",
                        &sdp,
                    );
                    let deadline = Instant::now() + Duration::from_secs(6);
                    let mut bytes = [0u8; 8192];
                    loop {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        assert!(!remaining.is_zero(), "SIP offer did not complete");
                        server.set_read_timeout(Some(remaining)).unwrap();
                        let (reply, source) = receive_register(server, &mut bytes).unwrap();
                        assert_eq!(source, registered);
                        assert_eq!(
                            header(&reply, "Call-ID"),
                            format!("{dialog}@fixture.invalid")
                        );
                        if reply.starts_with("SIP/2.0 1") {
                            continue;
                        }
                        assert_eq!(
                            reply.split_whitespace().nth(1),
                            Some(status),
                            "{}",
                            reply.lines().next().unwrap()
                        );
                        send("ACK", dialog, ack_branch, header(&reply, "To"), "");
                        break;
                    }
                };
                for (index, dialog) in ["denied", "busy", "retired"].into_iter().enumerate() {
                    invite(dialog, "480", "invite");
                    assert_eq!(attempts.load(Ordering::SeqCst), index + 1);
                }
            },
        );
    }
    assert_eq!(host.stop_within(Duration::from_secs(2)), Ok(true));
}
