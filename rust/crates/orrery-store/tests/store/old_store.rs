//! A store written before #220, replayed by the code that came after it.
//!
//! #220 widened two event payloads (`AgentUpdateSummary` gained `args` and `result`, and
//! `human.requested.options` stopped being `string[]`) and promised that no migration would be
//! needed for either. This is that promise, tested against the thing it is about: real JSONL lines
//! on disk, written here by hand in the old shape and read back through `JsonlEventStore`, not
//! through a fixture builder that would have been updated along with the schema.
//!
//! If this file has to be edited to make it pass, the store format broke.

use orrery_base::{Json, json, system_clock};
use orrery_core::events::{pending_human_inputs, reduce_run};
use orrery_js::json as js;
use orrery_model::{OrreryEventType, RunState};
use orrery_store::{EventStore, JsonlEventStore};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, typed, write};

const RUN_ID: &str = "run_pre040";

/// Copied from what a v0.3.0 Orrery wrote, not generated: `options` is an array of strings and the
/// `agent.update` summary stops at `status`.
const OLD_LINES: &str = concat!(
    r#"{"id":"evt_0","seq":0,"runId":"run_pre040","at":"2026-01-02T03:04:00.000Z","type":"run.created","#,
    r#""payload":{"workflowId":"review","workflowVersion":"1","workspace":{"hostId":"local","cwd":"/w"},"#,
    r#""vars":{"ticket":"Orrery-1"}}}"#,
    "\n",
    r#"{"id":"evt_1","seq":1,"runId":"run_pre040","at":"2026-01-02T03:04:01.000Z","type":"run.started","payload":{}}"#,
    "\n",
    r#"{"id":"evt_2","seq":2,"runId":"run_pre040","at":"2026-01-02T03:04:02.000Z","type":"step.scheduled","#,
    r#""payload":{"stepRunId":"s_gate","nodeId":"approve","nodeType":"gate","attempt":1}}"#,
    "\n",
    r#"{"id":"evt_3","seq":3,"runId":"run_pre040","at":"2026-01-02T03:04:03.000Z","type":"step.started","#,
    r#""payload":{"stepRunId":"s_gate","inputArtifactIds":[]}}"#,
    "\n",
    r#"{"id":"evt_4","seq":4,"runId":"run_pre040","at":"2026-01-02T03:04:04.000Z","type":"agent.update","#,
    r#""payload":{"stepRunId":"s_gate","sessionId":"sess_1","update":{"kind":"tool_call","toolCallId":"tc_1","#,
    r#""title":"Read src/index.ts","toolKind":"read","status":"completed","locations":["src/index.ts"]}}}"#,
    "\n",
    r#"{"id":"evt_5","seq":5,"runId":"run_pre040","at":"2026-01-02T03:04:05.000Z","type":"human.requested","#,
    r#""payload":{"stepRunId":"s_gate","requestId":"hi_1","kind":"decision","question":"Ship the rollout?","#,
    r#""options":["approve","hold"],"context":{"artifact":"art_review"}}}"#,
    "\n",
    r#"{"id":"evt_6","seq":6,"runId":"run_pre040","at":"2026-01-02T03:04:06.000Z","type":"step.waiting","#,
    r#""payload":{"stepRunId":"s_gate","on":"human-input","detail":"hi_1"}}"#,
    "\n",
    r#"{"id":"evt_7","seq":7,"runId":"run_pre040","at":"2026-01-02T03:04:07.000Z","type":"run.paused","payload":{}}"#,
    "\n",
);

/// The store, and its directory while the test needs it.
fn old_store() -> (JsonlEventStore, TempDir) {
    let dir = TempDir::new();
    std::fs::create_dir(dir.join("runs")).unwrap();
    write(&dir.join(&format!("runs/{RUN_ID}.jsonl")), OLD_LINES);
    (JsonlEventStore::new(dir.path(), system_clock(), None), dir)
}

async fn state(store: &JsonlEventStore) -> RunState {
    reduce_run(&store.read(RUN_ID).await.unwrap()).unwrap()
}

#[tokio::test(flavor = "local")]
async fn reads_every_line_without_a_migration() {
    let (store, _dir) = old_store();
    let events = store.read(RUN_ID).await.unwrap();
    let seqs: Vec<_> = events.iter().map(|event| event.seq).collect();
    assert_eq!(seqs, [0, 1, 2, 3, 4, 5, 6, 7]);
}

#[tokio::test(flavor = "local")]
async fn reads_a_gates_bare_string_options_as_options_that_are_their_own_ids_and_labels() {
    let (store, _dir) = old_store();
    let state = state(&store).await;
    assert_eq!(
        js::to_value(&state.human_inputs["hi_1"].options),
        json!([{ "id": "approve", "label": "approve" }, { "id": "hold", "label": "hold" }]),
    );
}

#[tokio::test(flavor = "local")]
async fn still_offers_that_gate_as_a_pending_question_rather_than_failing_validation() {
    let (store, _dir) = old_store();
    let state = state(&store).await;
    let pending = pending_human_inputs(&state);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "hi_1");
    assert_eq!(pending[0].question, "Ship the rollout?");
    // And it can still be answered with the word it always could be.
    assert!(pending[0].options.iter().any(|option| option.id == "approve"));
}

#[tokio::test(flavor = "local")]
async fn reads_a_tool_call_with_no_stored_body_as_one_with_nothing_to_expand() {
    let (store, _dir) = old_store();
    let events = store.read(RUN_ID).await.unwrap();
    let update = events
        .iter()
        .find(|event| event.event_type() == OrreryEventType::AgentUpdate)
        .unwrap();
    let summary = js::to_value(update)["payload"]["update"].take();
    assert_eq!(summary["title"], "Read src/index.ts");
    assert_eq!(summary["locations"], json!(["src/index.ts"]));
    assert_eq!(summary.get("args"), None);
    assert_eq!(summary.get("result"), None);
}

#[tokio::test(flavor = "local")]
async fn replays_to_the_same_run_state_it_always_did() {
    let (store, _dir) = old_store();
    let state = state(&store).await;
    let seen: Json = json!({
        "status": js::to_value(&state.run.status),
        "vars": js::to_value(&state.run.vars),
        "waitingOn": js::to_value(&state.steps["s_gate"].waiting_on),
        "lastSeq": state.last_seq,
    });
    assert_eq!(
        seen,
        json!({ "status": "paused", "vars": { "ticket": "Orrery-1" }, "waitingOn": "human-input", "lastSeq": 7 }),
    );
}

#[tokio::test(flavor = "local")]
async fn appends_to_an_old_log_without_rewriting_what_is_already_in_it() {
    let (store, dir) = old_store();
    let answered = typed(json!({
        "type": "human.answered",
        "runId": RUN_ID,
        "payload": { "stepRunId": "s_gate", "requestId": "hi_1", "answer": "approve" },
    }));
    assert_eq!(store.append(answered).await.unwrap().seq, 8);
    let text = crate::support::read(&dir.join(&format!("runs/{RUN_ID}.jsonl")));
    assert!(text.starts_with(OLD_LINES));
    let state = state(&store).await;
    // The answer recorded against the old bare-string option still matches one of its ids.
    let gate = &state.human_inputs["hi_1"];
    assert_eq!(js::to_value(&gate.answer), json!("approve"));
    assert!(gate.options.iter().any(|option| option.id == "approve"));
    assert!(pending_human_inputs(&state).is_empty());
}

#[tokio::test(flavor = "local")]
async fn finds_the_old_lines_through_the_filter_on_raw_lines_that_read_types_uses() {
    let (store, _dir) = old_store();
    let wanted = [OrreryEventType::HumanRequested, OrreryEventType::AgentUpdate];
    let found = store.read_types(RUN_ID, &wanted).await.unwrap();
    let types: Vec<_> = found.iter().map(|event| event.event_type()).collect();
    assert_eq!(types, [OrreryEventType::AgentUpdate, OrreryEventType::HumanRequested]);
}
