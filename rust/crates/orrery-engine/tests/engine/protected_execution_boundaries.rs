//! Independent-review regressions for inherited integrity, legacy adapters and schema-safe execution
//! metadata. From packages/engine/test/protected-execution-boundaries.test.ts.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Promise, json, system_clock};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{
    ArtifactSpec, ORRERY_EVENT_SCHEMA, OrreryEvent, OrreryEventPayload, OrreryEventType, RUN_STATE_SCHEMA, RunStatus,
    StepStatus, WorkflowDefinition, Workspace,
};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_run::step::{ChildTarget, RecordArtifact, RunChildOptions};
use orrery_store::{
    EventFilter, EventRange, EventStore as _, InMemoryEventStore, ProtectedEventStore, Stores, memory_stores,
};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::probe::{answer, assert_run_state, event, idle, make, overlay_of, probe, stores_in};
use crate::support::{starting, workflow};

const SECRET: &str = "review-boundary-secret-492f";

fn simple(id: &str) -> WorkflowDefinition {
    workflow(&format!(
        "id: {id}\nname: {id}\nversion: '1'\nstart: e\nnodes: {{ e: {{ type: end }} }}\nedges: []"
    ))
}

fn sensitive(id: &str) -> WorkflowDefinition {
    workflow(&format!(
        "id: {id}\nname: {id}\nversion: '1'\ninputSchema:\n  \
         fields: {{ token: {{ type: string, sensitive: true, default: {SECRET} }} }}\n\
         start: e\nnodes: {{ e: {{ type: end }} }}\nedges: []"
    ))
}

/// A child of `parent` that is handed the secret and a workspace of its own.
fn child_of(parent: &str, workflow_id: &str, cwd: &str) -> StartRunOptions {
    StartRunOptions {
        parent_run_id: Some(parent.to_owned()),
        workspace: Some(Workspace::new("local".to_owned(), cwd.to_owned())),
        ..starting(workflow_id, json!({ "copied": SECRET }))
    }
}

#[test]
fn refuses_an_explicit_workspace_child_before_writes_when_its_parents_sealed_sensitivity_overlay_is_missing() {
    local(async {
        let dir = TempWorkspace::new();
        let parent = workflow(
            r"
id: parent
name: Parent
version: '1'
start: sub
nodes: { sub: { type: subworkflow, workflow: secret-child }, gate: { type: gate, question: Continue?, options: [yes] }, end: { type: end } }
edges: [{ from: sub, to: gate }, { from: gate, to: end }]
",
        );
        let child = sensitive("secret-child");
        let stores = stores_in(&dir);
        let engine = make(stores.clone(), [parent.clone(), child.clone()], idle(), None);
        let parked = engine.start_and_run("parent", json!({})).await;
        let existing = stores.events.list_runs().await.unwrap();
        fs::remove_file(overlay_of(&dir, &parked.run.id)).unwrap();
        let ordinary = simple("new-ordinary");
        let restarted = make(stores_in(&dir), [parent, child, ordinary], idle(), None).orchestrator;
        let options = child_of(&parked.run.id, "new-ordinary", "/tmp/explicit");
        assert_run_state(restarted.start_run(options, None).await);
        assert_eq!(stores.events.list_runs().await.unwrap(), existing);
        assert!(stores.workflows.versions("new-ordinary").await.unwrap().is_empty());
        let logs = dir.list("runs");
        assert!(!logs.is_empty());
        for name in logs {
            assert!(!dir.read(&format!("runs/{name}")).contains(SECRET), "{name}");
        }
    });
}

#[test]
fn wraps_a_custom_raw_event_store_with_the_workflow_aware_legacy_guard() {
    local(async {
        let base = memory_stores(None);
        let raw = Rc::new(InMemoryEventStore::new(system_clock()));
        let legacy = sensitive("legacy");
        base.workflows.put(&legacy).await.unwrap();
        let created = json!({
            "workflowId": legacy.id,
            "workflowVersion": legacy.version,
            "workflowStored": true,
            "workspace": { "hostId": "local", "cwd": "/tmp" },
            "vars": { "token": SECRET },
        });
        raw.append(event("run.created", "legacy-run", created)).await.unwrap();
        let stores = Stores {
            events: raw.clone(),
            ..base
        };
        let orchestrator = make(stores.clone(), [legacy, simple("new-child")], idle(), None).orchestrator;
        assert!(orchestrator.stores().events.protects());
        assert_run_state(orchestrator.get_state("legacy-run").await);
        assert_run_state(orchestrator.stores().events.read("legacy-run").await);
        let options = child_of("legacy-run", "new-child", "/tmp");
        assert_run_state(orchestrator.start_run(options, None).await);
        assert_eq!(raw.list_runs().await.unwrap(), ["legacy-run"]);
        assert!(stores.workflows.versions("new-child").await.unwrap().is_empty());
    });
}

/// Legacy inherited sensitivity.
#[test]
fn withholds_root_loop_and_registered_child_even_without_a_childs_own_input_declaration() {
    local(async {
        for workflow_id in ["root::loop", "registered-child"] {
            withholds(workflow_id).await;
        }
    });
}

async fn withholds(workflow_id: &str) {
    let inline = workflow_id.contains("::");
    let base = memory_stores(None);
    let raw = Rc::new(InMemoryEventStore::new(system_clock()));
    base.workflows.put(&sensitive("root")).await.unwrap();
    if !inline {
        base.workflows.put(&simple(workflow_id)).await.unwrap();
    }
    for (run_id, id, parent) in [
        ("root-run", "root", None),
        ("middle-run", "middle", Some("root-run")),
        ("child-run", workflow_id, (!inline).then_some("middle-run")),
    ] {
        let mut created = json!({
            "workflowId": id,
            "workflowVersion": "1",
            "workflowStored": true,
            "workspace": { "hostId": "local", "cwd": "/tmp" },
            "vars": { "token": SECRET },
        });
        if let Some(parent) = parent {
            created["parentRunId"] = json!(parent);
        }
        raw.append(event("run.created", run_id, created)).await.unwrap();
    }
    let public = ProtectedEventStore::new(raw.clone(), base.execution.clone(), Some(base.workflows.clone()));
    for run_id in ["root-run", "middle-run", "child-run"] {
        assert_run_state(public.read(run_id).await);
        assert_run_state(public.read_types(run_id, &[OrreryEventType::RunCreated]).await);
        let one = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        assert_run_state(public.read_range(run_id, one).await);
        assert_run_state(public.append(event("run.started", run_id, json!({}))).await);
        assert_eq!(raw.last_seq(run_id).await.unwrap(), Some(0), "{workflow_id}: {run_id}");
    }
}

#[test]
fn does_not_retroactively_withhold_an_ordinary_parallel_sibling_when_a_secret_sibling_promotes_the_parent() {
    local(async {
        let parent = workflow(
            r"
id: siblings
name: Siblings
start: fan
nodes:
  fan:
    type: parallel
    concurrency: 2
    branches:
      ordinary: { workflow: ordinary }
      secret: { workflow: secret }
  end: { type: end }
edges: [{ from: fan, to: end }]
",
        );
        let ordinary = workflow(
            r"
id: ordinary
name: Ordinary
start: hold
nodes: { hold: { type: custom:probe }, end: { type: end } }
edges: [{ from: hold, to: end }]
",
        );
        let stores = memory_stores(None);
        let (secret_finished, release) = Promise::with_resolver();
        let listener = Rc::new(move |event: &OrreryEvent| {
            if event.event_type() == OrreryEventType::ChildFinished {
                release.resolve(());
            }
        });
        let _subscription = stores.events.subscribe(listener, EventFilter::default());
        let hold = probe(move |_| {
            let secret_finished = secret_finished.clone();
            async move {
                secret_finished.await;
                Ok(())
            }
        });
        let engine = make(stores.clone(), [parent, ordinary, sensitive("secret")], hold, None);
        let result = engine.start_and_run("siblings", json!({})).await;
        assert_eq!(result.run.status, RunStatus::Completed);
        assert!(!stringify(&result).contains(SECRET));
        let mut states = Vec::new();
        for id in stores.events.list_runs().await.unwrap() {
            let state = engine.orchestrator.get_state(&id).await.unwrap();
            assert_eq!(state.run.status, RunStatus::Completed, "{}", state.run.workflow_id);
            states.push(state);
        }
        let ordinary = states.iter().find(|state| state.run.workflow_id == "ordinary").unwrap();
        let inputs = stores.execution.get_inputs(&ordinary.run.id).await.unwrap();
        assert_includes(&inputs, json!({ "sensitiveNames": [], "secrets": [] }));
        let inputs = stores.execution.get_inputs(&result.run.id).await.unwrap().unwrap();
        assert!(inputs.secrets.contains(&json!(SECRET)));
    });
}

#[test]
fn preserves_canonical_workspace_gate_and_routing_metadata_with_secret_yes_s_true_false_and_1() {
    local(async {
        for (secret, r#type) in [
            (json!("yes"), "string"),
            (json!("s"), "string"),
            (json!(true), "boolean"),
            (json!(false), "boolean"),
            (json!(1), "number"),
        ] {
            preserves_canonical_metadata(secret, r#type).await;
        }
    });
}

async fn preserves_canonical_metadata(secret: Json, r#type: &str) {
    let def = workflow(
        &r#"
id: metadata
name: Metadata
inputSchema:
  fields: { token: { type: <type>, sensitive: true } }
start: s
nodes:
  s: { type: gate, question: Continue?, options: [{ id: yes, label: Yes, destructive: true }] }
  end: { type: end }
edges: [{ from: s, to: end, when: "choice == 'yes'" }]
"#
        .replace("<type>", r#type),
    );
    let stores = memory_stores(None);
    let orchestrator = make(stores.clone(), [def], idle(), None).orchestrator;
    let mut workspace = Workspace::new("yes".to_owned(), "/tmp".to_owned());
    workspace.provider = Some("yes".to_owned());
    let options = StartRunOptions {
        workspace: Some(workspace),
        ..starting("metadata", json!({ "token": secret }))
    };
    let id = orchestrator.start_run(options, None).await.unwrap();
    orchestrator.run(&id).await.unwrap();
    let gate = orchestrator.pending_inputs(Some(&id), None).await.unwrap().remove(0);
    assert_includes(&gate.options[0], json!({ "id": "yes", "destructive": true }));
    let answered = answer(&orchestrator, &gate.id, "yes", &id).await.unwrap();
    assert_eq!(answered.answer.as_deref(), Some("yes"), "{secret}");
    let result = orchestrator.resume(&id).await.unwrap();
    assert_eq!(result.run.status, RunStatus::Completed, "{secret}");
    assert_includes(&result.run.workspace, json!({ "hostId": "yes", "provider": "yes" }));
    assert_eq!(result.run.vars["token"], json!("[REDACTED]"));
    let mut steps = result.steps.values();
    let gated = steps.find(|step| step.node_id == "s" && step.status == StepStatus::Completed);
    let choice = gated.and_then(|step| step.result.as_ref()?.choice.as_deref());
    assert_eq!(choice, Some("yes"), "{secret}");
    let events = stores.events.read(&id).await.unwrap();
    let choices = events.iter().filter_map(|event| match &event.payload {
        OrreryEventPayload::DecisionResolved(resolved) => Some(&*resolved.choice),
        _ => None,
    });
    assert_eq!(Vec::from_iter(choices), ["yes"], "{secret}");
    let to_end = events.iter().find_map(|event| match &event.payload {
        OrreryEventPayload::StepScheduled(scheduled) if scheduled.node_id == "end" => Some(scheduled),
        _ => None,
    });
    assert_includes(&to_end, json!({ "viaEdge": { "from": "s" } }));
    assert!(RUN_STATE_SCHEMA.accepts(&to_value(&result)), "{secret}");
    for event in &events {
        assert!(ORRERY_EVENT_SCHEMA.accepts(&to_value(event)), "{secret}: {event:?}");
    }
}

#[test]
fn preserves_prior_sibling_artifacts() {
    local(sibling_artifacts(false));
}

#[test]
fn refuses_corrupted_protected_replay_of_a_prior_sibling() {
    local(sibling_artifacts(true));
}

async fn sibling_artifacts(corrupt: bool) {
    let dir = Rc::new(TempWorkspace::new());
    let flow = |id: &str| {
        workflow(&format!(
            "id: {id}\nname: {id}\nstart: probe\n\
             nodes: {{ probe: {{ type: custom:probe }}, end: {{ type: end }} }}\n\
             edges: [{{ from: probe, to: end }}]"
        ))
    };
    let mut producer = flow("producer");
    let schema = json!({ "fields": { "token": { "type": "string", "sensitive": true, "default": SECRET } } });
    producer.input_schema = Some(from_value(schema).unwrap());
    let stores = stores_in(&dir);
    let visible: Rc<RefCell<Vec<Vec<String>>>> = Rc::default();
    let consumer_statuses: Rc<RefCell<Vec<RunStatus>>> = Rc::default();
    let step = {
        let (dir, stores) = (dir.clone(), stores.clone());
        let (visible, consumer_statuses) = (visible.clone(), consumer_statuses.clone());
        probe(move |ctx| {
            let (dir, stores) = (dir.clone(), stores.clone());
            let (visible, consumer_statuses) = (visible.clone(), consumer_statuses.clone());
            async move {
                if ctx.definition().id == "producer" {
                    let path = dir.join("prior.txt").to_str().unwrap().to_owned();
                    let mut spec = ArtifactSpec::new("generic".to_owned(), path);
                    spec.name = Some("prior".to_owned());
                    ctx.record_artifact(&spec, "prior artifact", RecordArtifact::default())
                        .await?;
                    return Ok(());
                }
                if ctx.definition().id == "consumer" {
                    let context = ctx.eval_context(None).await?;
                    let artifacts = context["artifacts"].as_object().unwrap();
                    visible.borrow_mut().push(artifacts.keys().cloned().collect());
                    return Ok(());
                }
                let run_child = async |workflow_id: &str, branch: &str| {
                    let options = RunChildOptions {
                        branch: Some(branch.to_owned()),
                        ..RunChildOptions::default()
                    };
                    ctx.run_child(ChildTarget::Workflow(workflow_id.to_owned()), options)
                        .await
                };
                let first = run_child("producer", "first").await?;
                assert_eq!(first.run.status, RunStatus::Completed);
                let events = stores.events.read(&first.run.id).await?;
                let recorded = events
                    .iter()
                    .find(|event| event.event_type() == OrreryEventType::ArtifactRecorded)
                    .expect("a recorded artifact");
                let payload_ref = recorded.execution_payload_ref.as_ref().expect("a sealed original");
                if corrupt {
                    fs::remove_file(dir.join(&format!("private-execution/{payload_ref}.payload.json"))).unwrap();
                }
                let second = run_child("consumer", "second").await?;
                consumer_statuses.borrow_mut().push(second.run.status);
                if second.run.status != RunStatus::Completed {
                    let message = "consumer refused protected sibling state";
                    return Err(OrreryError::new(ErrorCode::RunState, message));
                }
                Ok(())
            }
        })
    };
    let engine = make(stores, [flow("coordinator"), producer, flow("consumer")], step, None);
    let result = engine.start_and_run("coordinator", json!({})).await;
    let status = if corrupt {
        RunStatus::Failed
    } else {
        RunStatus::Completed
    };
    assert_eq!(result.run.status, status, "{:?}", result.run.error);
    assert_eq!(*consumer_statuses.borrow(), [status]);
    let seen: &[&[&str]] = if corrupt { &[] } else { &[&["prior"]] };
    assert_eq!(*visible.borrow(), seen);
    assert!(!stringify(&result).contains(SECRET));
}
