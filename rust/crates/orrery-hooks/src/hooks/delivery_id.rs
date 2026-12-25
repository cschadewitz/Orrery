//! Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): a
//! delivery's id. It is a function of the hook's reference and where the event sits in its log,
//! so the same event reaching the same hook has the same id however often it is seen: live, read
//! back after a full queue, replayed after a restart. That is what makes opening a delivery in
//! the journal idempotent and a redelivery carry the id of the first delivery.
//!
//! `hd_` and 26 Crockford base32 digits: the first 130 bits of SHA-256 over the canonical JSON of
//! the reference and the cursor. A daemon record's cursor key is the daemon process's boot id,
//! since those records are numbered afresh by each process.

use orrery_base::json;
use orrery_core::hooks::canonical_hook_json;
use orrery_js::string;
use orrery_store::HookJournalCursor;
use sha2::{Digest as _, Sha256};

pub(super) const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const DIGITS: usize = 26;

/// The stable id of `hook_ref`'s delivery of the event at `cursor`.
pub fn hook_delivery_id(hook_ref: &str, cursor: &HookJournalCursor) -> String {
    let named = canonical_hook_json(&json!({
        "version": 1,
        "ref": hook_ref,
        "cursor": {
            "source": cursor.source.as_str(),
            "key": cursor.key,
            "seq": cursor.seq,
            "index": cursor.index,
        },
    }));
    let digest = Sha256::digest(string::to_utf8(&named).as_bytes());
    let mut out = String::from("hd_");
    let (mut bits, mut value) = (0, 0_u32);
    for byte in digest {
        value = (value << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(CROCKFORD[(value >> bits) as usize & 31]));
            if out.len() == "hd_".len() + DIGITS {
                return out;
            }
        }
        value &= (1 << bits) - 1;
    }
    out
}
