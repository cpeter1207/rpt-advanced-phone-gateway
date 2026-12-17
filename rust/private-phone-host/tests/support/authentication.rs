use super::{digest, registrar};
use std::{
    net::{SocketAddr, UdpSocket},
    time::Instant,
};

pub(crate) fn authenticate(
    server: &UdpSocket,
    request: &str,
    source: SocketAddr,
    input: &mut [u8],
    accepted_expires: Option<u16>,
) -> (String, Instant) {
    server
        .send_to(registrar::response(request, 401, true).as_bytes(), source)
        .unwrap();
    let (response, same_source) = registrar::receive_register(server, input).unwrap();
    assert_eq!(source, same_source);
    digest::check(registrar::header(&response, "Authorization"));
    let accepted_at = Instant::now();
    server
        .send_to(
            registrar::response_with_expiry(&response, 200, false, accepted_expires).as_bytes(),
            source,
        )
        .unwrap();
    (response, accepted_at)
}
