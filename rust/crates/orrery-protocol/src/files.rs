//! `files.stat` and `files.read`, a file's bytes in pieces: the rule of the first one's answer.

use orrery_js::json::Value;
use orrery_schema::Function;

pub use crate::generated::files::*;

pub(crate) static FUNCTIONS: &[Function] = &[Function::is(
    "protocol/src/files.ts#FilesStatResultSchema",
    "47e76e4e0e09293c",
    described_or_omitted,
)];

fn described_or_omitted(answer: &Value) -> bool {
    answer.get("file").is_none() != answer.get("omitted").is_none()
}
