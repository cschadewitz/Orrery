//! What a run's hooks are and what their envelopes say of it (#1950): `HookRunScopes`, over a run this
//! process drives and over a run's records. The TypeScript is tested only through `orrery serve`
//! (packages/cli/test/hooks-serve-1950.test.ts).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_hooks::hooks::{HookEnvelopeRun, HookEnvelopeStep, HookRunScope, HookRunScopes};
use orrery_model::config::parse_orrery_config;
use orrery_model::{MutationActor, RunState, RunSummary, WorkflowDefinition};
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot, Generations};
use orrery_run::orchestrator::*;
use orrery_store::{EventStore, ExecutionInputs, Stores, memory_stores};
use orrery_testkit::local;

use crate::fixtures::{Events, RUN, STEP, at};

/// Synthetic: no real credential.
const SECRET: &str = "SYNTHETIC-1950-scope-q7uL2iO9";

/// The workflow `flow` at `version`, with a hook of its own and one on its node.
fn definition(version: &str) -> Arc<WorkflowDefinition> {
    let text = format!(
        r#"
id: flow
name: flow
version: "{version}"
capabilities: {{ hooks: true }}
start: s
hooks:
  - {{ id: own-{version}, event: run.finished, command: {{ program: "${{ORRERY_HOOKS_DIR}}/a.sh" }} }}
nodes:
  s:
    type: start
    hooks:
      - {{ id: node-{version}, event: step.finished, command: {{ program: "${{ORRERY_HOOKS_DIR}}/b.sh" }} }}
  e: {{ type: end }}
edges:
  - {{ from: s, to: e }}
"#
    );
    Arc::new(orrery_core::workflow::parse_workflow(&text, "flow.yaml").unwrap())
}

/// The generation `id`, whose configuration declares the daemon hook `id`.
fn generation(id: &str) -> Rc<GenerationMaterial> {
    let config = json!({
        "version": 3,
        "experimental": { "hooks": true },
        "hooks": {
            "list": [{ "id": id, "event": "run.started", "command": { "program": "${ORRERY_HOOKS_DIR}/c.sh" } }],
        },
    });
    let snapshot = GenerationSnapshot {
        id: id.to_owned(),
        saved_revision: "r1".to_owned(),
        config: parse_orrery_config(&config).unwrap(),
        workflows: Vec::new(),
        workflow_definitions: None,
        templates: Vec::new(),
        workspace_inputs: None,
        runtime_binding: None,
        runtime_fingerprint: None,
        runtime_bootstrap_bound: None,
        runtime_hosts: None,
        effective_agents: None,
        effective_roles: None,
        plugin_restoration: None,
    };
    Rc::new(GenerationMaterial {
        snapshot: Rc::new(snapshot),
        agents: Rc::default(),
        workflows: Rc::default(),
        templates: Rc::default(),
        executors: None,
    })
}

/// A run this process drives: `flow` at version 1, under the generation `live`.
fn driven() -> HookAdmittingRun {
    HookAdmittingRun {
        definition: definition("1"),
        generation: Some(generation("live")),
        parent_run_id: None,
        redact_secrets: Rc::new(|value| match value {
            Json::String(text) => Json::String(text.replace(SECRET, "[LIVE]")),
            other => other,
        }),
    }
}

/// An orchestrator that knows the runs it is told it drives, the stores, and `flow` at version 2.
struct Runs {
    events: Rc<Events>,
    stores: Rc<Stores>,
    clock: Rc<dyn Clock>,
    live: RefCell<HashMap<String, HookAdmittingRun>>,
    /// Each definition asked for: id, version, and whether the run stored it.
    asked: RefCell<Vec<(String, String, bool)>>,
    _flag: OnlyFeatures,
}

impl Runs {
    fn new() -> Rc<Self> {
        let events = Rc::new(Events::default());
        let stores = Stores {
            events: events.clone(),
            ..memory_stores(None)
        };
        Rc::new(Runs {
            events,
            stores: Rc::new(stores),
            clock: orrery_base::system_clock(),
            live: RefCell::default(),
            asked: RefCell::default(),
            _flag: only_features(&["hooks"]),
        })
    }

    fn drive(&self, run_id: &str, run: HookAdmittingRun) {
        self.live.borrow_mut().insert(run_id.to_owned(), run);
    }

    fn scopes(self: &Rc<Self>) -> HookRunScopes {
        HookRunScopes::new(self.clone(), Rc::new(Recorded))
    }

    async fn scope(self: &Rc<Self>, run_id: &str) -> Option<HookRunScope> {
        self.scopes().run(run_id).await
    }

    async fn append(&self, run_id: &str, kind: &str, payload: Json) {
        let seq = i64::try_from(self.events.read(run_id).await.unwrap().len()).unwrap();
        self.events.add(&json!({
            "id": format!("evt_{seq:04}"),
            "seq": seq,
            "runId": run_id,
            "at": at(seq),
            "type": kind,
            "payload": payload,
        }));
    }

    /// Record that `run_id` was created, as `flow` at version 2 under the generation `recorded`, with
    /// `more` in the payload; a `null` there leaves the field out.
    async fn record(&self, run_id: &str, more: Json) {
        let mut payload = json!({
            "workflowId": "flow",
            "workflowVersion": "2",
            "workspace": { "hostId": "local", "cwd": "/w" },
            "vars": {},
            "provenance": {
                "configGeneration": "recorded",
                "workflow": { "id": "flow", "version": "2", "revision": "r2" },
                "inputs": [],
                "selections": [],
            },
        });
        for (key, value) in more.as_object().unwrap() {
            payload[key] = value.clone();
        }
        payload.as_object_mut().unwrap().retain(|_, value| !value.is_null());
        self.append(run_id, "run.created", payload).await;
    }

    async fn protect(&self, run_id: &str, secrets: Vec<Json>) {
        let inputs = ExecutionInputs::new(
            Vec::new(),
            secrets,
            run_id.to_owned(),
            "flow".to_owned(),
            "2".to_owned(),
            Default::default(),
        );
        self.stores.execution.put_inputs(inputs).await.unwrap();
    }
}

#[async_trait(?Send)]
impl Orchestrator for Runs {
    fn stores(&self) -> &Rc<Stores> {
        &self.stores
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        &self.clock
    }
    fn hook_run(&self, run_id: &str) -> Option<HookAdmittingRun> {
        self.live.borrow().get(run_id).cloned()
    }
    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>> {
        let asked = (workflow_id.to_owned(), version.to_owned(), stored);
        self.asked.borrow_mut().push(asked);
        if (workflow_id, version) == ("flow", "2") {
            Ok(definition("2"))
        } else {
            Err(OrreryError::new(ErrorCode::WorkflowNotFound, "no such version"))
        }
    }

    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        unimplemented!()
    }
    fn peer_write_fence(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn peer_run_holder(&self, _: &str) -> Result<PeerRunHolder> {
        unimplemented!()
    }
    async fn peer_run_status(&self, _: &str) -> Result<PeerRunStatus> {
        unimplemented!()
    }
    async fn peer_artifact_visible(&self, _: &str, _: Option<&str>, _: Option<&str>) -> bool {
        unimplemented!()
    }
    async fn validate_start_run(
        &self,
        _: &StartRunOptions,
        _: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        unimplemented!()
    }
    async fn start_run(&self, _: StartRunOptions, _: Option<Rc<GenerationMaterial>>) -> Result<String> {
        unimplemented!()
    }
    async fn run(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn resume(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn cancel(&self, _: &str, _: Option<String>, _: Option<MutationActor>, _: Option<CancelGuard>) -> Result<()> {
        unimplemented!()
    }
    async fn start_checkpoint_attempt(&self, _: CheckpointAttemptOptions) -> Result<String> {
        unimplemented!()
    }
    async fn retire_checkpoint_reservation(&self, _: &str, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn get_state(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn get_summary(&self, _: &str) -> Result<RunSummary> {
        unimplemented!()
    }
}

/// The generations of a daemon that can restore `recorded`, and whose configuration has moved on.
struct Recorded;

#[async_trait(?Send)]
impl Generations for Recorded {
    fn current(&self) -> Rc<GenerationMaterial> {
        generation("current")
    }

    async fn restore(&self, id: &str) -> Result<Rc<GenerationMaterial>> {
        if id == "recorded" {
            Ok(generation(id))
        } else {
            Err(OrreryError::new(ErrorCode::RunState, "no such generation"))
        }
    }
}

fn refs(scope: &HookRunScope) -> Vec<&str> {
    scope.hooks.iter().map(|hook| hook.r#ref.as_str()).collect()
}

fn context(run_id: &str, root: &str, version: &str) -> HookEnvelopeRun {
    HookEnvelopeRun {
        id: run_id.to_owned(),
        root_run_id: root.to_owned(),
        workflow_id: "flow".to_owned(),
        workflow_version: version.to_owned(),
    }
}

#[test]
fn a_run_driven_here_has_the_hooks_context_and_redaction_it_was_admitted_with() {
    local(async {
        let runs = Runs::new();
        // Its records say otherwise, and are not read.
        runs.record(RUN, json!({})).await;
        runs.drive(RUN, driven());

        let scope = runs.scope(RUN).await.unwrap();
        assert_eq!(
            refs(&scope),
            ["daemon/live", "workflow/flow/own-1", "node/flow/s/node-1"]
        );
        assert_eq!(scope.run, context(RUN, RUN, "1"));
        assert_eq!(scope.generation.snapshot.id, "live");
        assert_eq!(*scope.config(), generation("live").snapshot.config);
        assert_eq!(scope.redaction.text(&format!("a {SECRET} b")), "a [LIVE] b");
        assert!(runs.asked.borrow().is_empty());
    });
}

#[test]
fn a_run_driven_here_without_a_generation_has_no_scope() {
    local(async {
        let runs = Runs::new();
        runs.record(RUN, json!({})).await;
        let run = HookAdmittingRun {
            generation: None,
            ..driven()
        };
        runs.drive(RUN, run);
        assert!(runs.scope(RUN).await.is_none());
    });
}

#[test]
fn a_finished_run_has_the_hooks_of_its_recorded_generation_and_pinned_workflow() {
    local(async {
        let runs = Runs::new();
        runs.record(RUN, json!({ "workflowStored": true })).await;
        let scope = runs.scope(RUN).await.unwrap();
        // Never those of the configuration as it reads now.
        assert_eq!(
            refs(&scope),
            ["daemon/recorded", "workflow/flow/own-2", "node/flow/s/node-2"]
        );
        assert_eq!(scope.run, context(RUN, RUN, "2"));
        assert_eq!(scope.generation.snapshot.id, "recorded");
        // It kept no protected inputs: there is nothing to redact.
        assert_eq!(scope.redaction.text(SECRET), SECRET);

        runs.record("run_file", json!({})).await;
        runs.scope("run_file").await.unwrap();
        let asked = |stored| ("flow".to_owned(), "2".to_owned(), stored);
        assert_eq!(*runs.asked.borrow(), [asked(true), asked(false)]);
    });
}

#[test]
fn a_run_whose_records_cannot_be_read_back_has_no_scope() {
    local(async {
        let runs = Runs::new();
        runs.record("run_no_generation", json!({ "provenance": null })).await;
        runs.record("run_other_version", json!({ "workflowVersion": "9" }))
            .await;
        let lost = json!({
            "configGeneration": "lost",
            "workflow": { "id": "flow", "version": "2", "revision": "r2" },
            "inputs": [],
            "selections": [],
        });
        runs.record("run_lost_generation", json!({ "provenance": lost })).await;
        runs.append("run_headless", "run.started", json!({})).await;
        for run_id in [
            "run_no_generation",
            "run_other_version",
            "run_lost_generation",
            "run_headless",
            "run_unknown",
        ] {
            assert!(runs.scope(run_id).await.is_none(), "{run_id}");
        }
    });
}

#[test]
fn a_run_that_stored_protected_inputs_must_have_them_back() {
    local(async {
        let runs = Runs::new();
        runs.record(RUN, json!({ "executionInputsStored": true })).await;
        assert!(runs.scope(RUN).await.is_none());

        // Nothing is cached: once the record is back, so is the scope.
        runs.protect(RUN, vec![json!(SECRET), json!({ "pin": 4711 })]).await;
        let redaction = runs.scope(RUN).await.unwrap().redaction;
        assert_eq!(redaction.text(&format!("a {SECRET} b")), "a [REDACTED] b");
        let mut said = json!({ "list": [4711, 12, "4711"] });
        said[SECRET] = json!("key");
        assert_eq!(
            redaction.value(said),
            json!({ "list": ["[REDACTED]", 12, "[REDACTED]"], "[REDACTED]": "key" })
        );
    });
}

#[test]
fn protected_inputs_are_redacted_even_when_the_log_does_not_say_there_are_any() {
    local(async {
        let runs = Runs::new();
        runs.record(RUN, json!({})).await;
        runs.protect(RUN, vec![json!(SECRET)]).await;
        let scope = runs.scope(RUN).await.unwrap();
        assert_eq!(scope.redaction.text(SECRET), "[REDACTED]");
    });
}

#[test]
fn a_childs_root_is_found_by_its_parents_wherever_each_is_known() {
    local(async {
        let runs = Runs::new();
        runs.record("run_root", json!({ "provenance": null })).await;
        // Between them, a run driven here whose records are not read.
        let middle = HookAdmittingRun {
            parent_run_id: Some("run_root".to_owned()),
            ..driven()
        };
        runs.drive("run_middle", middle);
        runs.record("run_child", json!({ "parentRunId": "run_middle" })).await;
        let child = runs.scope("run_child").await.unwrap();
        assert_eq!(child.run, context("run_child", "run_root", "2"));
        let middle = runs.scope("run_middle").await.unwrap();
        assert_eq!(middle.run, context("run_middle", "run_root", "1"));

        // A parent nothing knows: no root is guessed.
        runs.record("run_orphan", json!({ "parentRunId": "run_gone" })).await;
        assert!(runs.scope("run_orphan").await.is_none());
        let orphan = HookAdmittingRun {
            parent_run_id: Some("run_gone".to_owned()),
            ..driven()
        };
        runs.drive("run_live_orphan", orphan);
        assert!(runs.scope("run_live_orphan").await.is_none());
    });
}

#[test]
fn a_chain_of_more_than_sixty_four_parents_has_no_scope() {
    local(async {
        let runs = Runs::new();
        runs.record("run_0", json!({})).await;
        for depth in 1..=65 {
            let parent = format!("run_{}", depth - 1);
            runs.record(&format!("run_{depth}"), json!({ "parentRunId": parent }))
                .await;
        }
        let deepest = runs.scope("run_64").await.unwrap();
        assert_eq!(deepest.run.root_run_id, "run_0");
        assert!(runs.scope("run_65").await.is_none());
        // Nor has a chain that never ends.
        runs.record("run_loop", json!({ "parentRunId": "run_loop" })).await;
        assert!(runs.scope("run_loop").await.is_none());
    });
}

#[test]
fn a_step_is_what_was_scheduled_with_the_session_that_opened_for_it() {
    local(async {
        let runs = Runs::new();
        let scopes = runs.scopes();
        runs.record(RUN, json!({})).await;
        assert_eq!(scopes.step(RUN, STEP).await, None);

        let scheduled = |step: &str, node: &str, attempt: i64| json!({ "stepRunId": step, "nodeId": node, "nodeType": "agent", "attempt": attempt });
        let opened = |step: &str, session: &str, agent: &str| {
            json!({
                "stepRunId": step,
                "sessionId": session,
                "acpSessionId": session,
                "agentId": agent,
                "hostId": "local",
                "cwd": "/w",
                "pid": 1,
            })
        };
        runs.append(RUN, "step.scheduled", scheduled(STEP, "build", 2)).await;
        runs.append(RUN, "step.scheduled", scheduled("step_other", "review", 1))
            .await;
        runs.append(RUN, "agent.session.opened", opened("step_other", "s0", "codex"))
            .await;
        let bare = HookEnvelopeStep::new(STEP.to_owned(), "build".to_owned(), "agent".to_owned(), 2);
        assert_eq!(scopes.step(RUN, STEP).await, Some(bare.clone()));

        runs.append(RUN, "agent.session.opened", opened(STEP, "s1", "codex"))
            .await;
        runs.append(RUN, "agent.session.opened", opened(STEP, "s2", "claude"))
            .await;
        let last = HookEnvelopeStep {
            agent_id: Some("claude".to_owned()),
            host_id: Some("local".to_owned()),
            ..bare
        };
        assert_eq!(scopes.step(RUN, STEP).await, Some(last));
        assert_eq!(scopes.step("run_unknown", STEP).await, None);
    });
}
