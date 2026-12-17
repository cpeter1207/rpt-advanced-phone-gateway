//! Loopback caller for an authenticated SIP registration.
use std::net::{SocketAddr, UdpSocket};

pub fn sdp_request(socket: &UdpSocket, address: SocketAddr, method: &str, to: &str, body: &str) {
    transaction_request(socket, address, method, method, to, body);
}

pub fn transaction_request(
    socket: &UdpSocket,
    address: SocketAddr,
    method: &str,
    branch: &str,
    to: &str,
    body: &str,
) {
    let port = socket.local_addr().unwrap().port();
    let cseq = if method == "BYE" { 2 } else { 1 };
    let header = if body.is_empty() {
        ""
    } else {
        "Content-Type: application/sdp\r\n"
    };
    let packet = format!(
        "{method} sip:desk@{address} SIP/2.0\r\nVia: SIP/2.0/UDP 127.0.0.1:{port};branch=z9hG4bK-policy-{branch};rport\r\nMax-Forwards: 70\r\nFrom: <sip:caller@fixture.invalid>;tag=policy\r\nTo: {to}\r\nCall-ID: policy@fixture.invalid\r\nCSeq: {cseq} {method}\r\nContact: <sip:caller@127.0.0.1:{port}>\r\n{header}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.send_to(packet.as_bytes(), address).unwrap();
}
