use std::{
    io::Write,
    process::{Command, Stdio},
};

pub(crate) fn check(authorization: &str) {
    check_realm(authorization, "fixture");
}

pub(crate) fn check_realm(authorization: &str, realm: &str) {
    // The frontend and Product tests include this source from different crates.
    let mut verifier = Command::new("python3")
        .args(["-c", include_str!("sip_digest.py"), realm])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    verifier
        .stdin
        .take()
        .unwrap()
        .write_all(authorization.as_bytes())
        .unwrap();
    assert!(
        verifier.wait().unwrap().success(),
        "native registrar rejected digest"
    );
}
