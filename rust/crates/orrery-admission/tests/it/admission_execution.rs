//! The fence before the first attachment of an admitted run, from
//! packages/engine/test/admission-execution.test.ts with its fixture and its child process.

use std::cell::Cell;
use std::rc::Rc;

use crate::support::admission::*;
use orrery_admission::admission_execution::{
    AdmissionExecutionBinding, AdmissionExecutionBindingActor, AdmissionExecutionBindingKind, Identity,
    publish_admission_execution_policy, read_admission_execution_status, require_admission_execution_policy,
};
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_base::{ErrorCode, Json, json};
use orrery_core::workflow::parse_workflow;
use orrery_js::json::{from_value, parse, stringify};
use orrery_js::uri::encode_component;
use orrery_model::{MutationActor, OrreryEventType, RunStatus, WorkflowDefinition};
use orrery_run::orchestrator::{
    AnswerGuard, AnswerInput, BeforeExecute, ContinuationRuns as _, OrchestratorControl as _, StartRunOptions,
};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use AdmissionExecutionBindingKind::{Direct, Request};

fn definition(version: &str) -> WorkflowDefinition {
    let text = format!(
        "
id: admission-fence
name: Admission fence
version: '{version}'
start: s
nodes:
  s: {{type: start}}
  effect: {{type: 'custom:effect'}}
  gate: {{type: gate, question: Continue?, options: [go]}}
  done: {{type: end}}
edges:
  - {{from: s, to: effect}}
  - {{from: effect, to: gate}}
  - {{from: gate, to: done}}
"
    );
    parse_workflow(&text, "admission-fence.yaml").unwrap()
}

/// What a process has that opens the stores in `dir` with this version of the workflow.
async fn runtime(dir: &str, version: &str) -> Rc<Engine> {
    let tap = Rc::default();
    Engine::new(stores_in(dir, &tap), &tap, definition(version), None).await
}

async fn disk_fixture() -> (TempWorkspace, Rc<Engine>) {
    let dir = TempWorkspace::new();
    let engine = runtime(&path_of(&dir), "1").await;
    (dir, engine)
}

fn actor() -> MutationActor {
    MutationActor {
        principal_id: "admission-owner".to_owned(),
        credential_id: Some("admission-credential".to_owned()),
        via: None,
    }
}

/// Create an admitted run, as an admission service does, and publish its policy if asked to.
async fn admit_version(
    f: &Engine,
    kind: AdmissionExecutionBindingKind,
    publish: bool,
    workflow_version: Option<&str>,
) -> AdmissionExecutionBinding {
    let run_id = format!("run_{}", random_uuid());
    let admission_id = format!("admission_{}", random_uuid());
    let request_id = (kind == Request).then(|| format!("request_{}", random_uuid()));
    if let Some(id) = &request_id {
        let now = "2026-01-01T00:00:00.000Z";
        let request = json!({
            "id": id, "title": "Task", "body": "Task", "source": { "kind": "manual" }, "links": [], "labels": [],
            "status": "new", "createdAt": now, "updatedAt": now,
        });
        f.stores().requests.put(from_value(request).unwrap()).await.unwrap();
    }
    let selection = LaunchSelection {
        workflow_version: workflow_version.map(str::to_owned),
        ..LaunchSelection::workflow("admission-fence")
    };
    let launch = f.generations().capture_launch(selection).await.unwrap();
    let correlated = |own: AdmissionExecutionBindingKind| (kind == own).then(|| admission_id.clone());
    let options = StartRunOptions {
        actor: Some(actor()),
        admission_run_id: Some(run_id.clone()),
        request_admission_id: correlated(Request),
        direct_admission_id: correlated(Direct),
        request_id: request_id.clone(),
        ..StartRunOptions::default()
    };
    launch.start_run(options).await.unwrap();
    let MutationActor {
        principal_id,
        credential_id,
        ..
    } = actor();
    let workflow = launch.workflow().clone();
    let binding = AdmissionExecutionBinding {
        kind,
        admission_id,
        run_id,
        workspace_id: "admission-workspace".to_owned(),
        actor: AdmissionExecutionBindingActor {
            principal_id,
            credential_id,
        },
        generation_id: launch.generation_id().to_owned(),
        workflow: Identity {
            id: workflow.id,
            version: workflow.version,
            revision: workflow.revision,
        },
        request_id,
        work_item_id: None,
        origin: None,
        coordinator: None,
        collaboration: None,
        git_ref: None,
        git_ref_object: None,
    };
    if publish {
        publish_admission_execution_policy(f.stores(), &binding).await.unwrap();
    }
    binding
}

async fn admit(f: &Engine) -> AdmissionExecutionBinding {
    admit_version(f, Direct, true, None).await
}

fn attempt_key(run_id: &str) -> String {
    format!("admission-execution-attempt:{run_id}")
}

fn witness_key(run_id: &str) -> String {
    format!("admission-execution-start:{run_id}")
}

async fn state(f: &Engine, run_id: &str) -> &'static str {
    read_admission_execution_status(f.stores(), run_id).await.state()
}

async fn status_after_run(f: &Engine, run_id: &str) -> RunStatus {
    f.run(run_id).await.unwrap().status
}

/// `go`, to the gate the run waits at.
async fn answer(f: &Engine, run_id: &str, actor: Option<MutationActor>) {
    let input = f
        .orchestrator
        .pending_inputs(Some(run_id), None)
        .await
        .unwrap()
        .remove(0);
    let answer = AnswerInput {
        request_id: input.id,
        answer: "go".to_owned(),
        run_id: Some(run_id.to_owned()),
        note: None,
        after_answer: None,
        actor,
        guard: AnswerGuard::default(),
    };
    f.orchestrator.answer(answer).await.unwrap();
}

async fn starts(f: &Engine, run_id: &str) -> usize {
    let types = [OrreryEventType::RunStarted];
    f.stores().events.read_types(run_id, &types).await.unwrap().len()
}

#[test]
fn ordinary_non_admitted_runs_keep_their_normal_execution_and_continuation_behavior() {
    local(async {
        let (_dir, f) = disk_fixture().await;
        f.authorize_with(None);
        let options = StartRunOptions {
            workflow_id: Some("admission-fence".to_owned()),
            ..StartRunOptions::default()
        };
        let id = f.start_run(options).await.unwrap();
        assert_eq!(state(&f, &id).await, "ordinary");
        assert_eq!(status_after_run(&f, &id).await, RunStatus::Paused);
        answer(&f, &id, None).await;
        assert_eq!(f.resume(&id).await.unwrap().status, RunStatus::Completed);
        assert_eq!(f.effects(), 1);
    });
}

#[test]
fn ordinary_run_refuses_a_legacy_admission_without_policy() {
    for kind in [Direct, Request] {
        local(async {
            let (_dir, f) = disk_fixture().await;
            let id = admit_version(&f, kind, false, None).await.run_id;
            assert_eq!(state(&f, &id).await, "unknown");
            refused(f.run(&id).await, ErrorCode::RunState);
            assert_eq!(f.effects(), 0);
            assert_eq!(f.stores().events.last_seq(&id).await.unwrap(), Some(0));
        });
    }
}

#[test]
fn first_start_consumes_evidence_under_the_actual_lease_before_effects() {
    for kind in [Direct, Request] {
        local(async {
            let (_dir, f) = disk_fixture().await;
            let binding = admit_version(&f, kind, true, None).await;
            let id = binding.run_id.clone();
            let authorized = Rc::new(Cell::new(0));
            f.authorize_with(Some(Rc::new({
                let (f, authorized) = (Rc::downgrade(&f), authorized.clone());
                move |policy| {
                    let (f, binding) = (f.upgrade().unwrap(), binding.clone());
                    authorized.set(authorized.get() + 1);
                    Box::pin(async move {
                        assert_eq!(policy.binding, binding);
                        let lease = format!("run:{}", binding.run_id);
                        let lease = f.stores().leases.get(&lease).await?.expect("a lease");
                        assert_eq!(lease.holder, f.orchestrator.lease_holder());
                        Ok(())
                    })
                }
            })));
            assert_eq!(state(&f, &id).await, "ready");
            assert_eq!(status_after_run(&f, &id).await, RunStatus::Paused);
            assert_eq!((authorized.get(), f.effects()), (2, 1));
            assert_eq!(state(&f, &id).await, "started");
            assert!(f.generation_record(&attempt_key(&id)).await.is_some());
            assert!(f.generation_record(&witness_key(&id)).await.is_some());
            answer(&f, &id, Some(actor())).await;
            assert_eq!(f.resume(&id).await.unwrap().status, RunStatus::Completed);
            assert_eq!(f.effects(), 1);
            assert_eq!(starts(&f, &id).await, 1);
        });
    }
}

#[test]
fn does_not_nest_the_lease_mutex_when_attaching_a_continuation_to_an_admitted_root() {
    local(async {
        let (_dir, f) = disk_fixture().await;
        let id = admit(&f).await.run_id;
        f.run(&id).await.unwrap();
        let before_execute: BeforeExecute = Rc::new(|_| Box::pin(async { Ok(()) }));
        let attached = f.orchestrator.attach_continuation(&id, before_execute).await.unwrap();
        assert_eq!(attached.completion.await.unwrap().run.status, RunStatus::Paused);
        assert_eq!(f.effects(), 1);
    });
}

#[test]
fn requires_a_trusted_authority_callback_and_rechecks_current_authority_after_durable_start() {
    local(async {
        let (_dir, f) = disk_fixture().await;
        let id = admit(&f).await.run_id;
        f.authorize_with(None);
        refused(f.run(&id).await, ErrorCode::RunState);
        assert_eq!(f.generation_record(&attempt_key(&id)).await, None);
        let checks = Cell::new(0);
        f.authorize_with(Some(Rc::new(move |_| {
            checks.set(checks.get() + 1);
            let revoked = checks.get() == 2;
            Box::pin(async move {
                if revoked {
                    Err(run_state("authority revoked"))
                } else {
                    Ok(())
                }
            })
        })));
        assert_eq!(f.run(&id).await.unwrap_err().message(), "authority revoked");
        assert_eq!(f.effects(), 0);
        assert_eq!(state(&f, &id).await, "started");
    });
}

/// Where a first attachment can stop, in its order: the call, and whether it stops after it.
const BOUNDARIES: [(&str, bool); 8] = [
    ("attempt", false),
    ("attempt", true),
    ("start", false),
    ("start", true),
    ("sync", false),
    ("sync", true),
    ("witness", false),
    ("witness", true),
];

/// Run `stop` at the boundary: an error of it is what the interrupted call fails with.
fn interrupt(tap: &Tap, run_id: &str, (call, after): (&str, bool), stop: fn() -> orrery_base::Result<()>) {
    let boundary = match call {
        "attempt" => Call::PutGeneration(attempt_key(run_id)),
        "witness" => Call::PutGeneration(witness_key(run_id)),
        "start" => Call::Append(OrreryEventType::RunStarted),
        "sync" => Call::Synchronize(OrreryEventType::RunStarted),
        _ => panic!("{call}"),
    };
    let hook = hook(move |made| if *made == boundary { stop() } else { Ok(()) });
    match after {
        true => tap.after(hook),
        false => tap.before(hook),
    }
}

#[test]
fn crash_boundaries_fail_closed() {
    for boundary in BOUNDARIES {
        local(async {
            let (_dir, f) = disk_fixture().await;
            let id = admit(&f).await.run_id;
            let message = "simulated process interruption";
            interrupt(&f.tap, &id, boundary, || {
                Err(orrery_base::OrreryError::plain("simulated process interruption"))
            });
            assert_eq!(f.run(&id).await.unwrap_err().message(), message, "{boundary:?}");
            assert_eq!(f.effects(), 0);
            f.tap.restore();
            match boundary {
                ("attempt", false) => {
                    assert_eq!(state(&f, &id).await, "ready");
                    assert_eq!(status_after_run(&f, &id).await, RunStatus::Paused);
                    assert_eq!(f.effects(), 1);
                }
                ("witness", true) => {
                    assert_eq!(state(&f, &id).await, "started");
                    refused(f.run(&id).await, ErrorCode::RunState);
                    assert_eq!(f.resume(&id).await.unwrap().status, RunStatus::Paused);
                    assert_eq!(f.effects(), 1);
                }
                _ => {
                    assert_eq!(state(&f, &id).await, "blocked", "{boundary:?}");
                    let before = f.events(&id).await;
                    refused(f.run(&id).await, ErrorCode::RunState);
                    assert_eq!(f.events(&id).await, before);
                    assert_eq!(f.effects(), 0);
                }
            }
        });
    }
}

fn private_file(id: &str) -> String {
    format!("private-execution/{}.generation.json", encode_component(id))
}

fn remove(dir: &TempWorkspace, file: &str) {
    std::fs::remove_file(dir.join(file)).unwrap();
}

#[test]
fn refuses_changed_evidence_after_reopening_without_recreating_it() {
    for change in [
        "rewound-start",
        "substituted-start",
        "missing-attempt",
        "missing-witness",
        "missing-policy",
        "missing-generation",
        "changed-key",
    ] {
        local(async {
            let (dir, f) = disk_fixture().await;
            let binding = admit(&f).await;
            let id = &binding.run_id;
            f.run(id).await.unwrap();
            let log = format!("runs/{id}.jsonl");
            let text = dir.read(&log);
            let mut events: Vec<String> = text.trim().split('\n').map(str::to_owned).collect();
            match change {
                "rewound-start" => drop(dir.write(&log, &format!("{}\n", events[0]))),
                "substituted-start" => {
                    let mut started = parse(&events[1]).unwrap();
                    started["id"] = format!("{}-substituted", started["id"].as_str().unwrap()).into();
                    events[1] = stringify(&started);
                    dir.write(&log, &format!("{}\n", events.join("\n")));
                }
                "changed-key" => {
                    let key = dir.join("private-execution/.execution-key");
                    std::fs::write(key, [13; 32]).unwrap();
                }
                "missing-attempt" => remove(&dir, &private_file(&attempt_key(id))),
                "missing-witness" => remove(&dir, &private_file(&witness_key(id))),
                "missing-policy" => remove(&dir, &private_file(&format!("admission-execution-policy:{id}"))),
                _ => remove(&dir, &private_file(&binding.generation_id)),
            }
            // Do not initialize a new generation after intentionally corrupting the shared key.
            let same_key = change != "changed-key";
            let next = match same_key {
                true => runtime(&path_of(&dir), "1").await,
                false => f.clone(),
            };
            refused(next.run(id).await, ErrorCode::RunState);
            assert_eq!(next.effects(), if same_key { 0 } else { 1 }, "{change}");
            if same_key {
                assert_ne!(state(&next, id).await, "ready", "{change}");
            }
        });
    }
}

#[test]
fn policy_publication_and_verification_bind_exact_generation_workflow_principal_and_root() {
    local(async {
        let (_dir, f) = disk_fixture().await;
        let binding = admit_version(&f, Direct, false, None).await;
        let altered = |change: fn(&mut AdmissionExecutionBinding)| {
            let mut altered = binding.clone();
            change(&mut altered);
            altered
        };
        for altered in [
            altered(|binding| binding.generation_id = "wrong".to_owned()),
            altered(|binding| binding.workflow.revision = "wrong".to_owned()),
            altered(|binding| binding.actor.principal_id = "other".to_owned()),
            altered(|binding| binding.admission_id = "wrong".to_owned()),
            altered(|binding| binding.request_id = Some("wrong".to_owned())),
        ] {
            let published = publish_admission_execution_policy(f.stores(), &altered).await;
            refused(published, ErrorCode::RunState);
        }
        publish_admission_execution_policy(f.stores(), &binding).await.unwrap();
        let again = publish_admission_execution_policy(f.stores(), &binding).await;
        refused(again, ErrorCode::RunState);
        let elsewhere = altered(|binding| binding.workspace_id = "other".to_owned());
        let required = require_admission_execution_policy(f.stores(), &elsewhere).await;
        refused(required, ErrorCode::RunState);
    });
}

#[test]
fn refuses_a_missing_exact_event_synchronization_capability() {
    local(async {
        let (_dir, f) = disk_fixture().await;
        let id = admit(&f).await.run_id;
        f.tap.no_sync.set(true);
        refused(f.run(&id).await, ErrorCode::RunState);
        assert_eq!(f.effects(), 0);
    });
}

const CHILD: &str = "admission_execution::another_process_attaches_the_run";

/// Where the other process can die besides [`BOUNDARIES`]: in the effect, once it acted.
const EFFECT: (&str, bool) = ("effect", true);

/// The other process of the next two tests: a second interpreter over the test's stores. In a race it
/// tells whether it is in the run's effect or was refused the lease. Else it dies at its boundary,
/// where nothing is cleaned up, so that the test sees exactly what a SIGKILL there would have left.
#[test]
fn another_process_attaches_the_run() {
    let Some((part, parent)) = part() else { return };
    local(async {
        let f = runtime(text(&part, "/dir"), "1").await;
        let id = text(&part, "/runId");
        let effects = text(&part, "/effects").to_owned();
        let boundary: Option<(String, bool)> = from_value(part["boundary"].clone()).unwrap();
        let races = boundary.is_none();
        let in_effect = boundary.as_ref().is_some_and(|(call, _)| call == EFFECT.0);
        let own = parent.clone();
        f.on_effect(move || {
            append_line(&effects, "effect");
            if in_effect {
                std::process::exit(87);
            }
            let parent = own.clone();
            Box::pin(async move {
                if races {
                    parent.gate("reached", "effect".into()).await;
                }
            })
        });
        if races {
            match f.run(id).await {
                Ok(_) => parent.tell("ended", "attached".into()),
                Err(error) => {
                    assert_eq!(*error.code(), ErrorCode::RunLeased, "{error:?}");
                    parent.tell("reached", "leased".into());
                }
            }
            return;
        }
        if let Some((call, after)) = boundary.as_ref().filter(|_| !in_effect) {
            interrupt(&f.tap, id, (call, *after), || std::process::exit(87));
        }
        let ran = f.run(id).await;
        panic!("expected abrupt process termination, got {ran:?}");
    });
}

fn another_process(dir: &TempWorkspace, run_id: &str, boundary: Json) -> Worker {
    let effects = dir.join("effects.log");
    let part = json!({ "dir": path_of(dir), "runId": run_id, "effects": effects.to_str(), "boundary": boundary });
    Worker::start(CHILD, part)
}

#[test]
fn two_independent_processes_racing_the_same_admitted_root_execute_its_effect_once() {
    local(async {
        let (dir, f) = disk_fixture().await;
        let id = admit(&f).await.run_id;
        let mut pair = [(); 2].map(|()| another_process(&dir, &id, Json::Null));
        let [one, two] = &mut pair;
        // The one in its effect keeps the lease until the other has been refused it.
        let (first, second) = tokio::join!(one.wait("reached"), two.wait("reached"));
        let (owner, contender) = match (first.as_str(), second.as_str()) {
            (Some("effect"), Some("leased")) => (one, two),
            (Some("leased"), Some("effect")) => (two, one),
            reached => panic!("{reached:?}"),
        };
        assert!(contender.closed().await.success());
        owner.release("reached").await;
        assert_eq!(owner.wait("ended").await, "attached");
        assert!(owner.closed().await.success());
        assert_eq!(dir.read("effects.log"), "effect\n");
        assert_eq!(starts(&f, &id).await, 1);
    });
}

#[test]
fn an_actual_process_crash_cannot_replay_first_attachment() {
    for boundary in BOUNDARIES.into_iter().chain([EFFECT]) {
        local(async {
            let (dir, f) = disk_fixture().await;
            let id = admit(&f).await.run_id;
            let mut process = another_process(&dir, &id, json!([boundary.0, boundary.1]));
            assert_eq!(process.closed().await.code(), Some(87), "{boundary:?}");
            let reopened = runtime(&path_of(&dir), "1").await;
            let before = reopened.events(&id).await;
            if boundary == ("attempt", false) {
                assert_eq!(state(&reopened, &id).await, "ready");
                assert_eq!(status_after_run(&reopened, &id).await, RunStatus::Paused);
                assert_eq!(reopened.effects(), 1);
            } else {
                let started = boundary == ("witness", true) || boundary == EFFECT;
                let expected = if started { "started" } else { "blocked" };
                assert_eq!(state(&reopened, &id).await, expected, "{boundary:?}");
                // After the effect, its step may have acted: the side-effect review refuses first (#357).
                let code = match boundary {
                    EFFECT => ErrorCode::EffectReviewRequired,
                    _ => ErrorCode::RunState,
                };
                refused(reopened.run(&id).await, code);
                assert_eq!(reopened.effects(), 0);
                assert_eq!(reopened.events(&id).await, before);
            }
            let effects = std::fs::read_to_string(dir.join("effects.log")).unwrap_or_default();
            assert_eq!(
                effects,
                if boundary == EFFECT { "effect\n" } else { "" },
                "{boundary:?}"
            );
        });
    }
}

#[test]
fn a_generation_changed_under_the_same_identity_is_refused_before_first_start_effects() {
    local(async {
        let (_dir, f) = disk_fixture().await;
        let binding = admit(&f).await;
        let id = &binding.run_id;
        let generation_id = binding.generation_id.clone();
        f.tap.read_generation.replace(Some(Rc::new(move |id, stored| {
            let mut stored = stored?;
            if id == generation_id {
                stored["savedRevision"] = "replaced-generation".into();
            }
            Some(stored)
        })));
        assert_eq!(state(&f, id).await, "blocked");
        refused(f.run(id).await, ErrorCode::RunState);
        assert_eq!(f.effects(), 0);
        assert_eq!(f.generation_record(&attempt_key(id)).await, None);
    });
}

/// An admission of version 1 while the configuration has version 2, and the directory it is in.
async fn historical() -> (TempWorkspace, AdmissionExecutionBinding) {
    let (dir, first) = disk_fixture().await;
    let original = first.orchestrator.resolve_definition("admission-fence").unwrap();
    assert!(first.stores().workflows.put(&original).await.unwrap());
    let newer = runtime(&path_of(&dir), "2").await;
    let snapshot = newer.generations().current().snapshot.clone();
    assert_includes(
        &snapshot.workflows,
        json!([{ "id": "admission-fence", "version": "2" }]),
    );
    let binding = admit_version(&newer, Direct, true, Some("1")).await;
    assert_eq!(binding.generation_id, snapshot.id);
    assert_eq!(binding.workflow.version, "1");
    let policy = require_admission_execution_policy(newer.stores(), &binding)
        .await
        .unwrap();
    assert_eq!(policy.binding, binding);
    (dir, binding)
}

#[test]
fn admits_an_explicitly_selected_historical_workflow_independently_of_newer_generation_defaults_and_survives_restart() {
    local(async {
        let (dir, binding) = historical().await;
        let restarted = runtime(&path_of(&dir), "3").await;
        assert_eq!(state(&restarted, &binding.run_id).await, "ready");
        let run = restarted.run(&binding.run_id).await.unwrap();
        let provenance = json!({ "configGeneration": binding.generation_id, "workflow": orrery_js::json::to_value(&binding.workflow) });
        assert_includes(
            &run,
            json!({ "workflowVersion": "1", "status": "paused", "provenance": provenance }),
        );
        assert_eq!(restarted.effects(), 1);
    });
}

#[test]
fn historical_selection_refuses_a_missing_or_changed_stored_definition_after_restart() {
    for changed in [false, true] {
        local(async {
            let (dir, binding) = historical().await;
            let id = &binding.run_id;
            remove(&dir, "private-workflows/admission-fence@v1.json");
            if changed {
                // A fresh authenticated record at the same id/version still cannot replace the selected bytes.
                let vars = json!({ "changedDefinition": true });
                let definition = WorkflowDefinition {
                    vars: from_value(vars).unwrap(),
                    ..definition("1")
                };
                let stores = stores_in(&path_of(&dir), &Rc::default());
                assert!(stores.workflows.put(&definition).await.unwrap());
            }
            let restarted = runtime(&path_of(&dir), "3").await;
            let before = restarted.events(id).await;
            let required = require_admission_execution_policy(restarted.stores(), &binding).await;
            refused(required, ErrorCode::RunState);
            assert_eq!(state(&restarted, id).await, "blocked");
            let code = match changed {
                false => ErrorCode::WorkflowVersionNotFound,
                true => ErrorCode::RunState,
            };
            refused(restarted.run(id).await, code);
            assert_eq!(restarted.effects(), 0);
            assert_eq!(restarted.generation_record(&attempt_key(id)).await, None);
            assert_eq!(restarted.events(id).await, before);
        });
    }
}
