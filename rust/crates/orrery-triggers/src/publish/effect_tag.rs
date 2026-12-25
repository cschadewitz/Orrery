//! The hidden effect tag on Orrery's own pull request comments (#1852, experimental flag
//! `feedback-triggers`; design 9.4).
//!
//! Creating a comment is not idempotent, and people and agents may post under one shared account,
//! so neither the author nor the text can say a comment is Orrery's. The last line of every comment
//! the publisher posts is an HTML comment (not rendered by GitHub):
//!
//! ```text
//! <!-- orrery-effect v1 <effectId> <hmac> -->
//! ```
//!
//! where `hmac` is HMAC-SHA256 under the daemon's effect key over the effect id, the repository's
//! provider id and pull request number the effect was authorized for, and the SHA-256 of the text
//! above that line. So a tag verifies only on the exact comment it was made for, on the pull
//! request it was made for:
//!
//! - nobody without the key can make one;
//! - a tag quoted into other text, a tagged comment edited by anyone, or a tagged body copied to
//!   another pull request or repository, no longer verifies;
//! - a valid tag proves only that this key made the text for that effect and that pull request. It
//!   does not say who posted it: the publisher's reconciliation also requires its own verified
//!   account and the exact stored body digest. It is used to settle a lost response and to
//!   suppress Orrery's own output in intake, never to grant anything.

use hmac::{Hmac, KeyInit, Mac};
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_js::{buffer, number, regexp, string};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// The smallest effect key accepted, in bytes.
pub const EFFECT_KEY_MIN_BYTES: usize = 32;

/// The pull request a tagged comment is for, by the repository's provider id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectTagScope {
    pub repository_id: i64,
    pub pr_number: i64,
}

fn mac(key: &[u8], effect_id: &str, scope: EffectTagScope, text: &str) -> Result<[u8; 32]> {
    let EffectTagScope {
        repository_id,
        pr_number,
    } = scope;
    if [repository_id, pr_number]
        .iter()
        .any(|n| *n <= 0 || !number::is_safe_integer(*n as f64))
    {
        return Err(refuse(
            "a tag's scope is a repository id and a pull request number",
            "effect-scope",
        ));
    }
    if key.len() < EFFECT_KEY_MIN_BYTES {
        let message = format!("the effect key is shorter than {EFFECT_KEY_MIN_BYTES} bytes");
        return Err(refuse(&message, "effect-key"));
    }
    let text_digest = buffer::to_hex(&Sha256::digest(string::to_utf8(text).as_bytes()));
    let mut hmac = Hmac::<Sha256>::new_from_slice(key).map_err(OrreryError::foreign)?;
    hmac.update(
        format!("orrery-effect v1\n{effect_id}\ngithub:{repository_id}:{pr_number}\n{text_digest}").as_bytes(),
    );
    Ok(hmac.finalize().into_bytes().into())
}

fn refuse(message: &str, reason: &str) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(json!({ "reason": reason }))
}

/// `text` with its tag line appended, for the pull request `scope`: the exact body to post.
pub fn tag_comment(key: &[u8], effect_id: &str, scope: EffectTagScope, text: &str) -> Result<String> {
    if !regexp!("^[A-Za-z0-9][A-Za-z0-9._:-]{0,199}$").test(effect_id) {
        return Err(refuse("an effect id in a tag is a plain identifier", "effect-id"));
    }
    let plain = effect_body_text(text);
    let tag = buffer::to_hex(&mac(key, effect_id, scope, &plain)?);
    Ok(format!("{plain}\n<!-- orrery-effect v1 {effect_id} {tag} -->"))
}

/// The effect id of `body`, observed on the pull request `scope`, when its last line is a tag that
/// verifies under `key` for exactly the text above it and that pull request; `None` for anything
/// else (no tag, a forged or quoted tag, an edited body, a body from elsewhere).
pub fn verified_effect(key: &[u8], scope: EffectTagScope, stored: &str) -> Result<Option<String>> {
    let body = effect_body_text(stored);
    let tag = regexp!(r"\n<!-- orrery-effect v1 ([A-Za-z0-9][A-Za-z0-9._:-]{0,199}) ([0-9a-f]{64}) -->$");
    let Some(m) = tag.exec(&body) else { return Ok(None) };
    let (effect_id, hex) = (m.get(1).unwrap_or_default(), m.get(2).unwrap_or_default());
    let expected = mac(key, effect_id, scope, &body[..m.bytes.start])?;
    let same = bool::from(expected.ct_eq(buffer::from_hex(hex).as_slice()));
    Ok(same.then(|| effect_id.to_owned()))
}

/// `body` with LF line ends, as the publisher digests it: a provider may hand a body back with CRLF.
pub fn effect_body_text(body: &str) -> String {
    body.replace("\r\n", "\n")
}
