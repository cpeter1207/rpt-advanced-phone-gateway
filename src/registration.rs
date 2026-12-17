//! Borrow private scalars from the bounded frame until the host copies them.
use base64::{Engine, engine::general_purpose::STANDARD};
use rptadv_json::{BorrowedChildren, decode_borrowed};
use rptadv_private_phone_host::phone::{AccountRow, PreparedAccount, Protocol};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use uuid::Uuid;
use zeroize::Zeroizing;

/// A station grant identifies one account and one operation for this worker.
#[derive(Clone, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    pub worker: Uuid,
    pub station: Uuid,
    request_id: Uuid,
    pub port_id: Uuid,
    pub account_id: Uuid,
    pub generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registration<'a> {
    op: &'a str,
    grant: Grant,
    #[serde(borrow)]
    account: Account<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Account<'a> {
    protocol: &'a str,
    server: &'a str,
    port: u16,
    // IAX2 public usernames can require JSON unescaping. Keep ordinary names borrowed.
    #[serde(borrow)]
    username: Cow<'a, str>,
    credential_b64: &'a str,
    jitter_ms: [u32; 3],
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Observe,
    Withdraw,
    Dial(crate::dial::Request),
    Advance(crate::dial::Advance),
    Poll(crate::dial::Endpoint),
    Decision(crate::dial::Decision),
    Policy(JitterPolicy),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JitterPolicy {
    pub jitter_ms: [u32; 3],
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Mode {
    Registration,
    Outbound,
    Bidirectional,
    ConcurrentSip,
    Incoming(usize),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    op: Action,
    grant: Grant,
}

/// Keep object shape strict, including nested records. Serde alone also
/// accepts structs as positional arrays. No private scalar becomes a Value.
fn parse<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Option<T> {
    let BorrowedChildren::Object(fields) = decode_borrowed(bytes).ok()?.children else {
        return None;
    };
    for key in ["grant", "account"] {
        if fields
            .get(key)
            .is_some_and(|field| !matches!(field.children, BorrowedChildren::Object(_)))
        {
            return None;
        }
    }
    if let Some(BorrowedChildren::Object(op)) = fields.get("op").map(|field| &field.children)
        && op
            .values()
            .any(|field| !matches!(field.children, BorrowedChildren::Object(_)))
    {
        return None;
    }
    serde_json::from_slice(bytes).ok()
}

impl Registration<'_> {
    /// Only the station can name the endpoint. Native validation and secret
    /// ownership remain with PreparedAccount, including transport limits.
    pub fn decode(bytes: &[u8], worker: Uuid) -> Option<(Grant, PreparedAccount, Mode)> {
        let Registration { op, grant, account }: Registration = parse(bytes)?;
        if grant.worker != worker || grant.station.is_nil() || grant.request_id.is_nil() {
            return None;
        }
        let protocol = match account.protocol {
            "sip" => Protocol::Sip,
            "iax2" => Protocol::Iax2,
            _ => return None,
        };
        let mode = match op {
            "register" => Mode::Registration,
            "register_bidirectional" => Mode::Bidirectional,
            "register_outbound_sip" if protocol == Protocol::Sip => Mode::Outbound,
            "register_outbound_sip_concurrent" if protocol == Protocol::Sip => Mode::ConcurrentSip,
            "register_outbound_iax2" if protocol == Protocol::Iax2 => Mode::Outbound,
            "register_incoming_sip" if protocol == Protocol::Sip => Mode::Incoming(1),
            "register_incoming_sip_pair" if protocol == Protocol::Sip => Mode::Incoming(2),
            "register_incoming_iax2" if protocol == Protocol::Iax2 => Mode::Incoming(1),
            _ => return None,
        };
        let mut secret = Zeroizing::new([0u8; 4096]);
        let size = STANDARD
            .decode_slice(account.credential_b64, secret.as_mut())
            .ok()?;
        let prepared = PreparedAccount::copy(AccountRow {
            port_id: *grant.port_id.as_bytes(),
            account_id: *grant.account_id.as_bytes(),
            generation: grant.generation,
            protocol,
            server: account.server,
            port: account.port,
            username: &account.username,
            credential: &secret[..size],
            jitter_ms: account.jitter_ms,
        })
        .ok()?;
        Some((grant, prepared, mode))
    }
}

impl Grant {
    pub fn command(&self, bytes: &[u8]) -> Option<Action> {
        let command: Command = parse(bytes)?;
        (command.grant == *self).then_some(command.op)
    }
}
