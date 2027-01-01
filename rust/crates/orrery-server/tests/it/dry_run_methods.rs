//! Dry runs over the daemon (#183, protocol 2.9): `workflowDrafts.dryRun` simulates the caller's own
//! draft and answers with the report, `runs.dryRunReport` reads it again, `runs.list` keeps dry runs
//! out of the work it lists unless asked, and a dry run its daemon never finished is settled on the
//! next start. A real interpreter over memory stores; the draft is a real file. From
//! packages/daemon/test/dry-run-methods.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::MethodContext;
use orrery_base::{Clock, ErrorCode, FakeClock, Json, OrreryError, Promise, Result, Subscription, json};
use orrery_config::config_model::{ChangedWorkflow, ConfigGenerationProvider};
use orrery_config::{Check, ConfigModel, ConfigModelOptions, DraftCaller, DryRunBound, DryRunControl as _};
use orrery_contracts::agents::{AgentSession, AgentSpec, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{ValidationContext, parse_workflow};
use orrery_engine::dry_run::{DryRunHandle, DryRunRequest, start_dry_run};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{OrreryEventInput, OrreryEventType, RunState, RunStatus, WorkflowDefinition};
use orrery_protocol::generated::dry_run::{RUNS_DRY_RUN_REPORT_RESULT_SCHEMA, WORKFLOW_DRAFT_DRY_RUN_RESULT_SCHEMA};
use orrery_protocol::generated::handshake::HelloResultIdentity;
use orrery_protocol::generated::runs::{RUNS_GET_RESULT_SCHEMA, RUNS_LIST_RESULT_SCHEMA};
use orrery_protocol::{
    ConfigApplyResult, ConfigGenerationStatus, DaemonCapability, WorkflowDraftDryRunParams, WorkflowDraftDryRunResult,
};
use orrery_reads::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin, StartRunOptions, run_lease_resource,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_server::server::dispatch;
use orrery_server::{MethodSources, methods_for};
use orrery_store::{LeaseRequest, Stores, memory_stores};
use orrery_testkit::agents::ScriptedHost;
use orrery_testkit::{TempWorkspace, assert_includes, local_paused};

use crate::support::run;
use crate::triggers_fixture::result;

/// A workflow that asks at a gate, and ends `shipped` or `held`.
pub fn gated(id: &str) -> String {
    format!(
        r#"id: {id}
name: {id}
version: "1"
start: s
nodes:
  s: {{ type: start }}
  gate: {{ type: gate, question: "Ship it?", options: [ship, hold] }}
  shipped: {{ type: end }}
  held: {{ type: end, outcome: failure }}
edges:
  - {{ from: s, to: gate }}
  - {{ from: gate, to: shipped, when: "choice == 'ship'" }}
  - {{ from: gate, to: held }}
"#
    )
}

/// Two agent steps: the second's prompt quotes the note the first delivered, so text from a fixture
/// reaches a rendered prompt: what the caller may see, and nothing durable.
const AGENTED: &str = r#"id: agented
name: Agented
version: "1"
start: s
nodes:
  s: { type: start }
  draft:
    type: agent
    agent: { id: writer }
    prompt: "Draft a note."
    produces: [{ kind: note, path: "notes/note.md" }]
  edit:
    type: agent
    agent: { id: writer }
    inputs: [{ kind: note }]
    prompt: "Edit this note: {{ inputs.note.content }}"
  done: { type: end }
edges:
  - { from: s, to: draft }
  - { from: draft, to: edit }
  - { from: edit, to: done }
"#;

/// One command step: its result is its own node's name in a fixture (#1809).
const COMMANDED: &str = r#"id: commanded
name: Commanded
version: "1"
start: s
nodes:
  s: { type: start }
  test: { type: agent, agent: { id: writer }, command: { run: [pnpm, test] } }
  done: { type: end }
edges:
  - { from: s, to: test }
  - { from: test, to: done }
"#;

pub fn workflow(source: &str) -> WorkflowDefinition {
    parse_workflow(source, "workflow").unwrap()
}

/// Counts the sessions it is asked for, and opens none.
#[derive(Default)]
pub struct NoSessions(Cell<usize>);

#[async_trait(?Send)]
impl SessionFactory for NoSessions {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.0.set(self.0.get() + 1);
        Err(OrreryError::plain("a dry run opened a session"))
    }
}

/// The active generation that a draft is validated against. Without one, a draft carries an
/// "unvalidated" error and is refused a dry run (#182).
pub struct ActiveConfig;

#[async_trait(?Send)]
impl ConfigGenerationProvider for ActiveConfig {
    fn effective_config(&self) -> Json {
        json!({})
    }

    fn status(&self, _: Option<&Json>, revision: &str) -> Result<ConfigGenerationStatus> {
        Ok(from_value(json!({
            "savedRevision": revision,
            "activeRevision": revision,
            "activeGeneration": "11111111-1111-4111-8111-111111111111",
            "state": "active",
            "restartRequired": [],
        }))
        .unwrap())
    }

    async fn apply(&self, _: Option<Json>, _: &str, _: &str, _: bool, _: Check) -> Result<ConfigApplyResult> {
        Err(OrreryError::plain("not under test"))
    }

    fn on_change(&self, _: Box<dyn Fn(&ConfigGenerationStatus, &[ChangedWorkflow])>) -> Subscription {
        Subscription::none()
    }

    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        Some(ValidationContext::default())
    }
}

/// The configuration of a workspace that has these workflows.
pub fn config_over(dir: &TempWorkspace, workflows: &[(&str, &str)]) -> Rc<ConfigModel> {
    dir.write("orrery.config.yaml", "workflows: ['workflows/*.yaml']\ntemplates: []\n");
    for (name, source) in workflows {
        dir.write(&format!("workflows/{name}.yaml"), source);
    }
    ConfigModel::new(ConfigModelOptions {
        config_dir: dir.path().to_str().unwrap().to_owned(),
        generations: Some(Rc::new(ActiveConfig)),
        ..ConfigModelOptions::default()
    })
}

struct Engine {
    orchestrator: Rc<Orchestrator>,
    stores: Stores,
    sessions: Rc<NoSessions>,
}

fn orchestrator_over(stores: Option<Stores>) -> Engine {
    let stores = stores.unwrap_or_else(|| memory_stores(Some(Rc::new(FakeClock::new()))));
    let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
    let sessions = Rc::<NoSessions>::default();
    let agents = AgentRegistry::new(clock.clone());
    agents.add_host(ScriptedHost::new(async |_| {})).unwrap();
    let writer = json!({ "id": "writer", "command": "x", "hostId": "local" });
    agents.add_agent(AgentSpec::parse(&writer).unwrap()).unwrap();
    let mut workflows = WorkflowRegistry::default();
    workflows
        .register(workflow(&gated("gated")))
        .register(workflow(AGENTED))
        .register(workflow(COMMANDED));
    let mut options = OrchestratorOptions::new(
        stores.clone(),
        Rc::new(agents),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        sessions.clone(),
    );
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
    options.human_input = Some(Rc::new(PausingHumanInput));
    options.clock = Some(clock);
    Engine {
        orchestrator: Orchestrator::new(options),
        stores,
        sessions,
    }
}

struct Harness {
    o: Rc<Orchestrator>,
    stores: Stores,
    sessions: Rc<NoSessions>,
    config: Rc<ConfigModel>,
    reads: Rc<ReadModel>,
    control: Rc<ControlModel>,
    _dir: TempWorkspace,
}

impl Harness {
    fn new() -> Self {
        let dir = TempWorkspace::new();
        let gated = gated("gated");
        let config = config_over(
            &dir,
            &[("gated", &gated), ("agented", AGENTED), ("commanded", COMMANDED)],
        );
        let Engine {
            orchestrator: o,
            stores,
            sessions,
        } = orchestrator_over(None);
        let reads = Rc::new(ReadModel::new(o.clone(), None));
        let control = Rc::new(ControlModel::with_dry_runs(
            ControlModelOptions {
                orchestrator: o.clone(),
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            },
            o.clone(),
        ));
        Harness {
            o,
            stores,
            sessions,
            config,
            reads,
            control,
            _dir: dir,
        }
    }

    fn sources(&self) -> MethodSources {
        let capabilities = vec![
            DaemonCapability::RunsRead,
            DaemonCapability::RunsSubscribe,
            DaemonCapability::RunsControl,
        ];
        MethodSources {
            identity: Some(HelloResultIdentity {
                workspace_id: "w".to_owned(),
                instance_id: "i".to_owned(),
            }),
            reads: Some(self.reads.clone()),
            control: Some(self.control.clone()),
            config: Some(self.config.clone()),
            ..MethodSources::new("0.8.0-test", capabilities)
        }
    }

    /// The envelope that answers a request.
    async fn call(&self, method: &str, params: Json) -> Json {
        let request = json!({ "kind": "request", "id": 7, "method": method, "params": params });
        let methods = methods_for(&Rc::new(self.sources()));
        to_value(&dispatch(&stringify(&request), &methods, MethodContext::default(), None).await)
    }

    /// The revision of the caller's new draft.
    async fn open(&self, workflow_id: &str) -> i64 {
        let allowed: Check = Rc::new(|| Box::pin(async { Ok(()) }));
        let caller = DraftCaller {
            principal_id: "local".to_owned(),
            read: allowed.clone(),
            write: allowed,
            instance: None,
        };
        let draft = self.config.workflow_drafts.open(workflow_id.to_owned(), caller).await;
        draft.unwrap().revision
    }

    /// `control.dryRun(parseWorkflow(GATED), 0, {}, undefined, bound)`.
    async fn dry_run(&self, bound: DryRunBound) -> Result<WorkflowDraftDryRunResult> {
        let params = WorkflowDraftDryRunParams::new("gated".to_owned(), 0);
        let definition = workflow(&gated("gated"));
        self.control.dry_run(definition, 0, params, None, bound).await
    }

    /// `orchestrator.startAndRun({ workflowId: "gated" })`.
    async fn live(&self) -> RunState {
        let options = StartRunOptions {
            workflow_id: Some("gated".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = self.o.start_run(options, None).await.unwrap();
        self.o.run(&run_id).await.unwrap()
    }

    async fn status_of(&self, run_id: &str) -> RunStatus {
        self.o.get_state(run_id).await.unwrap().run.status
    }

    async fn settle(&self, retry_after: Option<Duration>) -> Vec<String> {
        self.control.settle_interrupted_dry_runs(retry_after).await.unwrap()
    }
}

/// A dry run of `gated` that has ended.
async fn dry_run_to_its_end(o: &Rc<Orchestrator>) -> DryRunHandle {
    let request = DryRunRequest::new(workflow(&gated("gated")));
    let dry = start_dry_run(o.clone(), request).await.unwrap();
    dry.done.clone().await.unwrap();
    dry
}

mod draft_method {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn takes_a_commands_result_by_its_name_and_refuses_a_name_it_does_not_know_before_any_run_exists() {
        run(async {
            let h = Harness::new();
            let revision = h.open("commanded").await;
            let dry_run = async |name: &str| {
                let params = json!({
                    "workflowId": "commanded",
                    "expectedRevision": revision,
                    "fixtures": { "agents": { "test": { "artifacts": { name: r#"{ "exitCode": 0 }"# } } } },
                });
                h.call("workflowDrafts.dryRun", params).await
            };
            // A daemon from before #1809 answers this way to `test` itself, the name it did not know.
            let refused = dry_run("unknown").await;
            assert_includes(
                &refused,
                json!({ "ok": false, "error": { "code": "DRY_RUN_FIXTURE_INVALID" } }),
            );
            assert_eq!(h.stores.events.list_runs().await.unwrap(), Vec::<String>::new());

            let taken = dry_run("test").await;
            assert_eq!(taken["ok"], true, "{taken:#}");
            assert_eq!(h.stores.events.list_runs().await.unwrap().len(), 1);
            assert_eq!(h.sessions.0.get(), 0);
        });
    }

    #[test]
    fn simulates_the_callers_draft_at_the_revision_named_and_answers_with_the_report() {
        run(async {
            let h = Harness::new();
            let revision = h.open("gated").await;
            let params = json!({
                "workflowId": "gated",
                "expectedRevision": revision,
                "fixtures": { "choices": { "gate": "hold" } },
            });
            let answer = h.call("workflowDrafts.dryRun", params).await;
            let simulated = result(&answer, &WORKFLOW_DRAFT_DRY_RUN_RESULT_SCHEMA);
            let run_id = simulated["runId"].as_str().unwrap();
            assert_includes(
                &simulated["run"],
                json!({ "id": run_id, "dryRun": { "draftRevision": revision } }),
            );
            let report = &simulated["report"];
            assert_includes(
                report,
                json!({ "runId": run_id, "status": "completed", "outcome": "failure" }),
            );
            assert_includes(&report["choices"], json!([{ "nodeId": "gate", "choice": "hold" }]));
            assert!(report["choices"][0]["source"].as_str().unwrap().contains("fixture"));
            assert_includes(&report["unreachedNodes"], json!([{ "nodeIds": ["shipped"] }]));
            // No question was parked for anybody, and no agent was asked.
            assert_eq!(h.o.pending_inputs(Some(run_id), None).await.unwrap(), []);
            assert_eq!(h.sessions.0.get(), 0);

            // The run reads like any other, from the definition it simulated rather than a stored
            // version.
            let got = h.call("runs.get", json!({ "runId": run_id })).await;
            let got = result(&got, &RUNS_GET_RESULT_SCHEMA);
            assert_includes(&got["run"]["dryRun"], json!({ "draftRevision": revision }));

            // And the report reads back the same.
            let again = h.call("runs.dryRunReport", json!({ "runId": run_id })).await;
            assert_eq!(&result(&again, &RUNS_DRY_RUN_REPORT_RESULT_SCHEMA)["report"], report);
        });
    }

    #[test]
    fn returns_each_simulated_prompt_to_its_caller_only_and_persists_none_of_it() {
        run(async {
            let h = Harness::new();
            let revision = h.open("agented").await;
            let marker = "MARKER-7f3c-only-for-the-caller";
            let params = json!({
                "workflowId": "agented",
                "expectedRevision": revision,
                "fixtures": { "agents": { "draft": { "artifacts": { "note": format!("A note about {marker}.") } } } },
            });
            let answer = h.call("workflowDrafts.dryRun", params).await;
            let simulated = result(&answer, &WORKFLOW_DRAFT_DRY_RUN_RESULT_SCHEMA);
            let run_id = &simulated["runId"];
            let value = &simulated["simulatedPrompts"];
            assert_eq!(value["omitted"], 0);
            let prompts = value["prompts"].as_array().unwrap();
            let visits = prompts.iter().map(|prompt| (&prompt["runId"], &prompt["nodeId"]));
            assert_eq!(
                Vec::from_iter(visits),
                [(run_id, &json!("draft")), (run_id, &json!("edit"))]
            );
            // Composed as live: the task, then the paragraph and the deliverables block the engine
            // appends.
            let text = |at: usize| prompts[at]["text"].as_str().unwrap();
            let engine = text(0).strip_prefix("Draft a note.\n\nUse only the explicitly supplied");
            assert!(
                engine.is_some_and(|rest| rest.contains("## Deliverables")),
                "{}",
                text(0)
            );
            assert!(
                text(1).contains(&format!("Edit this note: A note about {marker}.")),
                "{}",
                text(1)
            );
            assert_eq!(h.sessions.0.get(), 0);

            // Nothing durable holds the rendered text: not the report, not the event log, not a run
            // view.
            assert!(!stringify(&simulated["report"]).contains(marker));
            let events = h.stores.events.read(run_id.as_str().unwrap()).await.unwrap();
            assert!(!stringify(&events).contains(marker));
            for method in ["runs.get", "runs.dryRunReport"] {
                let read = h.call(method, json!({ "runId": run_id })).await;
                assert_eq!(read["ok"], true, "{read:#}");
                assert!(!stringify(&read["result"]).contains(marker));
            }
        });
    }

    #[test]
    fn refuses_a_revision_the_draft_has_moved_past_and_starts_nothing() {
        run(async {
            let h = Harness::new();
            h.open("gated").await;
            let params = json!({ "workflowId": "gated", "expectedRevision": 3 });
            let stale = h.call("workflowDrafts.dryRun", params).await;
            assert_includes(&stale, json!({ "ok": false, "error": { "code": "CONFIG_STALE" } }));
            assert_eq!(h.o.list_runs().await.unwrap(), Vec::<String>::new());
        });
    }

    #[test]
    fn refuses_a_fixture_that_does_not_fit_the_draft_and_starts_nothing() {
        run(async {
            let h = Harness::new();
            let revision = h.open("gated").await;
            let params = json!({
                "workflowId": "gated",
                "expectedRevision": revision,
                "fixtures": { "choices": { "gate": "maybe" } },
            });
            let refused = h.call("workflowDrafts.dryRun", params).await;
            assert_includes(
                &refused,
                json!({ "ok": false, "error": { "code": "DRY_RUN_FIXTURE_INVALID" } }),
            );
            assert_eq!(h.o.list_runs().await.unwrap(), Vec::<String>::new());
        });
    }

    #[test]
    fn is_not_offered_by_a_read_only_daemon() {
        run(async {
            let h = Harness::new();
            let read_only = MethodSources {
                control: None,
                ..h.sources()
            };
            let methods = methods_for(&Rc::new(read_only));
            assert!(!methods.contains_key("workflowDrafts.dryRun"));
            assert!(methods.contains_key("runs.dryRunReport"));
            // The same daemon with control has both, so the first is absent for the right reason.
            assert!(methods_for(&Rc::new(h.sources())).contains_key("workflowDrafts.dryRun"));
        });
    }
}

mod bound_authority {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn rechecks_the_caller_before_creating_anything_and_owns_the_root_before_it_is_driven() {
        run(async {
            let h = Harness::new();
            let refusing = DryRunBound {
                authorize: Some(Rc::new(|| {
                    Box::pin(async { Err(OrreryError::new(ErrorCode::WorkflowNotFound, "no")) })
                })),
                ..DryRunBound::default()
            };
            let refused = h.dry_run(refusing).await.unwrap_err();
            assert!(refused.is(ErrorCode::WorkflowNotFound), "{refused:?}");
            assert_eq!(h.o.list_runs().await.unwrap(), Vec::<String>::new());

            let attributed = Rc::new(RefCell::new(Vec::new()));
            let (calls, events) = (attributed.clone(), h.stores.events.clone());
            let owning = DryRunBound {
                attribute_started_run: Some(Rc::new(move |run_id: &str| {
                    let (calls, events, run_id) = (calls.clone(), events.clone(), run_id.to_owned());
                    Box::pin(async move {
                        let logged = events.read(&run_id).await?.len();
                        calls.borrow_mut().push((run_id, logged));
                        Ok(())
                    })
                })),
                ..DryRunBound::default()
            };
            let simulated = h.dry_run(owning).await.unwrap();
            // Called once, for the root, while its log held only `run.created`.
            assert_eq!(*attributed.borrow(), [(simulated.run_id, 1)]);
        });
    }

    #[test]
    fn cancels_the_root_undriven_when_ownership_cannot_be_recorded() {
        run(async {
            let h = Harness::new();
            let failing = DryRunBound {
                attribute_started_run: Some(Rc::new(|_: &str| {
                    let error = OrreryError::new(ErrorCode::Internal, "ownership could not be persisted");
                    Box::pin(async { Err(error) })
                })),
                ..DryRunBound::default()
            };
            let refused = h.dry_run(failing).await.unwrap_err();
            assert!(refused.is(ErrorCode::Internal), "{refused:?}");
            let runs = h.o.list_runs().await.unwrap();
            let state = h.o.get_state(&runs[0]).await.unwrap();
            assert_eq!(state.run.status, RunStatus::Cancelled);
            assert_eq!(state.step_order, Vec::<String>::new());
        });
    }
}

mod reading {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn leaves_dry_runs_out_of_the_work_it_lists_unless_asked() {
        run(async {
            let h = Harness::new();
            let live = h.live().await.run.id;
            let dry = dry_run_to_its_end(&h.o).await.run_id;
            let list = async |params: Json| {
                let answer = h.call("runs.list", params).await;
                let runs = result(&answer, &RUNS_LIST_RESULT_SCHEMA)["runs"].as_array().unwrap();
                Vec::from_iter(runs.iter().map(|run| run["id"].as_str().unwrap().to_owned()))
            };
            assert_eq!(list(json!({})).await, [live.as_str()]);
            assert_eq!(list(json!({ "dryRuns": "exclude" })).await, [live.as_str()]);
            assert_eq!(list(json!({ "dryRuns": "only" })).await, [dry.as_str()]);
            let mut both = list(json!({ "dryRuns": "include" })).await;
            both.sort_unstable();
            let mut expected = [live.as_str(), dry.as_str()];
            expected.sort_unstable();
            assert_eq!(both, expected);
            // Naming a run asks for it, dry or not.
            assert_eq!(list(json!({ "runIds": [dry] })).await, [dry.as_str()]);
        });
    }

    #[test]
    fn refuses_to_report_on_a_run_that_is_not_a_dry_run() {
        run(async {
            let h = Harness::new();
            let live = h.live().await.run.id;
            let refused = h.call("runs.dryRunReport", json!({ "runId": live })).await;
            let message = format!("run {live} is not a dry run");
            assert_includes(
                &refused,
                json!({ "ok": false, "error": { "code": "RUN_STATE", "message": message } }),
            );
            let missing = h.call("runs.dryRunReport", json!({ "runId": "run_nope" })).await;
            assert_eq!(missing["ok"], false);
        });
    }
}

mod interrupted {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn cancels_a_dry_run_a_stopped_daemon_left_unfinished_and_leaves_finished_and_live_runs_alone() {
        run(async {
            // A dry run as a daemon that died mid-run leaves it: the log up to its first step.
            let first = orchestrator_over(None);
            let dry = dry_run_to_its_end(&first.orchestrator).await;
            let events = first.stores.events.read(&dry.run_id).await.unwrap();
            let mut types = events.iter().map(|event| event.event_type());
            let cut = types.position(|kind| kind == OrreryEventType::StepStarted).unwrap();
            assert!(cut > 0);

            let h = Harness::new();
            for event in events.into_iter().take(cut + 1) {
                let event = OrreryEventInput::new(event.run_id, event.payload);
                h.stores.events.append(event).await.unwrap();
            }
            let finished = dry_run_to_its_end(&h.o).await;
            let live = h.live().await;
            assert_eq!(live.run.status, RunStatus::Paused);

            assert_eq!(h.settle(None).await, [dry.run_id.as_str()]);
            assert_eq!(h.status_of(&dry.run_id).await, RunStatus::Cancelled);
            assert_eq!(h.status_of(&live.run.id).await, RunStatus::Paused);
            assert_eq!(h.status_of(&finished.run_id).await, RunStatus::Completed);
            // Once settled there is nothing left to do.
            assert_eq!(h.settle(None).await, Vec::<String>::new());
        });
    }

    /// On a stopped clock, so the retry fires once everything else waits, however slow the machine is.
    #[test]
    fn never_cancels_a_new_dry_run_whose_ownership_write_overlaps_the_sweeps_retry() {
        local_paused(async {
            let h = Rc::new(Harness::new());
            // An orphan the stopped daemon still holds the lease on, so the sweep must try again
            // later.
            let orphan = orchestrator_over(Some(h.stores.clone()));
            let left = dry_run_to_its_end(&orphan.orchestrator).await;
            let events = h.stores.events.read(&left.run_id).await.unwrap();
            let orphan_id = "run_orphan_dry";
            for event in events.into_iter().take(2) {
                let event = OrreryEventInput::new(orphan_id.to_owned(), event.payload);
                h.stores.events.append(event).await.unwrap();
            }
            let lease = h.stores.leases.acquire(LeaseRequest {
                resource: run_lease_resource(orphan_id),
                holder: "gone".to_owned(),
                ttl_ms: Some(60_000),
                note: None,
            });
            let lease = lease.await.unwrap();
            assert_eq!(h.settle(Some(Duration::from_millis(5))).await, Vec::<String>::new());

            // A new dry run of this process, parked in its ownership write while the retry fires.
            let (held, attributed) = Promise::with_resolver();
            let (root, created) = Promise::with_resolver();
            let created = Rc::new(created);
            let fresh = {
                let h = h.clone();
                Promise::spawn(async move {
                    let bound = DryRunBound {
                        attribute_started_run: Some(Rc::new(move |run_id: &str| {
                            created.resolve(run_id.to_owned());
                            let held = held.clone();
                            Box::pin(async move {
                                held.await;
                                Ok(())
                            })
                        })),
                        ..DryRunBound::default()
                    };
                    let simulated = h.dry_run(bound).await;
                    simulated.map(|simulated| (simulated.run_id, simulated.report.status))
                })
            };
            let fresh_id = root.await;
            h.stores.leases.release(&lease).await.unwrap();
            let cancelled = tokio::time::timeout(Duration::from_secs(1), async {
                while h.status_of(orphan_id).await != RunStatus::Cancelled {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });
            cancelled.await.expect("the retry cancels the orphan");
            // A later sweep does not pick it up either.
            assert_eq!(h.settle(None).await, Vec::<String>::new());
            assert_eq!(h.status_of(&fresh_id).await, RunStatus::Created);

            attributed.resolve(());
            let simulated = fresh.await.unwrap();
            assert_eq!(simulated, (fresh_id, RunStatus::Completed));
        });
    }
}
