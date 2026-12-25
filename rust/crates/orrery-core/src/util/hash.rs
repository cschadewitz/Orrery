//! Content hashing, used for artifact identity and cache keys.

use sha2::{Digest as _, Sha256};

/// `createHash("sha256").update(content).digest("hex")` for text.
pub fn sha256(content: &str) -> String {
    sha256_bytes(orrery_js::string::to_utf8(content).as_bytes())
}

/// The same for bytes.
pub fn sha256_bytes(content: &[u8]) -> String {
    hex::encode(Sha256::digest(content))
}
