//! What project memory gives an agent step, with the memory service itself played by the test. From
//! packages/engine/test/memory-marks.e2e.test.ts, memory-brief.e2e.test.ts and
//! memory-consolidation-budget-1402.test.ts, as far as they test the orchestrator.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json, system_clock};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentRegistry, AgentRegistryConfig, AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo,
    LocalMcpTool, LocalMcpToolResult, OpenSessionOptions, PromptInput, TurnResult,
};
use orrery_core::config::parse_orrery_config;
use orrery_core::memory::{BriefOmitted, BriefRecord, MemoryBrief, MemorySearchResult};
use orrery_js::json::stringify;
use orrery_model::{MemoryKind, OrreryEventPayload, RunState, RunStatus};
use orrery_run::memory::{
    ConsolidationReservation, ConsolidationStep, MemoryBriefStep, MemoryGuard, MemoryMark, MemoryMarked,
    MemoryProposal, MemoryProposeCall, MemoryProposed, MemorySearchCall, MemorySearchRun, MemoryToolHandlers,
    MemoryToolsOffered, MemoryToolsSource,
};
use orrery_run::model::MutationActor;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::step::StepOutcome;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_testkit::{FakeSession, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::{Custom, Engine, executors, starting, workflow};

const WORKFLOW: &str = r#"
id: marks
name: marks
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: local-a, prompt: "Go." }
  done: { type: end }
edges: [{ from: s, to: work }, { from: work, to: done }]
"#;

/// A run above the one whose agent works, which says the secret after it.
const ABOVE: &str = r#"
id: above
name: above
start: s
nodes:
  s: { type: start }
  child: { type: subworkflow, workflow: marks }
  after: { type: "custom:after" }
  done: { type: end }
edges: [{ from: s, to: child }, { from: child, to: after }, { from: after, to: done }]
"#;

const SECRET: &str = "mark-secret-1401";

type Turn = Box<dyn Fn(MemoryToolHandlers) -> LocalBoxFuture<'static, Result<()>>>;

/// The memory service, and the one agent, whose turn is `turn`.
struct Played {
    offers: Cell<MemoryToolsOffered>,
    /// How many more times marks are on, once a test counts.
    marks_left: Cell<Option<usize>>,
    handlers: RefCell<MemoryToolHandlers>,
    proposed: RefCell<Vec<MemoryProposal>>,
    turn: Turn,
    opened: RefCell<Vec<usize>>,
    prompts: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl MemoryToolsSource for Played {
    fn offered(&self, _run: &MemorySearchRun) -> MemoryToolsOffered {
        let offers = self.offers.get();
        let on = self.marks_left.get().is_none_or(|left| {
            self.marks_left.set(Some(left.saturating_sub(1)));
            left > 0
        });
        MemoryToolsOffered {
            marks: offers.marks && on,
            ..offers
        }
    }

    async fn search(&self, _call: MemorySearchCall) -> Result<Option<MemorySearchResult>> {
        Ok(None)
    }

    async fn propose(&self, call: MemoryProposeCall) -> Result<Option<MemoryProposed>> {
        assert_eq!(call.agent_id, "local-a");
        (call.guard)()?;
        self.proposed.borrow_mut().push(call.note);
        let id = "mem_p".to_owned();
        Ok(Some(MemoryProposed::Proposed { id }))
    }

    fn tools_server(&self, handlers: MemoryToolHandlers) -> Rc<dyn LocalMcpServer> {
        self.handlers.replace(handlers);
        Rc::new(NoTools(LocalMcpServerInfo {
            name: "orrery-memory".to_owned(),
            version: "1".to_owned(),
        }))
    }
}

/// A server that the agent of these tests goes around.
struct NoTools(LocalMcpServerInfo);

#[async_trait(?Send)]
impl LocalMcpServer for NoTools {
    fn name(&self) -> &str {
        &self.0.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.0
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &[]
    }
    async fn call(
        &self,
        _: &str,
        _: Json,
        _: orrery_base::AbortSignal,
        _: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        Err(OrreryError::plain("this server has no tool"))
    }
}

struct Agents(Rc<Played>);

#[async_trait(?Send)]
impl SessionFactory for Agents {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        // A secret the session resolved: the run redacts it from then on.
        options.on_secret_values.unwrap()(&[SECRET.to_owned()]);
        let servers = options.local_mcp_servers.map_or(0, |servers| servers.len());
        self.0.opened.borrow_mut().push(servers);
        let played = self.0.clone();
        let mut session = FakeSession::new("sess_1", &options.agent.id);
        session.on_prompt = Some(Box::new(move |input, _| {
            let PromptInput::Text(text) = input else {
                panic!("a prompt of blocks")
            };
            played.prompts.borrow_mut().push(text);
            let turn = (played.turn)(played.handlers.borrow().clone());
            Box::pin(async move {
                turn.await?;
                Ok(TurnResult::new(StopReason::EndTurn, 1))
            })
        }));
        Ok(Rc::new(session))
    }
}

struct App {
    engine: Engine,
    played: Rc<Played>,
    _workspace: TempWorkspace,
}

/// The one agent, on this machine.
fn agents() -> Rc<AgentRegistry> {
    let config = parse_orrery_config(&json!({ "agents": [{ "id": "local-a", "command": "unused" }] })).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        roles: config.roles,
        capabilities: config.capabilities,
        secrets: config.secrets,
    };
    Rc::new(AgentRegistry::from_config(config, system_clock(), None, orrery_hosts::create_host).unwrap())
}

impl App {
    /// `turn`: what the agent does with the memory tools it was given.
    fn new<F>(turn: impl Fn(MemoryToolHandlers) -> F + 'static) -> Self
    where
        F: Future<Output = Result<()>> + 'static,
    {
        let played = Rc::new(Played {
            offers: Cell::new(MemoryToolsOffered {
                search: false,
                marks: true,
            }),
            marks_left: Cell::default(),
            handlers: RefCell::default(),
            proposed: RefCell::default(),
            turn: Box::new(move |handlers| Box::pin(turn(handlers))),
            opened: RefCell::default(),
            prompts: RefCell::default(),
        });
        let after = Custom::new("custom:after", async |_| {
            let Json::Object(said) = json!({ "said": SECRET }) else {
                unreachable!()
            };
            Ok(StepOutcome::completed_data(said))
        });
        let workspace = TempWorkspace::new();
        let engine = Engine::with([workflow(WORKFLOW), workflow(ABOVE)], |options| {
            options.agents = agents();
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(workspace.path().to_string_lossy())));
            options.session_factory = Rc::new(Agents(played.clone()));
            options.executors = Some(executors([after]));
        });
        engine.orchestrator.memory_tools.set(Some(played.clone()));
        App {
            engine,
            played,
            _workspace: workspace,
        }
    }

    /// An agent that uses no memory tool.
    fn idle() -> Self {
        Self::new(async |_| Ok(()))
    }

    async fn run(&self, workflow_id: &str, vars: Json) -> RunState {
        self.engine.start_and_run(workflow_id, vars).await
    }

    async fn completes(&self) -> RunState {
        let state = self.run("marks", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        state
    }

    async fn log(&self, run_id: &str) -> String {
        stringify(&self.engine.orchestrator.stores().events.read(run_id).await.unwrap())
    }

    async fn marked(&self, run_id: &str) -> Vec<Json> {
        let events = self.engine.orchestrator.stores().events.read(run_id).await.unwrap();
        events
            .into_iter()
            .filter(|event| matches!(event.payload, OrreryEventPayload::AgentMemoryMarked(_)))
            .map(|event| orrery_js::json::to_value(&event.payload))
            .collect()
    }

    /// Ask `max_budget_usd` of each step. What was asked, and how often a reservation was given back.
    fn budget(&self, max_budget_usd: f64) -> (Rc<RefCell<Vec<ConsolidationStep>>>, Rc<Cell<usize>>) {
        let (asked, released) = (Rc::new(RefCell::new(Vec::new())), Rc::new(Cell::new(0)));
        let (steps, given_back) = (asked.clone(), released.clone());
        self.engine
            .orchestrator
            .consolidation_budget
            .set(Some(Rc::new(move |step| {
                steps.borrow_mut().push(step);
                let given_back = given_back.clone();
                let release = Box::new(move || given_back.set(given_back.get() + 1));
                Box::pin(async move {
                    Ok(Some(ConsolidationReservation {
                        max_budget_usd,
                        release,
                    }))
                })
            })));
        (asked, released)
    }
}

fn mark(label: &str, line: Option<&str>) -> MemoryMark {
    MemoryMark {
        label: label.to_owned(),
        line: line.map(str::to_owned),
    }
}

fn note(text: &str, topic: &str) -> MemoryProposal {
    MemoryProposal {
        kind: MemoryKind::Lesson,
        text: text.to_owned(),
        why: Some(format!("because of {SECRET}")),
        topic: Some(topic.to_owned()),
    }
}

/// The call has not ended.
fn open_call() -> MemoryGuard {
    Rc::new(|| Ok(()))
}

#[test]
fn leaves_a_redacted_mark_on_the_step() {
    local(async {
        let app = App::new(async |handlers| {
            assert!(handlers.search.is_none());
            let marks = handlers.mark.unwrap();
            let line = format!("token {SECRET} leaked");
            let marked = marks(mark("lint is slow", Some(&line)), open_call()).await?;
            assert_eq!(marked, MemoryMarked::Recorded);
            marks(mark(&"x".repeat(100), Some("")), open_call()).await?;
            Ok(())
        });
        let state = app.completes().await;
        let step = state.steps.values().find(|step| step.node_id == "work").unwrap();
        assert_eq!(
            app.marked(&state.run.id).await,
            [
                json!({
                    "stepRunId": step.id,
                    "sessionId": "sess_1",
                    "label": "lint is slow",
                    "line": "token [REDACTED] leaked",
                }),
                json!({ "stepRunId": step.id, "sessionId": "sess_1", "label": "x".repeat(80) }),
            ]
        );
        assert!(!app.log(&state.run.id).await.contains(SECRET));
        // A mark is not a proposal.
        assert!(app.played.proposed.borrow().is_empty());
    });
}

#[test]
fn is_not_offered_without_the_opt_in_and_answers_off_once_it_is_turned_off() {
    local(async {
        let app = App::idle();
        app.played.offers.set(MemoryToolsOffered::default());
        app.completes().await;
        assert_eq!(*app.played.opened.borrow(), [0]);

        // Offered at the open; off by the call, or only by the time it writes.
        for left in [0, 1] {
            let played: Rc<RefCell<Option<Rc<Played>>>> = Rc::default();
            let source = played.clone();
            let app = App::new(move |handlers| {
                let source = source.borrow().clone().unwrap();
                async move {
                    source.marks_left.set(Some(left));
                    let marked = handlers.mark.unwrap()(mark("x", None), open_call()).await?;
                    assert_eq!(marked, MemoryMarked::Off);
                    source.marks_left.set(Some(left));
                    let proposed = handlers.propose.unwrap()(note("x", "x"), open_call()).await?;
                    assert_eq!(proposed, None);
                    Ok(())
                }
            });
            played.replace(Some(app.played.clone()));
            let state = app.completes().await;
            assert_eq!(*app.played.opened.borrow(), [1]);
            assert!(app.marked(&state.run.id).await.is_empty());
            assert!(app.played.proposed.borrow().is_empty());
        }
    });
}

#[test]
fn passes_a_redacted_note_to_the_source_and_drops_a_topic_holding_a_secret() {
    local(async {
        let app = App::new(async |handlers| {
            let propose = handlers.propose.unwrap();
            let proposed = propose(note(&format!("Use {SECRET} sparingly."), "secrets"), open_call()).await?;
            let id = "mem_p".to_owned();
            assert_eq!(proposed, Some(MemoryProposed::Proposed { id }));
            propose(note("x", SECRET), open_call()).await?;
            Ok(())
        });
        app.completes().await;
        let why = Some("because of [REDACTED]".to_owned());
        let expected = [("Use [REDACTED] sparingly.", Some("secrets".to_owned())), ("x", None)];
        let expected = expected.map(|(text, topic)| MemoryProposal {
            kind: MemoryKind::Lesson,
            text: text.to_owned(),
            why: why.clone(),
            topic,
        });
        assert_eq!(*app.played.proposed.borrow(), expected);
    });
}

#[test]
fn lets_no_handler_write_once_its_call_has_ended() {
    local(async {
        let app = App::new(async |handlers| {
            let ended: MemoryGuard = Rc::new(|| Err(OrreryError::plain("the call ended before it was written")));
            let marked = handlers.mark.unwrap()(mark("late", None), ended.clone()).await;
            assert_eq!(marked.unwrap_err().message(), "the call ended before it was written");
            let proposed = handlers.propose.unwrap()(note("late", "late"), ended).await;
            assert_eq!(proposed.unwrap_err().message(), "the call ended before it was written");
            Ok(())
        });
        let state = app.completes().await;
        assert!(app.marked(&state.run.id).await.is_empty());
        assert!(app.played.proposed.borrow().is_empty());
    });
}

/// Give each step `answer` as its brief, and keep what was asked.
fn briefs(app: &App, answer: Result<&'static str, &'static str>) -> Rc<RefCell<Vec<MemoryBriefStep>>> {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let steps = asked.clone();
    app.engine.orchestrator.memory_brief.set(Some(Rc::new(move |step| {
        steps.borrow_mut().push(step);
        Box::pin(async move {
            let text = answer.map_err(OrreryError::plain)?;
            Ok(Some(MemoryBrief {
                text: text.to_owned(),
                tokens: 1,
                record: BriefRecord {
                    entries: Vec::new(),
                    hash: "0".repeat(64),
                },
                omitted: BriefOmitted::default(),
            }))
        })
    })));
    asked
}

const BRIEF: &str = "What Orrery remembers";

#[test]
fn a_brief_reaches_the_prompt_of_the_step_it_was_composed_for() {
    local(async {
        let app = App::idle();
        let asked = briefs(&app, Ok(BRIEF));
        let state = app.completes().await;
        let step = state.steps.values().find(|step| step.node_id == "work").unwrap();
        let expected = MemoryBriefStep {
            run_id: state.run.id.clone(),
            step_run_id: step.id.clone(),
            node_id: "work".to_owned(),
            // The run was admitted under no configuration.
            run: None,
        };
        assert_eq!(*asked.borrow(), [expected]);
        assert!(app.played.prompts.borrow()[0].contains(BRIEF));
        assert!(!app.log(&state.run.id).await.contains(BRIEF));
    });
}

#[test]
fn a_brief_that_cannot_be_composed_leaves_the_step_without_one_instead_of_failing_it() {
    local(async {
        let app = App::idle();
        briefs(&app, Err("home will not open"));
        app.completes().await;
        assert_eq!(app.played.prompts.borrow().len(), 1);
        assert!(!app.played.prompts.borrow()[0].contains(BRIEF));
    });
}

#[test]
fn a_consolidation_and_the_runs_below_it_get_no_brief_and_no_tools() {
    local(async {
        for workflow_id in ["marks", "above"] {
            let app = App::idle();
            let asked = briefs(&app, Ok(BRIEF));
            let state = app.run(workflow_id, json!({ "consolidation": "req_1" })).await;
            assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
            assert_eq!(*app.played.opened.borrow(), [0]);
            assert!(asked.borrow().is_empty());
        }
    });
}

#[test]
fn a_spent_budget_refuses_an_agent_step_of_a_consolidation_before_it_starts() {
    local(async {
        for workflow_id in ["marks", "above"] {
            let app = App::idle();
            let (asked, released) = app.budget(0.0);
            let state = app.run(workflow_id, json!({ "consolidation": "req_1" })).await;
            assert_eq!(state.run.status, RunStatus::Failed);
            assert!(app.played.opened.borrow().is_empty());
            assert_eq!(released.get(), asked.borrow().len());
            let asked = &asked.borrow()[0];
            assert_eq!(
                (&asked.run_id, &asked.launch, &asked.admitted),
                (&state.run.id, &json!("req_1"), &None)
            );
            if workflow_id == "marks" {
                let step = &state.steps[&asked.step_run_id];
                let refused = json!({
                    "code": ErrorCode::AgentCapReached.as_str(),
                    "message": "this request's memory consolidation has spent or reserved all of its budget \
                                (memory.consolidate.maxBudgetUsd), so no agent starts",
                });
                assert_includes(step.error.as_ref().unwrap(), refused);
            }
        }
    });
}

#[test]
fn a_reservation_is_given_back_once() {
    local(async {
        let app = App::idle();
        let (asked, released) = app.budget(2.5);
        // Whether or not this agent can keep to a cap, what was reserved for it is free again.
        app.run("marks", json!({ "consolidation": "req_1" })).await;
        assert_eq!(asked.borrow().len(), 1);
        assert_eq!(released.get(), 1);
    });
}

#[test]
fn only_a_consolidation_that_orrery_started_itself_is_capped() {
    local(async {
        let app = App::idle();
        let (asked, _) = app.budget(0.0);
        app.completes().await;
        let options = StartRunOptions {
            actor: Some(MutationActor::new("somebody".to_owned())),
            ..starting("marks", json!({ "consolidation": "req_1" }))
        };
        let run_id = app.engine.orchestrator.start_run(options, None).await.unwrap();
        let state = app.engine.orchestrator.run(&run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert!(asked.borrow().is_empty());
        // It names a request all the same, so it is given nothing of memory.
        assert_eq!(*app.played.opened.borrow(), [1, 0]);
    });
}

#[test]
fn a_childs_secrets_are_redacted_in_the_run_above_it_too() {
    local(async {
        let app = App::idle();
        let state = app.run("above", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let log = app.log(&state.run.id).await;
        assert!(log.contains("[REDACTED]") && !log.contains(SECRET), "{log}");
    });
}
