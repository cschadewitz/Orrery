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
        "d742ae98228892c8",
        named_when_unchanged,
    ),
    Function::is(
        "protocol/src/files.ts#FilesStatResultSchema.2",
        "61b77e8c8016832f",
        one_answer,
    ),
];

/// Whether a path holds neither NUL nor another control character (C0, DEL, C1), nor half a surrogate
/// pair.
fn without_control_characters(path: &Value) -> bool {
    path.as_str()
        .is_some_and(|path| string::is_well_formed(path) && !path.contains(char::is_control))
}

/// A file is either described, omitted or unchanged.
fn one_answer(answer: &Value) -> bool {
    let given = ["file", "omitted", "unchanged"].map(|field| answer.get(field).is_some());
    given.into_iter().filter(|given| *given).count() == 1
}

/// An unchanged file is named by its hash, and only that one.
fn named_when_unchanged(answer: &Value) -> bool {
    answer.get("unchanged").is_none() == answer.get("contentHash").is_none()
}
