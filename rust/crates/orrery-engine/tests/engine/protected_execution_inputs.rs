//! Public logs/projections and private execution replay must never share sensitive launch values.
//! From packages/engine/test/protected-execution-inputs.test.ts.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, JsonObject, LogLevel, Logger, Promise, console_logger_to, json};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{
    AgentSessionClosed, AgentUpdate, ErrorInfo, NodeDef, ORRERY_EVENT_SCHEMA, OrreryEvent, OrreryEventPayload,
    OrreryEventType, RUN_STATE_SCHEMA, RunStatus, StepScheduled, VarsSet, WorkflowDefinition,
};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_run::step::{ChildTarget, RunChildOptions, StepContext};
use orrery_store::{EventFilter, EventRange, memory_stores};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;
use serde::Serialize;

use crate::probe::{answer, assert_run_state, event, idle, make, overlay_of, probe, stores_in};
use crate::support::{starting, workflow};

const TOKEN: &str = "sensitive-launch-token-91a";
const NESTED: &str = "sensitive-nested-token-38b";
const DEFAULT: &str = "sensitive-unused-default-81c";

fn definition(id: &str) -> WorkflowDefinition {
    let source = r#"
id: <id>
name: Protected
version: "1"
inputSchema:
  fields:
    token: { type: string, sensitive: true, default: <default> }
    config:
      type: object
      properties:
        token: { type: string, sensitive: true }
      default: { token: <nested>, visible: visible }
start: s
nodes:
  s: { type: start }
  probe: { type: custom:probe }
  gate: { type: gate, question: continue, options: [yes, no] }
  after: { type: custom:probe }
  e: { type: end }
edges:
  - { from: s, to: probe }
  - { from: probe, to: gate }
  - { from: gate, to: after }
  - { from: after, to: e }
"#;
    workflow(
        &source
            .replace("<id>", id)
            .replace("<default>", DEFAULT)
            .replace("<nested>", NESTED),
    )
}

/// What a console would have shown, down to debug.
#[derive(Default)]
struct Logs(Rc<RefCell<Vec<String>>>);

impl Logs {
    fn logger(&self) -> Option<Rc<dyn Logger>> {
        let lines = self.0.clone();
        let logger = console_logger_to(LogLevel::Debug, move |line| lines.borrow_mut().push(line.to_owned()));
        Some(logger)
    }

    /// No secret is in any line, and there are lines.
    #[track_caller]
    fn no_secrets(&self) {
        assert!(!self.0.borrow().is_empty());
        no_secrets(&*self.0.borrow());
    }
}

#[track_caller]
fn no_secrets(value: &(impl Serialize + ?Sized)) {
    let text = stringify(value);
    for secret in [TOKEN, NESTED, DEFAULT] {
        assert!(!text.contains(secret), "{secret} is in {text}");
    }
}

fn object(fields: Json) -> JsonObject {
    match fields {
        Json::Object(fields) => fields,
        other => panic!("{other} is not an object"),
    }
}

fn vars_set(vars: Json) -> VarsSet {
    VarsSet {
        vars: object(vars).into_iter().collect(),
    }
}

/// An `agent.update` of this step.
fn agent_update(ctx: &dyn StepContext, update: Json) -> AgentUpdate {
    AgentUpdate {
        step_run_id: ctx.step_id().to_owned(),
        session_id: "session".to_owned(),
        update: from_value(update).unwrap(),
    }
}

/// The run's vars as its step works with them.
fn working_vars(ctx: &dyn StepContext) -> Json {
    to_value(&ctx.run().state.borrow().run.vars)
}

#[test]
fn keeps_admission_live_projections_agent_payloads_diagnostics_and_both_notification_paths_public() {
    local(async {
        let stores = memory_stores(None);
        let events: Rc<RefCell<Vec<OrreryEvent>>> = Rc::default();
        let heard = events.clone();
        let listener = Rc::new(move |event: &OrreryEvent| heard.borrow_mut().push(event.clone()));
        let _subscription = stores.events.subscribe(listener, EventFilter::default());
        let logs = Logs::default();
        let (ready, reached) = Promise::with_resolver();
        let (held, release) = Promise::with_resolver();
        let step = probe(move |ctx| {
            let (reached, held) = (reached.clone(), held.clone());
            async move {
                assert_eq!(working_vars(&*ctx)["token"], json!(TOKEN));
                assert_includes(&ctx.eval_context(None).await?["vars"], json!({ "token": TOKEN }));
                let child = ctx.logger().child(object(json!({ "secret": TOKEN })));
                child.info(&format!("token={TOKEN}"), json!({ "nested": [NESTED] }));
                ctx.emit(vars_set(json!({ "copied": TOKEN, "ordinary": 3 })).into())
                    .await?;
                let said = json!({ "kind": "agent_message_chunk", "text": TOKEN });
                ctx.emit(agent_update(&*ctx, said).into()).await?;
                reached.resolve(());
                held.await;
                Ok(())
            }
        });
        let engine = make(stores.clone(), [definition("protected")], step, logs.logger());
        let orchestrator = engine.orchestrator.clone();
        let options = starting("protected", json!({ "token": TOKEN }));
        let id = orchestrator.start_run(options, None).await.unwrap();
        no_secrets(&stores.events.read(&id).await.unwrap());
        let running = {
            let (orchestrator, id) = (orchestrator.clone(), id.clone());
            Promise::spawn(async move { orchestrator.run(&id).await })
        };
        tokio::select! {
            () = ready => {}
            ended = running.clone() => panic!("ended before the step waited: {ended:?}"),
        }
        no_secrets(&orchestrator.get_state(&id).await.unwrap());
        no_secrets(&orchestrator.get_summary(&id).await.unwrap());
        release.resolve(());
        let state = running.await.unwrap();
        assert_includes(
            &state.run.vars,
            json!({ "token": "[REDACTED]", "config": "[REDACTED]", "copied": "[REDACTED]", "ordinary": 3 }),
        );
        no_secrets(&state);
        logs.no_secrets();
        // Live and replayed notifications are made from these events and from nothing else.
        let replayed = stores.events.read_range(&id, EventRange::default()).await.unwrap();
        assert_eq!(*events.borrow(), replayed);
        no_secrets(&*events.borrow());
        no_secrets(&replayed);
        let inputs = stores.execution.get_inputs(&id).await.unwrap().unwrap();
        assert_eq!(inputs.vars["token"], json!(TOKEN));
    });
}

#[test]
fn restores_exact_initial_and_later_vars_after_a_file_backed_restart_on_the_pinned_definition() {
    local(async {
        let dir = TempWorkspace::new();
        let original = definition("protected");
        let step = probe(async |ctx| {
            ctx.emit(vars_set(json!({ "copied": TOKEN, "ordinary": 42 })).into())
                .await?;
            Ok(())
        });
        let first = make(stores_in(&dir), [original.clone()], step, None).orchestrator;
        let options = starting(&original.id, json!({ "token": TOKEN }));
        let id = first.start_run(options, None).await.unwrap();
        first.run(&id).await.unwrap();
        let mut changed = original;
        let end = from_value::<NodeDef>(json!({ "type": "custom:probe" })).unwrap();
        changed.nodes.insert("e".to_owned(), end);
        let restarted_stores = stores_in(&dir);
        let resumed: Rc<RefCell<Vec<Json>>> = Rc::default();
        let seen = resumed.clone();
        let step = probe(move |ctx| {
            seen.borrow_mut().push(working_vars(&*ctx));
            async { Ok(()) }
        });
        let restored = make(restarted_stores.clone(), [changed], step, None).orchestrator;
        let requests = restored.pending_inputs(Some(&id), None).await.unwrap();
        answer(&restored, &requests[0].id, "yes", &id).await.unwrap();
        assert_eq!(restored.resume(&id).await.unwrap().run.status, RunStatus::Completed);
        let state = restored.get_state(&id).await.unwrap();
        assert_eq!(state.run.vars["ordinary"], json!(42));
        assert_includes(
            &*resumed.borrow(),
            json!([{ "token": TOKEN, "copied": TOKEN, "ordinary": 42 }]),
        );
        no_secrets(&dir.read(&format!("runs/{id}.jsonl")));
        let inputs = restarted_stores.execution.get_inputs(&id).await.unwrap().unwrap();
        assert_eq!(inputs.vars["token"], json!(TOKEN));
        let private_names = dir.list("private-execution");
        assert!(private_names.iter().any(|name| name.ends_with(".payload.json")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &str| fs::metadata(dir.join(path)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode("private-execution"), 0o700);
            for name in private_names {
                assert_eq!(mode(&format!("private-execution/{name}")), 0o600, "{name}");
            }
            assert_eq!(mode("private-workflows/protected@v1.json"), 0o600);
        }
    });
}

#[test]
fn refuses_a_missing_protected_workflow_snapshot_instead_of_falling_back_to_same_version_source() {
    local(async {
        let dir = TempWorkspace::new();
        let original = definition("protected");
        let engine = make(stores_in(&dir), [original.clone()], idle(), None);
        let parked = engine.start_and_run(&original.id, json!({ "token": TOKEN })).await;
        let mut changed = original;
        changed.edges = from_value(json!([{ "from": "s", "to": "e" }])).unwrap();
        fs::remove_file(dir.join("private-workflows/protected@v1.json")).unwrap();
        let restarted = make(stores_in(&dir), [changed], idle(), None).orchestrator;
        let refused = restarted.resume(&parked.run.id).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::WorkflowVersionNotFound);
    });
}

#[test]
fn fails_closed_when_protected_execution_records_are_missing_or_corrupt_without_echoing_bytes() {
    local(async {
        let dir = TempWorkspace::new();
        let orchestrator = make(stores_in(&dir), [definition("protected")], idle(), None).orchestrator;
        let options = starting("protected", json!({ "token": TOKEN }));
        let id = orchestrator.start_run(options, None).await.unwrap();
        let restarted = || make(stores_in(&dir), [definition("protected")], idle(), None).orchestrator;
        let path = dir.join(&format!("private-execution/{id}.inputs.json"));
        fs::write(&path, format!("invalid {TOKEN}")).unwrap();
        let refused = restarted().run(&id).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::RunState);
        no_secrets(&format!("{refused:?} {:?}", refused.details()));
        fs::remove_file(&path).unwrap();
        assert_run_state(restarted().run(&id).await);
        assert_run_state(orchestrator.get_state(&id).await);
        let started = event("run.started", &id, json!({}));
        assert_run_state(stores_in(&dir).events.append(started).await);
    });
}

#[test]
fn preserves_metadata_and_opaque_projection_shapes_for_sensitive_s_1_true_and_false() {
    local(async {
        for (secret, r#type) in [
            (json!("s"), "string"),
            (json!(1), "number"),
            (json!(true), "boolean"),
            (json!(false), "boolean"),
        ] {
            preserves_metadata_and_opaque_projection_shapes(secret, r#type).await;
        }
    });
}

async fn preserves_metadata_and_opaque_projection_shapes(secret: Json, r#type: &str) {
    let mut def = definition("protected");
    let schema = json!({ "fields": { "token": { "type": r#type, "sensitive": true } } });
    def.input_schema = Some(from_value(schema).unwrap());
    let Some(NodeDef::Gate(gate)) = def.nodes.get_mut("gate") else {
        panic!("no gate")
    };
    gate.options = from_value(json!([{ "id": "ship", "label": "ship", "destructive": true }])).unwrap();
    let stores = memory_stores(None);
    let own = secret.clone();
    let step = probe(move |ctx| {
        let secret = own.clone();
        async move {
            let spelled = secret.as_str().map_or_else(|| secret.to_string(), str::to_owned);
            let vars = json!({ "copied": secret, "box": { (spelled.clone()): secret } });
            ctx.emit(vars_set(vars).into()).await?;
            let update = json!({
                "kind": "tool_call_update",
                "status": "in_progress",
                "args": { "text": spelled, "length": 1 },
                "text": spelled,
            });
            ctx.emit(agent_update(&*ctx, update).into()).await?;
            Ok(())
        }
    });
    let engine = make(stores.clone(), [def], step, None);
    let orchestrator = &engine.orchestrator;
    let state = engine.start_and_run("protected", json!({ "token": secret })).await;
    let id = &state.run.id;
    assert_eq!(state.run.status, RunStatus::Paused, "{secret}");
    assert_eq!(state.run.workflow_id, "protected");
    assert_eq!(state.run.vars["token"], json!("[REDACTED]"));
    assert_eq!(state.run.vars["copied"], json!("[REDACTED]"));
    assert_eq!(state.run.vars["box"], json!({ "[REDACTED]": "[REDACTED]" }));
    assert!(RUN_STATE_SCHEMA.accepts(&to_value(&state)), "{secret}");
    let events = stores.events.read(id).await.unwrap();
    for event in &events {
        assert!(ORRERY_EVENT_SCHEMA.accepts(&to_value(event)), "{secret}: {event:?}");
    }
    let scheduled = events.iter().find_map(|event| match &event.payload {
        OrreryEventPayload::StepScheduled(StepScheduled { attempt, .. }) => Some(*attempt),
        _ => None,
    });
    assert_eq!(scheduled, Some(1));
    let gate = &state.human_inputs[0];
    assert_includes(&gate.options[0], json!({ "id": "ship", "destructive": true }));
    answer(orchestrator, &gate.id, "ship", id).await.unwrap();
    let ended = orchestrator.resume(id).await.unwrap();
    assert_eq!(ended.run.status, RunStatus::Completed, "{secret}");
}

#[test]
fn removes_copied_dynamic_keys_from_private_object_values_and_nested_event_diagnostics() {
    local(async {
        let stores = memory_stores(None);
        let step = probe(async |ctx| {
            let nested = json!({ TOKEN: { NESTED: TOKEN } });
            ctx.emit(vars_set(json!({ "copied": nested })).into()).await?;
            let closed = AgentSessionClosed {
                step_run_id: ctx.step_id().to_owned(),
                session_id: "session".to_owned(),
                error: Some(ErrorInfo {
                    code: "AGENT_ERROR".to_owned(),
                    message: TOKEN.to_owned(),
                    details: Some(object(nested).into_iter().collect()),
                }),
            };
            ctx.emit(closed.into()).await?;
            Ok(())
        });
        let engine = make(stores.clone(), [definition("protected")], step, None);
        let state = engine.start_and_run("protected", json!({ "token": TOKEN })).await;
        no_secrets(&state);
        let events = stores.events.read(&state.run.id).await.unwrap();
        let closed = events.iter().map(OrreryEvent::event_type);
        assert!(
            closed
                .into_iter()
                .any(|event| event == OrreryEventType::AgentSessionClosed)
        );
        no_secrets(&events);
    });
}

#[test]
fn promotes_child_only_defaults_before_exact_child_vars_reach_a_parent_and_survives_restart() {
    local(async {
        let dir = TempWorkspace::new();
        let parent = workflow(
            r"
id: parent-only
name: Parent
version: '1'
start: call
nodes:
  call: { type: subworkflow, workflow: secret-child }
  probe: { type: custom:probe }
  gate: { type: gate, question: Continue?, options: [yes] }
  after: { type: custom:probe }
  end: { type: end }
edges: [{ from: call, to: probe }, { from: probe, to: gate }, { from: gate, to: after }, { from: after, to: end }]
",
        );
        let child = workflow(
            &r"
id: secret-child
name: Child
version: '1'
inputSchema:
  fields:
    token: { type: string, sensitive: true, default: <token> }
start: end
nodes: { end: { type: end } }
edges: []
"
            .replace("<token>", TOKEN),
        );
        let logs = Logs::default();
        let step = || {
            probe(async |ctx| {
                let value = ctx.evaluate("steps.call.result.data.childVars.token", None).await?;
                let value = value.to_json().expect("a value");
                assert_eq!(value, json!(TOKEN));
                ctx.logger()
                    .info(&format!("child token {TOKEN}"), json!({ "child": value }));
                ctx.emit(vars_set(json!({ "copied": value })).into()).await?;
                Ok(())
            })
        };
        let stores = stores_in(&dir);
        let both = [parent, child];
        let first = make(stores.clone(), both.clone(), step(), logs.logger());
        let parked = first.start_and_run("parent-only", json!({})).await;
        let id = &parked.run.id;
        assert_eq!(parked.run.status, RunStatus::Paused);
        no_secrets(&parked);
        logs.no_secrets();
        let inputs = stores.execution.get_inputs(id).await.unwrap().unwrap();
        assert!(inputs.vars.is_empty());
        assert!(inputs.secrets.contains(&json!(TOKEN)));
        // All that `runs.get` and `runs.events` are answered from.
        no_secrets(&first.orchestrator.get_state(id).await.unwrap());
        no_secrets(&first.orchestrator.get_summary(id).await.unwrap());
        no_secrets(&stores.events.read_range(id, EventRange::default()).await.unwrap());
        let restarted = make(stores_in(&dir), both, step(), logs.logger()).orchestrator;
        let gate = restarted.pending_inputs(Some(id), None).await.unwrap().remove(0);
        answer(&restarted, &gate.id, "yes", id).await.unwrap();
        let completed = restarted.resume(id).await.unwrap();
        assert_eq!(completed.run.status, RunStatus::Completed);
        no_secrets(&completed);
        logs.no_secrets();
        no_secrets(&dir.read(&format!("runs/{id}.jsonl")));
    });
}

#[test]
fn updates_already_created_logger_bindings_before_returning_a_sensitive_child() {
    local(async {
        let parent = workflow(
            r"
id: logger-parent
name: Parent
start: p
nodes: { p: { type: custom:probe }, e: { type: end } }
edges: [{ from: p, to: e }]
",
        );
        let child = workflow(
            &r"
id: logger-child
name: Child
inputSchema:
  fields:
    token: { type: string, sensitive: true, default: <token> }
start: e
nodes: { e: { type: end } }
edges: []
"
            .replace("<token>", TOKEN),
        );
        let logs = Logs::default();
        let stores = memory_stores(None);
        let step = probe(async |ctx| {
            let early = ctx.logger().child(object(json!({ "existingBinding": TOKEN })));
            let child = ChildTarget::Workflow("logger-child".to_owned());
            let result = ctx.run_child(child, RunChildOptions::default()).await?;
            assert_eq!(result.run.vars["token"], json!(TOKEN));
            early.info(&format!("after child {TOKEN}"), Json::Null);
            Ok(())
        });
        let engine = make(stores.clone(), [parent, child], step, logs.logger());
        let state = engine.start_and_run("logger-parent", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed);
        logs.no_secrets();
        assert!(
            logs.0
                .borrow()
                .iter()
                .any(|line| line.contains("after child [REDACTED]"))
        );
        no_secrets(&state);
        no_secrets(&stores.events.read(&state.run.id).await.unwrap());
    });
}

#[test]
fn fails_closed_if_a_childs_propagated_sensitivity_record_is_removed_after_a_restart() {
    local(async {
        let dir = TempWorkspace::new();
        let parent = workflow(
            r"
id: promoted
name: Parent
start: p
nodes: { p: { type: subworkflow, workflow: promoted-child }, g: { type: gate, question: Continue?, options: [yes] }, e: { type: end } }
edges: [{ from: p, to: g }, { from: g, to: e }]
",
        );
        let child = workflow(
            &r"
id: promoted-child
name: Child
inputSchema:
  fields:
    token: { type: string, sensitive: true, default: <token> }
start: e
nodes: { e: { type: end } }
edges: []
"
            .replace("<token>", TOKEN),
        );
        let both = [parent, child];
        let engine = make(stores_in(&dir), both.clone(), idle(), None);
        let id = engine.start_and_run("promoted", json!({})).await.run.id;
        fs::remove_file(overlay_of(&dir, &id)).unwrap();
        let restarted = make(stores_in(&dir), both, idle(), None).orchestrator;
        assert_run_state(restarted.run(&id).await);
        let events = || stores_in(&dir).events;
        assert_run_state(events().read(&id).await);
        let one = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        assert_run_state(events().read_range(&id, one).await);
        assert_run_state(events().read_types(&id, &[OrreryEventType::RunCreated]).await);
        assert_run_state(events().append(event("run.resumed", &id, json!({}))).await);
    });
}

#[test]
fn inherits_secret_values_and_sensitivity_through_an_undeclared_child() {
    local(async {
        let mut parent = definition("parent");
        let call = json!({ "type": "subworkflow", "workflow": "child", "vars": {} });
        parent.nodes.insert("probe".to_owned(), from_value(call).unwrap());
        let child = workflow(
            "id: child\nname: child\nstart: p\nnodes:\n  p: { type: custom:probe }\n  e: { type: end }\n\
             edges: [{ from: p, to: e }]",
        );
        let stores = memory_stores(None);
        let observed: Rc<RefCell<Vec<Json>>> = Rc::default();
        let seen = observed.clone();
        let step = probe(move |ctx| {
            seen.borrow_mut().push(working_vars(&*ctx));
            async { Ok(()) }
        });
        let orchestrator = make(stores.clone(), [parent, child], step, None).orchestrator;
        let options = starting("parent", json!({ "token": TOKEN }));
        let id = orchestrator.start_run(options, None).await.unwrap();
        let state = orchestrator.run(&id).await.unwrap();
        let child_id = state
            .steps
            .values()
            .find_map(|step| step.child_run_ids.first())
            .unwrap();
        assert_includes(&*observed.borrow(), json!([{ "token": TOKEN }]));
        let inputs = stores.execution.get_inputs(child_id).await.unwrap().unwrap();
        for name in ["token", "config"] {
            assert!(inputs.sensitive_names.iter().any(|known| known == name), "{name}");
        }
        no_secrets(&orchestrator.get_state(child_id).await.unwrap());
        no_secrets(&stores.events.read(child_id).await.unwrap());
    });
}

/// Not from the TypeScript tests: its engine keeps `undefined` in the event, and only its writers leave it out.
#[test]
fn a_sensitive_var_that_a_step_leaves_undefined_is_shown_as_any_other() {
    local(async {
        let dir = TempWorkspace::new();
        let mut definition = definition("protected");
        let set = json!({ "type": "set", "vars": { "token": "=vars.gone", "plain": "=vars.gone", "kept": 1 } });
        definition.nodes.insert("probe".to_owned(), from_value(set).unwrap());
        let engine = make(stores_in(&dir), [definition.clone()], idle(), None);
        let state = engine.start_and_run(&definition.id, json!({ "token": TOKEN })).await;
        let log = dir.read(&format!("runs/{}.jsonl", state.run.id));
        assert!(log.contains(r#""vars":{"token":"[REDACTED]","kept":1}"#), "{log}");
        no_secrets(&log);
    });
}
