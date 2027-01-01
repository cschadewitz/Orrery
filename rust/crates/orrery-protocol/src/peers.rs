//! What the schemas of packages/protocol/src/peers.ts check beyond their shapes: the bytes of a
//! steer's text.

use orrery_js::string::byte_len;
use orrery_schema::Function;

use crate::PEERS_STEER_MAX_BYTES;

pub static FUNCTIONS: &[Function] = &[Function::is(
    "protocol/src/peers.ts#PeersSteerParamsSchema",
    "5637775f9adaab64",
    // UTF-8 bytes.
    |text| (text.as_str()).is_some_and(|text| byte_len(text) as i64 <= PEERS_STEER_MAX_BYTES),
)];
