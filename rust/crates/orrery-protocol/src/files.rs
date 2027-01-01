//! `files.stat` and `files.read`, a file's bytes in pieces: the rule of the first one's answer.

use orrery_js::json::Value;
use orrery_js::string;
use orrery_schema::Function;

pub use crate::generated::files::*;

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/files.ts#WorkspaceFileRefSchema",
        "212a3c3ce245d8bb",
        without_control_characters,
    ),
    Function::is(
        "protocol/src/files.ts#FilesStatResultSchema",
        "47e76e4e0e09293c",
        described_or_omitted,
    ),
];

/// Whether a path holds neither NUL nor another control character (C0, DEL, C1), nor half a surrogate
/// pair.
fn without_control_characters(path: &Value) -> bool {
    path.as_str()
        .is_some_and(|path| string::is_well_formed(path) && !path.contains(char::is_control))
}

fn described_or_omitted(answer: &Value) -> bool {
    answer.get("file").is_none() != answer.get("omitted").is_none()
}
