//! The cursor of `files.list` (#2544): where the next page starts, sealed.
//! From packages/daemon/src/files/list/cursor.ts.
//!
//! It holds the last name that was looked at, which may be of a file that was left out, so it is
//! encrypted: nothing in it can be read, or made up. It is bound to its run and step. The key is this
//! daemon's while it runs, so a cursor from before a restart is refused, and the client starts again.

use std::collections::BTreeSet;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use orrery_base::{OrreryError, Result, json};
use orrery_js::buffer::{from_base64, to_base64url};
use orrery_js::json::{from_value, parse_slice, stringify};
use orrery_protocol::{ProtocolFault, ProtocolOnlyErrorCode};
use orrery_sys::crypto::random_bytes;
use serde::{Deserialize, Serialize};

use super::gaps::Gap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// The last event of the run's log that counts for this listing: what came later is for the next one.
    pub up_to: i64,
    pub after: After,
    /// What the pages before could not cover.
    pub gaps: BTreeSet<Gap>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum After {
    /// After which file the log recorded, newest first: its event, and its place within that.
    Recorded { event: i64, n: usize },
    /// After which path of which folder.
    Named { folder: String, path: String },
}

const NONCE_BYTES: usize = 12;

pub struct Cursors {
    cipher: Aes256Gcm,
}

impl Default for Cursors {
    fn default() -> Self {
        Cursors {
            cipher: Aes256Gcm::new(&random_bytes::<32>().into()),
        }
    }
}

impl Cursors {
    pub fn seal(&self, run_id: &str, step_run_id: Option<&str>, place: &Place) -> Result<String> {
        let nonce = random_bytes::<NONCE_BYTES>();
        let text = stringify(place);
        let bound = bound_to(run_id, step_run_id);
        let payload = Payload {
            msg: text.as_bytes(),
            aad: bound.as_bytes(),
        };
        let sealed = self
            .cipher
            .encrypt(&Nonce::from(nonce), payload)
            .map_err(|_| OrreryError::plain("a cursor could not be sealed"))?;
        Ok(to_base64url(&[&nonce[..], &sealed].concat()))
    }

    pub fn open(&self, run_id: &str, step_run_id: Option<&str>, cursor: &str) -> Result<Place> {
        let opened = || {
            let bytes = from_base64(cursor);
            let (nonce, sealed) = bytes.split_first_chunk::<NONCE_BYTES>()?;
            let bound = bound_to(run_id, step_run_id);
            let payload = Payload {
                msg: sealed,
                aad: bound.as_bytes(),
            };
            let text = self.cipher.decrypt(&Nonce::from(*nonce), payload).ok()?;
            from_value(parse_slice(&text).ok()?).ok()
        };
        opened().ok_or_else(|| {
            let message = "this cursor is not one for this list; start the list again";
            ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, message).into()
        })
    }
}

fn bound_to(run_id: &str, step_run_id: Option<&str>) -> String {
    stringify(&json!([run_id, step_run_id]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_opens_whole_and_for_its_own_run_and_step_only() {
        let cursors = Cursors::default();
        let place = Place {
            up_to: 12,
            after: After::Named {
                folder: String::new(),
                path: "src/main.ts".to_owned(),
            },
            gaps: BTreeSet::from([Gap::Names, Gap::NoStart]),
        };
        let cursor = cursors.seal("run-1", Some("step-1"), &place).unwrap();
        assert_eq!(cursors.open("run-1", Some("step-1"), &cursor).unwrap(), place);
        assert!(!String::from_utf8_lossy(&from_base64(&cursor)).contains("main.ts"));
        assert_ne!(cursors.seal("run-1", Some("step-1"), &place).unwrap(), cursor);
        for (run, step) in [("run-2", Some("step-1")), ("run-1", Some("step-2")), ("run-1", None)] {
            assert!(cursors.open(run, step, &cursor).is_err());
        }
        assert!(Cursors::default().open("run-1", Some("step-1"), &cursor).is_err());
        // Cut anywhere, or with one bit that is another.
        let bytes = from_base64(&cursor);
        for at in 0..bytes.len() {
            assert!(
                cursors
                    .open("run-1", Some("step-1"), &to_base64url(&bytes[..at]))
                    .is_err()
            );
            let mut broken = bytes.clone();
            broken[at] ^= 1;
            assert!(cursors.open("run-1", Some("step-1"), &to_base64url(&broken)).is_err());
        }
    }
}
