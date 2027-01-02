//! Bytes made ready to send (#2534, #2539): the run's protected values taken out of text, or the file
//! withheld when it is not text and holds one. One way for every file whose bytes this daemon holds
//! whole, whoever recorded it.
//!
//! Text is what is said to be text and is valid UTF-8; the rest is searched as it is, whatever its
//! type (`protected_bytes.rs` says what a search does not find).

use orrery_core::util::hash::sha256_bytes;
use orrery_protocol::{FILE_MAX_BYTES, FileOmitted, FileOmittedReason, is_text_media_type};

use super::media_type::{MEDIA_HEAD_BYTES, served_media_type};
use super::prepared_bodies::{Body, Prepared};
use super::protected_bytes::{Redacted, holds_protected, redact_text_bytes};

pub(super) fn too_large(what: &str) -> FileOmitted {
    FileOmitted {
        reason: FileOmittedReason::TooLarge,
        detail: format!("{what}, more than the {FILE_MAX_BYTES} bytes a daemon sends"),
    }
}

fn protected() -> FileOmitted {
    FileOmitted {
        reason: FileOmittedReason::Protected,
        detail: "this file holds a value its run protects, and is not text that the value could be taken out of"
            .to_owned(),
    }
}

/// `bytes` as they are sent when `media_type` is what they are said to be. No needle may be empty. For
/// the blocking pool: a file may have 256 MiB, and everything else this daemon does goes on beside it.
pub(super) fn prepare_bytes(mut bytes: Vec<u8>, media_type: &str, needles: &[String]) -> Prepared {
    let max = FILE_MAX_BYTES as usize;
    if bytes.len() > max {
        return Prepared::Omitted(too_large(&format!("{} bytes", bytes.len())));
    }
    let mut redacted = false;
    if !needles.is_empty() {
        if is_text_media_type(media_type) && std::str::from_utf8(&bytes).is_ok() {
            match redact_text_bytes(&bytes, needles, max) {
                Redacted::Unchanged => {}
                Redacted::Changed(safe) => {
                    bytes = safe;
                    redacted = true;
                }
                Redacted::TooLarge => {
                    return Prepared::Omitted(too_large("with its protected values replaced this file is"));
                }
            }
        } else if holds_protected(&bytes, needles) {
            return Prepared::Omitted(protected());
        }
    }
    Prepared::Body(Body {
        content_hash: sha256_bytes(&bytes),
        media_type: served_media_type(media_type, &bytes[..bytes.len().min(MEDIA_HEAD_BYTES)]),
        redacted,
        bytes: bytes.into(),
        ..Body::default()
    })
}
