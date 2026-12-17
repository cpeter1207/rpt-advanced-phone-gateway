//! Share the same fully booted disposable PBX with the standalone worker test.
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};
pub(crate) struct Pbx(pub(crate) Child);
impl Drop for Pbx {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

pub(crate) fn echo_pbx() -> (impl Drop, u16) {
    let (pbx, _, port) = start(None);
    (pbx, port)
}

pub(crate) fn iax_pbx_with_mode(mode: &str) -> (Pbx, impl BufRead, u16) {
    start(Some(mode))
}

fn start(mode: Option<&str>) -> (Pbx, impl BufRead, u16) {
    let mut pbx = Pbx(Command::new("python3")
        .args(["-c", include_str!("iax_pbx.py")])
        .args(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap());
    let mut replies = BufReader::new(pbx.0.stdout.take().unwrap());
    let mut line = String::new();
    assert_ne!(replies.read_line(&mut line).unwrap(), 0);
    let port: u16 = line
        .trim()
        .parse()
        .expect("private Asterisk reported its bound UDP port");
    (pbx, replies, port)
}

pub(crate) fn concurrent_iax_command(
    pbx: &mut Pbx,
    replies: &mut impl BufRead,
    command: &str,
) -> String {
    use std::io::Write;

    let input = pbx.0.stdin.as_mut().unwrap();
    writeln!(input, "{command}").unwrap();
    input.flush().unwrap();
    let mut line = String::new();
    assert_ne!(replies.read_line(&mut line).unwrap(), 0);
    line.trim_end().to_owned()
}
