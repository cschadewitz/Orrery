//! The pinned host keys: ssh known-hosts files of Orrery's own, the only trust a tunnel has.

use orrery_base::json;
use orrery_js::json::stringify;
use orrery_js::{regexp, string};
use orrery_sys::SysResult;
use orrery_sys::fs::{WriteOptions, sync as fs};

/// Where a pin file stands. A broken pin fails closed until the person resets it: otherwise deleting
/// or truncating the file would silently enroll a new key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinState {
    /// Never enrolled, so the next connect may pin whatever the server presents (accept-new).
    None,
    /// A readable key is on file.
    Pinned,
    /// The pin was enrolled before (its marker `<file>.enrolled` exists) or the file exists, but it
    /// is now missing, empty or unreadable.
    Broken,
}

pub fn pin_state(known_hosts_file: &str) -> PinState {
    match fs::read_text(known_hosts_file) {
        // A known_hosts line: `<host pattern> <key type> <base64 key>`.
        Ok(text) if regexp!(r"^[^#\s]\S*\s+\S+\s+[A-Za-z0-9+/]+=*(\s|$)", "m").test(&text) => PinState::Pinned,
        Err(error) if error.is("ENOENT") && !fs::exists(enrollment_marker(known_hosts_file)) => PinState::None,
        Ok(_) | Err(_) => PinState::Broken,
    }
}

/// The keys a profile's pins vouch for, server and jump host, as one string: what a credential is
/// bound to, and what a tunnel reports for the pins it sealed.
pub fn tunnel_key_identity(known_hosts_file: &str, jump: bool) -> String {
    let keys = |file: &str| key_identity_of(&fs::read_text(file).ok()?);
    let jump = jump.then(|| keys(&format!("{known_hosts_file}.jump"))).flatten();
    identity(keys(known_hosts_file).as_deref(), jump.as_deref())
}

pub(super) fn identity(server: Option<&str>, jump: Option<&str>) -> String {
    stringify(&json!([server, jump]))
}

/// The keys a pin file's text vouches for, as `<type> <base64>` (one per line, sorted), or `None`
/// when it holds none.
pub(super) fn key_identity_of(text: &str) -> Option<String> {
    let mut keys: Vec<String> = regexp!(r"^[^#\s]\S*\s+(\S+)\s+([A-Za-z0-9+/]+=*)(?:\s|$)", "gm")
        .match_all(text)
        .iter()
        .filter_map(|line| Some(format!("{} {}", line.get(1)?, line.get(2)?)))
        .collect();
    keys.sort_by(|a, b| string::compare(a, b));
    keys.dedup();
    (!keys.is_empty()).then(|| keys.join("\n"))
}

/// True only for a usable pin; a broken one is not pinned.
pub(super) fn pinned(known_hosts_file: &str) -> bool {
    pin_state(known_hosts_file) == PinState::Pinned
}

fn enrollment_marker(known_hosts_file: &str) -> String {
    format!("{known_hosts_file}.enrolled")
}

/// Record that this pin file was enrolled, so a later loss of it fails closed.
pub fn mark_pin_enrolled(known_hosts_file: &str) -> SysResult<()> {
    let marker = enrollment_marker(known_hosts_file);
    if !pinned(known_hosts_file) || fs::exists(&marker) {
        return Ok(());
    }
    fs::write_file_with(marker, "enrolled\n", WriteOptions::mode(0o600))
}
