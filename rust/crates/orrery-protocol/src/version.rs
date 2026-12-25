//! Protocol versioning. `major` changes when an existing message changes shape or meaning, `minor`
//! when messages or fields are added. A client and a daemon are compatible when their majors match
//! and the daemon is at least as new as the client.

use orrery_base::{OrreryError, Result};
use serde::Serialize;


pub use crate::generated::version::*;

/// The previous major this build still speaks, as its last minor, or `None` when there is no window
/// open (#880, docs/UPDATING.md "Protocol compatibility window"). A release that bumps
/// `PROTOCOL_VERSION.major` to N sets it to the final N-1.x, and the next major replaces it.
pub const PREVIOUS_PROTOCOL: Option<ProtocolVersion> = None;

/// The versions one side speaks: its own, and the previous major while a window is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolWindow {
    pub current: ProtocolVersion,
    pub previous: Option<ProtocolVersion>,
}

/// This build's window, as a daemon: what it answers `hello` in.
pub const PROTOCOL_WINDOW: ProtocolWindow = ProtocolWindow {
    current: PROTOCOL_VERSION,
    previous: PREVIOUS_PROTOCOL,
};

/// This build's window, as a client: what it offers in `hello` and accepts back.
pub const CLIENT_PROTOCOL_WINDOW: ProtocolWindow = ProtocolWindow {
    current: CLIENT_PROTOCOL,
    previous: PREVIOUS_PROTOCOL,
};

// The constants above are not built by `window_of`, so its rule is checked here.
const _: () = {
    if let Some(previous) = PREVIOUS_PROTOCOL {
        assert!(previous.major == PROTOCOL_VERSION.major - 1);
        assert!(previous.major == CLIENT_PROTOCOL.major - 1);
    }
};

/// A window from a current version and an optional previous one, checked for shape.
pub fn window_of(current: ProtocolVersion, previous: Option<ProtocolVersion>) -> Result<ProtocolWindow> {
    if let Some(previous) = &previous
        && previous.major != current.major - 1
    {
        return Err(OrreryError::plain(format!(
            "a protocol window spans one major: {} is not the major before {}",
            format_protocol_version(previous),
            format_protocol_version(&current)
        )));
    }
    Ok(ProtocolWindow { current, previous })
}

/// Which of a window's two versions an exchange uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolRelation {
    Current,
    Previous,
}

impl ProtocolRelation {
    pub const fn as_str(self) -> &'static str {
        match self {
            ProtocolRelation::Current => "current",
            ProtocolRelation::Previous => "previous",
        }
    }
}

pub fn format_protocol_version(v: &ProtocolVersion) -> String {
    format!("{}.{}", v.major, v.minor)
}

/// Whether `client` may talk to `daemon`.
pub fn is_compatible(client: &ProtocolVersion, daemon: &ProtocolVersion) -> bool {
    client.major == daemon.major && daemon.minor >= client.minor
}

/// Whether a peer that reads `reader` knows what `since` brought.
pub(crate) fn reads(reader: &ProtocolVersion, major: i64, minor: i64) -> bool {
    reader.major > major || (reader.major == major && reader.minor >= minor)
}

/// The daemon's half of the negotiation: given what a client offered (its own version, then its
/// `fallback` if it sent one), the version the daemon answers in, or `None` to refuse. The highest
/// common major wins, so two peers on the same major never fall back.
pub fn negotiate_protocol<'w>(
    offered: &[ProtocolVersion],
    window: &'w ProtocolWindow,
) -> Option<(&'w ProtocolVersion, ProtocolRelation)> {
    let previous = window.previous.as_ref().map(|v| (v, ProtocolRelation::Previous));
    [(&window.current, ProtocolRelation::Current)]
        .into_iter()
        .chain(previous)
        .find(|(daemon, _)| offered.iter().any(|client| is_compatible(client, daemon)))
}

/// The client's half: whether a daemon that answered `hello` with `daemon` speaks this client's
/// current protocol, its previous one, or neither.
pub fn daemon_relation(daemon: &ProtocolVersion, window: &ProtocolWindow) -> Option<ProtocolRelation> {
    if is_compatible(&window.current, daemon) {
        return Some(ProtocolRelation::Current);
    }
    let previous = window.previous.as_ref()?;
    is_compatible(previous, daemon).then_some(ProtocolRelation::Previous)
}

/// What a client puts in `hello`: the version it offers, its fallback while a window is open, and the
/// version whose replies this build can parse (`reads`, #2380).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HelloOffer {
    pub protocol: ProtocolVersion,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<ProtocolVersion>,
    pub reads: ProtocolVersion,
}

pub fn hello_offer(window: &ProtocolWindow) -> HelloOffer {
    HelloOffer {
        protocol: window.current.clone(),
        fallback: window.previous.clone(),
        reads: PROTOCOL_VERSION,
    }
}

/// The daemon's refusal sentence: what the client spoke and what this daemon accepts.
pub fn describe_protocol_refusal(offered: &[ProtocolVersion], window: &ProtocolWindow) -> String {
    let client = offered
        .iter()
        .map(format_protocol_version)
        .collect::<Vec<_>>()
        .join(" or ");
    let current = format_protocol_version(&window.current);
    let accepts = match &window.previous {
        Some(previous) => format!(
            "{current} and accepts {}.x clients up to {}",
            previous.major,
            format_protocol_version(previous)
        ),
        None => current,
    };
    format!("client speaks protocol {client}, daemon speaks {accepts}")
}
