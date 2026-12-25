//! The sessions of a run's steps: how they open, what a command step asks of one, who shares one and
//! when its slot goes back. From packages/engine/test/command-step-1180.test.ts and
//! session-startup.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{
    ErrorCode, Json, LogLevel, OrreryError, Promise, Result, Subscription, describe_error, json, system_clock,
};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentRegistry, AgentRegistryConfig, AgentSession, CommandOptions, CommandResult, OpenSessionOptions, PromptInput,
    PromptOptions, TurnResult, with_startup_termination,
};
use orrery_core::config::parse_orrery_config;
use orrery_core::workflow::{ValidationContext, parse_workflow, validate_workflow};
use orrery_engine::executors::agent_step::{AgentTurnOutcome, CommandStepSpec, TrustedCommand, run_command_step};
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_js::json::{from_value, to_value};
use orrery_model::{
    AgentOwnMemoryRecord, AgentSelector, Artifact, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType,
    RunState, RunStatus, StepCommand, StepStatus,
};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::step::StepOutcome;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{ArtifactQuery, EventFilter, EventListener, EventStore, EventSync};
use orrery_testkit::{FakeSession, Lines, TempWorkspace, assert_includes, local, settle};
use pretty_assertions::assert_eq;

use crate::support::{Custom, Engine, completed, executors, workflow};

type Make = Box<dyn Fn(&OpenSessionOptions, usize) -> Result<FakeSession>>;

/// Hands out the sessions a test makes up, and keeps them. The first is number 1.
pub struct Sessions {
    make: Make,
    asked: Cell<usize>,
    pub opened: RefCell<Vec<Rc<FakeSession>>>,
}

impl Sessions {
    pub fn new(make: impl Fn(&OpenSessionOptions, usize) -> Result<FakeSession> + 'static) -> Rc<Self> {
        Rc::new(Sessions {
            make: Box::new(make),
            asked: Cell::new(0),
            opened: RefCell::default(),
        })
    }

    /// How often each was closed.
    pub fn closes(&self) -> Vec<usize> {
        self.opened
            .borrow()
            .iter()
            .map(|session| session.closes.get())
            .collect()
    }
}

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.asked.set(self.asked.get() + 1);
        let session = Rc::new((self.make)(&options, self.asked.get())?);
        self.opened.borrow_mut().push(session.clone());
        Ok(session)
    }
}

/// The session `sess_<n>` for these options. It ends each turn at once.
pub fn session(options: &OpenSessionOptions, n: usize) -> FakeSession {
    let mut session = FakeSession::new(&format!("sess_{n}"), &options.agent.id);
    session.cwd.clone_from(&options.cwd);
    session.on_prompt = Some(Box::new(|_, _| Box::pin(async { end_turn() })));
    session
}

pub fn end_turn() -> Result<TurnResult> {
    Ok(TurnResult::new(StopReason::EndTurn, 1))
}

/// What a prompt says, as text.
pub fn said(input: &PromptInput) -> String {
    match input {
        PromptInput::Text(text) => text.clone(),
        PromptInput::Blocks(blocks) => orrery_js::json::stringify(&to_value(blocks)),
    }
}

/// The agents of a configuration, on this machine.
pub fn agents(agents: Json) -> Rc<AgentRegistry> {
    agents_with_secrets(agents, json!({}))
}

pub fn agents_with_secrets(agents: Json, secrets: Json) -> Rc<AgentRegistry> {
    let config = parse_orrery_config(&json!({ "agents": agents, "secrets": secrets })).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        roles: config.roles,
        capabilities: config.capabilities,
        secrets: config.secrets,
    };
    Rc::new(AgentRegistry::from_config(config, system_clock(), None, orrery_hosts::create_host).unwrap())
}

/// An orchestrator with these agents, whose sessions come from `sessions`.
pub fn engine(
    source: &str,
    configured: Json,
    sessions: &Rc<Sessions>,
    change: impl FnOnce(&mut OrchestratorOptions),
) -> Engine {
    Engine::with([workflow(source)], |options| {
        options.agents = agents(configured);
        options.session_factory = sessions.clone();
        change(options);
    })
}

#[track_caller]
pub fn assert_completed(state: &RunState) {
    assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
}

async fn events(engine: &Engine, run_id: &str) -> Vec<OrreryEvent> {
    engine.orchestrator.stores().events.read(run_id).await.unwrap()
}

/// The payloads of a run's events of one type.
pub async fn payloads(engine: &Engine, run_id: &str, wanted: OrreryEventType) -> Vec<Json> {
    let mut events = events(engine, run_id).await;
    events.retain(|event| event.event_type() == wanted);
    events.iter().map(|event| to_value(event)["payload"].clone()).collect()
}

#[test]
fn a_bug_in_a_turn_or_a_command_closes_the_session_it_was_in() {
    for work in ["prompt: go", "command: { run: [pnpm, test] }"] {
        let source = format!(
            "id: bug\nname: bug\nstart: s\nnodes:\n  s: {{ type: start }}\n  work:\n    type: agent\n    agent: a\n    {work}\n  \
             e: {{ type: end }}\nedges: [{{ from: s, to: work }}, {{ from: work, to: e }}]\n"
        );
        local(async {
            let sessions = Sessions::new(|options, n| {
                let mut session = session(options, n);
                session.on_prompt = Some(Box::new(|_, _| panic!("no such field")));
                session.on_command = Some(Box::new(|_, _| panic!("no such field")));
                Ok(session)
            });
            let configured = json!([{ "id": "a", "command": "unused", "sessionMode": "per-step" }]);
            let engine = engine(&source, configured, &sessions, |options| {
                options.max_agent_sessions = Some(1);
            });
            let state = engine.start_and_run("bug", json!({})).await;
            assert_eq!(
                state.run.error.unwrap().message,
                "a bug in Orrery: no such field",
                "{work}"
            );
            assert_eq!(sessions.closes(), [1], "{work}");
        });
    }
}

/// Not a test of the TypeScript's: its store refuses the event, for `stopReason` has to be there.
#[test]
fn a_turn_that_ends_without_a_reason_fails_its_step() {
    local(async {
        let sessions = Sessions::new(|options, n| {
            let mut session = session(options, n);
            session.on_prompt = Some(Box::new(|_, _| {
                Box::pin(async { Ok(TurnResult::new(StopReason::default(), 1)) })
            }));
            Ok(session)
        });
        let engine = engine(TWICE, fake("per-step"), &sessions, |_| {});
        let state = engine.start_and_run("twice", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(
            to_value(&state.run.error),
            json!({ "code": "RUN_STATE", "message": "sensitive event projection could not be represented safely" })
        );
        let ended = payloads(&engine, &state.run.id, OrreryEventType::AgentTurnCompleted).await;
        assert_eq!(ended, Vec::<Json>::new());
        assert_eq!(sessions.closes(), [1]);
    });
}

mod a_command_step {
    use pretty_assertions::assert_eq;

    use super::*;

    const WORKFLOW: &str = r#"
id: cmd
name: Cmd
start: s
nodes:
  s: { type: start }
  test:
    type: agent
    agent: { role: coder }
    command: { run: [pnpm, test] }
  fix:
    type: agent
    agent: { role: coder }
    prompt: "exit={{ inputs.test.data.exitCode }} out={{ inputs.test.data.stdout }}"
    inputs: [{ name: test }]
  e: { type: end }
edges: [{ from: s, to: test }, { from: test, to: fix }, { from: fix, to: e }]
"#;

    const TRUSTED: &str = r#"
id: trusted
name: Trusted
start: s
nodes:
  s: { type: start }
  t: { type: "custom:trusted-command" }
  e: { type: end }
edges: [{ from: s, to: t }, { from: t, to: e }]
"#;

    /// A made-up secret value, standing in for one a session of the run read (#336).
    const SECRET: &str = "ghp_command-step-synthetic-secret-1180";

    struct Lab {
        engine: Engine,
        commands: Rc<RefCell<Vec<(Vec<String>, CommandOptions)>>>,
        prompts: Rc<RefCell<Vec<String>>>,
    }

    /// `result`: what the session's command gives; `None` for a session that cannot run one.
    fn setup(source: &str, result: Option<CommandResult>, more: Option<Rc<Custom>>) -> Lab {
        let (commands, prompts) = (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new())));
        let (ran, prompted) = (commands.clone(), prompts.clone());
        let sessions = Sessions::new(move |options, _| {
            if let Some(tell) = &options.on_secret_values {
                tell(&[SECRET.to_owned()]);
            }
            let mut session = session(options, 1);
            if let Some(result) = result.clone() {
                let ran = ran.clone();
                session.on_command = Some(Box::new(move |argv, options| {
                    ran.borrow_mut().push((argv, options));
                    let result = result.clone();
                    Box::pin(async move { Ok(result) })
                }));
            }
            let prompted = prompted.clone();
            session.on_prompt = Some(Box::new(move |input, _| {
                prompted.borrow_mut().push(said(&input));
                Box::pin(async { end_turn() })
            }));
            Ok(session)
        });
        let engine = engine(source, coder(), &sessions, |options| {
            options.secret_use = Some(Rc::new(|_, _| Box::pin(async { Ok(()) })));
            options.executors = Some(executors(more));
        });
        Lab {
            engine,
            commands,
            prompts,
        }
    }

    fn coder() -> Json {
        json!([{ "id": "codex", "command": "unused", "roles": ["coder"] }])
    }

    fn ran(exit_code: i64, stdout: &str, stderr: &str) -> Option<CommandResult> {
        Some(CommandResult::Ran {
            exit_code,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            duration_ms: 1,
        })
    }

    async fn artifacts(engine: &Engine, run_id: &str) -> Vec<Artifact> {
        let query = ArtifactQuery {
            run_id: Some(run_id.to_owned()),
            name: Some("test".to_owned()),
            ..ArtifactQuery::default()
        };
        engine.orchestrator.stores().artifacts.list(query).await.unwrap()
    }

    #[track_caller]
    fn assert_failed(state: &RunState, code: &str, message: &str) {
        assert_eq!(state.run.status, RunStatus::Failed);
        let error = state.run.error.as_ref().unwrap();
        assert_eq!(error.code, code);
        assert!(error.message.contains(message), "{}", error.message);
    }

    #[test]
    fn hands_a_trusted_nodes_grant_to_the_session_for_exactly_its_argv_in_exactly_this_run() {
        local(async {
            let trusted = Custom::new("custom:trusted-command", |ctx| async move {
                let argv = vec!["pnpm".to_owned(), "test".to_owned()];
                let completion = json!({ "mode": "turn-end", "maxFollowUps": 0, "maxAttempts": 1 });
                let agent: AgentSelector = from_value(json!({ "role": "coder" })).unwrap();
                let mut spec = CommandStepSpec::new(agent, StepCommand::new(argv), from_value(completion).unwrap());
                spec.trusted = Some(TrustedCommand {
                    source: "feedback-trigger:fb_1@4".to_owned(),
                    confirm: Rc::new(|| Box::pin(async { Ok(true) })),
                    run: None,
                });
                let outcome = run_command_step(&ctx, spec).await?;
                let kind = match outcome {
                    AgentTurnOutcome::Completed { .. } => "completed",
                    AgentTurnOutcome::Failed { .. } => "failed",
                };
                let data = [("kind".to_owned(), json!(kind))].into_iter().collect();
                Ok(StepOutcome::completed_data(data))
            });
            let lab = setup(TRUSTED, ran(0, "ok", ""), Some(trusted));
            let state = lab.engine.start_and_run("trusted", json!({})).await;
            assert_completed(&state);
            let grant = lab.commands.borrow()[0].1.trusted_step.clone().unwrap();
            assert_eq!(grant.run_id(), state.run.id);
            assert_eq!(grant.argv(), ["pnpm", "test"]);
            assert_eq!(grant.source(), "feedback-trigger:fb_1@4");
            assert!(grant.confirm().await.unwrap());
        });
    }

    #[test]
    fn runs_the_command_without_a_prompt_and_records_its_output_which_the_next_step_reads() {
        local(async {
            let lab = setup(WORKFLOW, ran(0, "12 passed", ""), None);
            let state = lab.engine.start_and_run("cmd", json!({})).await;
            assert_completed(&state);
            let commands = lab.commands.take();
            assert_eq!(commands.len(), 1);
            let (argv, options) = &commands[0];
            assert_eq!(*argv, ["pnpm", "test"]);
            let turn = options.turn.as_ref().unwrap();
            assert_eq!(turn.node_id, "test");
            assert_eq!(turn.deliverables, []);
            // An ordinary command step carries no trusted grant: the policy alone decides it.
            assert!(options.trusted_step.is_none());
            // Only the next step was prompted.
            let prompts = lab.prompts.take();
            assert_eq!(prompts.len(), 1);
            assert!(prompts[0].contains("exit=0 out=12 passed"), "{}", prompts[0]);
            let artifacts = artifacts(&lab.engine, &state.run.id).await;
            assert_includes(
                &to_value(&artifacts[0]),
                json!({
                    "kind": "command",
                    "mediaType": "application/json",
                    "data": { "exitCode": 0, "stdout": "12 passed", "stderr": "" },
                }),
            );
        });
    }

    #[test]
    fn stores_the_output_redacted_so_no_secret_value_of_the_run_reaches_the_artifact() {
        local(async {
            let result = ran(0, &format!("token={SECRET}"), &format!("also {SECRET}"));
            let lab = setup(WORKFLOW, result, None);
            let state = lab.engine.start_and_run("cmd", json!({})).await;
            assert_completed(&state);
            let artifacts = artifacts(&lab.engine, &state.run.id).await;
            let stores = lab.engine.orchestrator.stores();
            let body = stores.artifacts.content(&artifacts[0].id).await.unwrap();
            assert!(body.contains("token="), "{body}");
            assert!(!body.contains(SECRET), "{body}");
        });
    }

    #[test]
    fn fails_the_step_after_recording_the_output_when_the_command_exits_non_zero_and_runs_it_once() {
        local(async {
            let lab = setup(WORKFLOW, ran(1, "", "2 failed"), None);
            let state = lab.engine.start_and_run("cmd", json!({})).await;
            assert_failed(&state, "COMMAND_FAILED", "exited with 1");
            assert_eq!(lab.commands.borrow().len(), 1);
            assert_eq!(lab.prompts.take(), Vec::<String>::new());
            let artifacts = artifacts(&lab.engine, &state.run.id).await;
            let data = json!({ "data": { "exitCode": 1, "stderr": "2 failed" } });
            assert_includes(&to_value(&artifacts[0]), data);
        });
    }

    #[test]
    fn fails_the_step_recording_nothing_when_the_command_was_not_allowed() {
        local(async {
            let denied = CommandResult::Denied {
                decision: "deny".to_owned(),
                duration_ms: 1,
            };
            let lab = setup(WORKFLOW, Some(denied), None);
            let state = lab.engine.start_and_run("cmd", json!({})).await;
            let message = "was not allowed (deny), so it did not run";
            assert_failed(&state, "COMMAND_DENIED", message);
            assert_eq!(lab.prompts.take(), Vec::<String>::new());
            assert_eq!(artifacts(&lab.engine, &state.run.id).await, []);
        });
    }

    #[test]
    fn refuses_the_step_when_the_session_cannot_run_a_command() {
        local(async {
            let lab = setup(WORKFLOW, None, None);
            let state = lab.engine.start_and_run("cmd", json!({})).await;
            assert_failed(&state, "NOT_SUPPORTED", "only the codex-app-server driver can");
            assert_eq!(lab.prompts.take(), Vec::<String>::new());
        });
    }

    #[test]
    fn records_on_the_stopped_step_whether_the_commands_stop_was_confirmed_without_running_anything_more() {
        for (cancel, stop_reason) in [("confirmed", "cancelled"), ("unconfirmed", "cancelled:unconfirmed")] {
            local(async {
                let (running, started) = Promise::with_resolver();
                let commands = Rc::new(Cell::new(0));
                let count = commands.clone();
                let sessions = Sessions::new(move |options, _| {
                    let mut session = session(options, 1);
                    let (count, started) = (count.clone(), started.clone());
                    // A scripted command that runs until the step stops it, then reports the stop as
                    // the Codex session would: confirmed, or with Codex never saying the command ended.
                    session.on_command = Some(Box::new(move |_, options| {
                        count.set(count.get() + 1);
                        started.resolve(());
                        Box::pin(async move {
                            options.signal.unwrap().wait().await;
                            let mut details = json!({ "cancel": cancel });
                            if cancel == "unconfirmed" {
                                details["reason"] = json!("codex-cancel-unconfirmed");
                            }
                            Err(OrreryError::new(ErrorCode::Cancelled, "stopped").with_details(details))
                        })
                    }));
                    Ok(session)
                });
                let engine = engine(WORKFLOW, coder(), &sessions, |_| {});
                let run_id = engine.open("cmd").await;
                let (orchestrator, driven) = (engine.orchestrator.clone(), run_id.clone());
                let done = Promise::spawn(async move { orchestrator.run(&driven).await });
                running.await;
                let reason = Some("operator".to_owned());
                engine.orchestrator.cancel(&run_id, reason, None, None).await.unwrap();
                let state = done.await.unwrap();
                assert_eq!(state.run.status, RunStatus::Cancelled);
                let step = state.steps.values().find(|step| step.node_id == "test").unwrap();
                assert_eq!(step.status, StepStatus::Cancelled);
                // The stopped step's own record says which it was; nothing else had to run to find out.
                let ended = payloads(&engine, &run_id, OrreryEventType::AgentTurnCompleted).await;
                let of_step = ended.iter().filter(|turn| turn["stepRunId"] == step.id);
                let reasons: Vec<_> = of_step.map(|turn| turn["stopReason"].clone()).collect();
                assert_eq!(reasons, [stop_reason]);
                assert_eq!(commands.get(), 1);
            });
        }
    }

    /// A workflow whose one step runs `command`, with whatever else `extra` gives the step.
    fn parse(extra: &str, command: &str) -> Result<orrery_model::WorkflowDefinition> {
        let source = format!(
            "
id: bad
name: Bad
start: s
nodes:
  s: {{ type: start }}
  a: {{ type: agent, agent: {{ role: coder }}, command: {command}{extra} }}
  e: {{ type: end }}
edges: [{{ from: s, to: a }}, {{ from: a, to: e }}]
"
        );
        parse_workflow(&source, "workflow")
    }

    fn check(extra: &str) -> Vec<String> {
        let definition = parse(extra, "{ run: [make] }").unwrap();
        let checked = validate_workflow(&definition, &ValidationContext::default());
        checked.errors.into_iter().map(|error| error.message).collect()
    }

    #[track_caller]
    fn refuses(extra: &str, message: &str) {
        let errors = check(extra);
        assert!(errors.iter().any(|error| error == message), "{extra}: {errors:?}");
    }

    #[test]
    fn refuses_a_command_step_that_would_send_a_prompt_read_inputs_write_files_or_ask_for_more() {
        assert_eq!(check(""), Vec::<String>::new());
        refuses(
            ", prompt: \"x\"",
            "a command step (command) sends no prompt: remove 'template' and 'prompt'",
        );
        refuses(
            ", inputs: [{ name: x }]",
            "a command step (command) sends no prompt, so it takes no inputs",
        );
        refuses(
            ", produces: [{ kind: report, path: r.md }]",
            "a command step (command) records its output; it has no deliverables (produces)",
        );
        refuses(
            ", review: { target: uncommitted-changes }",
            "a step is a command step (command) or a code review step (review), not both",
        );
        refuses(
            ", completion: { mode: artifact-present }",
            "a command step (command) needs completion.mode 'turn-end'",
        );
        assert!(parse("", "{ run: [] }").is_err());
        assert!(parse("", "{ run: [\"\"] }").is_err());
    }

    /// The case of the test above that also reads the schema.
    #[test]
    fn refuses_a_command_step_that_asks_for_a_typed_result() {
        refuses(
            ", output: { schema: { type: object } }",
            "a command step (command) records its output; it takes no typed result (output)",
        );
    }
}

/// Two steps of the same agent.
const TWICE: &str = r#"
id: twice
name: twice
start: work
nodes:
  work: { type: agent, agent: fake, prompt: "go" }
  next: { type: agent, agent: fake, prompt: "again" }
  done: { type: end }
edges: [{ from: work, to: next }, { from: next, to: done }]
"#;

pub fn fake(session_mode: &str) -> Json {
    json!([{ "id": "fake", "command": "unused", "sessionMode": session_mode }])
}

/// The engine's own stores, but that `agent.session.opened` is refused while `refuse` holds, and the
/// barrier that makes an event durable is gone while `unsynced` does.
pub struct FailingEvents {
    pub inner: Rc<dyn EventStore>,
    pub refuse: Rc<RefCell<Option<OrreryError>>>,
    pub unsynced: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl EventStore for FailingEvents {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync().filter(|_| !self.unsynced.get())
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let refused = self.refuse.borrow().clone();
        if let (Some(refused), OrreryEventPayload::AgentSessionOpened(_)) = (refused, &input.payload) {
            return Err(refused);
        }
        self.inner.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

/// Startup bookkeeping retains ownership until the caller or per-run pool takes over.
#[test]
fn closes_a_session_once_when_the_opened_event_fails() {
    for (session_mode, close_fails) in [
        ("per-step", false),
        ("per-step", true),
        ("per-run", false),
        ("per-run", true),
    ] {
        local(async {
            let failure = OrreryError::new(ErrorCode::StoreWrite, "opened event refused")
                .with_details(json!({ "marker": "original" }));
            let refuse = Rc::new(RefCell::new(Some(failure.clone())));
            let prompts = Rc::new(RefCell::new(Vec::new()));
            let prompted = prompts.clone();
            let sessions = Sessions::new(move |options, n| {
                let mut session = session(options, n);
                let prompted = prompted.clone();
                session.on_prompt = Some(Box::new(move |_, _| {
                    prompted.borrow_mut().push(n);
                    Box::pin(async { end_turn() })
                }));
                session.on_close = Some(Box::new(move || match close_fails && n == 1 {
                    true => Err(OrreryError::plain("cleanup refused")),
                    false => Ok(()),
                }));
                Ok(session)
            });
            let lines = Lines::new();
            let engine = engine(TWICE, fake(session_mode), &sessions, |options| {
                options.logger = Some(lines.clone());
                options.stores.events = Rc::new(FailingEvents {
                    inner: options.stores.events.clone(),
                    refuse: refuse.clone(),
                    unsynced: Rc::default(),
                });
            });
            let opened = Rc::new(Cell::new(0));
            let count = opened.clone();
            let listening = engine
                .orchestrator
                .on_agent_session_opened(move |_| count.set(count.get() + 1));

            let failed = engine.start_and_run("twice", json!({})).await;
            assert_eq!(failed.run.status, RunStatus::Failed);
            assert_eq!(to_value(&failed.run.error), to_value(&describe_error(&failure)));
            assert_eq!(sessions.closes(), [1]);
            assert_eq!(prompts.take(), Vec::<usize>::new());
            assert_eq!(opened.get(), 0);
            let warned: Vec<_> = lines
                .take()
                .into_iter()
                .filter(|line| line.level == LogLevel::Warn)
                .collect();
            if close_fails {
                assert_eq!(warned.len(), 1, "{warned:?}");
                assert_eq!(warned[0].message, "agent session startup cleanup failed");
                let error = json!({ "code": "INTERNAL", "message": "cleanup refused" });
                let fields = json!({ "sessionId": "sess_1", "error": error });
                assert_includes(&Json::Object(warned[0].fields.clone()), fields);
            } else {
                assert_eq!(warned, []);
            }

            // A later successful run still uses normal per-step/per-run ownership.
            refuse.take();
            let resumed = engine.start_and_run("twice", json!({})).await;
            assert_completed(&resumed);
            let per_run = session_mode == "per-run";
            assert_eq!(prompts.take(), if per_run { [2, 2] } else { [2, 3] });
            assert_eq!(sessions.closes(), if per_run { vec![1, 1] } else { vec![1, 1, 1] });
            drop(listening);
        });
    }
}

#[test]
fn records_what_the_session_factory_did_about_the_agents_own_memory_and_nothing_when_it_did_nothing() {
    local(async {
        let own_memory = json!({
            "asked": "off",
            "switch": "claude-code-settings",
            "sent": "off",
            "effect": "unknown",
            "acceptanceCoveredAdapter": true,
            "agentInfo": { "name": "@agentclientprotocol/claude-agent-acp", "version": "0.109.1" },
        });
        let record: AgentOwnMemoryRecord = from_value(own_memory.clone()).unwrap();
        let sessions = Sessions::new(move |options, n| {
            let mut session = session(options, n);
            // The first session's factory set the switch; the second's did nothing (project memory off).
            session.own_memory = (n == 1).then(|| record.clone());
            Ok(session)
        });
        let engine = engine(TWICE, fake("per-step"), &sessions, |_| {});
        let state = engine.start_and_run("twice", json!({})).await;
        assert_completed(&state);
        let opened = payloads(&engine, &state.run.id, OrreryEventType::AgentSessionOpened).await;
        let recorded: Vec<_> = opened.iter().map(|session| session.get("ownMemory").cloned()).collect();
        assert_eq!(recorded, [Some(own_memory), None]);
    });
}

const REPORT: &str = r#"
id: report
name: report
start: write
nodes:
  write:
    type: agent
    agent: fake
    prompt: "write the report"
    produces: [{ kind: report, path: "report.md" }]
  done: { type: end }
edges: [{ from: write, to: done }]
"#;

#[test]
fn an_agent_step_ends_with_the_file_its_prompt_asked_for_as_its_artifact() {
    local(async {
        let workspace = TempWorkspace::new();
        let sessions = Sessions::new(|options, n| {
            let mut session = session(options, n);
            session.on_prompt = Some(Box::new(|input, options: PromptOptions| {
                assert!(said(&input).contains("write the report"));
                let turn = options.turn.unwrap();
                let file = std::path::Path::new(&turn.deliverables[0].path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "# Report\n\nAll is well.\n").unwrap();
                Box::pin(async { end_turn() })
            }));
            Ok(session)
        });
        let cwd = workspace.path().to_string_lossy().into_owned();
        let engine = engine(REPORT, fake("per-step"), &sessions, |options| {
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(cwd.clone())));
        });
        let state = engine.start_and_run("report", json!({})).await;
        assert_completed(&state);
        let stores = engine.orchestrator.stores();
        let step = &state.steps[&state.step_order[0]];
        let [artifact] = &step.result.as_ref().unwrap().artifact_ids[..] else {
            panic!("one artifact")
        };
        let body = stores.artifacts.content(artifact).await.unwrap();
        assert_eq!(body, "# Report\n\nAll is well.\n");
        assert_eq!(sessions.opened.borrow()[0].cwd, cwd);
        assert_eq!(sessions.closes(), [1]);
        let types = engine.types(&state.run.id).await;
        let of_session: Vec<_> = types
            .into_iter()
            .filter(|kind| kind.starts_with("agent.session"))
            .collect();
        assert_eq!(of_session, ["agent.session.opened", "agent.session.closed"]);
        settle().await;
        assert_eq!(engine.orchestrator.session_slots.view().in_use.total, 0);
    });
}

#[test]
fn the_steps_of_a_run_share_a_per_run_agents_session_and_the_end_of_the_run_closes_it() {
    local(async {
        let closed_during = Rc::new(RefCell::new(Vec::new()));
        let sessions = Sessions::new(|options, n| Ok(session(options, n)));
        let (seen, watched) = (closed_during.clone(), sessions.clone());
        let engine = engine(TWICE, fake("per-run"), &sessions, |_| {});
        // Neither step closes it.
        let listener = Rc::new(move |event: &OrreryEvent| {
            if event.event_type() == OrreryEventType::StepCompleted {
                seen.borrow_mut().push(watched.closes());
            }
        });
        let stores = engine.orchestrator.stores().clone();
        let listening = stores.events.subscribe(listener, EventFilter::default());
        let state = engine.start_and_run("twice", json!({})).await;
        drop(listening);
        assert_completed(&state);
        assert_eq!(sessions.opened.borrow().len(), 1);
        assert_eq!(closed_during.borrow()[..2], [vec![0], vec![0]]);
        assert_eq!(sessions.closes(), [1]);
        let opened = payloads(&engine, &state.run.id, OrreryEventType::AgentSessionOpened).await;
        assert_eq!(opened.len(), 1);
        settle().await;
        assert_eq!(engine.orchestrator.session_slots.view().in_use.total, 0);
    });
}

#[test]
fn a_pooled_session_whose_connection_went_away_is_not_handed_to_the_next_step() {
    local(async {
        let sessions = Sessions::new(|options, n| Ok(session(options, n)));
        let opened = sessions.clone();
        let engine = engine(
            r#"
id: gone
name: gone
start: work
nodes:
  work: { type: agent, agent: fake, prompt: "go" }
  crash: { type: "custom:crash" }
  next: { type: agent, agent: fake, prompt: "again" }
  done: { type: end }
edges: [{ from: work, to: crash }, { from: crash, to: next }, { from: next, to: done }]
"#,
            fake("per-run"),
            &sessions,
            |options| {
                let crash = Custom::new("custom:crash", move |_| {
                    let first = opened.opened.borrow()[0].clone();
                    async move {
                        first.disconnect();
                        settle().await;
                        Ok(completed())
                    }
                });
                options.executors = Some(executors([crash]));
            },
        );
        let state = engine.start_and_run("gone", json!({})).await;
        assert_completed(&state);
        assert_eq!(sessions.closes(), [1, 1]);
    });
}

#[test]
fn a_failed_handshake_gives_its_slot_back() {
    local(async {
        let sessions = Sessions::new(|options, n| match n {
            1 => Err(OrreryError::new(ErrorCode::AgentTransport, "the agent did not start")),
            _ => Ok(session(options, n)),
        });
        let engine = engine(TWICE, fake("per-step"), &sessions, |options| {
            options.max_agent_sessions = Some(1);
        });
        let failed = engine.start_and_run("twice", json!({})).await;
        assert_eq!(failed.run.status, RunStatus::Failed);
        assert_eq!(failed.run.error.unwrap().message, "the agent did not start");
        assert_eq!(engine.orchestrator.session_slots.view().in_use.total, 0);
        assert_eq!(engine.orchestrator.agents.health.get("fake").consecutive_failures, 1);
        let state = engine.start_and_run("twice", json!({})).await;
        assert_completed(&state);
        assert_eq!(engine.orchestrator.agents.health.get("fake").consecutive_failures, 0);
    });
}

#[test]
fn a_failed_handshake_whose_process_may_still_run_keeps_its_slot_until_the_process_is_gone() {
    local(async {
        let (gone, exit) = Promise::with_resolver();
        let sessions = Sessions::new(move |_, _| {
            let error = OrreryError::new(ErrorCode::AgentTransport, "the agent did not answer");
            Err(with_startup_termination(error, gone.clone()))
        });
        let engine = engine(TWICE, fake("per-step"), &sessions, |_| {});
        let failed = engine.start_and_run("twice", json!({})).await;
        assert_eq!(failed.run.status, RunStatus::Failed);
        settle().await;
        assert_eq!(engine.orchestrator.session_slots.view().in_use.total, 1);
        exit.resolve(Ok(()));
        settle().await;
        assert_eq!(engine.orchestrator.session_slots.view().in_use.total, 0);
    });
}

#[test]
fn a_slot_is_held_until_the_sessions_process_is_confirmed_gone() {
    local(async {
        let (gone, exit) = Promise::with_resolver();
        let sessions = Sessions::new(move |options, n| {
            let mut session = session(options, n);
            session.terminated = (n == 1).then(|| gone.clone());
            Ok(session)
        });
        let engine = engine(TWICE, fake("per-step"), &sessions, |options| {
            options.max_agent_sessions = Some(1);
        });
        let run_id = engine.open("twice").await;
        let (orchestrator, driven) = (engine.orchestrator.clone(), run_id.clone());
        let done = Promise::spawn(async move { orchestrator.run(&driven).await });
        settle().await;
        // The first step let its session go; the next waits for the process, not for the connection.
        assert_eq!(sessions.closes(), [1]);
        let view = engine.orchestrator.session_slots.view();
        assert_eq!((view.in_use.total, view.queued), (1, 1));
        exit.resolve(Ok(()));
        assert_completed(&done.await.unwrap());
        assert_eq!(sessions.closes(), [1, 1]);
        settle().await;
        assert_eq!(engine.orchestrator.session_slots.view().in_use.total, 0);
    });
}

#[test]
fn a_slot_whose_process_cannot_be_observed_stays_held_and_is_reported() {
    local(async {
        let sessions = Sessions::new(|options, n| {
            let mut session = session(options, n);
            session.terminated = (n == 1).then(|| Promise::resolved(Err(OrreryError::plain("no exit was seen"))));
            Ok(session)
        });
        let engine = engine(TWICE, fake("per-step"), &sessions, |_| {});
        let state = engine.start_and_run("twice", json!({})).await;
        assert_completed(&state);
        settle().await;
        let view = engine.orchestrator.session_slots.view();
        assert_eq!((view.in_use.total, view.teardown_unconfirmed), (1, 1));
    });
}
