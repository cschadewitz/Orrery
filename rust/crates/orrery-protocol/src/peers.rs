//! What the schemas of packages/protocol/src/peers.ts check beyond their shapes: the bytes of a
//! steer's text.

use orrery_js::string::byte_len;
use orrery_schema::Function;

use crate::PEERS_STEER_MAX_BYTES;

pub static FUNCTIONS: &[Function] = &[Function::is(
    "protocol/src/peers.ts#PeersSteerParamsSchema",
    "5637775f9adaab64",
    |text| byte_len(text.as_str().unwrap_or_default()) as i64 <= PEERS_STEER_MAX_BYTES,
)];
