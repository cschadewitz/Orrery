//! Dry runs of a draft (#183). From packages/engine/test/dry-run.test.ts.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::template::{Deliverable, compose_agent_prompt, parse_deliverables_block};
use orrery_core::util::hash::sha256;
use orrery_engine::dry_run::{
    DryRunHandle, DryRunRequest, SimulatedPromptCollector, cut_to_json_bytes, dry_run_report, json_bytes,
    placeholder_artifact, start_dry_run,
};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{
    Artifact, DRY_RUN_FIXTURES_SCHEMA, DRY_RUN_MAX_PROMPT_BYTES, DRY_RUN_MAX_PROMPTS_BYTES, DryRunFixtures, NodeDef,
    OrreryEventInput, OrreryEventPayload, RunOutcome, RunState, RunStatus, StepRun, WorkflowDefinition, Workspace,
};
use orrery_run::human_input::{HumanAnswer, HumanInputPort, HumanInputQuery};
use orrery_run::orchestrator::{
    CheckpointAttemptOptions, Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin,
    StartRunOptions,
};
use orrery_run::workspace::{ProvisionInput, WorkspaceProvider};
use orrery_store::{
    ArtifactQuery, ArtifactStore, ExecutionInputs, ExecutionPayloadReference, ExecutionSensitivity, ExecutionStore,
};
use orrery_testkit::{ScriptedAgent, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, shipped_workflows};
use crate::support::{Custom, completed, executors, starting, workflow};

mod recorded_steps;

const MAX_PROMPT: usize = DRY_RUN_MAX_PROMPT_BYTES as usize;
const MAX_PROMPTS: usize = DRY_RUN_MAX_PROMPTS_BYTES as usize;

fn work_item() -> Json {
    json!({ "slug": "dry", "title": "Dry item", "description": "Nothing real happens.", "acceptance": [] })
}

/// How often a live side effect was asked for. None of them may be.
#[derive(Default)]
struct Spies {
    sessions: Cell<usize>,
    secrets: Cell<usize>,
    asked: Cell<usize>,
    provisioned: Cell<usize>,
}

fn count(calls: &Cell<usize>) {
    calls.set(calls.get() + 1);
}

struct Spying(Rc<Spies>);

#[async_trait(?Send)]
impl SessionFactory for Spying {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        count(&self.0.sessions);
        Err(OrreryError::plain("a dry run opened a session"))
    }
}

impl HumanInputPort for Spying {
    fn ask(&self, _: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        count(&self.0.asked);
        Ok(Promise::resolved(Ok(Some("approve".to_owned()))))
    }
}

#[async_trait(?Send)]
impl WorkspaceProvider for Spying {
    fn name(&self) -> &str {
        "spy"
    }

    async fn provision(&self, _: ProvisionInput) -> Result<Workspace> {
        count(&self.0.provisioned);
        Err(OrreryError::plain("a dry run provisioned a workspace"))
    }
}

struct Spied {
    h: Harness,
    spies: Rc<Spies>,
}

/// A harness whose live side-effect paths are all spies.
fn spied(change: impl FnOnce(&mut OrchestratorOptions)) -> Spied {
    let spies = Rc::new(Spies::default());
    let spying = Rc::new(Spying(spies.clone()));
    let h = Harness::with(ScriptedAgent::new(json!({ "turns": [] })), |options| {
        options.session_factory = spying.clone();
        options.human_input = Some(spying.clone());
        options.workspace_provider = Some(spying);
        let secrets = spies.clone();
        options.secret_use = Some(Rc::new(move |_, _| {
            count(&secrets.secrets);
            Box::pin(async { Ok(()) })
        }));
        change(options);
    });
    Spied { h, spies }
}

impl Spied {
    fn o(&self) -> &Rc<Orchestrator> {
        &self.h.orchestrator
    }

    async fn start(&self, request: DryRunRequest) -> DryRunHandle {
        start_dry_run(self.o().clone(), request).await.unwrap()
    }

    /// `dryRunReport(o, handle.runId)`, as it goes out.
    async fn report(&self, handle: &DryRunHandle) -> Json {
        to_value(&dry_run_report(&**self.o(), &handle.run_id).await.unwrap())
    }

    async fn assert_nothing_real(&self) {
        let Spies {
            sessions,
            secrets,
            asked,
            provisioned,
        } = &*self.spies;
        let called = [sessions, secrets, asked, provisioned].map(Cell::get);
        assert_eq!(called, [0; 4], "sessions, secret uses, questions, workspaces");
        // No agent process wrote its prompt log, and nothing was written into the workspace.
        assert_eq!(self.h.workspace.list(""), Vec::<String>::new());
        // No Request, work item or plan record came of it.
        let stores = self.o().stores();
        assert_eq!(stores.requests.list().await.unwrap(), []);
        assert_eq!(stores.work_items.list().await.unwrap(), []);
        assert_eq!(stores.plan.plans.list().await.unwrap(), []);
        assert_eq!(stores.plan.decisions.list().await.unwrap(), []);
    }
}

fn shipped(id: &str) -> WorkflowDefinition {
    WorkflowDefinition::clone(shipped_workflows().get(id).unwrap())
}

/// The draft edit under test: "did tests pass?" now reads an expression that is always false.
fn ai_sdlc_with_false_tests() -> WorkflowDefinition {
    let mut definition = to_value(&shipped("ai-sdlc"));
    definition["nodes"]["tests-passed"]["source"] = json!({ "kind": "expression", "expr": "false" });
    from_value(definition).unwrap()
}

fn fixtures(value: Json) -> DryRunFixtures {
    let parsed = DRY_RUN_FIXTURES_SCHEMA
        .safe_parse(&value)
        .expect("fixtures of the schema");
    from_value(parsed).unwrap()
}

fn request(definition: WorkflowDefinition) -> DryRunRequest {
    DryRunRequest::new(definition)
}

/// `{ definition, vars: { workItem }, fixtures }`.
fn sdlc(definition: WorkflowDefinition, given: Json) -> DryRunRequest {
    let Json::Object(vars) = json!({ "workItem": work_item() }) else {
        unreachable!()
    };
    DryRunRequest {
        vars: Some(vars),
        fixtures: Some(fixtures(given)),
        ..request(definition)
    }
}

/// `handle.done`.
async fn done(handle: &DryRunHandle) -> RunState {
    handle.done.clone().await.unwrap()
}

fn last_step(state: &RunState) -> &StepRun {
    &state.steps[state.step_order.last().expect("a step")]
}

/// The entries of one list of a report for one node.
fn of_node<'a>(entries: &'a Json, node_id: &str) -> Vec<&'a Json> {
    let entries = entries.as_array().unwrap().iter();
    entries.filter(|entry| entry["nodeId"] == node_id).collect()
}

#[track_caller]
fn assert_contains(entries: &Json, expected: Json) {
    let entries = entries.as_array().unwrap();
    assert!(entries.contains(&expected), "{expected:#}\nis not in {entries:#?}");
}

/// `expect.objectContaining` in a list.
#[track_caller]
fn assert_has(entries: &Json, fields: Json) {
    let fields = fields.as_object().unwrap();
    let entries = entries.as_array().unwrap();
    let matches = |entry: &Json| fields.iter().all(|(name, value)| entry.get(name) == Some(value));
    assert!(
        entries.iter().any(matches),
        "nothing has {fields:#?}\namong {entries:#?}"
    );
}

#[test]
fn shows_the_branch_an_always_false_decision_never_takes_with_no_agent_spawned_and_nothing_written() {
    local(async {
        let lab = spied(|_| {});
        let o = lab.o();
        let handle = lab
            .start(DryRunRequest {
                draft_revision: Some(7),
                ..sdlc(ai_sdlc_with_false_tests(), json!({}))
            })
            .await;
        let run_id = &handle.run_id;
        let state = done(&handle).await;

        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert_eq!(state.run.outcome, Some(RunOutcome::Failure));
        assert_eq!(last_step(&state).node_id, "exhausted");
        let tag = state.run.dry_run.as_ref().unwrap();
        assert_eq!(tag.draft_revision, Some(7));
        assert!(
            tag.definition_revision.starts_with("sha256:"),
            "{}",
            tag.definition_revision
        );
        // Every event of it belongs to a run tagged as a dry run, and its version never meets a real
        // one.
        let stores = o.stores();
        let events = stores.events.read(run_id).await.unwrap();
        let OrreryEventPayload::RunCreated(created) = &events[0].payload else {
            panic!("{:?}", events[0])
        };
        assert_eq!(created.dry_run.as_ref(), Some(&handle.dry_run));
        let version = &state.run.workflow_version;
        let digest = version.strip_prefix("1+dryrun.").expect("the version of a dry run");
        let hex = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        assert!(digest.len() == 16 && digest.bytes().all(hex), "{version}");
        assert!(stores.workflows.get("ai-sdlc", "1").await.unwrap().is_none());
        // The simulated definition is never selectable or discoverable by a live launch.
        assert_eq!(
            stores.workflows.versions("ai-sdlc").await.unwrap(),
            Vec::<String>::new()
        );
        let live = |vars: Json| StartRunOptions {
            workflow_version: Some(version.clone()),
            ..starting("ai-sdlc", vars)
        };
        let launched = o.start_run(live(json!({ "workItem": work_item() })), None).await;
        assert!(launched.unwrap_err().is(ErrorCode::WorkflowVersionNotFound));
        let validated = o.validate_start_run(&live(json!({})), None).await;
        assert!(validated.err().unwrap().is(ErrorCode::WorkflowVersionNotFound));

        let report = lab.report(&handle).await;
        assert_contains(
            &report["untakenOptions"],
            json!({ "runId": run_id, "nodeId": "tests-passed", "options": ["true"] }),
        );
        assert_has(
            &report["untakenEdges"],
            json!({ "from": "tests-passed", "to": "bump-review", "label": "passed" }),
        );
        let unreached = report["unreachedNodes"][0]["nodeIds"].as_array().unwrap();
        for node_id in ["review", "review-verdict", "deploy", "done"] {
            assert!(unreached.contains(&json!(node_id)), "{node_id} in {unreached:?}");
        }
        let decided = of_node(&report["choices"], "tests-passed").into_iter();
        let decided = decided.map(|choice| (choice["choice"].as_str().unwrap(), choice["source"].as_str().unwrap()));
        assert_eq!(Vec::from_iter(decided), [("false", "expression"); 3]);
        // The spec gate decided itself on the placeholder's risk, as it would live.
        assert_contains(
            &report["choices"],
            json!({ "runId": run_id, "nodeId": "spec-gate", "choice": "approve", "source": "gate:auto" }),
        );
        assert_eq!(of_node(&report["assumptions"], "build").len(), 3);
        assert!(report["limits"].as_str().unwrap().contains("not evidence"));

        lab.assert_nothing_real().await;
        // Nothing real may start from it.
        let attempt = o.start_checkpoint_attempt(CheckpointAttemptOptions {
            run_id: run_id.clone(),
            ..CheckpointAttemptOptions::default()
        });
        assert!(attempt.await.unwrap_err().is(ErrorCode::RunState));
    });
}

#[test]
fn takes_fixture_artifacts_and_simulated_choices_recorded_as_fixtures() {
    local(async {
        let lab = spied(|_| {});
        let body = "A spec long enough to pass its validation rules. ".repeat(3);
        let spec = format!("---\nstatus: ready\nrisk: high\n---\n{body}");
        let given = json!({
            "agents": { "design": { "artifacts": { "spec": spec } } },
            "choices": { "spec-gate": "reject" },
        });
        let handle = lab.start(sdlc(shipped("ai-sdlc"), given)).await;
        let state = done(&handle).await;
        assert_eq!(state.run.outcome, Some(RunOutcome::Failure), "{:?}", state.run.error);
        assert_eq!(last_step(&state).node_id, "rejected");
        let report = lab.report(&handle).await;
        let run_id = &handle.run_id;
        assert_contains(
            &report["choices"],
            json!({ "runId": run_id, "nodeId": "spec-gate", "choice": "reject", "source": "dry-run:fixture" }),
        );
        assert_has(
            &report["assumptions"],
            json!({ "nodeId": "design", "assumption": "fixture" }),
        );
        assert_contains(
            &report["untakenOptions"],
            json!({ "runId": run_id, "nodeId": "spec-gate", "options": ["approve"] }),
        );
        lab.assert_nothing_real().await;
    });
}

#[test]
fn hands_its_caller_the_prompt_each_agent_visit_would_send_composed_as_live_and_stores_none() {
    local(async {
        let lab = spied(|_| {});
        let given = json!({ "choices": { "spec-gate": "reject" } });
        let handle = lab.start(sdlc(shipped("ai-sdlc"), given)).await;
        let state = done(&handle).await;
        let simulated = handle.simulated_prompts();
        assert_eq!(simulated.omitted, 0);
        let design = simulated.prompts.iter().find(|prompt| prompt.node_id == "design");
        let design = design.expect("the prompt of design");
        assert_eq!(design.run_id, handle.run_id);
        assert!(to_value(design).get("truncated").is_none());
        let step = state.steps.values().find(|step| step.node_id == "design").unwrap();
        // The task, then the paragraph and the deliverables block the engine appends.
        let text = &design.text;
        let (task, _) = text
            .split_once("\n\nUse only the explicitly")
            .expect("the fencing paragraph");
        assert!(
            text.starts_with(&compose_agent_prompt::<Deliverable>(task, &[])),
            "{text}"
        );
        let (_, block) = text.split_once("\n## Deliverables\n").expect("the deliverables");
        assert!(
            block.contains("<!-- orrery:deliverables") && block.ends_with("-->\n"),
            "{block}"
        );
        assert!(task.contains("Dry item"), "{task}");
        let deliverables = parse_deliverables_block(text).unwrap();
        assert!(deliverables.iter().any(|wanted| wanted.kind == "spec"));
        // Each visit's private output slot, under the placeholder workspace that names no directory.
        let slot = format!(".orrery-attempts/{}/{}/", handle.run_id, step.id);
        for wanted in &deliverables {
            let path = wanted.path.replace(std::path::MAIN_SEPARATOR, "/");
            assert!(path.contains(&slot), "{path} has no {slot}");
        }
        // The durable step keeps only the hash of that text, and the report none of it.
        let data = &step.result.as_ref().unwrap().data;
        assert_eq!(data["promptHash"], json!(sha256(text)));
        assert!(!data.contains_key("prompt"));
        let logged = stringify(&lab.o().stores().events.read(&handle.run_id).await.unwrap());
        assert!(!logged.contains("Use only the explicitly supplied input artifacts"));
        assert!(!stringify(&lab.report(&handle).await).contains(task));
        lab.assert_nothing_real().await;
    });
}

#[test]
fn bounds_the_prompts_it_returns_in_wire_bytes_cutting_each_and_leaving_out_the_rest() {
    local(async {
        let lab = spied(|_| {});
        // Escape-heavy and multibyte: each `"` and newline takes two bytes as JSON, `é` two and `😀`
        // four.
        let long = "Say \"é\" 😀\n".repeat(MAX_PROMPT / 8);
        let mut definition = shipped("ai-sdlc");
        for node in definition.nodes.values_mut() {
            if let NodeDef::Agent(agent) = node {
                agent.template = None;
                agent.prompt = Some(long.clone());
            }
        }
        // More build attempts than the default, so more visits than the total bound holds.
        definition.vars.insert("maxBuildAttempts".to_owned(), json!(6));
        let handle = lab.start(sdlc(definition, json!({}))).await;
        let state = done(&handle).await;
        let visits = state.steps.values().filter(|step| step.node_type == "agent").count();
        let value = handle.simulated_prompts();
        assert!(!value.prompts.is_empty());
        assert!(value.omitted > 0);
        assert_eq!(value.prompts.len() + value.omitted as usize, visits);
        assert!(json_bytes(&value) <= MAX_PROMPTS);
        for prompt in &value.prompts {
            assert!(prompt.truncated);
            assert!(json_bytes(&prompt.text) <= MAX_PROMPT);
            assert!(long.starts_with(&prompt.text));
        }
    });
}

#[test]
fn walks_every_visit_of_a_fixture_list_then_the_default_branch() {
    local(async {
        let lab = spied(|_| {});
        let report = |passed: &str| json!({ "artifacts": { "testReport": format!("---\nstatus: done\npassed: {passed}\n---\nReport.") } });
        let review = |verdict: &str| json!({ "artifacts": { "review": format!("---\nstatus: done\nverdict: {verdict}\n---\nReview.") } });
        let given = json!({ "agents": {
            "test": [report("false"), report("true")],
            "review": [review("changes-requested"), review("approve")],
            "deploy": { "artifacts": { "deployReport": "---\nstatus: done\n---\nShipped." } },
        } });
        let handle = lab.start(sdlc(shipped("ai-sdlc"), given)).await;
        let state = done(&handle).await;
        assert_eq!(state.run.outcome, Some(RunOutcome::Success), "{:?}", state.run.error);
        let report = lab.report(&handle).await;
        let verdicts = of_node(&report["choices"], "review-verdict").into_iter();
        let verdicts = Vec::from_iter(verdicts.map(|choice| choice["choice"].as_str().unwrap()));
        assert_eq!(verdicts, ["changes-requested", "approve"]);
        let unreached = report["unreachedNodes"][0]["nodeIds"].as_array().unwrap().iter();
        let mut unreached = Vec::from_iter(unreached.map(|id| id.as_str().unwrap()));
        unreached.sort_unstable();
        assert_eq!(unreached, ["delivery-blocked", "exhausted", "rejected"]);
    });
}

#[test]
fn simulates_a_persons_and_an_agents_choices_by_the_documented_default_asking_nobody() {
    local(async {
        let lab = spied(|_| {});
        let definition = workflow(
            r#"
id: asks
name: Asks
version: "1"
start: start
nodes:
  start: { type: start }
  approve:
    type: gate
    question: "Ship it?"
    options: [hold, ship]
  route:
    type: decision
    source: { kind: agent, agent: { role: reviewer }, prompt: "Pick one of {{ vars.options }}." }
    options: [left, right]
    defaultOption: right
  done: { type: end, outcome: success }
  stopped: { type: end, outcome: failure }
edges:
  - { from: start, to: approve }
  - { from: approve, to: route, when: "choice == 'hold'" }
  - { from: approve, to: stopped }
  - { from: route, to: done }
"#,
        );
        let handle = lab.start(request(definition)).await;
        let state = done(&handle).await;
        assert_eq!(state.run.outcome, Some(RunOutcome::Success), "{:?}", state.run.error);
        let report = lab.report(&handle).await;
        let choices = report["choices"].as_array().unwrap().iter();
        let choices = choices.map(|made| ["nodeId", "choice", "source"].map(|field| made[field].as_str().unwrap()));
        assert_eq!(
            Vec::from_iter(choices),
            [
                ["approve", "hold", "dry-run:default"],
                ["route", "right", "dry-run:default"]
            ]
        );
        // Nothing pending: a simulated gate creates no human input anyone could answer.
        assert!(state.human_inputs.is_empty());
        assert_eq!(lab.o().pending_inputs(None, None).await.unwrap(), []);
        lab.assert_nothing_real().await;
    });
}

#[test]
fn blocks_and_names_an_installed_plugins_node_never_running_its_code() {
    local(async {
        let executed = Rc::new(Cell::new(0));
        let calls = executed.clone();
        let deploy = Custom::new("custom:deploy", move |_| {
            count(&calls);
            async { Ok(completed()) }
        });
        let lab = spied(|options| options.executors = Some(executors([deploy])));
        let definition = workflow(
            r#"
id: plugin
name: Plugin
version: "1"
start: start
nodes:
  start: { type: start }
  deploy: { type: "custom:deploy" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: deploy }
  - { from: deploy, to: done }
"#,
        );
        let handle = lab.start(request(definition)).await;
        let state = done(&handle).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(executed.get(), 0);
        let report = lab.report(&handle).await;
        assert_includes(
            &report["failures"],
            json!([{ "nodeId": "deploy", "code": "DRY_RUN_UNSUPPORTED" }]),
        );
        let message = report["failures"][0]["message"].as_str().unwrap();
        assert!(message.contains("plugin"), "{message}");
        lab.assert_nothing_real().await;
    });
}

#[test]
fn blocks_the_planning_and_program_nodes_that_would_act_on_real_work() {
    local(async {
        let lab = spied(|_| {});
        let handle = lab.start(request(shipped("program"))).await;
        let state = done(&handle).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let report = lab.report(&handle).await;
        assert_includes(&report["failures"][0], json!({ "code": "DRY_RUN_UNSUPPORTED" }));
        let stores = lab.o().stores();
        assert_eq!(stores.work_items.list().await.unwrap(), []);
        assert_eq!(stores.requests.list().await.unwrap(), []);
    });
}

#[test]
fn refuses_fixtures_that_do_not_fit_the_definition_before_anything_is_written() {
    local(async {
        let lab = spied(|_| {});
        for (given, details, message) in [
            (
                json!({ "agents": { "nowhere": {} } }),
                json!({ "node": "nowhere" }),
                "agent fixture 'nowhere' names no agent step of 'ai-sdlc'",
            ),
            (
                json!({ "agents": { "spec-gate": {} } }),
                json!({ "node": "spec-gate" }),
                "agent fixture 'spec-gate' names no agent step of 'ai-sdlc'",
            ),
            (
                json!({ "agents": { "design": { "artifacts": { "intent": "x" } } } }),
                json!({ "node": "design", "artifact": "intent" }),
                "agent fixture 'design' gives 'intent', which that step does not produce",
            ),
            (
                json!({ "choices": { "spec-gate": "maybe" } }),
                json!({ "node": "spec-gate", "choice": "maybe", "options": ["approve", "reject"] }),
                "choice fixture 'spec-gate': 'maybe' is not one of its options",
            ),
            (
                json!({ "choices": { "tests-passed": "true" } }),
                json!({ "node": "tests-passed" }),
                "choice fixture 'tests-passed' names no gate, or decision made by a person, an agent or the plan, in \
                 'ai-sdlc'",
            ),
        ] {
            let started = start_dry_run(lab.o().clone(), sdlc(shipped("ai-sdlc"), given)).await;
            let refused = started.err().expect("a refusal");
            assert!(refused.is(ErrorCode::DryRunFixtureInvalid), "{refused:?}");
            assert_eq!(refused.message(), message);
            assert_eq!(refused.details(), details.as_object());
        }
        // A field that no fixtures have is refused by their schema: the typed fixtures cannot hold it.
        assert!(
            DRY_RUN_FIXTURES_SCHEMA
                .safe_parse(&json!({ "surprise": true }))
                .is_err()
        );
        let runs = lab.o().stores().events.list_runs().await.unwrap();
        assert_eq!(runs, Vec::<String>::new());
    });
}

/// What the TypeScript refuses next to the fixtures, in its order, without a test of its own.
#[test]
fn refuses_a_step_budget_or_a_definition_it_cannot_take_before_anything_is_written() {
    local(async {
        let lab = spied(|_| {});
        let refused = async |request: DryRunRequest| {
            let started = start_dry_run(lab.o().clone(), request).await;
            let error = started.err().expect("a refusal");
            format!("{}: {}", error.code().as_str(), error.message())
        };
        for steps in [0, -1, 5_001] {
            let over = DryRunRequest {
                max_steps: Some(steps),
                ..request(shipped("ai-sdlc"))
            };
            assert_eq!(
                refused(over).await,
                "DRY_RUN_FIXTURE_INVALID: maxSteps must be a whole number from 1 to 5000"
            );
        }
        let mut nested = shipped("ai-sdlc");
        nested.id = "ai-sdlc::loop".to_owned();
        let mut simulated = shipped("ai-sdlc");
        simulated.version = "1+dryrun.0123456789abcdef".to_owned();
        for definition in [nested, simulated] {
            assert_eq!(
                refused(request(definition)).await,
                "WORKFLOW_INVALID: a dry run takes a root workflow definition"
            );
        }
        // The fixtures' own limits, for a caller that built them without the schema.
        let choices = json!({ "choices": { "spec-gate": Vec::from_iter(std::iter::repeat_n("approve", 65)) } });
        let mut many = sdlc(shipped("ai-sdlc"), json!({}));
        many.fixtures = Some(from_value(choices).unwrap());
        let message = refused(many).await;
        assert!(
            message.starts_with("DRY_RUN_FIXTURE_INVALID: dry-run fixtures are invalid: choices.spec-gate"),
            "{message}"
        );
        let runs = lab.o().stores().events.list_runs().await.unwrap();
        assert_eq!(runs, Vec::<String>::new());
    });
}

#[test]
fn fails_the_step_boundedly_on_a_fixture_that_breaks_the_steps_own_rules() {
    local(async {
        let lab = spied(|_| {});
        let spec = "---\nstatus: ready\nrisk: extreme\n---\nshort";
        let given = json!({ "agents": { "design": { "artifacts": { "spec": spec } } } });
        let handle = lab.start(sdlc(shipped("ai-sdlc"), given)).await;
        let state = done(&handle).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let report = lab.report(&handle).await;
        assert_includes(
            &report["failures"],
            json!([{ "nodeId": "design", "code": "DRY_RUN_FIXTURE_INVALID" }]),
        );
    });
}

#[test]
fn stops_a_cycle_that_never_exits_at_the_step_budget() {
    local(async {
        let lab = spied(|_| {});
        let definition = workflow(
            r#"
id: spin
name: Spin
version: "1"
vars: { n: 0 }
start: start
nodes:
  start: { type: start }
  again: { type: set, vars: { n: "=vars.n + 1" } }
edges:
  - { from: start, to: again }
  - { from: again, to: again }
"#,
        );
        let handle = lab
            .start(DryRunRequest {
                max_steps: Some(25),
                ..request(definition)
            })
            .await;
        let state = done(&handle).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let report = lab.report(&handle).await;
        let last = report["failures"].as_array().unwrap().last().unwrap();
        assert_includes(last, json!({ "code": "DRY_RUN_LIMIT" }));
        assert!(state.step_order.len() <= 26, "{}", state.step_order.len());
        // The ordinary orchestrator will not drive it on: that would hand its fixtures to real agents.
        let resumed = lab.o().resume(&handle.run_id).await.unwrap_err();
        assert!(resumed.message().contains("is a dry run"), "{resumed:?}");
    });
}

/// Holds each write until the test lets it go.
struct HeldArtifacts {
    inner: Rc<dyn ArtifactStore>,
    held: Promise<()>,
}

#[async_trait(?Send)]
impl ArtifactStore for HeldArtifacts {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        self.held.clone().await;
        self.inner.put(artifact, content).await
    }
    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.inner.get(id).await
    }
    async fn content(&self, id: &str) -> Result<String> {
        self.inner.content(id).await
    }
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        self.inner.bytes(id).await
    }
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        self.inner.body_identity(artifact).await
    }
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.inner.list(query).await
    }
}

#[test]
fn runs_nested_graphs_as_dry_runs_too_and_can_be_cancelled() {
    local(async {
        // Hold the branch's simulated agent step at its artifact write, so the tree is mid-flight.
        let (held, release) = Promise::with_resolver();
        let lab = spied(|options| {
            options.stores.artifacts = Rc::new(HeldArtifacts {
                inner: options.stores.artifacts.clone(),
                held,
            });
        });
        let definition = workflow(
            r#"
id: nested
name: Nested
version: "1"
start: start
nodes:
  start: { type: start }
  fan:
    type: parallel
    branches:
      a: { graph: { start: s, nodes: { s: { type: start }, w: { type: agent, agent: { role: builder }, prompt: "Simulated.", produces: [{ kind: note, path: note.md }] }, e: { type: end, outcome: success } }, edges: [{ from: s, to: w }, { from: w, to: e }] } }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: fan }
  - { from: fan, to: done }
"#,
        );
        let handle = lab.start(request(definition)).await;
        let o = lab.o();
        let children = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let root = o.get_state(&handle.run_id).await.unwrap();
                let last = root.step_order.last().map(|id| &root.steps[id]);
                let children = last.map(|step| step.child_run_ids.clone()).unwrap_or_default();
                if children.len() == 1 {
                    break children;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let children = children.await.expect("the branch starts");
        let child = o.get_state(&children[0]).await.unwrap();
        assert_eq!(child.run.dry_run.as_ref(), Some(&handle.dry_run));
        handle.cancel(None).await.unwrap();
        release.resolve(());
        let state = done(&handle).await;
        assert_eq!(state.run.status, RunStatus::Cancelled);
    });
}

/// Rust only: a cancel that comes at once stops the run, and the handle still gets its end.
#[test]
fn can_be_cancelled_as_soon_as_it_is_started() {
    local(async {
        let lab = spied(|_| {});
        let handle = lab.start(request(shipped("ai-sdlc"))).await;
        handle.cancel(None).await.unwrap();
        let state = done(&handle).await;
        assert_eq!(state.run.status, RunStatus::Cancelled);
        assert_eq!(lab.report(&handle).await["status"], "cancelled");
    });
}

/// Rust only: `{ ...run.vars, ...vars }` keeps a node var whose expression comes to `undefined`.
#[test]
fn hides_a_run_var_behind_a_node_var_that_comes_to_undefined() {
    local(async {
        let lab = spied(|_| {});
        let definition = workflow(
            r#"
id: hidden
name: Hidden
version: "1"
start: start
vars: { note: of the run, kept: of the run too }
nodes:
  start: { type: start }
  work: { type: agent, agent: { role: builder }, prompt: "[{{ vars.note }}] [{{ vars.kept }}]", vars: { note: "=vars.nothing" } }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: work }
  - { from: work, to: done }
"#,
        );
        let handle = lab.start(request(definition)).await;
        done(&handle).await;
        let prompts = handle.simulated_prompts();
        assert_eq!(prompts.prompts[0].text.lines().next(), Some("[] [of the run too]"));
    });
}

const CHILD: &str = r#"
id: child-flow
name: Child
version: "1"
start: start
nodes:
  start: { type: start }
  pick: { type: gate, question: "Which?", options: [left, right] }
  left: { type: end, outcome: success }
  right: { type: end, outcome: failure }
edges:
  - { from: start, to: pick }
  - { from: pick, to: left, when: "choice == 'left'" }
  - { from: pick, to: right }
"#;

const PARENT: &str = r#"
id: parent-flow
name: Parent
version: "1"
start: start
nodes:
  start: { type: start }
  call: { type: subworkflow, workflow: child-flow }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: call }
  - { from: call, to: done }
"#;

#[test]
fn reads_each_runs_exact_definition_from_its_own_snapshot_even_after_a_registered_child_changes() {
    local(async {
        // The catalog of an orchestrator never changes here: a new one, over the same stores, has the
        // next catalog.
        let catalog = |children: Vec<WorkflowDefinition>| {
            move |options: &mut OrchestratorOptions| {
                let mut workflows = shipped_workflows();
                for child in children {
                    workflows.register(child);
                }
                options.workflows = Rc::new(workflows);
            }
        };
        let lab = spied(catalog(vec![workflow(CHILD)]));
        let handle = lab.start(request(workflow(PARENT))).await;
        done(&handle).await;
        let before = lab.report(&handle).await;
        // The registered child is edited at the same version, then removed, after the dry run.
        let mut edited = workflow(CHILD);
        edited.nodes.retain(|id, _| id == "start" || id == "left");
        edited.edges.clear();
        let elsewhere = WorkflowDefinition {
            id: "elsewhere".to_owned(),
            ..workflow(CHILD)
        };
        for children in [vec![edited, elsewhere.clone()], vec![elsewhere]] {
            let later = spied(|options| {
                options.stores = (**lab.o().stores()).clone();
                catalog(children)(options);
            });
            assert_eq!(later.report(&handle).await, before);
        }
        let child_run = &before["runs"][1]["runId"];
        assert_eq!(before["runs"][1]["workflowId"], "child-flow");
        assert_contains(
            &before["untakenOptions"],
            json!({ "runId": child_run, "nodeId": "pick", "options": ["right"] }),
        );
        assert_contains(
            &before["unreachedNodes"],
            json!({ "runId": child_run, "nodeIds": ["right"] }),
        );
        // None of it is in the live catalog.
        for id in ["child-flow", "parent-flow"] {
            let versions = lab.o().stores().workflows.versions(id).await.unwrap();
            assert_eq!(versions, Vec::<String>::new());
        }
    });
}

/// Refuses to keep a snapshot.
struct RefusingExecution(Rc<dyn ExecutionStore>);

#[async_trait(?Send)]
impl ExecutionStore for RefusingExecution {
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.0.get_generation(id).await
    }
    async fn put_generation(&self, _: &str, _: Json) -> Result<()> {
        Err(OrreryError::new(ErrorCode::RunState, "store refused"))
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.0.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.0.put_inputs(inputs).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.0.add_sensitivity(run_id, sensitivity).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.0.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.0.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.0.put_payload(r#ref, input).await
    }
}

#[test]
fn leaves_no_run_behind_when_the_definition_snapshot_cannot_be_written() {
    local(async {
        let lab = spied(|options| {
            options.stores.execution = Rc::new(RefusingExecution(options.stores.execution.clone()));
        });
        let started = start_dry_run(lab.o().clone(), sdlc(shipped("ai-sdlc"), json!({}))).await;
        let refused = started.err().expect("a refusal");
        assert!(refused.message().contains("store refused"), "{refused:?}");
        let runs = lab.o().stores().events.list_runs().await.unwrap();
        assert_eq!(runs, Vec::<String>::new());
    });
}

#[test]
fn writes_a_placeholder_that_satisfies_the_steps_validation() {
    let spec = from_value(json!({
        "kind": "spec",
        "path": "spec.md",
        "required": true,
        "validate": {
            "requiredFields": ["status", "risk"],
            "fieldValues": { "risk": ["low", "high"] },
            "minBodyLength": 200,
        },
    }));
    let text = placeholder_artifact(&spec.unwrap(), "design");
    assert!(text.contains("\"risk\": \"low\""), "{text}");
    assert!(text.contains("\"status\": \"dry-run\""), "{text}");
    assert!(text.split("---\n").nth(2).unwrap().trim().len() > 200, "{text}");
}

#[test]
fn gives_the_fixtures_of_a_fan_out_to_its_branches_in_the_order_of_their_items() {
    local(async {
        let lab = spied(|_| {});
        let definition = workflow(
            r#"
id: fan-list
name: Fan list
version: "1"
start: start
nodes:
  start: { type: start }
  fan:
    type: parallel
    forEach:
      items: "['a', 'b', 'c']"
      body: { graph: { start: s, nodes: { s: { type: start }, n: { type: set, vars: { note: "=item" } }, g: { type: gate, question: "Which?", options: [x, y, z] }, e: { type: end, outcome: success } }, edges: [{ from: s, to: n }, { from: n, to: g }, { from: g, to: e }] } }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: fan }
  - { from: fan, to: done }
"#,
        );
        let handle = lab
            .start(DryRunRequest {
                fixtures: Some(fixtures(json!({ "choices": { "fan::g": ["x", "y", "z"] } }))),
                ..request(definition)
            })
            .await;
        let root = done(&handle).await;
        let o = lab.o();
        let mut chosen = Vec::new();
        for child in &root.steps[&root.step_order[1]].child_run_ids {
            let state = o.get_state(child).await.unwrap();
            let choice = state
                .steps
                .values()
                .find_map(|step| step.result.as_ref()?.choice.clone());
            chosen.push(json!([state.run.vars["note"], choice]));
        }
        assert_eq!(chosen, [json!(["a", "x"]), json!(["b", "y"]), json!(["c", "z"])]);
    });
}

mod simulated_prompt_bounds {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn measures_json_encoded_utf_8_bytes_escapes_and_multibyte_characters_included() {
        assert_eq!(json_bytes("abc"), 5);
        assert_eq!(json_bytes("é"), 4);
        assert_eq!(json_bytes("😀"), 6);
        assert_eq!(json_bytes("\"\n"), 6);
        assert_eq!(json_bytes("\u{1}"), 8);
    }

    #[test]
    fn cuts_to_the_longest_prefix_that_fits_never_splitting_a_character() {
        assert_eq!(cut_to_json_bytes("short", 64), "short");
        // "a😀" is 1 + 4 bytes plus quotes: 7 fits, 6 cannot hold the emoji or half of it.
        assert_eq!(cut_to_json_bytes("a😀b", 7), "a😀");
        assert_eq!(cut_to_json_bytes("a😀b", 6), "a");
        assert_eq!(cut_to_json_bytes("éé", 5), "é");
        // A control character escapes to six bytes; a quote or newline to two.
        assert_eq!(cut_to_json_bytes("a\u{1}", 8), "a");
        assert_eq!(cut_to_json_bytes("a\"b", 5), "a\"");
        assert_eq!(cut_to_json_bytes("a\"b", 4), "a");
        for text in [
            "😀".repeat(500),
            "\u{1}".repeat(500),
            "\"\\\n".repeat(500),
            "éa😀\t".repeat(300),
        ] {
            for max in [2, 3, 17, 101, 1_000] {
                let cut = cut_to_json_bytes(&text, max);
                assert!(json_bytes(cut) <= max);
                assert!(text.starts_with(cut));
                // The longest: one more code point would not fit.
                let next = text[cut.len()..].chars().next().unwrap();
                assert!(json_bytes(&text[..cut.len() + next.len_utf8()]) > max);
            }
        }
    }

    #[test]
    fn keeps_the_whole_value_under_its_bound_and_counts_the_visits_left_out() {
        let collector = SimulatedPromptCollector::default();
        let heavy = "\u{1}😀".repeat(MAX_PROMPT);
        for i in 0..20 {
            collector.record("run_1", &format!("step-{i}"), &heavy);
        }
        let value = collector.value();
        assert!(json_bytes(&value) <= MAX_PROMPTS);
        assert!(!value.prompts.is_empty());
        assert_eq!(value.prompts.len() + value.omitted as usize, 20);
        for prompt in &value.prompts {
            assert!(prompt.truncated);
            assert!(json_bytes(&prompt.text) <= MAX_PROMPT);
        }
        // A short prompt is returned whole.
        let small = SimulatedPromptCollector::default();
        small.record("run_1", "s", "Say \"hi\".");
        let whole = json!({ "prompts": [{ "runId": "run_1", "nodeId": "s", "text": "Say \"hi\"." }], "omitted": 0 });
        assert_eq!(to_value(&small.value()), whole);
    }
}
