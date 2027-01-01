//! Agent session slots (#873) through the orchestrator: optional caps per daemon, agent, host and
//! remote, taken as a session opens and held until its process is gone, and the pools of remote
//! daemons (#1237). From packages/engine/test/session-slots.test.ts, whose tests of the queue on its
//! own are in src/session_slots/tests.rs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    ErrorCode, Json, LocalBoxFuture, OrreryError, Promise, Resolver, Result, Subscription, json, spawn, system_clock,
};
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, ConfigOptionValue, OpenSessionOptions, PromptInput, PromptOptions, TurnResult,
    UpdateListener, with_startup_termination,
};
use orrery_core::config::parse_orrery_config;
use orrery_core::events::reduce_run;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_engine::session_slots::{SessionSlotCaps, SessionSlotRequest, SessionSlots, SessionSlotsView};
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_model::{
    AgentSpec, AgentType, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType, RemotePoolSpec, RunState,
    RunStatus, SessionConfigOption,
};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::{EventFilter, EventListener, EventStore, EventSync};
use orrery_testkit::{assert_includes, local_paused, settle, until};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use crate::sessions::{assert_completed, end_turn, payloads};
use crate::support::{Engine, workflow};

/// How many processes there are, or were at most.
#[derive(Default)]
struct Count {
    total: i64,
    agents: IndexMap<String, i64>,
    hosts: IndexMap<String, i64>,
}

/// What the machine under the fake sessions saw.
#[derive(Default)]
struct Machine {
    live: RefCell<Count>,
    peak: RefCell<Count>,
    /// The agent of each session, in order.
    opened: RefCell<Vec<String>>,
    /// The profile and the pool of the agent that each session was opened with, in order.
    specs: RefCell<Vec<(Option<String>, Option<String>)>>,
    /// Every open the factory was asked for, failed ones included: its profile and origin pool.
    attempts: RefCell<Vec<(Option<String>, Option<String>)>>,
    /// The member each delegated turn admitted new work on, as the delegating session does. It asks
    /// `origin.check_pick` (a fresh pool pick only) right before, and admits nothing if that fails.
    admitted: RefCell<Vec<String>>,
}

impl Machine {
    /// A process of this agent on this host started (1) or ended (-1).
    fn bump(&self, agent_id: &str, host_id: &str, by: i64) {
        let (mut live, mut peak) = (self.live.borrow_mut(), self.peak.borrow_mut());
        live.total += by;
        peak.total = peak.total.max(live.total);
        let agent = live.agents.entry(agent_id.to_owned()).or_default();
        *agent += by;
        let most = peak.agents.entry(agent_id.to_owned()).or_default();
        *most = (*most).max(*agent);
        let host = live.hosts.entry(host_id.to_owned()).or_default();
        *host += by;
        let most = peak.hosts.entry(host_id.to_owned()).or_default();
        *most = (*most).max(*host);
    }

    fn peak(&self) -> i64 {
        self.peak.borrow().total
    }

    /// The most processes there were at once of this agent.
    fn peak_of(&self, agent_id: &str) -> i64 {
        self.peak.borrow().agents[agent_id]
    }

    fn profiles(&self) -> Vec<String> {
        let specs = self.specs.borrow();
        specs.iter().map(|(profile, _)| profile.clone().unwrap()).collect()
    }

    fn attempted(&self) -> Vec<String> {
        let attempts = self.attempts.borrow();
        attempts.iter().map(|(profile, _)| profile.clone().unwrap()).collect()
    }
}

/// How the fake's agent process ends.
#[derive(Clone, Copy, Default)]
struct Process {
    /// The process outlives the connection by this long after close: the real session reports
    /// `closed` before the cleanup of its process finishes.
    cleanup_ms: u64,
    /// `close` fails, as a cleanup that did not see the exit, and the process still exits
    /// `cleanup_ms` later.
    close_fails: bool,
    /// The connection of this session drops in its turn by itself and the turn fails, with the
    /// process still alive until it is closed.
    crash: Option<usize>,
    /// The connection of this agent drops by itself as its turn ends. The turn itself succeeds.
    drop_after_turn: Option<&'static str>,
    /// `terminated` fails: the exit can never be observed.
    exit_unobservable: bool,
}

type Turn = Rc<dyn Fn(&str) -> LocalBoxFuture<'static, ()>>;
type OpenFails = Box<dyn Fn(&Rc<Machine>, usize) -> Option<OrreryError>>;
type OpenFailsFor = Box<dyn Fn(&AgentSpec) -> Option<OrreryError>>;

#[derive(Default)]
struct Setup {
    agents: Json,
    /// `id` and `maxSessions`. Default: `local`.
    hosts: Vec<(&'static str, Option<i64>)>,
    max_agent_sessions: Option<i64>,
    agent_slot_wait_ms: Option<i64>,
    /// The caps of remotes, by id. One that is not here has none.
    remote_caps: &'static [(&'static str, i64)],
    /// Workflows beside `one-<agent>`, which each agent has: one step of that agent.
    workflows: &'static [&'static str],
    /// A turn lasts until this ends. Default: a short time, so that sessions overlap.
    turn: Option<Turn>,
    open_fails: Option<OpenFails>,
    /// Fail an open by what it was opened for (a pool member, #1237), before anything starts.
    open_fails_for: Option<OpenFailsFor>,
    /// Called at a turn's start, before its admission is checked (a pause before admission).
    before_admit: Option<Box<dyn Fn()>>,
    process: Process,
}

impl Setup {
    fn new(agents: Json) -> Self {
        Setup {
            agents,
            ..Setup::default()
        }
    }

    fn capped(agents: Json, max_agent_sessions: i64) -> Self {
        Setup {
            max_agent_sessions: Some(max_agent_sessions),
            ..Setup::new(agents)
        }
    }
}

/// What the fake sessions share.
struct Shared {
    machine: Rc<Machine>,
    turn: Turn,
    open_fails: Option<OpenFails>,
    open_fails_for: Option<OpenFailsFor>,
    before_admit: Option<Box<dyn Fn()>>,
    process: Process,
}

/// Opens the fake sessions.
struct Workers(Rc<Shared>);

#[async_trait(?Send)]
impl SessionFactory for Workers {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let shared = &self.0;
        let machine = &shared.machine;
        let (pool, check_pick) = origin.map_or((None, None), |origin| (origin.pool, origin.check_pick));
        let agent = Rc::new(options.agent);
        machine.attempts.borrow_mut().push((agent.profile.clone(), pool));
        let n = machine.attempts.borrow().len();
        let refused = shared.open_fails_for.as_ref().and_then(|fails| fails(&agent));
        if let Some(error) = refused.or_else(|| shared.open_fails.as_ref().and_then(|fails| fails(machine, n))) {
            return Err(error);
        }
        let host_id = options.host.id().to_owned();
        machine.bump(&agent.id, &host_id, 1);
        machine.opened.borrow_mut().push(agent.id.clone());
        machine
            .specs
            .borrow_mut()
            .push((agent.profile.clone(), agent.pool.clone()));
        Ok(Rc::new(Worker {
            n,
            id: format!("sess_{n}"),
            agent,
            host_id,
            cwd: options.cwd,
            check_pick,
            shared: shared.clone(),
            closed: Promise::with_resolver().1,
            exit: Rc::new(Promise::with_resolver().1),
            stopping: Cell::new(false),
        }))
    }
}

struct Worker {
    n: usize,
    id: String,
    agent: Rc<AgentSpec>,
    host_id: String,
    cwd: String,
    check_pick: Option<Rc<dyn Fn() -> Result<()>>>,
    shared: Rc<Shared>,
    closed: Resolver<()>,
    exit: Rc<Resolver<Result<()>>>,
    stopping: Cell<bool>,
}

#[async_trait(?Send)]
impl AgentSession for Worker {
    fn id(&self) -> &str {
        &self.id
    }
    fn agent_id(&self) -> &str {
        &self.agent.id
    }
    fn host_id(&self) -> &str {
        &self.host_id
    }
    fn cwd(&self) -> &str {
        &self.cwd
    }
    fn acp_session_id(&self) -> &'static str {
        "acp"
    }
    fn closed(&self) -> Promise<()> {
        self.closed.promise()
    }
    fn terminated(&self) -> Option<Promise<Result<()>>> {
        Some(self.exit.promise())
    }
    fn on_update(&self, _: UpdateListener) -> Subscription {
        Subscription::new(|| {})
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        Vec::new()
    }
    async fn set_config_option(&self, _: &str, _: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        Ok(Vec::new())
    }
    async fn cancel(&self) -> Result<()> {
        Ok(())
    }

    async fn prompt(&self, _: PromptInput, _: PromptOptions) -> Result<TurnResult> {
        let process = &self.shared.process;
        if self.agent.r#type == AgentType::OrreryDaemon {
            if let Some(before_admit) = &self.shared.before_admit {
                before_admit();
            }
            if let Some(check_pick) = &self.check_pick {
                check_pick()?;
            }
            let member = self.agent.profile.clone().unwrap();
            self.shared.machine.admitted.borrow_mut().push(member);
        }
        if process.crash == Some(self.n) {
            self.closed.resolve(());
            return Err(OrreryError::new(ErrorCode::AgentTransport, "agent connection closed"));
        }
        (self.shared.turn)(&self.agent.id).await;
        if process.drop_after_turn == Some(&self.agent.id) {
            self.closed.resolve(());
        }
        end_turn()
    }

    async fn close(&self) -> Result<()> {
        let process = self.shared.process;
        self.closed.resolve(());
        if !self.stopping.replace(true) {
            if process.exit_unobservable {
                self.exit.resolve(Err(OrreryError::plain("exit unobservable")));
            } else {
                let (machine, exit) = (self.shared.machine.clone(), self.exit.clone());
                let (agent_id, host_id) = (self.agent.id.clone(), self.host_id.clone());
                spawn(async move {
                    sleep(Duration::from_millis(process.cleanup_ms)).await;
                    machine.bump(&agent_id, &host_id, -1);
                    exit.resolve(Ok(()));
                });
            }
        }
        if process.close_fails {
            return Err(OrreryError::new(ErrorCode::AgentTransport, "agent cleanup incomplete"));
        }
        if process.cleanup_ms == 0 && !process.exit_unobservable {
            self.exit.promise().await?;
        }
        Ok(())
    }
}

struct Fake {
    engine: Engine,
    machine: Rc<Machine>,
}

fn agent(spec: &Json) -> AgentSpec {
    let mut whole = json!({ "command": "unused" });
    for (name, value) in spec.as_object().unwrap() {
        whole[name.as_str()] = value.clone();
    }
    AgentSpec::parse(&whole).unwrap()
}

fn fake(setup: Setup) -> Fake {
    fake_with(setup, |_| {})
}

fn fake_with(setup: Setup, change: impl FnOnce(&mut OrchestratorOptions)) -> Fake {
    let registry = AgentRegistry::new(system_clock());
    let hosts = if setup.hosts.is_empty() {
        vec![("local", None)]
    } else {
        setup.hosts
    };
    for (id, max_sessions) in hosts {
        let host = LocalHost::new(orrery_model::LocalHost {
            max_sessions,
            ..orrery_model::LocalHost::new(id.to_owned())
        });
        registry.add_host(Rc::new(host)).unwrap();
    }
    let mut workflows = Vec::new();
    for spec in setup.agents.as_array().unwrap() {
        let agent = agent(spec);
        let id = &agent.id;
        workflows.push(workflow(&format!(
            "
id: one-{id}
name: one-{id}
start: work
nodes:
  work: {{ type: agent, agent: {id}, prompt: \"go\" }}
  done: {{ type: end }}
edges: [{{ from: work, to: done }}]
"
        )));
        registry.add_agent(agent).unwrap();
    }
    workflows.extend(setup.workflows.iter().map(|source| workflow(source)));

    let machine = Rc::<Machine>::default();
    let shared = Rc::new(Shared {
        machine: machine.clone(),
        turn: setup
            .turn
            .unwrap_or_else(|| Rc::new(|_| Box::pin(sleep(Duration::from_millis(15))))),
        open_fails: setup.open_fails,
        open_fails_for: setup.open_fails_for,
        before_admit: setup.before_admit,
        process: setup.process,
    });
    let remote_caps = setup.remote_caps;
    let engine = Engine::with(workflows, |options| {
        options.agents = Rc::new(registry);
        options.session_factory = Rc::new(Workers(shared));
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        options.clock = Some(system_clock());
        options.max_agent_sessions = setup.max_agent_sessions;
        options.agent_slot_wait_ms = setup.agent_slot_wait_ms;
        options.remote_session_cap = Some(Rc::new(move |id| {
            remote_caps
                .iter()
                .find(|(remote, _)| *remote == id)
                .map(|(_, cap)| *cap)
        }));
        change(options);
    });
    Fake { engine, machine }
}

impl Fake {
    fn orchestrator(&self) -> &Rc<Orchestrator> {
        &self.engine.orchestrator
    }

    /// `startAndRun({ workflowId })`, which goes on whether or not it is awaited.
    fn start(&self, workflow_id: &str) -> Promise<RunState> {
        let orchestrator = self.orchestrator().clone();
        let options = crate::support::starting(workflow_id, json!({}));
        Promise::start(async move {
            let run_id = orchestrator.start_run(options, None).await.unwrap();
            orchestrator.run(&run_id).await.unwrap()
        })
    }

    /// `run(runId)`, which goes on whether or not it is awaited.
    fn drive(&self, run_id: &str) -> Promise<RunState> {
        let (orchestrator, run_id) = (self.orchestrator().clone(), run_id.to_owned());
        Promise::start(async move { orchestrator.run(&run_id).await.unwrap() })
    }

    /// Several runs of a workflow at once.
    async fn fan_out(&self, workflow_id: &str, runs: usize) -> Vec<RunState> {
        all((0..runs).map(|_| self.start(workflow_id)).collect()).await
    }

    fn view(&self) -> SessionSlotsView {
        self.orchestrator().session_slots.view()
    }

    fn in_use(&self) -> i64 {
        self.view().in_use.total
    }

    /// Until every slot is back and no step waits for one.
    async fn idle(&self) {
        until(|| self.in_use() == 0 && self.view().queued == 0).await;
    }

    /// Why the steps of these runs waited for a slot.
    async fn waits(&self, runs: &[RunState]) -> Vec<String> {
        let mut waits = Vec::new();
        for state in runs {
            for waiting in payloads(&self.engine, &state.run.id, OrreryEventType::StepWaiting).await {
                if waiting["on"] == "agent-slot" {
                    waits.push(waiting["detail"].as_str().unwrap().to_owned());
                }
            }
        }
        waits
    }

    /// The runs that the steps of this one started.
    async fn children(&self, state: &RunState) -> Vec<RunState> {
        let mut children = Vec::new();
        for id in state.steps.values().flat_map(|step| &step.child_run_ids) {
            children.push(self.orchestrator().get_state(id).await.unwrap());
        }
        children
    }

    async fn cancel(&self, run_id: &str, reason: &str) {
        let cancelled = self
            .orchestrator()
            .cancel(run_id, Some(reason.to_owned()), None, None)
            .await;
        cancelled.unwrap();
    }
}

/// `Promise.all`
async fn all(runs: Vec<Promise<RunState>>) -> Vec<RunState> {
    let mut done = Vec::new();
    for run in runs {
        done.push(run.await);
    }
    done
}

#[track_caller]
fn assert_all_completed(runs: &[RunState], wanted: usize) {
    assert_eq!(runs.len(), wanted);
    for state in runs {
        assert_completed(state);
    }
}

/// `new Set(reasons)`, which must be this one reason, given at least once.
#[track_caller]
fn assert_only(reasons: &[String], wanted: &str) {
    assert!(!reasons.is_empty());
    for reason in reasons {
        assert_eq!(reason, wanted);
    }
}

/// A turn that lasts until the gate opens.
fn gate() -> (Turn, Resolver<()>) {
    let (opened, open) = Promise::<()>::with_resolver();
    let turn: Turn = Rc::new(move |_| Box::pin(opened.clone()));
    (turn, open)
}

/// The first turn lasts until the gate opens. The others end at once.
fn first_gated() -> (Turn, Resolver<()>) {
    let (opened, open) = Promise::<()>::with_resolver();
    let turns = Cell::new(0);
    let turn: Turn = Rc::new(move |_| {
        turns.set(turns.get() + 1);
        let first = (turns.get() == 1).then(|| opened.clone());
        Box::pin(async move {
            if let Some(opened) = first {
                opened.await;
            }
        })
    });
    (turn, open)
}

#[track_caller]
fn assert_failed_with(state: &RunState, code: &str, parts: &[&str]) {
    assert_eq!(state.run.status, RunStatus::Failed);
    let error = state.run.error.as_ref().unwrap();
    assert_eq!(error.code, code, "{error:?}");
    for part in parts {
        assert!(error.message.contains(part), "{}\nhas no {part}", error.message);
    }
}

/// `JSON.stringify(run)` has this in it, and the run failed.
#[track_caller]
fn assert_failed_saying(state: &RunState, part: &str) {
    assert_eq!(state.run.status, RunStatus::Failed);
    let run = stringify(&to_value(&state.run));
    assert!(run.contains(part), "{run}\nhas no {part}");
}

const NO_CAPS: &str = r#"{
    "limits": { "agents": {}, "hosts": {} },
    "inUse": { "total": 0, "agents": {}, "hosts": {}, "remotes": {} },
    "queued": 0,
    "teardownUnconfirmed": 0
}"#;

#[test]
fn changes_nothing_with_no_limits_configured() {
    local_paused(async {
        let fake = fake(Setup::new(json!([{ "id": "a" }])));
        let runs = fake.fan_out("one-a", 6).await;
        assert_all_completed(&runs, 6);
        assert_eq!(fake.machine.peak(), 6);
        assert_eq!(fake.waits(&runs).await, Vec::<String>::new());
        assert_eq!(to_value(&fake.view()), orrery_js::json::parse(NO_CAPS).unwrap());
    });
}

#[test]
fn never_exceeds_the_daemon_cap_and_a_waiting_step_says_why() {
    local_paused(async {
        let fake = fake(Setup::capped(json!([{ "id": "a" }]), 2));
        let runs = fake.fan_out("one-a", 6).await;
        assert_all_completed(&runs, 6);
        assert_eq!(fake.machine.peak(), 2);
        let reasons = fake.waits(&runs).await;
        assert_only(&reasons, "waiting for an agent slot: 2 of 2 in use on this daemon");
        assert_includes(
            &fake.view(),
            json!({ "limits": { "maxAgentSessions": 2 }, "inUse": { "total": 0 } }),
        );
    });
}

/// An agent that hands its steps to this remote daemon.
fn delegating(id: &str, profile: &str) -> Json {
    json!({ "id": id, "profile": profile, "type": "orrery-daemon", "command": "", "workflow": "remote-task" })
}

#[test]
fn never_opens_more_delegated_sessions_to_a_remote_than_its_cap_and_an_uncapped_remote_is_unlimited() {
    local_paused(async {
        let fake = fake(Setup {
            remote_caps: &[("box-a", 2)],
            ..Setup::new(json!([delegating("to-a", "box-a"), delegating("to-b", "box-b")]))
        });
        let capped = fake.fan_out("one-to-a", 5).await;
        assert_all_completed(&capped, 5);
        assert_eq!(fake.machine.peak_of("to-a"), 2);
        assert_only(
            &fake.waits(&capped).await,
            "waiting for an agent slot: 2 of 2 in use on remote box-a (its limits.maxAgentSessions)",
        );
        let open = fake.fan_out("one-to-b", 5).await;
        assert_all_completed(&open, 5);
        assert_eq!(fake.machine.peak_of("to-b"), 5);
    });
}

#[test]
fn keeps_a_queued_delegated_step_on_the_remote_its_run_is_bound_to_when_the_agent_is_repointed() {
    local_paused(async {
        let (turn, release_first) = first_gated();
        let fake = fake(Setup {
            remote_caps: &[("box-a", 1)],
            turn: Some(turn),
            ..Setup::new(json!([delegating("to-a", "box-a")]))
        });
        let holding = fake.start("one-to-a");
        until(|| fake.in_use() == 1).await;
        let queued = fake.start("one-to-a");
        until(|| fake.view().queued == 1).await;
        // A config apply repoints the agent at uncapped box-b. The queued step's run still goes to
        // box-a, so it is still counted against, and waits for, box-a's cap.
        let mut repointed = delegating("to-a", "box-b");
        repointed["command"] = json!("unused");
        fake.orchestrator().agents.add_agent(agent(&repointed)).unwrap();
        fake.orchestrator().session_slots.pump();
        settle().await;
        assert_includes(&fake.view(), json!({ "queued": 1, "inUse": { "total": 1 } }));
        release_first.resolve(());
        assert_completed(&holding.await);
        assert_completed(&queued.await);
        assert_eq!(fake.machine.peak_of("to-a"), 1);
    });
}

#[test]
fn holds_mixed_daemon_agent_and_host_caps_at_once() {
    local_paused(async {
        let agents = json!([
            { "id": "a", "maxSessions": 1 },
            { "id": "b", "hostId": "box-b" },
            { "id": "c", "hostId": "box-b" },
            { "id": "d" },
        ]);
        let fake = fake(Setup {
            hosts: vec![("local", None), ("box-b", Some(2))],
            ..Setup::capped(agents, 4)
        });
        let agents = ["a", "a", "a", "b", "b", "c", "c", "d", "d", "d"];
        let runs = agents.iter().map(|agent| fake.start(&format!("one-{agent}")));
        assert_all_completed(&all(runs.collect()).await, 10);
        assert_eq!(fake.machine.peak_of("a"), 1);
        assert!(fake.machine.peak.borrow().hosts["box-b"] <= 2);
        assert!(fake.machine.peak() <= 4);
        assert_eq!(
            to_value(&fake.view().limits),
            json!({ "maxAgentSessions": 4, "agents": { "a": 1 }, "hosts": { "box-b": 2 } })
        );
    });
}

#[test]
fn cancelling_a_waiting_step_releases_it_without_leaking_a_slot() {
    local_paused(async {
        let (turn, finish) = gate();
        let fake = fake(Setup {
            turn: Some(turn),
            ..Setup::capped(json!([{ "id": "a" }]), 1)
        });
        let first = fake.start("one-a");
        // Which of two runs asks for the slot first is the scheduler's choice here.
        until(|| fake.view().in_use.total == 1).await;
        let second_id = fake.engine.open("one-a").await;
        let second = fake.drive(&second_id);
        until(|| fake.view().queued == 1).await;
        let state = fake.orchestrator().get_state(&second_id).await.unwrap();
        let reason = "waiting for an agent slot: 1 of 1 in use on this daemon";
        assert_includes(
            &state.steps[0],
            json!({ "status": "waiting", "waitingOn": "agent-slot", "waitingDetail": reason }),
        );
        // What `orrery plan explain` and `schedule.explain` append for a dispatched item's run.
        let explained = fake.orchestrator().plan.agent_slot_waits(&second_id).await;
        assert_eq!(explained, [format!("work: {reason}")]);
        fake.cancel(&second_id, "not now").await;
        assert_eq!(second.await.run.status, RunStatus::Cancelled);
        assert_includes(&fake.view(), json!({ "inUse": { "total": 1 }, "queued": 0 }));
        finish.resolve(());
        assert_completed(&first.await);
        assert_eq!(fake.in_use(), 0);
    });
}

#[test]
fn a_failed_session_open_returns_its_slot() {
    local_paused(async {
        let refused = OrreryError::new(ErrorCode::AgentTransport, "spawn refused");
        let fake = fake(Setup {
            open_fails: Some(Box::new(move |_, n| (n == 1).then(|| refused.clone()))),
            ..Setup::capped(json!([{ "id": "a" }]), 1)
        });
        assert_eq!(fake.start("one-a").await.run.status, RunStatus::Failed);
        assert_eq!(fake.in_use(), 0);
        // With the slot leaked this would wait for ever.
        assert_completed(&fake.start("one-a").await);
    });
}

#[test]
fn a_per_run_session_holds_one_slot_for_the_run_and_returns_it_when_the_run_ends() {
    local_paused(async {
        let fake = fake(Setup {
            workflows: &[r#"
id: two
name: two
start: work
nodes:
  work: { type: agent, agent: a, prompt: "go" }
  next: { type: agent, agent: a, prompt: "again" }
  done: { type: end }
edges: [{ from: work, to: next }, { from: next, to: done }]
"#],
            ..Setup::capped(json!([{ "id": "a", "sessionMode": "per-run" }]), 1)
        });
        assert_completed(&fake.start("two").await);
        // The second step reused the pooled session and its slot.
        assert_eq!(*fake.machine.opened.borrow(), ["a"]);
        assert_eq!(fake.in_use(), 0);
    });
}

fn holds_the_slot_until_the_process_is_gone(process: Process) {
    local_paused(async {
        let fake = fake(Setup {
            process,
            ..Setup::capped(json!([{ "id": "a" }]), 1)
        });
        all(vec![fake.start("one-a"), fake.start("one-a")]).await;
        assert_eq!(*fake.machine.opened.borrow(), ["a", "a"]);
        // `peak` counts live processes, which end only as `terminated` settles. A queued open that
        // started on `closed` alone would have overlapped the first one's cleanup.
        assert_eq!(fake.machine.peak(), 1);
        until(|| fake.in_use() == 0).await;
    });
}

#[test]
fn holds_the_slot_of_a_close_whose_cleanup_outlives_the_connection() {
    holds_the_slot_until_the_process_is_gone(Process {
        cleanup_ms: 40,
        ..Process::default()
    });
}

#[test]
fn holds_the_slot_of_a_close_that_fails_before_the_process_exits() {
    holds_the_slot_until_the_process_is_gone(Process {
        cleanup_ms: 40,
        close_fails: true,
        ..Process::default()
    });
}

#[test]
fn holds_the_slot_of_an_agent_whose_connection_drops_in_its_turn() {
    holds_the_slot_until_the_process_is_gone(Process {
        cleanup_ms: 40,
        crash: Some(1),
        ..Process::default()
    });
}

/// A step of `a`, then one of `b`.
const BOTH: &str = r#"
id: both
name: both
start: first
nodes:
  first: { type: agent, agent: a, prompt: "go" }
  second: { type: agent, agent: b, prompt: "go" }
  done: { type: end }
edges: [{ from: first, to: second }, { from: second, to: done }]
"#;

/// A step of `a`, then a run of `one-b`.
const NESTED: &str = r#"
id: nested
name: nested
start: first
nodes:
  first: { type: agent, agent: a, prompt: "go" }
  child: { type: subworkflow, workflow: one-b }
  done: { type: end }
edges: [{ from: first, to: child }, { from: child, to: done }]
"#;

#[test]
fn fails_a_wait_no_release_can_end() {
    local_paused(async {
        let agents = json!([{ "id": "a", "sessionMode": "per-run" }, { "id": "b", "sessionMode": "per-run" }]);
        let fake = fake(Setup {
            workflows: &[BOTH],
            ..Setup::capped(agents, 1)
        });
        let held = "all held by per-run sessions of this same run (a)";
        let run = fake.start("both").await;
        assert_failed_with(&run, "CONFIG_INVALID", &["1 of 1 in use on this daemon", held]);
        assert_eq!(*fake.machine.opened.borrow(), ["a"]);
        fake.idle().await;
    });
}

#[test]
fn reports_a_childs_wait_on_its_parents_per_run_slot_as_possibly_stuck_and_ends_it_at_agent_slot_wait_ms() {
    local_paused(async {
        let fake = fake(Setup {
            agent_slot_wait_ms: Some(100),
            workflows: &[NESTED],
            ..Setup::capped(json!([{ "id": "a", "sessionMode": "per-run" }, { "id": "b" }]), 1)
        });
        let run = fake.start("nested").await;
        assert_eq!(run.run.status, RunStatus::Failed);
        let child = fake.children(&run).await.remove(0);
        assert_failed_with(
            &child,
            "STEP_TIMEOUT",
            &[
                "no agent slot within 100ms (limits.agentSlotWaitMs)",
                "it may never be granted: the slots are held by per-run sessions (a)",
            ],
        );
        assert_eq!(
            fake.waits(&[child]).await,
            [
                "waiting for an agent slot: 1 of 1 in use on this daemon; it may never be granted: the slots are held by \
              per-run sessions (a) of runs that are themselves waiting on this queue"
            ]
        );
        fake.idle().await;
    });
}

/// The first turns of both parents finish only once both are under way, so each parent holds its
/// per-run slot before either child asks for one. Without this, a parent that got through its first
/// step before the other opened its session could take the free slot for its own child and finish,
/// which is a valid schedule but not the cycle under test.
fn both_first_turns() -> Turn {
    let (both, release) = Promise::<()>::with_resolver();
    let started = Cell::new(0);
    Rc::new(move |agent| {
        if agent != "a" {
            return Box::pin(sleep(Duration::from_millis(15)));
        }
        started.set(started.get() + 1);
        if started.get() == 2 {
            release.resolve(());
        }
        Box::pin(both.clone())
    })
}

#[test]
fn bounds_a_cycle_across_unrelated_runs_by_agent_slot_wait_ms_and_leaves_the_same_runs_alone_when_the_cap_fits() {
    local_paused(async {
        let agents = json!([{ "id": "a", "sessionMode": "per-run" }, { "id": "b" }]);
        // Each parent pins one of the two slots and its child needs one: neither can ever end. A
        // failed parent's process outlives its close by more than the wait, so a child whose wait
        // was delayed cannot take the slot that the other parent's failure frees.
        let stuck = fake(Setup {
            agent_slot_wait_ms: Some(100),
            workflows: &[NESTED],
            turn: Some(both_first_turns()),
            process: Process {
                cleanup_ms: 400,
                ..Process::default()
            },
            ..Setup::capped(agents.clone(), 2)
        });
        for run in stuck.fan_out("nested", 2).await {
            assert_eq!(run.run.status, RunStatus::Failed);
            let child = &stuck.children(&run).await[0];
            assert_includes(&child.run.error, json!({ "code": "STEP_TIMEOUT" }));
        }
        assert_eq!(*stuck.machine.opened.borrow(), ["a", "a"]);
        stuck.idle().await;
        // One more slot and the same two runs drain on their own.
        let fits = fake(Setup {
            agent_slot_wait_ms: Some(100),
            workflows: &[NESTED],
            turn: Some(both_first_turns()),
            ..Setup::capped(agents, 3)
        });
        assert_all_completed(&fits.fan_out("nested", 2).await, 2);
    });
}

/// The first open fails, and the process it started outlives the failure by 40 ms.
fn failing_startup(failure: OrreryError) -> OpenFails {
    Box::new(move |machine, n| {
        if n != 1 {
            return None;
        }
        machine.bump("a", "local", 1);
        let machine = machine.clone();
        let exited = Promise::spawn(async move {
            sleep(Duration::from_millis(40)).await;
            machine.bump("a", "local", -1);
            Ok(())
        });
        Some(with_startup_termination(failure.clone(), exited))
    })
}

#[test]
fn a_failed_open_whose_cleanup_could_not_confirm_the_exit_keeps_its_slot_until_the_process_exits() {
    local_paused(async {
        let failure = OrreryError::new(ErrorCode::AgentProtocol, "handshake failed")
            .with_details(json!({ "cleanup": { "details": { "cleanupIncomplete": true } } }));
        let fake = fake(Setup {
            open_fails: Some(failing_startup(failure)),
            ..Setup::capped(json!([{ "id": "a" }]), 1)
        });
        let mut runs = fake.fan_out("one-a", 2).await;
        runs.sort_by_key(|state| state.run.status == RunStatus::Failed);
        assert_completed(&runs[0]);
        assert_eq!(runs[1].run.status, RunStatus::Failed);
        assert_eq!(fake.machine.peak(), 1);
        until(|| fake.in_use() == 0).await;
    });
}

/// Cancels the run at the last event its granted step appends before the open.
struct CancelsBeforeOpen {
    inner: Rc<dyn EventStore>,
    /// Set once the run is known.
    cancelling: RefCell<Option<(Rc<Orchestrator>, String)>>,
    saw_slot_wait: Cell<bool>,
}

#[async_trait(?Send)]
impl EventStore for CancelsBeforeOpen {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let cancelling = self.cancelling.borrow().clone();
        if let (Some((orchestrator, run_id)), OrreryEventPayload::StepWaiting(waiting)) = (cancelling, &input.payload)
            && input.run_id == run_id
        {
            if waiting.on == "agent-slot" {
                self.saw_slot_wait.set(true);
            } else if self.saw_slot_wait.get() {
                spawn(async move {
                    let reason = Some("changed my mind".to_owned());
                    orchestrator.cancel(&run_id, reason, None, None).await.unwrap();
                });
                sleep(Duration::from_millis(20)).await;
            }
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

#[test]
fn a_cancel_after_the_queue_grants_the_slot_but_before_the_open_spawns_nothing() {
    local_paused(async {
        let (turn, finish) = gate();
        let setup = Setup {
            turn: Some(turn),
            ..Setup::capped(json!([{ "id": "a" }]), 1)
        };
        let mut wrapped = None;
        let fake = fake_with(setup, |options| {
            let events = Rc::new(CancelsBeforeOpen {
                inner: options.stores.events.clone(),
                cancelling: RefCell::default(),
                saw_slot_wait: Cell::new(false),
            });
            options.stores.events = events.clone();
            wrapped = Some(events);
        });
        let events = wrapped.unwrap();
        let holder = fake.start("one-a");
        until(|| fake.in_use() == 1).await;
        let second_id = fake.engine.open("one-a").await;
        *events.cancelling.borrow_mut() = Some((fake.orchestrator().clone(), second_id.clone()));
        let second = fake.drive(&second_id);
        until(|| fake.view().queued == 1).await;
        finish.resolve(());
        assert_completed(&holder.await);
        assert_eq!(second.await.run.status, RunStatus::Cancelled);
        assert!(events.saw_slot_wait.get());
        assert_eq!(*fake.machine.opened.borrow(), ["a"]);
        until(|| fake.in_use() == 0).await;
        events.cancelling.take();
    });
}

#[test]
fn does_not_fail_a_branch_that_a_join_any_parallel_can_still_finish_without() {
    local_paused(async {
        let fake = fake(Setup {
            workflows: &[
                "
id: noop
name: noop
start: mark
nodes:
  mark: { type: set, vars: { quick: true } }
  done: { type: end }
edges: [{ from: mark, to: done }]
",
                r#"
id: race
name: race
start: first
nodes:
  first: { type: agent, agent: a, prompt: "go" }
  fan:
    type: parallel
    join: any
    branches:
      slow: { workflow: one-b }
      quick: { workflow: noop }
  done: { type: end }
edges: [{ from: first, to: fan }, { from: fan, to: done }]
"#,
            ],
            ..Setup::capped(json!([{ "id": "a", "sessionMode": "per-run" }, { "id": "b" }]), 1)
        });
        let run = fake.start("race").await;
        assert_completed(&run);
        // The branch waiting behind its parent's per-run slot was cancelled by the join, not failed as
        // impossible: its ancestor could, and did, finish another way.
        let children = fake.children(&run).await;
        for child in &children {
            assert_ne!(
                child.run.error.as_ref().map(|error| error.code.as_str()),
                Some("CONFIG_INVALID")
            );
        }
        let mut statuses: Vec<_> = children.iter().map(|child| child.run.status.as_str()).collect();
        statuses.sort_unstable();
        assert_eq!(statuses, ["cancelled", "completed"]);
        fake.idle().await;
    });
}

#[test]
fn waits_for_a_same_run_per_run_slot_that_is_already_closing_instead_of_failing() {
    local_paused(async {
        let agents = json!([{ "id": "a", "sessionMode": "per-run" }, { "id": "b", "sessionMode": "per-run" }]);
        let fake = fake(Setup {
            workflows: &[BOTH],
            // The connection of agent a drops as its turn ends. Its process takes 40 ms to go.
            process: Process {
                cleanup_ms: 40,
                drop_after_turn: Some("a"),
                ..Process::default()
            },
            ..Setup::capped(agents, 1)
        });
        assert_completed(&fake.start("both").await);
        assert_eq!(fake.machine.peak(), 1);
    });
}

#[test]
fn keeps_a_slot_whose_process_exit_cannot_be_observed_and_reports_it() {
    local_paused(async {
        let fake = fake(Setup {
            process: Process {
                exit_unobservable: true,
                ..Process::default()
            },
            ..Setup::capped(json!([{ "id": "a" }]), 1)
        });
        assert_completed(&fake.start("one-a").await);
        until(|| fake.in_use() == 1 && fake.view().teardown_unconfirmed == 1).await;
        // The next open does not start beside a process that may still be running.
        let second_id = fake.engine.open("one-a").await;
        let second = fake.drive(&second_id);
        until(|| fake.view().queued == 1).await;
        fake.cancel(&second_id, "operator").await;
        assert_eq!(second.await.run.status, RunStatus::Cancelled);
        assert_eq!(*fake.machine.opened.borrow(), ["a"]);
    });
}

#[test]
fn a_same_run_retry_after_a_failed_startup_waits_for_the_old_process_instead_of_failing() {
    local_paused(async {
        let failure = OrreryError::new(ErrorCode::AgentProtocol, "handshake failed");
        let fake = fake(Setup {
            workflows: &[r#"
id: retry
name: retry
start: work
nodes:
  work: { type: agent, agent: a, prompt: "go", maxAttempts: 2 }
  done: { type: end }
edges: [{ from: work, to: done }]
"#],
            open_fails: Some(failing_startup(failure)),
            ..Setup::capped(json!([{ "id": "a", "sessionMode": "per-run" }]), 1)
        });
        assert_completed(&fake.start("retry").await);
        assert_eq!(*fake.machine.opened.borrow(), ["a"]);
        assert_eq!(fake.machine.peak(), 1);
    });
}

#[test]
fn keeps_a_failed_opens_slot_when_its_process_exit_cannot_be_observed() {
    local_paused(async {
        let fake = fake(Setup {
            open_fails: Some(Box::new(|_, n| {
                let failure = OrreryError::new(ErrorCode::AgentProtocol, "handshake failed");
                let unobservable = Promise::resolved(Err::<(), _>(OrreryError::plain("exit unobservable")));
                (n == 1).then(|| with_startup_termination(failure, unobservable))
            })),
            ..Setup::capped(json!([{ "id": "a" }]), 1)
        });
        assert_eq!(fake.start("one-a").await.run.status, RunStatus::Failed);
        until(|| fake.in_use() == 1 && fake.view().teardown_unconfirmed == 1).await;
    });
}

#[test]
fn still_queues_when_the_per_run_sessions_in_the_way_belong_to_other_runs() {
    local_paused(async {
        let (opened, finish) = Promise::<()>::with_resolver();
        let turn: Turn = Rc::new(move |agent| {
            let wait = (agent == "a").then(|| opened.clone());
            Box::pin(async move {
                if let Some(opened) = wait {
                    opened.await;
                }
            })
        });
        let fake = fake(Setup {
            turn: Some(turn),
            ..Setup::capped(json!([{ "id": "a", "sessionMode": "per-run" }, { "id": "b" }]), 1)
        });
        let holder = fake.start("one-a");
        until(|| fake.in_use() == 1).await;
        let waiter = fake.start("one-b");
        until(|| fake.view().queued == 1).await;
        finish.resolve(());
        assert_completed(&holder.await);
        assert_completed(&waiter.await);
    });
}

#[test]
fn a_crashed_session_returns_its_slot() {
    local_paused(async {
        let slots = SessionSlots::default();
        // The orchestrator releases on `session.closed`. Model that wiring directly.
        let one = || SessionSlotCaps {
            daemon: Some(1),
            ..SessionSlotCaps::default()
        };
        let slot = slots.try_acquire(&SessionSlotRequest::new("a", "local", one)).unwrap();
        let (closed, crash) = Promise::<()>::with_resolver();
        spawn(async move {
            closed.await;
            slot.release();
        });
        crash.resolve(());
        settle().await;
        assert_eq!(slots.view().in_use.total, 0);
    });
}

// the agents of a process that stops (#2656), which TypeScript tries with the whole daemon in
// packages/app/test/daemon-owner-lost.test.ts

/// The run is refused to whoever waits for it, and its log ends where it stood.
async fn assert_left_where_it_stands(fake: &Fake, run_id: &str, driven: Promise<Result<RunState>>, before: &[&str]) {
    assert_eq!(*driven.await.unwrap_err().code(), ErrorCode::RunState);
    assert_eq!(fake.engine.types(run_id).await, before);
    assert_eq!(before.last(), Some(&"agent.turn.started"));
}

/// `run(runId)`, whose refusal the test looks at.
fn attach(fake: &Fake, run_id: &str) -> Promise<Result<RunState>> {
    let (orchestrator, run_id) = (fake.orchestrator().clone(), run_id.to_owned());
    Promise::start(async move { orchestrator.run(&run_id).await })
}

#[test]
fn closes_every_open_session_when_the_process_stops_and_records_nothing_of_it() {
    local_paused(async {
        let (turn, _open) = gate();
        let agents = json!([{ "id": "a", "sessionMode": "per-run" }, { "id": "b" }]);
        let fake = fake(Setup {
            turn: Some(turn),
            process: Process {
                cleanup_ms: 100,
                close_fails: true,
                ..Process::default()
            },
            ..Setup::new(agents)
        });
        let mut runs = Vec::new();
        for workflow_id in ["one-a", "one-b"] {
            let run_id = fake.engine.open(workflow_id).await;
            runs.push((attach(&fake, &run_id), run_id));
        }
        sleep(Duration::from_millis(50)).await;
        assert_eq!(fake.machine.live.borrow().total, 2);
        let mut before = Vec::new();
        for (_, run_id) in &runs {
            before.push(fake.engine.types(run_id).await);
        }
        fake.orchestrator().halt();
        sleep(Duration::from_millis(200)).await;
        assert_eq!(fake.machine.live.borrow().total, 0);
        for ((driven, run_id), before) in runs.into_iter().zip(&before) {
            assert_left_where_it_stands(&fake, &run_id, driven, before).await;
        }
    });
}

#[test]
fn closes_a_session_that_opens_after_the_process_began_to_stop() {
    local_paused(async {
        let stop = Rc::<RefCell<Option<Rc<Orchestrator>>>>::default();
        let stopping = stop.clone();
        let fake = fake(Setup {
            // As the agent starts, which it does without a failure.
            open_fails: Some(Box::new(move |_, _| {
                stopping.take().unwrap().halt();
                None
            })),
            ..Setup::new(json!([{ "id": "a" }]))
        });
        stop.replace(Some(fake.orchestrator().clone()));
        let run_id = fake.engine.open("one-a").await;
        let driven = attach(&fake, &run_id);
        assert_eq!(*driven.await.unwrap_err().code(), ErrorCode::RunState);
        sleep(Duration::from_millis(50)).await;
        assert_eq!(*fake.machine.opened.borrow(), ["a"]);
        assert_eq!(fake.machine.live.borrow().total, 0);
        let types = fake.engine.types(&run_id).await;
        assert!(!types.contains(&"agent.session.opened"), "{types:?}");
    });
}

mod configuration {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn leaves_every_cap_out_by_default_and_rejects_non_positive_caps() {
        let config = parse_orrery_config(&json!({ "agents": [{ "id": "a", "command": "x" }] })).unwrap();
        assert!(config.limits.is_none());
        assert_eq!(config.agents[0].max_sessions, None);
        assert_eq!(to_value(&config.hosts[0]).get("maxSessions"), None);
        for refused in [
            json!({ "limits": { "maxAgentSessions": 0 } }),
            json!({ "agents": [{ "id": "a", "command": "x", "maxSessions": -1 }] }),
            json!({ "hosts": [{ "id": "h", "type": "ssh", "host": "h", "maxSessions": 1.5 }] }),
        ] {
            assert!(parse_orrery_config(&refused).is_err(), "{refused}");
        }
        let set = parse_orrery_config(&json!({
            "limits": { "maxAgentSessions": 4 },
            "hosts": [{ "id": "h", "type": "ssh", "host": "h", "maxSessions": 2 }],
            "agents": [{ "id": "a", "command": "x", "maxSessions": 1 }],
        }))
        .unwrap();
        assert_eq!(set.limits.unwrap().max_agent_sessions, Some(4));
        assert_eq!(set.hosts.len(), 1);
        assert_includes(&set.hosts[0], json!({ "maxSessions": 2 }));
        assert_eq!(set.agents.len(), 1);
        assert_eq!(set.agents[0].max_sessions, Some(1));
    }

    #[test]
    fn records_the_wait_detail_on_the_step_and_clears_it_when_the_step_moves_on() {
        let event = |seq: i64, r#type: &str, payload: Json| {
            let at = "2026-11-22T00:00:00.000Z";
            let id = format!("e{seq}");
            json!({ "runId": "run_1", "at": at, "id": id, "seq": seq, "type": r#type, "payload": payload })
        };
        let workspace = json!({ "hostId": "local", "cwd": "/work" });
        let created = json!({ "workflowId": "w", "workflowVersion": "1", "workspace": workspace, "vars": {} });
        let scheduled = json!({ "stepRunId": "s1", "nodeId": "n", "nodeType": "agent", "attempt": 1 });
        let waiting = json!({ "stepRunId": "s1", "on": "agent-slot", "detail": "full" });
        let events: Vec<OrreryEvent> = from_value(json!([
            event(1, "run.created", created),
            event(2, "step.scheduled", scheduled),
            event(3, "step.waiting", waiting),
            event(4, "step.waiting", json!({ "stepRunId": "s1", "on": "agent-turn" })),
        ]))
        .unwrap();
        let state = reduce_run(&events[..3]).unwrap();
        assert_includes(
            &state.steps["s1"],
            json!({ "waitingOn": "agent-slot", "waitingDetail": "full" }),
        );
        let moved = reduce_run(&events).unwrap();
        assert_includes(&moved.steps["s1"], json!({ "waitingOn": "agent-turn" }));
        assert_eq!(moved.steps["s1"].waiting_detail, None);
    }
}

/// Pools of remote daemons (#1237), through the orchestrator.
mod pools {
    use pretty_assertions::assert_eq;

    use super::*;

    fn on() -> OnlyFeatures {
        only_features(&["tailnet-hosts"])
    }

    /// The agent `worker`, whose steps go to the members of `builders`.
    fn worker() -> Json {
        json!([{
            "id": "worker",
            "type": "orrery-daemon",
            "command": "",
            "workflow": "remote-task",
            "pool": "builders",
        }])
    }

    /// `box-a` and `box-b`, of which these are draining.
    fn builders(draining: &[&str]) -> RemotePoolSpec {
        let remotes = ["box-a", "box-b"].map(str::to_owned).to_vec();
        let draining: Vec<_> = draining.iter().map(|member| (*member).to_owned()).collect();
        RemotePoolSpec {
            draining: (!draining.is_empty()).then_some(draining),
            ..RemotePoolSpec::new("builders".to_owned(), remotes)
        }
    }

    /// The configured pools, which a test may change as it goes.
    type Pools = Rc<RefCell<Vec<RemotePoolSpec>>>;

    fn pools(draining: &[&str]) -> Pools {
        Rc::new(RefCell::new(vec![builders(draining)]))
    }

    /// Pools that become `draining` when the returned function is called.
    fn draining_later(draining: &'static [&'static str]) -> (Pools, impl Fn()) {
        let current = pools(&[]);
        let changed = current.clone();
        (current, move || *changed.borrow_mut() = vec![builders(draining)])
    }

    fn pooled(setup: Setup, pools: &Pools) -> Fake {
        let pools = pools.clone();
        fake_with(setup, |options| {
            options.remote_pools = Some(Rc::new(move || Some(pools.borrow().clone())));
        })
    }

    /// The same, where an earlier attempt already sent every delegation to `member`.
    fn bound(setup: Setup, pools: &Pools, member: &'static str) -> Fake {
        let pools = pools.clone();
        fake_with(setup, |options| {
            options.remote_pools = Some(Rc::new(move || Some(pools.borrow().clone())));
            options.delegated_member = Some(Rc::new(move |_, _| Ok(Some(member.to_owned()))));
        })
    }

    /// `{ profile, pool }` of an open that picked this member.
    fn picked(member: &str) -> (Option<String>, Option<String>) {
        (Some(member.to_owned()), Some("builders".to_owned()))
    }

    /// `{ profile, pool }` of an open that picked nothing.
    fn direct(member: &str) -> (Option<String>, Option<String>) {
        (Some(member.to_owned()), None)
    }

    fn refused_by(member: &str, reason: &str) -> OrreryError {
        let message = format!("SSH to remote {member} was refused");
        OrreryError::new(ErrorCode::DelegationRefused, message)
            .with_details(json!({ "reason": reason, "profile": member }))
    }

    /// The opens on `box-a` fail with this.
    fn box_a_fails(error: OrreryError) -> Option<OpenFailsFor> {
        Some(Box::new(move |agent| {
            (agent.profile.as_deref() == Some("box-a")).then(|| error.clone())
        }))
    }

    #[test]
    fn spreads_a_pool_agents_steps_over_the_members_with_room_and_opens_each_on_its_member() {
        let _on = on();
        local_paused(async {
            let (turn, release) = gate();
            let setup = Setup {
                remote_caps: &[("box-a", 1), ("box-b", 1)],
                turn: Some(turn),
                ..Setup::new(worker())
            };
            let fake = pooled(setup, &pools(&[]));
            let runs = (0..3).map(|_| fake.start("one-worker")).collect();
            until(|| fake.machine.specs.borrow().len() == 2).await;
            assert_eq!(fake.view().queued, 1);
            assert_eq!(*fake.machine.specs.borrow(), [direct("box-a"), direct("box-b")]);
            release.resolve(());
            assert_all_completed(&all(runs).await, 3);
            assert_eq!(fake.machine.specs.borrow().len(), 3);
            assert_eq!(fake.machine.peak_of("worker"), 2);
        });
    }

    #[test]
    fn sends_a_delegation_an_earlier_attempt_already_sent_back_to_that_member_only() {
        let _on = on();
        local_paused(async {
            let asked = Rc::<RefCell<Vec<(String, String)>>>::default();
            let asking = asked.clone();
            let fake = fake_with(Setup::new(worker()), |options| {
                options.remote_pools = Some(Rc::new(|| Some(vec![builders(&[])])));
                options.delegated_member = Some(Rc::new(move |run_id, delegation_id| {
                    asking.borrow_mut().push((run_id.to_owned(), delegation_id.to_owned()));
                    Ok(Some("box-b".to_owned()))
                }));
            });
            let state = fake.start("one-worker").await;
            assert_completed(&state);
            assert_eq!(fake.machine.profiles(), ["box-b"]);
            // Not opened as a pool pick: the member is not asked for the workflow again, so a workflow
            // removed from its catalog after admission cannot block recovering the run.
            assert_eq!(*fake.machine.attempts.borrow(), [direct("box-b")]);
            let asked = asked.borrow();
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0].0, state.run.id);
        });
    }

    #[test]
    fn waits_for_a_bound_retrys_member_as_for_a_profile_remote_even_when_another_member_is_free() {
        let _on = on();
        local_paused(async {
            let (turn, release) = first_gated();
            let mut agents = worker();
            agents.as_array_mut().unwrap().push(delegating("to-b", "box-b"));
            let setup = Setup {
                remote_caps: &[("box-a", 1), ("box-b", 1)],
                turn: Some(turn),
                ..Setup::new(agents)
            };
            let fake = bound(setup, &pools(&[]), "box-b");
            let holding = fake.start("one-to-b");
            until(|| fake.machine.specs.borrow().len() == 1).await;
            let retried = fake.start("one-worker");
            until(|| fake.view().queued == 1).await;
            release.resolve(());
            assert_completed(&holding.await);
            let second = retried.await;
            assert_completed(&second);
            assert_eq!(fake.machine.profiles(), ["box-b", "box-b"]);
            assert_eq!(
                fake.waits(&[second]).await,
                ["waiting for an agent slot: 1 of 1 in use on remote box-b (its limits.maxAgentSessions)"]
            );
        });
    }

    #[test]
    fn tries_the_next_member_when_one_cannot_take_the_step_at_open_and_says_which_pool_it_came_from() {
        let _on = on();
        local_paused(async {
            let setup = Setup {
                open_fails_for: box_a_fails(refused_by("box-a", "workflow")),
                ..Setup::new(worker())
            };
            let fake = pooled(setup, &pools(&[]));
            assert_completed(&fake.start("one-worker").await);
            assert_eq!(*fake.machine.attempts.borrow(), [picked("box-a"), picked("box-b")]);
            assert_eq!(fake.machine.profiles(), ["box-b"]);
            // The failed member's slot went back.
            assert_eq!(fake.in_use(), 0);
        });
    }

    #[test]
    fn fails_the_step_naming_every_member_once_none_can_take_it_trying_each_once() {
        let _on = on();
        local_paused(async {
            let setup = Setup {
                open_fails_for: Some(Box::new(|agent| {
                    Some(match agent.profile.as_deref() {
                        Some("box-a") => refused_by("box-a", "tunnel"),
                        _ => {
                            let message = "No answer from the remote daemon (hello).";
                            OrreryError::new(ErrorCode::AgentTransport, message)
                                .with_details(json!({ "profile": "box-b" }))
                        }
                    })
                })),
                ..Setup::new(worker())
            };
            let fake = pooled(setup, &pools(&[]));
            let state = fake.start("one-worker").await;
            assert_failed_saying(&state, "No member of pool builders could take this step");
            assert_eq!(fake.machine.attempted(), ["box-a", "box-b"]);
        });
    }

    #[test]
    fn never_moves_a_bound_retry_and_does_not_move_on_for_a_failure_that_is_not_the_members() {
        let _on = on();
        local_paused(async {
            let setup = Setup {
                open_fails_for: box_a_fails(refused_by("box-a", "tunnel")),
                ..Setup::new(worker())
            };
            let bound = bound(setup, &pools(&[]), "box-a");
            assert_eq!(bound.start("one-worker").await.run.status, RunStatus::Failed);
            assert_eq!(bound.machine.attempted(), ["box-a"]);

            let refused = OrreryError::new(ErrorCode::AgentProtocol, "remote refused");
            let setup = Setup {
                open_fails_for: box_a_fails(refused.with_details(json!({ "profile": "box-a" }))),
                ..Setup::new(worker())
            };
            let other = pooled(setup, &pools(&[]));
            assert_eq!(other.start("one-worker").await.run.status, RunStatus::Failed);
            assert_eq!(other.machine.attempted(), ["box-a"]);
        });
    }

    #[test]
    fn sends_no_new_step_to_a_draining_member_but_a_bound_retry_still_goes_back_to_it() {
        let _on = on();
        local_paused(async {
            let drained = pools(&["box-a"]);
            let fresh = pooled(Setup::new(worker()), &drained);
            for _ in 0..2 {
                assert_completed(&fresh.start("one-worker").await);
            }
            assert_eq!(*fresh.machine.attempts.borrow(), [picked("box-b"), picked("box-b")]);
            let bound = bound(Setup::new(worker()), &drained, "box-a");
            assert_completed(&bound.start("one-worker").await);
            // Bound, it is not a fresh pick: never moved off box-a, and not asked again for the workflow.
            assert_eq!(*bound.machine.attempts.borrow(), [direct("box-a")]);
        });
    }

    #[test]
    fn moves_a_waiting_step_off_a_member_that_starts_draining_while_the_step_running_there_finishes() {
        let _on = on();
        local_paused(async {
            let (turn, release) = gate();
            let setup = Setup {
                remote_caps: &[("box-a", 1), ("box-b", 1)],
                turn: Some(turn),
                ..Setup::new(worker())
            };
            let (current, drain) = draining_later(&["box-a"]);
            let fake = pooled(setup, &current);
            let runs = (0..3).map(|_| fake.start("one-worker")).collect();
            until(|| fake.machine.specs.borrow().len() == 2 && fake.view().queued == 1).await;
            assert_eq!(to_value(&fake.view().in_use.remotes), json!({ "box-a": 1, "box-b": 1 }));
            drain();
            fake.orchestrator().session_slots.pump();
            release.resolve(());
            assert_all_completed(&all(runs).await, 3);
            assert_eq!(fake.machine.profiles(), ["box-a", "box-b", "box-b"]);
            // The step of box-a finished, and the view shows it idle.
            assert_eq!(to_value(&fake.view().in_use.remotes), json!({}));
        });
    }

    #[test]
    fn rechecks_a_fresh_pick_once_it_is_open_and_a_member_that_began_draining_meanwhile_gets_nothing() {
        let _on = on();
        local_paused(async {
            let (current, drain) = draining_later(&["box-a"]);
            let setup = Setup {
                // The pause between the slot's grant and admission: box-a begins draining as it opens.
                open_fails_for: Some(Box::new(move |agent| {
                    if agent.profile.as_deref() == Some("box-a") {
                        drain();
                    }
                    None
                })),
                ..Setup::new(worker())
            };
            let fake = pooled(setup, &current);
            // The step goes on.
            assert_completed(&fake.start("one-worker").await);
            assert_eq!(*fake.machine.attempts.borrow(), [picked("box-a"), picked("box-b")]);
            assert_eq!(*fake.machine.admitted.borrow(), ["box-b"]);
            until(|| fake.in_use() == 0).await;
        });
    }

    #[test]
    fn refuses_the_step_when_the_pick_and_every_other_member_began_draining_before_admission() {
        let _on = on();
        local_paused(async {
            let (current, drain) = draining_later(&["box-a", "box-b"]);
            let setup = Setup {
                open_fails_for: Some(Box::new(move |_| {
                    drain();
                    None
                })),
                ..Setup::new(worker())
            };
            let fake = pooled(setup, &current);
            let state = fake.start("one-worker").await;
            assert_failed_saying(&state, "every member of pool builders is draining");
            assert_eq!(fake.machine.attempted(), ["box-a"]);
            assert_eq!(*fake.machine.admitted.borrow(), Vec::<String>::new());
        });
    }

    #[test]
    fn refuses_new_work_on_a_pick_that_began_draining_after_it_opened_right_before_admission() {
        let _on = on();
        local_paused(async {
            let (current, drain) = draining_later(&["box-a"]);
            let setup = Setup {
                before_admit: Some(Box::new(drain)),
                ..Setup::new(worker())
            };
            let fake = pooled(setup, &current);
            let state = fake.start("one-worker").await;
            assert_failed_saying(&state, "Remote box-a began draining from pool builders");
            assert_eq!(*fake.machine.admitted.borrow(), Vec::<String>::new());
        });
    }

    #[test]
    fn never_asks_a_bound_retry_whether_its_member_is_draining() {
        let _on = on();
        local_paused(async {
            let fake = bound(Setup::new(worker()), &pools(&["box-a"]), "box-a");
            assert_completed(&fake.start("one-worker").await);
            assert_eq!(*fake.machine.attempts.borrow(), [direct("box-a")]);
            // It is recovered there.
            assert_eq!(*fake.machine.admitted.borrow(), ["box-a"]);
        });
    }

    #[test]
    fn refuses_a_pool_step_whose_every_member_is_draining_before_opening_anything() {
        let _on = on();
        local_paused(async {
            let fake = pooled(Setup::new(worker()), &pools(&["box-b", "box-a"]));
            let state = fake.start("one-worker").await;
            assert_failed_saying(&state, "every member of pool builders is draining (box-a, box-b)");
            assert_eq!(fake.machine.attempts.borrow().len(), 0);
            assert_eq!(fake.view().queued, 0);
        });
    }

    #[test]
    fn does_not_fall_back_to_a_draining_member_when_the_open_fails_on_the_others() {
        let _on = on();
        local_paused(async {
            let setup = Setup {
                open_fails_for: box_a_fails(refused_by("box-a", "tunnel")),
                ..Setup::new(worker())
            };
            let fake = pooled(setup, &pools(&["box-b"]));
            let state = fake.start("one-worker").await;
            assert_failed_saying(&state, "Draining, so not tried: box-b");
            assert_eq!(fake.machine.attempted(), ["box-a"]);
        });
    }

    #[test]
    fn tells_only_a_pool_agents_open_which_pool_it_came_from() {
        let _on = on();
        local_paused(async {
            let fake = fake(Setup::new(json!([delegating("to-a", "box-a")])));
            assert_completed(&fake.start("one-to-a").await);
            assert_eq!(*fake.machine.attempts.borrow(), [direct("box-a")]);
        });
    }

    #[test]
    fn refuses_a_pool_step_before_opening_anything_while_tailnet_hosts_is_off() {
        let _off = only_features(&[]);
        local_paused(async {
            let fake = pooled(Setup::new(worker()), &pools(&[]));
            let refused = fake.start("one-worker").await;
            assert_failed_saying(&refused, "pools are not turned on here");
            assert_eq!(fake.machine.specs.borrow().len(), 0);
        });
    }

    #[test]
    fn refuses_a_pool_that_is_not_configured() {
        let _on = on();
        local_paused(async {
            let fake = pooled(Setup::new(worker()), &Pools::default());
            let refused = fake.start("one-worker").await;
            assert_failed_saying(&refused, "no pools[] entry has id builders");
            assert_eq!(fake.machine.specs.borrow().len(), 0);
        });
    }
}
