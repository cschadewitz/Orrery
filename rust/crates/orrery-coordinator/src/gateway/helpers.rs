//! What the gateway keeps of a call: digests, the identifiers it names, receipts and codes.

use std::cmp::Ordering;

use indexmap::IndexSet;
use orrery_base::{Json, NodeError, OrreryError};
use orrery_js::{json, regexp, string};
use orrery_model::COORDINATOR_REFS_MAX;
use orrery_protocol::ProtocolFault;
use orrery_store_format::sqlite::database::SqliteErrcode;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::value::{get, text};
use crate::views::saved_view_id;
use orrery_delegation::remote_client::RemoteFault;

/// An identifier the journal may hold: one token of at most 256 characters.
pub(crate) fn is_ref(value: &str) -> bool {
    regexp!(r"^[^\s]{1,256}$").test(value)
}

const ARG_REF_KEYS: &[&str] = &[
    "runId",
    "stepRunId",
    "workflowId",
    "requestId",
    "artifactId",
    "workItemId",
    "operationId",
    "viewId",
];

/// One line of `text`, at most `max` characters.
pub(crate) fn clip_line(text: &str, max: usize) -> String {
    let line = regexp!(r"\s+", "g").replace(text, " ");
    let line = string::trim(&line);
    if string::len(line) <= max {
        line.to_owned()
    } else {
        let end = isize::try_from(max).unwrap_or(isize::MAX) - 1;
        format!("{}…", string::slice(line, 0, Some(end)))
    }
}

/// JSON with object keys sorted, so equal values hash equally.
pub fn stable_json(value: &Json) -> String {
    json::stringify(&sorted(value))
}

fn sorted(value: &Json) -> Json {
    match value {
        Json::Array(items) => Json::Array(items.iter().map(sorted).collect()),
        Json::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by(|(a, _), (b, _)| locale_order(a, b));
            Json::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key.clone(), sorted(value)))
                    .collect(),
            )
        }
        value => value.clone(),
    }
}

/// `a.localeCompare(b)`, faster for the plain names most keys are.
fn locale_order(a: &str, b: &str) -> Ordering {
    let plain = |text: &str| text.bytes().all(|byte| byte.is_ascii_lowercase());
    if plain(a) && plain(b) {
        a.cmp(b)
    } else {
        string::locale_compare(a, b)
    }
}

/// `sha256:` and the hex digest of `value`'s stable JSON.
pub fn coordinator_digest(value: &Json) -> String {
    let text = stable_json(value);
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(string::to_utf8(&text).as_bytes()))
    )
}

/// Identifiers in the order they were first seen, each once.
#[derive(Default)]
struct Refs(Vec<String>);

impl Refs {
    fn add(&mut self, value: Option<&str>) {
        if let Some(value) = value.filter(|value| is_ref(value) && !self.0.iter().any(|known| known == value)) {
            self.0.push(value.to_owned());
        }
    }

    fn done(mut self) -> Vec<String> {
        self.0.truncate(COORDINATOR_REFS_MAX as usize);
        self.0
    }
}

/// The identifiers a tool call's arguments name, as the journal keeps them.
pub fn argument_refs(args: Option<&Json>) -> Vec<String> {
    let mut refs = Refs::default();
    if let Some(args) = args {
        for key in ARG_REF_KEYS {
            refs.add(text(args, key));
        }
    }
    refs.done()
}

/// The identifiers an answer names: its rows' ids and runs, at most `COORDINATOR_REFS_MAX`.
pub fn result_refs(result: Option<&Json>) -> Vec<String> {
    let mut refs = Refs::default();
    let Some(result) = result else {
        return refs.done();
    };
    for item in get(result, "items").and_then(Json::as_array).into_iter().flatten() {
        refs.add(text(item, "id"));
        refs.add(text(item, "runId"));
    }
    for key in ARG_REF_KEYS {
        refs.add(text(result, key));
    }
    // A view a `ui.*` answer is about (#1974): `view.id`.
    refs.add(saved_view_id(Some(result)));
    refs.done()
}

/// The code an error carries, whatever its class: `error.code`.
fn thrown_code(error: &OrreryError) -> Option<&str> {
    if error.is_orrery() {
        return Some(error.code().as_str());
    }
    let fault = error.downcast_ref::<RemoteFault>().map(|fault| fault.code.as_str());
    let protocol = || error.downcast_ref::<ProtocolFault>().map(|fault| fault.code.as_str());
    let node = || error.downcast_ref::<NodeError>().map(|error| error.code);
    let sqlite = || error.attached::<SqliteErrcode>().map(|_| "ERR_SQLITE_ERROR");
    fault.or_else(protocol).or_else(node).or_else(sqlite)
}

/// A refusal's stable code, one line and short enough for the journal.
pub fn error_code(error: &OrreryError) -> String {
    thrown_code(error)
        .filter(|code| regexp!("^[A-Z_]{1,64}$").test(code))
        .unwrap_or("INTERNAL")
        .to_owned()
}

/// A refusal's own message, one line and bounded, for a covered draft call the agent must correct.
pub(crate) fn refusal_message(error: &OrreryError) -> Option<String> {
    (!error.message().is_empty()).then(|| clip_line(error.message(), 500))
}

/// `Buffer.byteLength(JSON.stringify(args ?? {}))`.
pub(super) fn args_bytes(args: &Json) -> usize {
    if args.is_null() { 2 } else { json_bytes(args) }
}

/// `Buffer.byteLength(JSON.stringify(value))`.
pub(super) fn json_bytes(value: &impl Serialize) -> usize {
    string::byte_len(&json::stringify(value))
}

/// `[...new Set([first, ...rest])].slice(0, COORDINATOR_REFS_MAX)`.
pub(super) fn refs_with(first: &str, rest: Vec<String>) -> Vec<String> {
    distinct(std::iter::once(first.to_owned()).chain(rest))
}

/// The refs in their order, each once, at most `COORDINATOR_REFS_MAX`.
pub(super) fn distinct(refs: impl IntoIterator<Item = String>) -> Vec<String> {
    let refs: IndexSet<String> = refs.into_iter().collect();
    refs.into_iter().take(COORDINATOR_REFS_MAX as usize).collect()
}

/// Whether the code is a guard's refusal, decided before the method runs.
pub(super) fn is_denial(code: &str) -> bool {
    matches!(code, "AUTH_FORBIDDEN" | "AUTH_INVALID" | "AUTH_REQUIRED")
}

#[cfg(test)]
mod tests {
    use orrery_base::ErrorCode;

    use super::*;

    #[test]
    fn names_an_error_by_the_code_it_carries() {
        let full = OrreryError::plain("database or disk is full").attach(SqliteErrcode(13));
        assert_eq!(error_code(&full), "ERR_SQLITE_ERROR");
        assert_eq!(error_code(&NodeError::of("ENOENT", "open").into()), "ENOENT");
        assert_eq!(error_code(&OrreryError::new(ErrorCode::RunState, "no")), "RUN_STATE");
        assert_eq!(error_code(&OrreryError::plain("no")), "INTERNAL");
    }
}
