//! What a dashboard and a phone send and are sent, against what TypeScript makes of it
//! (rust/vectors/protocol/projections.rec.mjs): each value is a shared fixture with things changed in it.

use std::collections::HashMap;

use indexmap::IndexMap;
use orrery_js::json::{self, Value};
use orrery_protocol::generated::GRAPH;
use orrery_protocol::host_resources::{
    HostResourceSnapshot, ResourceCompletion, ResourceSnapshotConnection, ResourceSnapshotProvenance,
    advance_resource_snapshot, compose_resource_snapshot, host_resources_for_reader, parse_workstream_summary,
    resource_warnings, takes_host_reader, valid_operator_host_resources_result,
};
use orrery_protocol::{
    DashboardPacketKind, HOST_RESOURCE_SNAPSHOT_SCHEMA, MobileConsequence, MobilePacketKind, MobileSignedCommand,
    ProjectionDecodeResult, ProtocolVersion, mobile_command_signing_message, parse_dashboard_packet,
    parse_mobile_invalidated, parse_mobile_packet,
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
struct Step {
    base: String,
    #[serde(default)]
    edits: Vec<Vec<Value>>,
    #[serde(default)]
    generations: Vec<i64>,
    instance: Option<String>,
    #[serde(default)]
    fresh: bool,
}

impl Step {
    fn value(&self, bases: &HashMap<String, Base>) -> Value {
        edited(&bases[&self.base].value, &self.edits)
    }
}

fn kept(cursor: &ResourceSnapshotProvenance) -> Value {
    json!({
        "daemonInstanceId": cursor.daemon_instance_id,
        "hostId": cursor.host_id,
        "bootId": cursor.boot_id,
        "sequence": cursor.sequence,
        "ageMs": cursor.age_ms,
    })
}

#[test]
fn a_client_keeps_and_refuses_snapshots_as_typescript_does() {
    let bases = bases();
    load("protocol/projections.advance").check_values(|case| {
        let mut cursor: Option<ResourceSnapshotProvenance> = None;
        let mut said = Vec::new();
        for step in case.input::<Vec<Step>>() {
            let next: HostResourceSnapshot = json::from_value(step.value(&bases)).unwrap();
            let connection = ResourceSnapshotConnection {
                expected_daemon_instance_id: step.instance.as_ref().unwrap_or(&next.daemon_instance_id),
                request_generation: step.generations[0],
                current_generation: step.generations[1],
            };
            let previous = cursor.as_ref().filter(|_| !step.fresh);
            let next = advance_resource_snapshot(previous, &next, &connection);
            said.push(next.as_ref().map_or(Value::Null, kept));
            cursor = next.or(cursor);
        }
        answer(&said.into())
    });
}

#[derive(Deserialize)]
struct Composed {
    host: Step,
    summary: Step,
    completion: Completion,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Completion {
    collected_at: String,
    host_elapsed_ms: f64,
    summary_elapsed_ms: f64,
}

#[test]
fn a_snapshot_is_composed_as_typescript_does() {
    let bases = bases();
    load("protocol/projections.compose").check(|case| {
        let Composed {
            host,
            summary,
            completion,
        } = case.input();
        let completion = ResourceCompletion {
            collected_at: completion.collected_at,
            host_elapsed_ms: completion.host_elapsed_ms,
            summary_elapsed_ms: completion.summary_elapsed_ms,
        };
        let host = HostResourceSnapshot::parse(&host.value(&bases)).unwrap();
        let summary = parse_workstream_summary(&summary.value(&bases)).unwrap();
        match compose_resource_snapshot(&host, &summary, &completion) {
            Ok(snapshot) => {
                assert_eq!(resource_warnings(&snapshot), snapshot.warnings);
                Answer::Output(json::stringify(&snapshot))
            }
            // Its callers answer the same for every failure.
            Err(_) if matches!(case.answer, Answer::Error(_)) => case.answer.clone(),
            Err(error) => panic!("{}: {error}", case.name),
        }
    });
}

/// A machine whose CPU and memory its system reported (#1819).
#[test]
fn a_snapshot_of_windows_or_macos_is_taken_as_typescript_does() {
    load("protocol/host-readers.schema").check_values(|case| {
        let taken = HOST_RESOURCE_SNAPSHOT_SCHEMA.safe_parse(&case.input::<Value>());
        let issue = |issue: &orrery_schema::Issue| json!([issue.path, issue.message]);
        let issues = taken
            .err()
            .map(|error| error.issues.iter().map(issue).collect::<Vec<_>>());
        answer(&json!(issues))
    });
}

#[derive(Deserialize)]
struct Reader {
    snapshot: Value,
    reader: Option<ProtocolVersion>,
}

#[test]
fn a_client_is_sent_cpu_and_memory_of_windows_and_macos_as_typescript_does() {
    load("protocol/host-readers.reader").check_values(|case| {
        let Reader { snapshot, reader } = case.input();
        let snapshot = HostResourceSnapshot::parse(&snapshot).unwrap();
        let own = host_resources_for_reader(snapshot.clone(), reader.as_ref());
        let own = Some(own).filter(|own| *own != snapshot);
        assert!(own.as_ref().is_none_or(valid_operator_host_resources_result));
        answer(&json::to_value(&own))
    });
}

#[test]
fn only_a_daemons_own_list_says_that_a_method_takes_the_protocol() {
    let listed = ["operator.hostResources".to_owned()];
    assert!(takes_host_reader(Some(&listed), "operator.hostResources"));
    assert!(!takes_host_reader(Some(&listed), "dashboard.overview"));
    assert!(!takes_host_reader(Some(&[]), "operator.hostResources"));
    assert!(!takes_host_reader(None, "operator.hostResources"));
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
