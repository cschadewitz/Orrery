//! What of an event is public and what stays sealed, over real encrypted files and stores opened again:
//! origins (#883), actors (#365), effect reviews and checkpoints (#357), scoped approvals, continuations,
//! and history from before the protection.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Result, json, system_clock};
use orrery_core::events::reduce_run;
use orrery_core::workflow::parse_workflow;
use orrery_js::json as js;
use orrery_model::{ORRERY_EVENT_SCHEMA, OrreryEvent, OrreryEventInput};
use orrery_store::{
    DurableEventAppend, EventFilter, EventJournal as _, EventRange, EventStore, ExecutionObserveLimits, ExecutionStore,
    FileExecutionStore, InMemoryEventStore, InMemoryExecutionStore, InMemoryWorkflowVersionStore, JsonlEventStore,
    ProtectedEventStore, Stores, WorkflowVersionStore, execution_events, file_stores, observe,
};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, names_in, read, run_started, typed};

/// The protected event store over `dir`, as a process that starts opens it.
fn opened(dir: &TempDir) -> ProtectedEventStore {
    let public = JsonlEventStore::new(dir.path(), system_clock(), None);
    let execution = FileExecutionStore::new(dir.path());
    ProtectedEventStore::new(Rc::new(public), Rc::new(execution), None)
}

async fn put_inputs(execution: &dyn ExecutionStore, run_id: &str, over: Json) {
    let mut inputs = json!({
        "runId": run_id,
        "workflowId": "wf",
        "workflowVersion": "1",
        "vars": {},
        "sensitiveNames": [],
        "secrets": [],
    });
    inputs
        .as_object_mut()
        .unwrap()
        .extend(over.as_object().unwrap().clone());
    execution.put_inputs(typed(inputs)).await.unwrap();
}

fn event(r#type: &str, run_id: &str, payload: Json) -> OrreryEventInput {
    typed(json!({ "type": r#type, "runId": run_id, "payload": payload }))
}

/// `run.created` with these fields besides the ones every run has.
fn created(run_id: &str, over: Json) -> OrreryEventInput {
    let mut payload = json!({
        "workflowId": "wf",
        "workflowVersion": "1",
        "workspace": { "hostId": "h", "cwd": "/w" },
        "vars": {},
        "executionInputsStored": true,
    });
    payload
        .as_object_mut()
        .unwrap()
        .extend(over.as_object().unwrap().clone());
    event("run.created", run_id, payload)
}

/// The events with their sealed originals.
async fn restored(dir: &TempDir, events: &[OrreryEvent]) -> Vec<OrreryEvent> {
    let execution = FileExecutionStore::new(dir.path());
    execution_events(events.to_vec(), &execution).await.unwrap()
}

fn payload_of(event: &OrreryEvent) -> Json {
    js::to_value(event)["payload"].clone()
}

// ------------------------------------------------------------------------------- run origin

const RUN: &str = "run_01JD0000000000000000000001";
const PARENT_STEP: &str = "step_01JD0000000000000000000000";

fn origin() -> Json {
    json!({
        "workspaceId": "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11",
        "runId": "run_01JD0000000000000000000000",
        "stepRunId": PARENT_STEP,
    })
}

async fn delegated(secret: &str) -> (TempDir, Vec<OrreryEvent>) {
    let dir = TempDir::new();
    let execution = FileExecutionStore::new(dir.path());
    put_inputs(&execution, RUN, json!({ "secrets": [secret] })).await;
    let input = created(RUN, json!({ "origin": origin() }));
    opened(&dir).append(input).await.unwrap();
    let stored = opened(&dir).read(RUN).await.unwrap();
    (dir, stored)
}

fn origin_of(events: &[OrreryEvent]) -> Option<Json> {
    let origin = reduce_run(events).unwrap().run.origin?;
    Some(js::to_value(&origin))
}

#[tokio::test(flavor = "local")]
async fn shows_a_runs_origin_on_the_public_projection_when_no_secret_is_involved() {
    let (_dir, stored) = delegated("private-token-value").await;
    assert_eq!(origin_of(&stored), Some(origin()));
}

#[tokio::test(flavor = "local")]
async fn leaves_an_origin_a_secret_touched_off_the_public_projection_and_keeps_it_privately() {
    let (dir, stored) = delegated(PARENT_STEP).await;
    assert!(!js::stringify(&stored).contains(PARENT_STEP));
    assert_eq!(origin_of(&stored), None);
    assert_eq!(origin_of(&restored(&dir, &stored).await), Some(origin()));
}

#[test]
fn refuses_an_origin_that_is_not_canonical_ids_in_the_event_schema() {
    let accepts = |field: Option<(&str, &str)>| {
        let mut event = js::to_value(&created(RUN, json!({ "origin": origin() })));
        if let Some((name, value)) = field {
            event["payload"]["origin"][name] = json!(value);
        }
        for (name, value) in [
            ("id", json!("evt_1")),
            ("seq", json!(0)),
            ("at", json!("2026-11-22T00:00:00.000Z")),
        ] {
            event[name] = value;
        }
        ORRERY_EVENT_SCHEMA.accepts(&event)
    };
    assert!(accepts(None));
    for bad in [
        ("workspaceId", "ws"),
        ("runId", "run-parent"),
        ("stepRunId", "s 1"),
        ("note", "x"),
    ] {
        assert!(!accepts(Some(bad)), "{bad:?}");
    }
}

// ------------------------------------------------------------------------------- run actor

/// The public run log names who acted and never the credential they used. The sealed execution record keeps
/// the whole actor, which is where resume and admission checks read it.
#[tokio::test(flavor = "local")]
async fn keeps_only_the_principal_id_in_the_public_log() {
    let run_id = "run-actor";
    let actor = json!({ "principalId": "alice", "credentialId": "cred-alice-1" });
    let actors = |events: &[OrreryEvent]| -> Vec<Json> {
        events
            .iter()
            .filter_map(|event| payload_of(event).get("actor").cloned())
            .collect()
    };
    for sealed in [true, false] {
        let dir = TempDir::new();
        let mut first = created(run_id, json!({ "actor": actor }));
        if sealed {
            put_inputs(&FileExecutionStore::new(dir.path()), run_id, json!({})).await;
        } else {
            let mut raw = js::to_value(&first);
            raw["payload"]
                .as_object_mut()
                .unwrap()
                .shift_remove("executionInputsStored");
            first = typed(raw);
        }
        let events = opened(&dir);
        for input in [
            first,
            run_started(run_id),
            event(
                "step.scheduled",
                run_id,
                json!({ "stepRunId": "s1", "nodeId": "g", "nodeType": "gate", "attempt": 1 }),
            ),
            event(
                "step.started",
                run_id,
                json!({ "stepRunId": "s1", "inputArtifactIds": [] }),
            ),
            event(
                "human.requested",
                run_id,
                json!({
                    "stepRunId": "s1",
                    "requestId": "in_1",
                    "kind": "decision",
                    "question": "Go?",
                    "options": [{ "id": "go", "label": "Go" }],
                    "context": {},
                }),
            ),
            event(
                "human.answered",
                run_id,
                json!({ "stepRunId": "s1", "requestId": "in_1", "answer": "go", "actor": actor }),
            ),
            event("run.cancelled", run_id, json!({ "reason": "stop", "actor": actor })),
        ] {
            events.append(input).await.unwrap();
        }
        let stored = opened(&dir).read(run_id).await.unwrap();
        assert_eq!(actors(&stored), vec![json!({ "principalId": "alice" }); 3]);
        assert!(!js::stringify(&stored).contains("cred-alice-1"));
        if sealed {
            // The sealed originals still carry the credential, for resume and admission checks.
            assert_eq!(actors(&restored(&dir, &stored).await), vec![actor.clone(); 3]);
        }
    }
}

// ----------------------------------------------------------- effect reviews and checkpoints

/// Side-effect evidence and review decisions survive redaction even when a secret collides with them.
#[tokio::test(flavor = "local")]
async fn keeps_a_failed_steps_effect_and_the_decision_of_its_review() {
    let (dir, run_id) = (TempDir::new(), "run-effect");
    // Secrets that collide with the enum values, and one only the note carries.
    let secrets = json!({ "secrets": ["none", "run-again", "abandon", "private-review-note"] });
    put_inputs(&FileExecutionStore::new(dir.path()), run_id, secrets).await;
    let events = opened(&dir);
    let scheduled = |step: &str, attempt: i64| {
        let step = json!({ "stepRunId": step, "nodeId": "a", "nodeType": "custom:x", "attempt": attempt });
        event("step.scheduled", run_id, step)
    };
    let started = |step: &str| {
        event(
            "step.started",
            run_id,
            json!({ "stepRunId": step, "inputArtifactIds": [] }),
        )
    };
    for input in [
        created(run_id, json!({})),
        run_started(run_id),
        scheduled("s1", 1),
        started("s1"),
        event(
            "step.failed",
            run_id,
            json!({
                "stepRunId": "s1",
                "error": { "code": "X", "message": "none" },
                "willRetry": true,
                "effect": "none",
            }),
        ),
        scheduled("s2", 2),
        started("s2"),
        event(
            "run.failed",
            run_id,
            json!({ "error": { "code": "X", "message": "lost" } }),
        ),
        event(
            "step.effect.reviewed",
            run_id,
            json!({ "stepRunId": "s2", "decision": "run-again", "note": "private-review-note" }),
        ),
    ] {
        events.append(input).await.unwrap();
    }
    let stored = opened(&dir).read(run_id).await.unwrap();
    let public = reduce_run(&stored).unwrap();
    assert!(public.steps["s1"].no_effect);
    let review = |step: &orrery_model::StepRun| js::to_value(step.effect_review.as_ref().unwrap());
    assert_eq!(review(&public.steps["s2"])["decision"], json!("run-again"));
    assert!(!js::stringify(&stored).contains("private-review-note"));
    let restored = reduce_run(&restored(&dir, &stored).await).unwrap();
    let review = review(&restored.steps["s2"]);
    assert_eq!(review["decision"], json!("run-again"));
    assert_eq!(review["note"], json!("private-review-note"));
}

/// A checkpoint attempt's seed keeps its structure through redaction; its data and vars stay private.
#[tokio::test(flavor = "local")]
async fn round_trips_a_checkpoint_seed_whose_identities_collide_with_secrets() {
    const TOKEN: &str = "private-token-value";
    let (dir, run_id) = (TempDir::new(), "run-attempt");
    // Values that collide with structural fields, plus one only the data and vars carry.
    let inputs = json!({
        "vars": { "token": TOKEN },
        "sensitiveNames": ["token"],
        "secrets": ["approve", "build", "s_src", 1, TOKEN],
    });
    put_inputs(&FileExecutionStore::new(dir.path()), run_id, inputs).await;
    let from = json!({ "runId": "run-src", "stepRunId": "s_src" });
    let artifact = json!({
        "id": "art_1",
        "kind": "spec",
        "name": "spec",
        "mediaType": "text/markdown",
        "contentHash": "0".repeat(64),
        "size": 1,
        "version": 1,
        "producedBy": from,
        "parents": [],
        "data": { "note": TOKEN },
        "createdAt": "2026-11-22T00:00:00.000Z",
    });
    let step = json!({
        "stepRunId": "s_new",
        "from": from,
        "nodeId": "build",
        "nodeType": "gate",
        "attempt": 1,
        "result": { "choice": "approve", "artifactIds": ["art_1"], "data": { "said": TOKEN } },
        "children": [],
        "completedAt": "2026-11-22T00:00:00.000Z",
    });
    let seed = json!({
        "vars": { "token": TOKEN },
        "checkpoint": {
            "runId": "run-src",
            "stepRunId": "s_src",
            "steps": [step],
            "artifacts": [artifact],
            "vars": { "token": TOKEN, "buildAttempt": 1 },
        },
    });
    opened(&dir).append(created(run_id, seed)).await.unwrap();

    let stored = opened(&dir).read(run_id).await.unwrap();
    let public = js::to_value(&reduce_run(&stored).unwrap());
    assert_eq!(public["run"]["checkpoint"], from);
    let step = &public["steps"]["s_new"];
    assert_eq!(
        [&step["nodeId"], &step["attempt"], &step["status"], &step["reusedFrom"]],
        [&json!("build"), &json!(1), &json!("completed"), &from]
    );
    assert_eq!(step["result"]["choice"], json!("approve"));
    assert_eq!(step["result"]["artifactIds"], json!(["art_1"]));
    let artifact = &public["artifacts"]["art_1"];
    assert_eq!(artifact["id"], json!("art_1"));
    assert_eq!(artifact["producedBy"]["stepRunId"], json!("s_src"));
    assert!(!js::stringify(&stored).contains(TOKEN));

    let restored = js::to_value(&reduce_run(&restored(&dir, &stored).await).unwrap());
    assert_eq!(restored["steps"]["s_new"]["result"]["data"], json!({ "said": TOKEN }));
    assert_eq!(restored["run"]["vars"]["token"], json!(TOKEN));
    assert_eq!(restored["run"]["vars"]["buildAttempt"], json!(1));
}

// --------------------------------------------------------------------------- scoped approvals

const DISCLOSURE: &str = "private-synthetic-disclosure";

struct Approval {
    dir: TempDir,
    stores: Stores,
    event: OrreryEvent,
}

fn stores_of(dir: &TempDir) -> Stores {
    file_stores(dir.path(), None, None).unwrap()
}

fn permission(over: Json) -> OrreryEventInput {
    let mut payload = json!({
        "stepRunId": "step",
        "sessionId": "session",
        "title": "create a scoped rule",
        "decision": "scoped-rule-save-accepted",
        "scopedApprovalRef": "approval",
    });
    payload
        .as_object_mut()
        .unwrap()
        .extend(over.as_object().unwrap().clone());
    event("agent.permission", "run", payload)
}

async fn approval() -> Approval {
    let dir = TempDir::new();
    let stores = stores_of(&dir);
    put_inputs(&*stores.execution, "run", json!({})).await;
    let entry = json!({ "entry": { "scope": DISCLOSURE, "choice": "save" } });
    let event = stores.events.append(permission(entry)).await.unwrap();
    Approval { dir, stores, event }
}

impl Approval {
    fn payload_ref(&self) -> &str {
        self.event.execution_payload_ref.as_deref().unwrap()
    }

    fn private(&self) -> String {
        self.dir.join("private-execution")
    }
}

#[tokio::test(flavor = "local")]
async fn protects_an_explicit_save_without_a_secret_match_survives_restart_and_records_no_answer() {
    let own = approval().await;
    assert_eq!(
        payload_of(&own.event),
        payload_of(&typed(json!({
            "id": "e", "seq": 0, "at": "2026-11-22T00:00:00.000Z", "runId": "run",
            "type": "agent.permission", "payload": js::to_value(&permission(json!({})))["payload"],
        })))
    );
    let answered = [orrery_model::OrreryEventType::HumanAnswered];
    let answers = own.stores.events.read_types("run", &answered).await.unwrap();
    assert!(answers.is_empty());
    let events = stores_of(&own.dir).events.read("run").await.unwrap();
    assert!(!js::stringify(&events).contains(DISCLOSURE));
    let restored = restored(&own.dir, &events).await;
    assert_eq!(
        payload_of(&restored[0])["entry"],
        json!({ "scope": DISCLOSURE, "choice": "save" })
    );
    for name in names_in(&own.private()) {
        let bytes = std::fs::read(format!("{}/{name}", own.private())).unwrap();
        let held = bytes
            .windows(DISCLOSURE.len())
            .any(|part| part == DISCLOSURE.as_bytes());
        assert!(!held, "{name}");
    }
}

#[tokio::test(flavor = "local")]
async fn redacts_every_scoped_approval_metadata_field_from_public_reads_and_notifications() {
    const SECRET: &str = "synthetic-secret";
    const UUID_SECRET: &str = "8a729bca-466a-4d7b-98d4-86b7ad8c17b6";
    for (reference, public_reference) in [("x", "x"), (SECRET, "[REDACTED]"), (UUID_SECRET, "[REDACTED]")] {
        let dir = TempDir::new();
        let stores = stores_of(&dir);
        put_inputs(&*stores.execution, "run", json!({ "secrets": [SECRET, UUID_SECRET] })).await;
        let notified = Rc::new(RefCell::new(Vec::new()));
        let heard = notified.clone();
        let listener = Rc::new(move |event: &OrreryEvent| heard.borrow_mut().push(event.clone()));
        let subscription = stores.events.subscribe(listener, EventFilter::default());
        let input = permission(json!({
            "title": format!("{SECRET} title"),
            "decision": format!("{SECRET} decision"),
            "toolCallId": format!("{SECRET} tool call"),
            "scopedApprovalRef": reference,
            "entry": { "choice": "save", "privateScope": SECRET },
        }));
        let event = stores.events.append(input.clone()).await.unwrap();
        drop(subscription);
        let persisted = stores_of(&dir).events.read("run").await.unwrap();
        let notified = notified.take();
        assert_eq!((notified.len(), persisted.len()), (1, 1));
        for public in [&event, &persisted[0], &notified[0]] {
            let text = js::stringify(public);
            assert!(!text.contains(SECRET) && !text.contains(UUID_SECRET), "{text}");
            let payload = payload_of(public);
            assert_eq!(payload["title"], json!("[REDACTED] title"));
            assert_eq!(payload["decision"], json!("[REDACTED] decision"));
            assert_eq!(payload["toolCallId"], json!("[REDACTED] tool call"));
            assert_eq!(payload["scopedApprovalRef"], json!(public_reference));
            assert_eq!(payload.get("entry"), None);
        }
        let restored = restored(&dir, &persisted).await;
        assert_eq!(payload_of(&restored[0]), js::to_value(&input)["payload"]);
    }
}

const LIMITS: ExecutionObserveLimits = ExecutionObserveLimits { max_records: 32 };

#[tokio::test(flavor = "local")]
async fn the_final_synchronous_seal_refuses_any_change_without_rehydrating_protected_text() {
    for target in ["payload", "key", "inputs", "overlay", "new-overlay"] {
        let own = approval().await;
        let execution = &own.stores.execution;
        let overlay = typed(json!({ "sensitiveNames": [], "secrets": ["synthetic-overlay"] }));
        execution.add_sensitivity("run", overlay).await.unwrap();
        let read = async || {
            execution
                .get_payload("run", own.payload_ref(), "agent.permission")
                .await
        };
        let (_, observed) = observe(execution.observer().unwrap(), read, LIMITS).await.unwrap();
        observed.assert_unchanged().unwrap().unwrap();
        observed.verify_unchanged().await.unwrap();
        if target == "new-overlay" {
            let nothing = typed(json!({ "sensitiveNames": [], "secrets": [] }));
            execution.add_sensitivity("run", nothing).await.unwrap();
        } else {
            let name = match target {
                "payload" => format!("{}.payload.json", own.payload_ref()),
                "key" => ".execution-key".to_owned(),
                "inputs" => "run.inputs.json".to_owned(),
                _ => {
                    let mut names = names_in(&own.private()).into_iter();
                    names.find(|name| name.contains(".sensitivity.")).unwrap()
                }
            };
            let file = format!("{}/{name}", own.private());
            let mut bytes = std::fs::read(&file).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            std::fs::write(&file, bytes).unwrap();
        }
        observed.assert_unchanged().unwrap().unwrap_err();
        observed.verify_unchanged().await.unwrap_err();
    }
}

#[tokio::test(flavor = "local")]
async fn a_fresh_observer_refuses_missing_proof_and_never_repairs_or_recreates_it() {
    let own = approval().await;
    let name = format!("{}.payload.json", own.payload_ref());
    std::fs::remove_file(format!("{}/{name}", own.private())).unwrap();
    let execution = FileExecutionStore::new(own.dir.path());
    let read = async || {
        execution
            .get_payload("run", own.payload_ref(), "agent.permission")
            .await
    };
    assert!(observe(&execution, read, LIMITS).await.is_err());
    assert!(!names_in(&own.private()).contains(&name));
}

#[tokio::test(flavor = "local")]
async fn an_approval_cannot_use_the_public_only_fallback_when_protected_inputs_are_absent() {
    let dir = TempDir::new();
    let stores = stores_of(&dir);
    let entry = json!({ "entry": { "private": "synthetic-private-scope" } });
    assert!(stores.events.append(permission(entry)).await.is_err());
    let permissions = [orrery_model::OrreryEventType::AgentPermission];
    assert!(stores.events.read_types("run", &permissions).await.unwrap().is_empty());
}

// ------------------------------------------------------------------------------ continuations

const NOTE: &str = "private-continuation-note-fixture";

fn continuation(run_id: &str) -> OrreryEventInput {
    let payload = json!({
        "continuationId": "ct-fixture",
        "state": "accepted",
        "entry": { "schemaVersion": 1, "command": { "note": NOTE }, "dispatch": "needed" },
    });
    event("continuation.recorded", run_id, payload)
}

/// How a continuation is published: `equivalent` says whether an event that is there is the same.
fn once(equivalent: impl Fn(&OrreryEvent) -> bool + 'static) -> DurableEventAppend {
    DurableEventAppend {
        expected_seq: -1,
        correlation: typed(json!({ "kind": "continuation", "id": "ct-fixture", "revision": 0 })),
        equivalent: Rc::new(move |event| {
            let same = equivalent(&event);
            Box::pin(async move { Ok(same) })
        }),
    }
}

async fn publish(
    events: &ProtectedEventStore,
    input: OrreryEventInput,
    how: DurableEventAppend,
) -> Result<OrreryEvent> {
    events.append_durable_unique(input, how).await
}

async fn continued() -> TempDir {
    let dir = TempDir::new();
    let execution = FileExecutionStore::new(dir.path());
    put_inputs(&execution, "run-fixture", json!({ "secrets": [NOTE] })).await;
    dir
}

#[tokio::test(flavor = "local")]
async fn publishes_one_private_authoritative_entry_and_replays_it_after_reconstructing_both_stores() {
    let dir = continued().await;
    let input = continuation("run-fixture");
    let payload = js::to_value(&input)["payload"].clone();
    let same = payload.clone();
    let how = once(move |event| payload_of(event) == same);
    let accepted = publish(&opened(&dir), input.clone(), how.clone()).await.unwrap();
    assert_eq!(payload_of(&accepted).get("entry"), None);
    assert!(!read(&dir.join("runs/run-fixture.jsonl")).contains(NOTE));
    let stored = opened(&dir).read("run-fixture").await.unwrap();
    assert_eq!(payload_of(&restored(&dir, &stored).await[0]), payload);
    let restarted = opened(&dir);
    assert_eq!(publish(&restarted, input, how).await.unwrap(), accepted);
    assert_eq!(restarted.read("run-fixture").await.unwrap().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn checks_private_equivalence_before_replaying_a_public_receipt() {
    let dir = continued().await;
    let events = opened(&dir);
    let input = continuation("run-fixture");
    publish(&events, input.clone(), once(|_| true)).await.unwrap();
    let different = publish(&events, input, once(|_| false)).await;
    assert_code(different, ErrorCode::RetryConflict);
    assert_eq!(events.read("run-fixture").await.unwrap().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn refuses_journal_publication_without_the_existing_protected_input_and_key_boundary() {
    let dir = continued().await;
    let events = opened(&dir);
    let refused = publish(&events, continuation("unprotected"), once(|_| true)).await;
    assert_code(refused, ErrorCode::RunState);
    assert!(events.read("unprotected").await.unwrap().is_empty());
}

// ------------------------------------------------------- history from before the protection

fn legacy_stores() -> (
    Rc<InMemoryEventStore>,
    Rc<InMemoryWorkflowVersionStore>,
    ProtectedEventStore,
) {
    let raw = Rc::new(InMemoryEventStore::new(system_clock()));
    let workflows = Rc::new(InMemoryWorkflowVersionStore::new());
    let execution = Rc::new(InMemoryExecutionStore::new());
    let guarded = ProtectedEventStore::new(raw.clone(), execution, Some(workflows.clone()));
    (raw, workflows, guarded)
}

fn legacy_run(run_id: &str, vars: Json) -> OrreryEventInput {
    let payload = json!({
        "workflowId": "legacy",
        "workflowVersion": "1",
        "workspace": { "hostId": "local", "cwd": "/tmp" },
        "vars": vars,
    });
    event("run.created", run_id, payload)
}

/// Known typed plaintext history is withheld, never rewritten during a normal open.
#[tokio::test(flavor = "local")]
async fn withholds_identifiable_legacy_sensitive_events_from_reads_replay_and_mutation() {
    let (raw, workflows, guarded) = legacy_stores();
    let text = "id: legacy\nname: Legacy\ninputSchema:\n  fields:\n    credentials:\n      type: object\n      \
                properties:\n        token: { type: string, sensitive: true }\nstart: e\nnodes: { e: { type: end } }\n\
                edges: []";
    let definition = parse_workflow(text, "legacy.yaml").unwrap();
    assert_eq!(definition.version, "1");
    workflows.put(&definition).await.unwrap();
    let vars = json!({ "credentials": { "token": "legacy-secret" } });
    raw.append(legacy_run("legacy-run", vars)).await.unwrap();
    let withheld = |result: Result<Vec<OrreryEvent>>| {
        let error: OrreryError = assert_code(result, ErrorCode::RunState);
        assert_eq!(
            error.message(),
            "legacy sensitive execution requires explicit migration before reading or resuming"
        );
    };
    let types = [orrery_model::OrreryEventType::RunCreated];
    withheld(guarded.read("legacy-run").await);
    withheld(guarded.read_types("legacy-run", &types).await);
    let after = EventRange {
        after: Some(0),
        ..EventRange::default()
    };
    withheld(guarded.read_range("legacy-run", after).await);
    assert_code(guarded.append(run_started("legacy-run")).await, ErrorCode::RunState);
    let events = raw.read("legacy-run").await.unwrap();
    assert_eq!(events.len(), 1);
    assert!(js::stringify(&events).contains("legacy-secret"));
}

#[tokio::test(flavor = "local")]
async fn keeps_an_ordinary_legacy_run_readable_with_or_without_its_workflow() {
    for snapshot in [true, false] {
        let (raw, workflows, guarded) = legacy_stores();
        let text = "id: legacy\nname: Legacy\nstart: e\nnodes: { e: { type: end } }\nedges: []";
        if snapshot {
            let definition = parse_workflow(text, "legacy.yaml").unwrap();
            workflows.put(&definition).await.unwrap();
        }
        raw.append(legacy_run("ordinary", json!({ "greeting": "hello" })))
            .await
            .unwrap();
        let events = guarded.read("ordinary").await.unwrap();
        assert_eq!(events, raw.read("ordinary").await.unwrap());
        guarded.append(run_started("ordinary")).await.unwrap();
        assert_eq!(guarded.read("ordinary").await.unwrap().len(), 2);
    }
}
