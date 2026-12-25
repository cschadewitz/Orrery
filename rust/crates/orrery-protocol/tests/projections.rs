//! What a dashboard and a phone send and are sent, against what TypeScript makes of it
//! (rust/vectors/protocol/projections.rec.mjs): each value is a shared fixture with things changed in it.

use std::collections::HashMap;

use indexmap::IndexMap;
use orrery_js::json::{self, Value};
use orrery_protocol::generated::GRAPH;
use orrery_protocol::{
    DashboardPacketKind, MobileConsequence, MobilePacketKind, MobileSignedCommand, ProjectionDecodeResult,
    mobile_command_signing_message, parse_dashboard_packet, parse_mobile_invalidated, parse_mobile_packet,
};
use orrery_vectors::{Answer, load};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
struct Base {
    schema: String,
    value: Value,
}

fn bases() -> HashMap<String, Base> {
    let vectors = load("protocol/projections.bases");
    let base = |case: &orrery_vectors::Case| (case.name.clone(), case.answer.output());
    vectors.cases().iter().map(base).collect()
}

#[derive(Deserialize)]
struct Edited {
    base: String,
    /// `[path, value]` sets a value, `[path]` removes one.
    edits: Vec<Vec<Value>>,
    expected: Option<String>,
}

fn index(key: &Value) -> usize {
    key.as_u64().unwrap() as usize
}

fn edited(value: &Value, edits: &[Vec<Value>]) -> Value {
    let mut whole = value.clone();
    for edit in edits {
        let Some((last, path)) = edit[0].as_array().unwrap().split_last() else {
            whole = edit[1].clone();
            continue;
        };
        let parent = path.iter().fold(&mut whole, |at, key| match at {
            Value::Array(list) => &mut list[index(key)],
            other => &mut other[key.as_str().unwrap()],
        });
        match (parent, edit.get(1)) {
            (Value::Array(list), Some(set)) => list[index(last)] = set.clone(),
            (Value::Array(list), None) => drop(list.remove(index(last))),
            (Value::Object(object), Some(set)) => {
                object.insert(last.as_str().unwrap().to_owned(), set.clone());
            }
            (Value::Object(object), None) => drop(object.shift_remove(last.as_str().unwrap())),
            // A property set on `null` or a text throws there, so no case does it.
            (other, _) => panic!("{other} has no members"),
        }
    }
    whole
}

fn hashed(value: &Value) -> Value {
    let hash = Sha256::digest(json::stringify(value).as_bytes());
    json!({ "value": hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>() })
}

fn answer(value: &Value) -> Answer {
    Answer::Output(json::stringify(value))
}

fn decoded(result: ProjectionDecodeResult<Value>) -> Answer {
    let refusal = match result {
        Ok(value) => return answer(&hashed(&value)),
        Err(refusal) => refusal,
    };
    let mut said = json!({ "ok": false, "reason": refusal.reason.as_str() });
    if let Some(path) = refusal.path {
        said["path"] = path.into();
    }
    answer(&said)
}

#[test]
fn the_schemas_answer_as_typescript_does() {
    let bases = bases();
    load("protocol/projections.schemas").check(|case| {
        let input: Edited = case.input();
        let base = &bases[&input.base];
        let schema = GRAPH.find(&base.schema).expect("a schema of this crate");
        let issues = match schema.safe_parse(&edited(&base.value, &input.edits)) {
            Ok(value) => return answer(&hashed(&value)),
            // `new URL` throws there for a dashboard URL that is none.
            Err(_) if matches!(case.answer, Answer::Error(_)) => return case.answer.clone(),
            Err(error) => error.issues,
        };
        let issues: Vec<Value> = issues.iter().map(|issue| json!([issue.path, issue.message])).collect();
        answer(&json!({ "issues": issues }))
    });
}

#[test]
fn the_packets_decode_as_typescript_decodes_them() {
    let bases = bases();
    load("protocol/projections.packets").check(|case| {
        let input: Edited = case.input();
        let packet = edited(&bases[&input.base].value, &input.edits);
        let expected = input.expected.as_deref();
        decoded(if input.base.starts_with("dashboard") {
            parse_dashboard_packet(&packet, expected.map(|kind| DashboardPacketKind::parse(kind).unwrap()))
        } else {
            parse_mobile_packet(&packet, expected.map(|kind| MobilePacketKind::parse(kind).unwrap()))
        })
    });
    load("protocol/projections.invalidated").check(|case| {
        let input: Edited = case.input();
        decoded(parse_mobile_invalidated(&edited(
            &bases[&input.base].value,
            &input.edits,
        )))
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Signed {
    workspace_id: String,
    enrollment_id: String,
    command_id: String,
    kind: String,
    presentation_revision: String,
    nonce: String,
    target: IndexMap<String, String>,
    payload: IndexMap<String, String>,
}

#[test]
fn a_command_is_signed_and_described_as_typescript_does() {
    load("protocol/projections.signing").check(|case| {
        let command: Signed = case.input();
        Answer::json(&mobile_command_signing_message(&MobileSignedCommand {
            workspace_id: &command.workspace_id,
            enrollment_id: &command.enrollment_id,
            command_id: &command.command_id,
            kind: &command.kind,
            presentation_revision: &command.presentation_revision,
            nonce: &command.nonce,
            target: &command.target,
            payload: &command.payload,
        }))
    });
    load("protocol/projections.consequence").check(|case| {
        let (key, values): (String, IndexMap<String, String>) = case.input();
        let consequence = MobileConsequence::ALL.into_iter().find(|it| it.key() == key);
        Answer::json(&consequence.unwrap().text(&values))
    });
}
