# RPT Advanced private phone gateway

The controller grants one supervised worker registration for each configured
SIP or IAX2 account. The same native registration handles incoming and
outgoing calls, including simultaneous calls where the controller permits
them. The worker owns the native dialog, codec, jitter and network sockets.
The controller retains account policy, admission, sample clock, mix-minus
and final RF admission. Installing the daemon package alone does not start
its socket or any worker.

## Ownership and boundaries

The worker uses the extracted native PhoneHost, the pinned codec/jitter
interfaces and the same public PCM SDK used by the other gateways. The native
providers load dynamically. The service opens the separately packaged SIP
adapter by its absolute multiarch library path. It does not search the
controller's private library directory for SIP or install a controller
executable, adapter, or station drop-in.

## Private registration protocol

A systemd listener accepts authenticated streams from the station UID and
delivers each to an isolated dynamic-user process. Each worker owns one
account. The station verifies the systemd-owned endpoint and its kernel
credentials before sending secrets. The daemon's stable supplementary
group can open the root-provisioned owner lock; the station has no access
to that lock. The worker claims the canonical account before native
registration and releases the claim only after confirmed native retirement
or process exit. An overlapping owner, including a different generation
of the same account, receives an exact-grant busy reply. Different accounts
may be active independently.

The worker tells systemd it is ready after observing the live native
registration. Only the control loop sends watchdog updates as it processes
the lease. The start deadline is 75 seconds. Once ready, 20 seconds
without progress triggers the watchdog, with two seconds for abort.
A stopped process cannot keep the slot alive by running a background
timer. The service never restarts itself. Stopping the socket removes the
listener and prevents fresh activation.

Only the station can request a replacement after a previously confirmed
connection dies. It first discards old readiness and audio. It authenticates
the same listener and requires a new worker UUID, request ID and matching
registration receipt. A selection change, shutdown or lost listener cancels
recovery. An unconfirmed registration or withdrawal forbids another attempt.
Never replay calls, queued audio or digits on a replacement.

The worker validates Linux peer credentials before reading. The shared
channel uses the ADR 0047 unsigned four-byte big-endian length and UTF-8
JSON objects. Each frame is 1 to 8192 bytes. One second covers authentication,
negotiation and delivery of a single account. The client proposes
`{"versions":[1]}`. The worker returns `{"version":1}` and then a separate
`{"worker":"<new UUID>"}`.

* `register_bidirectional` carries `op`, `grant` and `account`. The grant contains
  `worker`, `station`, `request_id`, `port_id` and `account_id` UUIDs and
  a nonzero `generation`. The account contains `protocol` (`sip` or
  `iax2`), `server`, `port`, `username`, `credential_b64` and the three
  `jitter_ms` values. Standard base64 transports the bytes of a UTF-8
  credential up to 4096 bytes. The worker borrows the encoded string from
  a zeroizing frame and decodes directly into zeroizing storage. The
  native owner validates the account. No pointer, callback or ticket
  crosses the stream.
* Only an observed live registration receives `state` equal to `registered`
  with the exact grant. The station renews within 15 seconds by sending
  `op` equal to `observe` with that same grant. The worker verifies the
  registration again. There is no second registration operation.
* For an initial SIP `register_bidirectional` request, the worker can reply
  with `state` equal to `registration_rejected` and the exact grant. This
  confirms that the native selection failed, the prior empty selection was
  restored and the worker stopped. The account claim has been released.
  The station may reverse the failed selection. This receipt grants no
  registration or retry and conveys no SIP status. A lost or mismatched
  reply leaves the outcome uncertain.
* `withdraw` with the same grant retires the native registration. The
  worker returns `withdrawn` with the grant only after withdrawal and
  worker shutdown. Lost connections, expired renewals and invalid input
  trigger the same retirement without reporting success. In-flight native
  transitions retain the original bounded drive and reversal semantics.
  An interrupted operation is indeterminate. The station authority
  owns durable receipts and must issue a fresh grant for a new worker.

## Outbound SIP and IAX2 trials

Select the trial with `register_outbound_sip` for SIP or
`register_outbound_iax2` for IAX2. Each operation requires a matching
account protocol. These are isolated fixture modes. Production uses `register_bidirectional`.
For each already authorized dial, send the exact registration `grant`
and an `op` object with one member `dial`. Its five fields are the new
`endpoint` UUID, a distinct `progress` UUID, `sequence` starting at 1 and increasing by one,
`destination` checked by the original provider, and absolute
`expires` in Linux monotonic nanoseconds at most ten minutes ahead.
The earlier of expiry and ten seconds bounds the native dial. The worker
rejects replay and stops on control loss. Never replay an ambiguous dial.

To allow concurrent attempts, select `outbound-sip-concurrent` and send
`register_outbound_sip_concurrent` for a SIP account. Preserve the same
admission and `dial` request for each attempt. Once the worker confirms
the provisional attachment, the station advances each attempt in turn.
The station sends the original `grant` and an `op` containing `advance`
with that dial's `sequence`, answer `endpoint` UUID and boolean `cancel`.
The worker replies only to that request. State `pending` keeps the
attempt open. A real 180 produces one `ringing` before the final
receipt. Cancellation returns `refused` and retires only that attempt.
The worker rejects unknown, expired or already completed turns. Retire an
unclaimed result after the station's thirteen-second exchange window.
Both sides reserve storage per attempt and advance media independently
on the existing runtime. Account withdrawal retires all pending attempts.

Replies echo the grant, endpoint and sequence. State `provisional`
names the progress UUID and requests the receive-only attachment below.
Only a pending SIP dialog can supply original provisional RTP. It retains
its initial 50 ms private residence budget across both processes. The
station supplies ringback after `ringing` and retains presentation policy.
Closing the provisional attachment cancels the pending attempt while
preserving the registration. State `refused` terminates the attempt and
includes `status` for a known final SIP failure such as 486.

State `answered` uses the original endpoint and adds the positive native `call`
generation, numeric `source` and negotiated `digits` (0 for bidirectional
native events, 64 for in-band digits or 512 for receive-only events).
After checking this answer the station
calls `Grant::offer` on the authenticated stream. Both origins start at
zero, the endpoint generation is the sequence, and this trial uses 8 kHz
PCM in **both** directions. The station sends a single ASCII P byte with
one connected descriptor in SCM_RIGHTS between complete control frames.
The worker calls `Worker::accept_offer` after readability and requires
the descriptor peer's UID and PID to match the stream peer. It returns
the same answer with state `attached`. The station checks that receipt
and calls `Offer::confirm` before publishing the peer. A concurrent offer
receives `refused` while the first peer remains active.

The station submits 160-sample blocks after its normal conversion. The
original deadline follows every send attempt. Source packets retain the
native receipt time through a fixed 200 ms age budget. Missing or
concealed samples advance the source position without supplying original
audio. Closing the media socket ends the dialog. Registration withdrawal
or control loss retires the endpoint task before native account shutdown.
Remote hangup closes the media socket.

The IAX2 trial uses scheduled records on the answered gateway-to-station
lane. The native source owns its discontinuities. A reset on the next
span marks an epoch change. A full ring retains the uncredited span
with its original sample position and deadline. The return lane uses
ordinary PCM. The provisional descriptor permits cancellation while
waiting for the native IAX2 handshake.

The answered attachment also enables endpoint events. The station keeps
the exact prepared packet until its original deadline or an authenticated
native send receipt. WouldBlock polls cannot submit it twice. A positive
receipt means the native provider accepted the packet for transmission.
The remote phone may still lose the datagram. Completed digits use the
negotiated method and existing station policy. The phone peer never gets
permission to issue station commands merely by answering.

## Incoming SIP and IAX2 trials

The standalone station selects `incoming-sip` or `incoming-iax2` and sends
`register_incoming_sip` or `register_incoming_iax2` for one matching
account and at most one call. Select `incoming-sip-pair` and send
`register_incoming_sip_pair` for two callers on one SIP account. Both
peers must pass admission separately. Each uses its own sequence, endpoint
and media queues. Hanging up one leg leaves the other connected.

No incoming mode can dial. The registration callback can leave
one offer in the mailbox. Its admission deadline is two seconds.
The callback drops any excess handle. The worker
never sends an unsolicited control message.

* Every 50 ms the station sends the current `grant` and an `op` containing
  `poll` with a fresh `endpoint` UUID, increasing `sequence` starting at 1
  and a monotonic `expires` using the outbound limits. This also renews
  registration. Even an `idle` receipt must echo grant, endpoint and
  sequence. An `offered` receipt adds the positive native `call` generation,
  numeric `source` and negotiated `digits`.
* The station attaches a descriptor for that endpoint. Both sides keep
  media stopped. Product must authorize the source and take ownership of
  this exact peer before the station may send a positive decision. The
  station sends the same `grant` and an `op` containing `decision` with the
  exact `endpoint`, `sequence`, `call` and boolean `accept`.
* Only a timely positive decision permits a SIP answer. For IAX2 the
  provider has already authenticated the native transport. Its handshake
  grants no access to the station. Recheck the live peer, discard pending
  native inputs and refuse a source that cannot drain in 64 turns. Reject
  earlier jitter output by its original birth. Use the same scheduled
  source and completed digits as on outbound IAX2.
* Return the offer fields with state `answered` after SIP ACK or the
  approved IAX2 transfer. Return
  `declined` on refusal, cancellation or expiry. Only a matching positive
  receipt opens media. An invalid receipt or lost connection retires the
  pending peer. Never replay a decision or transfer another call on it.

These trials exclude adaptation notices and wideband audio.
Keep native ownership selected on deployed
stations until the full transport and endpoint recovery gates pass.

## Shared gateway PCM protocol v1

The shared versioned `librptadv_gateway_pcm.so.1` supplies both ends of the connection.
Phone requires its worker-side operations before opening a native registration.
The common Rust SDK is the only transport; this workspace owns no PCM parser or queue.
The station retains the sample clock, conversion and drift correction,
mix-minus and final transmit decision. An authenticated control owner supplies
the station PID and UID, an independent `Grant` and one connected Linux
`AF_UNIX/SOCK_SEQPACKET` descriptor. The station queues an Attach packet on
that connection first. Pass its peer descriptor to `Worker::attach` only
after it is readable. The worker verifies socket type, kernel peer credentials
and every byte of the grant, then returns an Attached packet. Any mismatch,
expiry, missing packet or failed acknowledgment closes the new descriptor.
The station must verify Attached before routing audio. The registration
grant alone grants no call access.

Each socket record contains exactly one packet. Integers and finite IEEE
binary32 samples are big-endian. UUIDs use their 16 bytes in RFC order.

| Offset | Bytes | Field |
| --- | --- | --- |
| 0 | 4 | ASCII `PCM1` |
| 4 | 1 | 1 Attach, 2 Attached, 3 station to gateway, 4 gateway to station |
| 5 | 1 | 0 contiguous, 1 explicit forward gap |
| 6 | 2 | Unsigned mono sample count |
| 8 | 16 | Station generation UUID |
| 24 | 16 | Worker incarnation UUID |
| 40 | 16 | Endpoint UUID |
| 56 | 8 | Unsigned nonzero endpoint generation |
| 64 | 8 | First sample position, inclusive, unsigned |
| 72 | 8 | Exclusive absolute Linux CLOCK_MONOTONIC deadline in nanoseconds |

Attach is 92 bytes. Flags and sample count are zero. The position is
the first station sample after conversion to the negotiated rate.
Both positions count samples at that rate. The deadline is the grant expiry.
Offset 80 holds the first gateway source sample position as u64. Offset
88 holds the negotiated mono source rate as u32 in Hz, 8000 through
48000. Attached differs only in byte 4.

Data carries 1 to 960 mono samples at offset 80, exactly four bytes each.
Its deadline preserves source age and cannot exceed the grant. Maintain
the next expected position separately per direction. A forward jump
requires the gap flag. Reject repeats, overlaps, wraparound, mismatched
identities and malformed packets without advancing. Expired valid spans
still consume their positions. Preserve gaps across every drop.

Run `Worker::run` on the shared non-audio Tokio executor. Each turn
handles at most two receives and two PCM sends without waiting, then sleeps
one millisecond. Each endpoint has two preallocated single-producer,
single-consumer rings of two blocks each. Pass only `Audio` to the serial
media owner. Supply the existing monotonic timestamp to `publish` and
`receive`. These operations perform no socket calls, allocation, clock
reads or task wakeups. A full ring rejects the newest span. Kernel
backpressure drops the attempted packet. Queue admission acknowledges
neither delivery nor transmission.

On control loss or revocation cancel and join the endpoint task. Expiry,
EOF or socket failure retires just that task and invalidates its queued
blocks. Drop both ends and obtain a new station decision, fresh endpoint
identity and acknowledgment on a new connection before reconnecting.
Never carry over a worker incarnation across restarts.

### Optional renewal on an established attachment

When a profile explicitly supports renewal, each side calls
`Worker::renewal(&mut audio)` once before starting the socket task. The
resulting `Lease` belongs to this exact worker and queue. Its
`expires()` getter returns the current monotonic deadline or zero after
either local owner drops. Use it to bound only newly prepared records.

Authenticate and confirm the extension on the control channel. Call
`lease.renew(now_ns(), &next)` on both sides with the original wire
`Grant` and a later `expires` no more than 600 seconds ahead. Keep both
sample origins unchanged, even on the station. Reject late, ambiguous
or mismatched confirmations. A renewal never revives an expired endpoint
or extends the deadline on queued audio, scheduled records or events.
Phone trials continue to use a fixed deadline.

### Optional scheduled records

Negotiate this extension for each direction on the authenticated control
channel. Before `run`, call `Worker::scheduled_sender()` at one end
and `Worker::scheduled_receiver()` at the other. This replaces ordinary
PCM in that direction only. The opposite direction and any agreed
endpoint events remain independent.

Use the PCM header with kind 7 toward the gateway or 8 toward the station.
Byte 5 is 1 to reset before delivering this span, otherwise 0. Keep
the absolute position and original deadline. Append a strictly increasing
nonzero u64 token at offset 80, original u32 timestamp in milliseconds
at offset 88 and zero to 960 mono samples starting at 92. An empty span
marks the end of a burst. Never rewind the position, even on a reset.

`ScheduledSender::submit` returns the admitted token. On `WouldBlock`,
retry the same position and samples with the original deadline. The
socket task retains a blocked span within that deadline. Receipt of a
span by `ScheduledReceiver::receive` does not confirm native delivery.
Keep the existing endpoint-specific receipt rules.

### Optional endpoint events

After both peers agree to events for an established attachment, each
calls `Worker::events()` once before `run`. The returned `Events` handle
adds two distinct two-record rings and at most two sends per owner turn.
An event has exactly 80 bytes and carries the same identities and deadline
as a PCM header. Byte 4 is 5 toward the gateway or 6 toward the station.
Byte 5 selects the event, byte 6 is zero and byte 7 carries its value.

| Selector | Value | Token at offset 64 |
| --- | --- | --- |
| 0 | Native audio send retired (0) or accepted (1) | Original sample position |
| 1 | Completed ASCII DTMF symbol, 0–9, A–D, * or # | Digit sequence |
| 2 | Native digit rejected (0) or accepted (1) | Original digit sequence |
| 3 | Remote radio unkey (0) or key (1) | Radio sequence |

Only selector 1 travels toward the gateway. Tokens increase strictly per
selector and direction. Events never consume PCM positions. A receipt
echoes the original deadline. Reject mismatched grants, expired or
replayed events and unexpected values. A lost receipt never permits a
second transmission. The endpoint profile chooses the supported subset.
Radio notifications cannot grant station or RF access.

## Building and testing

Use Debian 13 with the development packages in `debian/control`. The
controller SDK and providers must be from the same release, starting at
0.1.0~alpha30-1. Run `make quality` then `make platform-verify` in the
maintained isolated quality environment. Shared CI extracts the signed
SDK into `build/sdk` without running any controller maintainer scripts.
The Debian `pkg.rpt-advanced-phone-gateway.sdk` profile is for that staged
build only. Normal builds use installed headers and libraries.

`cargo test --locked --workspace` exercises the host, shared IPC and real
separate-process fixtures. Set `RPT_ADVANCED_LIBDIR` to the private
adapter directory when invoking Cargo directly. Loopback cases require
a disposable Asterisk installation and Python 3. `make coverage` uses the
controller's LLVM production line and branch checker on Debian 13 amd64.

The station authenticates each account stream separately. The same registration
receives inbound offers and handles outgoing calls without replacing the native
owner. The worker holds one kernel lease per canonical account, independent of
its request and generation. Debian sysusers and tmpfiles provision the
root-owned lease inode and a dedicated worker group; workers cannot replace it.
Failed activation does not open a second registration for the same account.

The socket ceiling of 8192 covers the station's supported managed-store inventory
bound (one unique registered phone binding per enabled port); it is not a claim
that a host can service 8192 calls. The socket admits two managed cohorts per
activation interval for initial setup and replacement. Resource exhaustion
causes the controller's account selection to fail, not to drop excess rows.
