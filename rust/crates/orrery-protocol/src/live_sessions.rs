//! Live session controls, from packages/protocol/src/live-sessions.ts (#1144, #1181). The methods, params
//! and results are generated.

use orrery_js::string;
use serde_json::Value;

pub use crate::generated::live_sessions::*;

/// The text of a `steer` control (#1174) is at most `LIVE_STEER_MAX_BYTES` bytes.
pub fn live_steer_fits(text: &Value) -> bool {
    text.as_str()
        .is_none_or(|text| string::byte_len(text) as i64 <= LIVE_STEER_MAX_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_guidance_of_a_steer_in_bytes() {
        assert!(live_steer_fits(&Value::from("a".repeat(16_384))));
        assert!(!live_steer_fits(&Value::from("a".repeat(16_385))));
        assert!(live_steer_fits(&Value::from("é".repeat(8_192))));
        assert!(!live_steer_fits(&Value::from("é".repeat(8_193))));
    }
}
