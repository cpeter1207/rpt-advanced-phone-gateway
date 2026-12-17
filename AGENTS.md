# Gateway development rules

Use the public controller shared quality baseline and ADRs 0036, 0040,
0044 and 0047. Read QUALITY.md before changing the worker. Verify focused
tests first, record evidence in .work/quality-progress.md and verify the
full pull request gate before merge. Rebase onto main regularly.

Keep grant authority, call admission, mix-minus, final TX decisions and the
station media clock with the station. Ordinary registration-only mode never
permits calls. Every dialog requires separate station admission, grant,
descriptor and matching native path. Production uses bidirectional registration.
Use fallible per-attempt reservations and the existing asynchronous
runtime. Never create a thread for each call or impose a fixed total.
Wait for the exact station decision before answering
an incoming SIP call and the native ACK before exchanging audio. Preserve
the native IAX2 transport handshake while withholding audio and digits
until the station admits that specific peer.
Never log credentials or supplied values.
Use only released dynamic provider implementations, and never start the
gateway against actual station settings or enable units without an explicit
deployment request. Preserve loopback tests, including their deadlines.
