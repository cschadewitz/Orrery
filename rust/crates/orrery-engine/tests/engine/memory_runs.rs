//! Project memory in real runs: the real memory service behind the orchestrator, over one set of
//! stores. From packages/engine/test/memory-brief.e2e.test.ts, memory-search.e2e.test.ts and
//! memory-marks.e2e.test.ts, and one case of memory-consolidation.e2e.test.ts.
//!
//! Elsewhere:
//! - memory.rs has "is not offered without the opt-in, and answers off once it is turned off".
//! - orrery-memory's memory_tools.rs has what needs no run: "finds only what the run may be told: …"
//!   and "lets no handler write once its call has ended, and binds the relay once it commits".

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::slice;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, OrreryError, Promise, Resolver, Result, json, system_clock};
use orrery_contracts::agents::{
    AgentRegistry, AgentSpec, LocalMcpCallContext, LocalMcpServer, LocalMcpToolResult, OpenSessionOptions,
};
use orrery_core::features::only_features;
use orrery_core::memory::{MemorySearchResult, MemorySessionPlace, MemoryState, memory_entries, memory_session_place};
use orrery_engine::orchestrator::{MemoryBriefSource, OrchestratorOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::stringify;
use orrery_memory::{
    MEMORY_MARK_TOOL, MEMORY_PROPOSE_TOOL, MEMORY_SEARCH_SERVER, MEMORY_SEARCH_TOOL, MemoryBriefConfig,
    MemoryBriefLimits, MemoryNote, MemoryPeople, MemoryProposeCall, MemoryProposed, MemorySearchCall,
    MemorySearchQuery, MemoryService, MemoryServiceOptions, MemoryToolsOffered, MemoryToolsSource, MemoryWrite,
    MemoryWriteOwner, create_memory_service,
};
use orrery_model::{
    AgentMemoryMarked, AgentTurnStarted, MemoryEntry, MemoryEvent, MemoryEventInput, MemoryKind, MemoryPlace,
    MemoryPlaceProject, MemoryVisibility, OrreryEvent, OrreryEventPayload, RunState, WorkflowDefinition,
};
use orrery_run::model::MutationActor;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions, run_lease_resource};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::{MemoryAppendOptions, MemoryJournal, MemoryUsageLog, Stores, UniqueAppend, memory_stores};
use orrery_testkit::{TempWorkspace, local, settle, until};

use crate::sessions::{Sessions, assert_completed, end_turn, said, session};
use crate::support::{Engine, step, workflow};

const WORKSPACE: &str = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const OWNER: &str = "local-owner";

/// The secrets that each agent's session reads. The run redacts them from then on. The second is
/// shorter than what stands in its place.
const SECRET: &str = "propose-secret-1401";
const SHORT: &str = "pin-1401";

/// Run a test with the experimental flag `project-memory` on.
fn remembering(test: impl Future<Output = ()>) {
    let _on = only_features(&["project-memory"]);
    local(test);
}

/// `daemonOwnerPeople(OWNER, [OWNER])`: every other actor is nobody.
struct OwnerOnly;

impl MemoryPeople for OwnerOnly {
    fn person_for(&self, actor: &MutationActor) -> Option<String> {
        (actor.principal_id == OWNER).then(|| OWNER.to_owned())
    }
}

fn owner() -> MutationActor {
    MutationActor::new(OWNER.to_owned())
}

/// The memory service of a workspace whose configuration names this repository.
fn service(stores: &Stores, repo: Option<&'static str>) -> MemoryService {
    let options = MemoryServiceOptions {
        events: stores.events.clone(),
        execution: stores.execution.clone(),
        workspace: WORKSPACE.to_owned(),
        repo: Some(Rc::new(move || memory_session_place(WORKSPACE, repo).repo)),
        people: Rc::new(OwnerOnly),
        home: None,
        clock: None,
    };
    let service = create_memory_service(stores.memory.clone(), options).unwrap();
    service.expect("the flag is on")
}

fn here() -> MemorySessionPlace {
    memory_session_place(WORKSPACE, None)
}

/// A shareable convention of this project.
fn note(text: &str) -> MemoryWrite {
    let workspace = WORKSPACE.to_owned();
    let place = MemoryPlace::from(MemoryPlaceProject { workspace });
    MemoryWrite {
        visibility: Some(MemoryVisibility::Shareable),
        ..MemoryWrite::new(MemoryKind::Convention, text, place)
    }
}

fn private(text: &str) -> MemoryWrite {
    MemoryWrite {
        visibility: Some(MemoryVisibility::Private),
        ..note(text)
    }
}

async fn add(memory: &MemoryService, write: MemoryWrite) {
    let options = MemoryAppendOptions::default();
    memory.add(&owner(), write, options).await.unwrap();
}

/// A step's brief from `memory`, as far as shared, shareable notes go.
fn briefs(memory: &MemoryService) -> MemoryBriefSource {
    let memory = memory.clone();
    Rc::new(move |step| {
        let memory = memory.clone();
        Box::pin(async move {
            let limits = MemoryBriefLimits::default();
            memory.brief_for_run(&step.run_id, &here(), limits).await
        })
    })
}

/// Every entry of the workspace, proposals included.
async fn entries(stores: &Stores) -> Vec<MemoryEntry> {
    let state = stores.memory.as_ref().unwrap().state(WORKSPACE).await.unwrap();
    memory_entries(&state).iter().map(|entry| (**entry).clone()).collect()
}

/// Everything the workspace's journal holds, as text.
async fn journaled(stores: &Stores) -> String {
    stringify(&stores.memory.as_ref().unwrap().read(WORKSPACE).await.unwrap())
}

async fn events(stores: &Stores, run_id: &str) -> Vec<OrreryEvent> {
    stores.events.read(run_id).await.unwrap()
}

/// A run's log, as text.
async fn log(stores: &Stores, run_id: &str) -> String {
    stringify(&events(stores, run_id).await)
}

async fn turns_started(stores: &Stores, run_id: &str) -> Vec<AgentTurnStarted> {
    let started = events(stores, run_id).await.into_iter();
    let started = started.filter_map(|event| match event.payload {
        OrreryEventPayload::AgentTurnStarted(started) => Some(started),
        _ => None,
    });
    started.collect()
}

/// What the first turn of a run was started with.
async fn turn_started(stores: &Stores, run_id: &str) -> AgentTurnStarted {
    turns_started(stores, run_id).await.swap_remove(0)
}

/// The workflow `to-<agent>`: one step that sends the agent this prompt.
fn asks(agent: &str, prompt: &str) -> WorkflowDefinition {
    workflow(&format!(
        r#"
id: to-{agent}
name: to-{agent}
start: s
nodes:
  s: {{ type: start }}
  work: {{ type: agent, agent: {agent}, prompt: "{prompt}" }}
  done: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: done }}]
"#
    ))
}

/// The agent does what the test does: a run whose agent is asked something waits in that turn until
/// the test ends it.
struct App {
    engine: Engine,
    memory: MemoryService,
    opened: Rc<RefCell<Vec<OpenSessionOptions>>>,
    turns: Rc<RefCell<Vec<Rc<Turn>>>>,
    _workspace: TempWorkspace,
}

/// A turn that an agent was asked for.
struct Turn {
    agent_id: String,
    prompt: String,
    /// What a delegating session sends in place of the prompt.
    task: Option<String>,
    end: Resolver<()>,
}

impl App {
    fn with(
        workflows: Vec<WorkflowDefinition>,
        specs: Vec<Json>,
        change: impl FnOnce(&mut OrchestratorOptions),
    ) -> Self {
        let (opened, turns) = (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new())));
        let (sessions, asked) = (opened.clone(), turns.clone());
        let sessions = Sessions::new(move |options, n| {
            options.on_secret_values.as_ref().unwrap()(&[SECRET, SHORT].map(str::to_owned));
            sessions.borrow_mut().push(options.clone());
            let mut session = session(options, n);
            let (asked, agent_id) = (asked.clone(), options.agent.id.clone());
            session.on_prompt = Some(Box::new(move |input, options| {
                let (ended, end) = Promise::with_resolver();
                asked.borrow_mut().push(Rc::new(Turn {
                    agent_id: agent_id.clone(),
                    prompt: said(&input),
                    task: options.turn.map(|turn| turn.task.clone()),
                    end,
                }));
                Box::pin(async move {
                    ended.await;
                    end_turn()
                })
            }));
            Ok(session)
        });
        let agents = AgentRegistry::new(system_clock());
        let machine = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
        agents.add_host(Rc::new(machine)).unwrap();
        for spec in specs {
            agents.add_agent(AgentSpec::parse(&spec).unwrap()).unwrap();
        }
        let workspace = TempWorkspace::new();
        let engine = Engine::with(workflows, |options| {
            options.agents = Rc::new(agents);
            options.session_factory = sessions;
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(workspace.path().to_string_lossy())));
            change(options);
        });
        let memory = service(engine.orchestrator.stores(), None);
        App {
            engine,
            memory,
            opened,
            turns,
            _workspace: workspace,
        }
    }

    /// An agent on this machine and one that hands its steps to another daemon, each with a workflow
    /// that sends it this prompt.
    fn asking(prompt: &str) -> Self {
        Self::asking_with(prompt, |_| {})
    }

    fn asking_with(prompt: &str, change: impl FnOnce(&mut OrchestratorOptions)) -> Self {
        Self::with(
            vec![asks("local-a", prompt), asks("remote-a", prompt)],
            vec![
                json!({ "id": "local-a", "command": "unused" }),
                json!({
                    "id": "remote-a",
                    "type": "orrery-daemon",
                    "profile": "box-a",
                    "workflow": "remote-task",
                    "command": "unused",
                }),
            ],
            change,
        )
    }

    fn stores(&self) -> &Stores {
        self.engine.orchestrator.stores()
    }

    /// Offer these tools, answered by the memory service.
    fn offer(&self, search: bool, marks: bool) -> Rc<Source> {
        let source = Rc::new(Source {
            memory: self.memory.clone(),
            offers: Cell::new(MemoryToolsOffered { search, marks }),
            offered: RefCell::default(),
            searches: RefCell::default(),
            proposals: RefCell::default(),
        });
        self.engine.orchestrator.memory_tools.set(Some(source.clone()));
        source
    }

    /// Start a run of this workflow for the owner, up to its agent's turn.
    async fn working(&self, workflow_id: &str) -> Working {
        let options = StartRunOptions {
            workflow_id: Some(workflow_id.to_owned()),
            actor: Some(owner()),
            ..StartRunOptions::default()
        };
        let run_id = self.engine.orchestrator.start_run(options, None).await.unwrap();
        self.up_to_its_turn(run_id).await
    }

    async fn up_to_its_turn(&self, run_id: String) -> Working {
        let before = self.turns.borrow().len();
        let (engine, id) = (self.engine.orchestrator.clone(), run_id.clone());
        let run = Promise::spawn(async move { engine.run(&id).await });
        until(|| self.turns.borrow().len() > before).await;
        Working {
            run_id,
            run,
            turn: self.turns.borrow()[before].clone(),
            servers: self.opened.borrow().last().unwrap().local_mcp_servers.clone(),
        }
    }
}

/// A run whose agent is in its turn.
struct Working {
    run_id: String,
    run: Promise<Result<RunState>>,
    turn: Rc<Turn>,
    /// The local MCP servers that the agent's session was given.
    servers: Option<Vec<Rc<dyn LocalMcpServer>>>,
}

fn in_turn_1() -> LocalMcpCallContext {
    LocalMcpCallContext {
        turn_id: Some("turn-1".to_owned()),
        ..LocalMcpCallContext::default()
    }
}

impl Working {
    /// The one server it was given.
    fn server(&self) -> &Rc<dyn LocalMcpServer> {
        let [server] = &self.servers.as_ref().expect("local servers")[..] else {
            panic!("one server")
        };
        server
    }

    fn tools(&self) -> Vec<String> {
        self.server().tools().iter().map(|tool| tool.name.clone()).collect()
    }

    async fn call(&self, tool: &str, args: Json) -> LocalMcpToolResult {
        let answered = self.server().call(tool, args, AbortSignal::never(), in_turn_1());
        answered.await.unwrap()
    }

    /// Start a call that `signal` ends, as the relay does: it goes on whoever waits for it.
    fn start(&self, tool: &'static str, args: Json, signal: AbortSignal) -> Promise<Result<LocalMcpToolResult>> {
        let server = self.server().clone();
        Promise::spawn(async move { server.call(tool, args, signal, in_turn_1()).await })
    }

    /// The agent's turn ends, and with it the run.
    async fn end(self) -> RunState {
        self.turn.end.resolve(());
        let state = self.run.await.unwrap();
        assert_completed(&state);
        state
    }
}

fn text(text: &str) -> LocalMcpToolResult {
    LocalMcpToolResult::text(text)
}

fn error(text: &str) -> LocalMcpToolResult {
    LocalMcpToolResult::error(text)
}

/// The answer to a proposal kept as `id`.
fn proposed(id: &str) -> LocalMcpToolResult {
    text(&format!(
        "proposed as {id}; a person reviews it before any agent is told it"
    ))
}

/// Answers a step's memory tools from the memory service, private notes included, while the test
/// offers them. Keeps what it was asked.
struct Source {
    memory: MemoryService,
    offers: Cell<MemoryToolsOffered>,
    /// The settings that each question of what is offered came with.
    offered: RefCell<Vec<Option<MemoryBriefConfig>>>,
    searches: RefCell<Vec<MemorySearchCall>>,
    proposals: RefCell<Vec<MemoryProposeCall>>,
}

#[async_trait(?Send)]
impl MemoryToolsSource for Source {
    fn offered(&self, run: Option<&MemoryBriefConfig>) -> MemoryToolsOffered {
        self.offered.borrow_mut().push(run.cloned());
        self.offers.get()
    }

    async fn search(&self, call: MemorySearchCall) -> Result<Option<MemorySearchResult>> {
        self.searches.borrow_mut().push(call.clone());
        if !self.offers.get().search {
            return Ok(None);
        }
        let query = MemorySearchQuery {
            query: call.query,
            allow_private: true,
            limit: call.limit,
            max_chars: None,
        };
        self.memory
            .search_for_run(&call.run_id, &here(), &query)
            .await
            .map(Some)
    }

    async fn propose(&self, call: MemoryProposeCall) -> Result<MemoryProposed> {
        self.proposals.borrow_mut().push(call.clone());
        let note = MemoryNote {
            kind: call.note.kind,
            text: call.note.text,
            why: call.note.why,
            topic: call.note.topic,
        };
        let options = MemoryAppendOptions {
            guard: Some(call.guard),
            ..MemoryAppendOptions::default()
        };
        let written = self
            .memory
            .propose_from_run(&call.run_id, &call.agent_id, &here(), note, options)
            .await?;
        Ok(MemoryProposed::Proposed { id: written.id })
    }
}

/// The marks on a run, as its log has them.
async fn marks(stores: &Stores, run_id: &str) -> Vec<AgentMemoryMarked> {
    let marked = events(stores, run_id).await.into_iter();
    let marked = marked.filter_map(|event| match event.payload {
        OrreryEventPayload::AgentMemoryMarked(marked) => Some(marked),
        _ => None,
    });
    marked.collect()
}

mod the_brief_in_an_agent_step {
    use orrery_model::RunOutcome;
    use orrery_testkit::ScriptedAgent;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::harness::{Harness, only_workflow};
    use crate::support::starting;

    const REMEMBERS: &str = "What Orrery remembers";
    const LINTER: &str = "Run the linter before committing.";
    const BUILD: &str = "Build the login form.";

    struct Briefed {
        harness: Harness,
        memory: MemoryService,
    }

    /// The agent delivers a note in its first turn.
    async fn setup(prompt: &str, with_brief: bool) -> Briefed {
        let noted = json!([{ "data": { "status": "done" }, "body": "noted" }]);
        setup_with(prompt, noted, with_brief).await
    }

    async fn setup_with(prompt: &str, notes: Json, with_brief: bool) -> Briefed {
        let source = format!(
            r#"
id: brief
name: Brief
version: "1"
start: start
nodes:
  start: {{ type: start }}
  build:
    type: agent
    agent: {{ role: builder }}
    prompt: {}
    produces:
      - {{ kind: note, path: ".orrery/brief/note.md" }}
  remembered: {{ type: end, outcome: failure }}
  done: {{ type: end, outcome: success }}
edges:
  - {{ from: start, to: build }}
  - {{ from: build, to: remembered, when: "memory != null" }}
  - {{ from: build, to: done }}
"#,
            stringify(&json!(prompt))
        );
        let agent = ScriptedAgent::new(json!({ "kinds": { "note": notes } }));
        let harness = Harness::with(agent, only_workflow(&source));
        let memory = service(harness.orchestrator.stores(), None);
        add(&memory, note(LINTER)).await;
        if with_brief {
            harness.orchestrator.memory_brief.set(Some(briefs(&memory)));
        }
        Briefed { harness, memory }
    }

    impl Briefed {
        fn stores(&self) -> &Stores {
            self.harness.orchestrator.stores()
        }

        async fn run(&self) -> RunState {
            let state = self.harness.start_and_run(starting("brief", json!({}))).await;
            assert_completed(&state);
            state
        }

        /// The first prompt that says this.
        fn prompt(&self, says: &str) -> String {
            let prompts = self.harness.prompts().into_iter();
            prompts.into_iter().find(|text| text.contains(says)).expect("a prompt")
        }
    }

    #[track_caller]
    fn at(text: &str, part: &str) -> usize {
        text.find(part).unwrap_or_else(|| panic!("no {part:?} in\n{text}"))
    }

    #[test]
    fn reaches_a_template_that_never_mentions_memory_once_and_is_recorded_by_id_and_hash_only() {
        remembering(async {
            let app = setup(BUILD, true).await;
            let state = app.run().await;
            // Routing never saw memory: the `when: memory != null` edge was not taken.
            assert_eq!(state.run.outcome, Some(RunOutcome::Success));
            let prompt = app.prompt(BUILD);
            assert!(prompt.contains("What Orrery remembers for this work"), "{prompt}");
            assert_eq!(prompt.matches(LINTER).count(), 1);
            // The brief comes after the task and before Orrery's deliverable instructions.
            assert!(at(&prompt, REMEMBERS) > at(&prompt, BUILD));
            assert!(at(&prompt, REMEMBERS) < at(&prompt, "Use only the explicitly supplied"));
            let started = turn_started(app.stores(), &state.run.id).await;
            let given = started.memory.unwrap();
            assert_eq!(given.entries.len(), 1);
            let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
            assert!(given.hash.len() == 64 && given.hash.chars().all(hex), "{}", given.hash);
            assert!(!log(app.stores(), &state.run.id).await.contains(LINTER));
            // A prompt rendered with a brief is withheld from the public preview whole.
            assert_eq!(started.prompt_preview, "[REDACTED]");
        });
    }

    /// Eval trials (#2465), from packages/engine/test/eval-trials-2465.test.ts.
    #[test]
    fn gives_an_eval_trial_no_brief_and_no_memory_tools_even_where_the_prompt_places_the_brief() {
        let _on = only_features(&["evals", "project-memory"]);
        local(async {
            let app = setup("Known: [{{ memory }}]\nBuild the login form.", true).await;
            let briefed = Rc::new(Cell::new(0));
            let (memory, counted) = (app.memory.clone(), briefed.clone());
            let compose = briefs(&memory);
            app.harness.orchestrator.memory_brief.set(Some(Rc::new(move |step| {
                counted.set(counted.get() + 1);
                compose(step)
            })));
            let source = Rc::new(Source {
                memory,
                offers: Cell::new(MemoryToolsOffered {
                    search: true,
                    marks: true,
                }),
                offered: RefCell::default(),
                searches: RefCell::default(),
                proposals: RefCell::default(),
            });
            app.harness.orchestrator.memory_tools.set(Some(source.clone()));
            let options = StartRunOptions {
                eval_trial: Some(crate::eval_trials::trial()),
                ..starting("brief", json!({}))
            };
            let state = app.harness.start_and_run(options).await;
            assert_completed(&state);
            // The template renders, with nothing in the place it left for memory.
            let prompt = app.prompt(BUILD);
            assert!(prompt.contains("Known: []"), "{prompt}");
            assert!(!prompt.contains("linter"), "{prompt}");
            assert_eq!(briefed.get(), 0);
            assert!(source.offered.borrow().is_empty());
            assert!(!log(app.stores(), &state.run.id).await.contains("\"memory\""));

            // An ordinary run of the same workflow still gets its brief.
            app.run().await;
            assert_eq!(briefed.get(), 1);
            assert!(!source.offered.borrow().is_empty());
        });
    }

    #[test]
    fn is_placed_where_a_template_asks_for_it_and_not_sent_twice() {
        remembering(async {
            let app = setup("Context first:\n{{ memory }}\nNow build the login form.", true).await;
            let state = app.run().await;
            let prompt = app.prompt("Now build the login form.");
            assert_eq!(prompt.matches(REMEMBERS).count(), 1);
            assert!(at(&prompt, REMEMBERS) < at(&prompt, "Now build the login form."));
            assert!(!log(app.stores(), &state.run.id).await.contains("Run the linter"));
        });
    }

    #[test]
    fn never_passes_the_brief_through_the_template_engine_a_transform_or_a_repeat_cannot_alter_or_duplicate_it() {
        remembering(async {
            let template =
                "First {{ memory }} then {{ upper(memory) }} and {{ memory }} again.\nNow build the login form.";
            let app = setup(template, true).await;
            let state = app.run().await;
            let prompt = app.prompt("Now build the login form.");
            // Once, verbatim, at the first placement; no transformed copy of its text anywhere.
            assert_eq!(prompt.matches(REMEMBERS).count(), 1);
            let shouted = "RUN THE LINTER BEFORE COMMITTING.";
            assert_eq!(prompt.to_uppercase().matches(shouted).count(), 1);
            assert!(at(&prompt, REMEMBERS) < at(&prompt, " then "));
            let started = turn_started(app.stores(), &state.run.id).await;
            assert_eq!(started.prompt_preview, "[REDACTED]");
            assert_eq!(started.memory.unwrap().entries.len(), 1);
            let log = log(app.stores(), &state.run.id).await;
            assert!(!log.to_uppercase().contains("RUN THE LINTER"));
        });
    }

    #[test]
    fn records_a_receipt_only_on_a_turn_whose_prompt_held_the_brief_not_on_a_follow_up() {
        remembering(async {
            // The first turn delivers nothing, so Orrery asks again with a follow-up prompt.
            let notes = json!([{ "skip": true }, { "data": { "status": "done" }, "body": "noted" }]);
            let app = setup_with(BUILD, notes, true).await;
            let state = app.run().await;
            let turns = turns_started(app.stores(), &state.run.id).await;
            let given = |turn: &AgentTurnStarted| turn.memory.as_ref().map(|given| given.entries.len());
            let turns: Vec<_> = turns.iter().map(|turn| (turn.follow_up, given(turn))).collect();
            assert_eq!(turns, [(0, Some(1)), (1, None)]);
        });
    }

    /// `text` with what differs from run to run made the same.
    fn same(text: &str, app: &Briefed, state: &RunState) -> String {
        let dir = app.harness.workspace.path().to_string_lossy();
        let text = text.replace(&*dir, "<dir>").replace(&state.run.id, "<run>");
        let steps = state.steps.keys();
        steps.fold(text, |text, step_id| text.replace(step_id, "<step>"))
    }

    #[test]
    fn without_a_brief_source_the_prompt_is_the_one_orrery_sends_today() {
        remembering(async {
            let plain = setup(BUILD, false).await;
            let given = setup(BUILD, true).await;
            let plain_state = plain.run().await;
            let state = given.run().await;
            let without = plain.prompt(BUILD);
            let with_brief = given.prompt(BUILD);
            assert!(!without.contains(REMEMBERS), "{without}");
            let limits = MemoryBriefLimits::default();
            let brief = given.memory.brief_for_run(&state.run.id, &here(), limits).await;
            let brief = brief.unwrap().unwrap().text;
            // The receipt counts the brief it holds, in UTF-8 bytes (#1400), and never carries its text.
            let receipt = turn_started(given.stores(), &state.run.id).await.memory.unwrap();
            assert_eq!(receipt.bytes, Some(brief.len() as i64));
            assert!(!stringify(&receipt).contains("linter"));
            // The same prompt with the brief taken out, once the per-run paths are made the same.
            let taken_out = with_brief.replacen(&format!("\n\n{brief}"), "", 1);
            assert_eq!(same(&taken_out, &given, &state), same(&without, &plain, &plain_state));
        });
    }

    #[test]
    fn a_brief_that_cannot_be_composed_leaves_the_step_without_one_instead_of_failing_it() {
        remembering(async {
            let app = setup(BUILD, false).await;
            let failing: MemoryBriefSource =
                Rc::new(|_| Box::pin(async { Err(OrreryError::plain("home will not open")) }));
            app.harness.orchestrator.memory_brief.set(Some(failing));
            let state = app.run().await;
            assert!(!app.prompt(BUILD).contains(REMEMBERS));
            assert_eq!(turn_started(app.stores(), &state.run.id).await.memory, None);
        });
    }

    #[test]
    fn leaves_out_a_private_entry_without_the_allowance() {
        remembering(async {
            let app = setup(BUILD, true).await;
            // A private entry (no allowance) does not reach it.
            add(&app.memory, private("A private note.")).await;
            let state = app.run().await;
            assert!(!app.prompt(BUILD).contains("A private note."));
            let given = turn_started(app.stores(), &state.run.id).await.memory.unwrap();
            assert_eq!(given.entries.len(), 1);
        });
    }

    // Of "scope, end to end (#1396)".
    #[test]
    fn forgetting_an_entry_leaves_past_runs_with_its_id_and_the_briefs_hash_never_its_text() {
        remembering(async {
            let app = setup(BUILD, true).await;
            let state = app.run().await;
            let given = turn_started(app.stores(), &state.run.id).await.memory.unwrap();
            app.memory.forget(&owner(), &given.entries[0].id).await.unwrap();
            let after = turn_started(app.stores(), &state.run.id).await;
            assert_eq!(after.memory, Some(given));
            assert!(!log(app.stores(), &state.run.id).await.contains("Run the linter"));
            assert!(!journaled(app.stores()).await.contains("Run the linter"));
        });
    }
}

mod scope_end_to_end_1396 {
    use orrery_core::memory::MemoryBrief;
    use orrery_model::{MemoryPlaceRepo, OrreryEventInput};
    use orrery_store::ExecutionInputs;

    use super::*;

    /// A run whose actor is sealed with its inputs, as the daemon records it.
    async fn run(stores: &Stores, run_id: &str, actor: &str) {
        let inputs = json!({
            "runId": run_id, "workflowId": "wf", "workflowVersion": "1", "vars": {}, "sensitiveNames": [], "secrets": [],
        });
        let inputs = ExecutionInputs::parse(&inputs).unwrap();
        stores.execution.put_inputs(inputs).await.unwrap();
        let created = json!({
            "type": "run.created",
            "runId": run_id,
            "payload": {
                "workflowId": "wf",
                "workflowVersion": "1",
                "workspace": { "hostId": "local", "cwd": "/w" },
                "vars": {},
                "actor": { "principalId": actor, "credentialId": format!("cred-{actor}") },
            },
        });
        let created: OrreryEventInput = orrery_js::json::from_value(created).unwrap();
        stores.events.append(created).await.unwrap();
    }

    #[test]
    fn a_users_repo_a_entry_reaches_neither_their_session_in_repo_b_nor_another_principals_in_repo_a() {
        const REPO_A: &str = "https://github.com/acme/a";
        const REPO_B: &str = "https://github.com/acme/b";
        remembering(async {
            let stores = memory_stores(None);
            let memory = service(&stores, Some(REPO_A));
            run(&stores, "run_owner", OWNER).await;
            run(&stores, "run_bot", "adapter-bot").await;
            let repo = memory_session_place(WORKSPACE, Some(REPO_A)).repo.unwrap();
            let own = MemoryWrite {
                owner: MemoryWriteOwner::User,
                place: MemoryPlaceRepo { repo }.into(),
                ..note("Repo A uses pnpm.")
            };
            add(&memory, own).await;
            let told = async |run_id: &str, remote: &str, allow_private: bool| {
                let place = memory_session_place(WORKSPACE, Some(remote));
                let limits = MemoryBriefLimits {
                    allow_private,
                    ..MemoryBriefLimits::default()
                };
                let brief = memory.brief_for_run(run_id, &place, limits).await.unwrap();
                brief.map(|brief: MemoryBrief| brief.text).unwrap_or_default()
            };
            assert!(told("run_owner", REPO_A, true).await.contains("Repo A uses pnpm."));
            assert!(!told("run_owner", REPO_B, true).await.contains("Repo A uses pnpm."));
            assert!(!told("run_bot", REPO_A, true).await.contains("Repo A uses pnpm."));
            // A private entry does not reach a workspace without the allowance.
            add(&memory, private("Shared but private.")).await;
            assert!(told("run_owner", REPO_A, true).await.contains("Shared but private."));
            assert!(!told("run_owner", REPO_A, false).await.contains("Shared but private."));
        });
    }
}

/// #1396 leaves them to #1410.
mod delegated_workers {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn compose_no_brief_for_a_delegating_agent_so_neither_its_prompt_nor_its_task_holds_one() {
        remembering(async {
            let app = App::asking("Go. {{ memory }}");
            add(&app.memory, note("Parent note.")).await;
            let composed = Rc::new(Cell::new(0));
            let (compose, count) = (briefs(&app.memory), composed.clone());
            app.engine.orchestrator.memory_brief.set(Some(Rc::new(move |step| {
                count.set(count.get() + 1);
                compose(step)
            })));
            app.working("to-remote-a").await.end().await;
            assert_eq!(composed.get(), 0);
            // The same workflow on a local agent is told.
            app.working("to-local-a").await.end().await;
            assert_eq!(composed.get(), 1);
            let turns = app.turns.borrow();
            let [remote, local] = &turns[..] else {
                panic!("two turns")
            };
            assert_eq!([&*remote.agent_id, &*local.agent_id], ["remote-a", "local-a"]);
            for sent in [&remote.prompt, remote.task.as_ref().unwrap()] {
                assert!(!sent.contains("Parent note."), "{sent}");
                assert!(!sent.contains("orrery-memory-"), "{sent}");
            }
            assert!(local.prompt.contains("Parent note."), "{}", local.prompt);
        });
    }
}

mod memory_search_in_an_agent_step {
    use orrery_admission::launch::{LaunchSelection, Launches as _};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::generations;

    #[test]
    fn is_offered_to_a_local_agents_session_while_a_source_is_set_scoped_to_its_run_and_never_to_a_delegated_worker() {
        remembering(async {
            let app = App::asking("Go.");
            add(&app.memory, note("Run the linter before committing.")).await;
            add(&app.memory, note("Deploy on Tuesdays.")).await;
            let source = app.offer(true, false);
            let local = app.working("to-local-a").await;
            assert_eq!(local.server().name(), MEMORY_SEARCH_SERVER);
            assert_eq!(local.tools(), [MEMORY_SEARCH_TOOL]);
            let answer = local
                .call(MEMORY_SEARCH_TOOL, json!({ "query": "linter", "limit": 3 }))
                .await;
            // What the service itself finds for the run.
            let query = MemorySearchQuery {
                query: "linter".to_owned(),
                limit: Some(3),
                ..MemorySearchQuery::default()
            };
            let found = app.memory.search_for_run(&local.run_id, &here(), &query).await.unwrap();
            assert!(found.text.contains("Run the linter before committing."));
            assert_eq!(answer, text(&found.text));
            {
                let searches = source.searches.borrow();
                let [asked] = &searches[..] else { panic!("one search") };
                let asked = (&*asked.run_id, &*asked.query, asked.limit);
                assert_eq!(asked, (&*local.run_id, "linter", Some(3)));
            }
            local.end().await;

            let remote = app.working("to-remote-a").await;
            assert!(remote.servers.is_none());
            remote.end().await;
        });
    }

    #[test]
    fn is_not_offered_with_no_source_nor_where_the_source_does_not_offer_it() {
        remembering(async {
            let app = App::asking("Go.");
            let without = app.working("to-local-a").await;
            assert!(without.servers.is_none());
            without.end().await;
            let source = app.offer(false, false);
            let off = app.working("to-local-a").await;
            assert!(off.servers.is_none());
            off.end().await;
            // A run admitted under no configuration generation has no admitted settings.
            assert!(!source.offered.borrow().is_empty());
            assert!(source.offered.borrow().iter().all(Option::is_none));
        });
    }

    #[test]
    fn answers_that_search_is_off_when_the_source_no_longer_allows_it() {
        remembering(async {
            let app = App::asking("Go.");
            add(&app.memory, note("x marks the spot")).await;
            let source = app.offer(true, false);
            let run = app.working("to-local-a").await;
            source.offers.set(MemoryToolsOffered::default());
            let answer = run.call(MEMORY_SEARCH_TOOL, json!({ "query": "x" })).await;
            assert_eq!(answer, error("memory search is turned off for this run"));
            run.end().await;
        });
    }

    #[test]
    fn answers_a_tool_error_for_arguments_it_does_not_take_without_searching() {
        remembering(async {
            let app = App::asking("Go.");
            let source = app.offer(true, false);
            let run = app.working("to-local-a").await;
            for args in [
                json!({}),
                json!({ "query": "" }),
                json!({ "query": "x", "limit": 0 }),
                json!({ "query": "x", "extra": 1 }),
                json!("x"),
            ] {
                let answer = run.call(MEMORY_SEARCH_TOOL, args.clone()).await;
                assert_eq!(answer.is_error, Some(true), "{args}");
            }
            assert!(source.searches.borrow().is_empty());
            run.end().await;
        });
    }

    /// The source decides from both the run's admitted settings and the live ones, so it must get the
    /// first unchanged, whatever this daemon was started with. `memory` changes only with a restart.
    #[test]
    fn asks_the_source_under_the_settings_that_the_run_was_admitted_with_after_a_restart_too() {
        remembering(async {
            let app = App::asking("Go.");
            let source = app.offer(true, true);
            let briefed = Rc::new(RefCell::new(Vec::new()));
            let (compose, steps) = (briefs(&app.memory), briefed.clone());
            app.engine.orchestrator.memory_brief.set(Some(Rc::new(move |step| {
                steps.borrow_mut().push(step.run.clone());
                compose(step)
            })));
            let agents = json!([{ "id": "local-a", "command": "unused" }]);
            let wide = json!({
                "repo": "https://github.com/acme/a", "privateEntries": true, "briefTokens": 900, "search": true,
                "marks": true,
            });
            let admitted = MemoryBriefConfig {
                repo: Some("https://github.com/acme/a".to_owned()),
                private_entries: Some(true),
                brief_tokens: Some(900),
                search: Some(true),
                marks: Some(true),
            };
            // A configuration that says nothing of memory is still one: `{ memory: {} }`.
            let bare = (json!({ "agents": agents }), MemoryBriefConfig::default());
            let wide = (json!({ "agents": agents, "memory": wide }), admitted);
            let workflows = [asks("local-a", "Go.")];
            for ((before, admitted), (after, _)) in [(&wide, &bare), (&bare, &wide)] {
                let generations = generations::boot(&app.engine, &workflows, before, "before").await;
                let launch = generations.capture_launch(LaunchSelection::workflow("to-local-a"));
                let options = StartRunOptions {
                    actor: Some(owner()),
                    ..StartRunOptions::default()
                };
                let run_id = launch.await.unwrap().start_run(options).await.unwrap();
                generations::boot(&app.engine, &workflows, after, "after").await;

                let run = app.up_to_its_turn(run_id).await;
                run.call(MEMORY_SEARCH_TOOL, json!({ "query": "x" })).await;
                let answer = run.call(MEMORY_MARK_TOOL, json!({ "label": "x" })).await;
                assert_eq!(answer, text("marked"));
                let proposal = json!({ "kind": "lesson", "text": "x" });
                assert_eq!(run.call(MEMORY_PROPOSE_TOOL, proposal).await.is_error, None);
                run.end().await;

                let admitted = Some(admitted.clone());
                assert_eq!(briefed.take(), slice::from_ref(&admitted));
                // At the open, and before each write and at its last check.
                assert_eq!(source.offered.take(), vec![admitted.clone(); 5]);
                let searched: Vec<_> = source
                    .searches
                    .take()
                    .into_iter()
                    .map(|call| (call.run, call.limit))
                    .collect();
                assert_eq!(searched, [(admitted.clone(), None)]);
                let proposed: Vec<_> = source.proposals.take().into_iter().map(|call| call.run).collect();
                assert_eq!(proposed, [admitted]);
            }
        });
    }
}

mod memory_mark {
    use orrery_memory::MEMORY_MARKS_PER_TURN;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn leaves_a_redacted_mark_on_the_step_and_never_an_entry() {
        remembering(async {
            let app = App::asking("Go.");
            let source = app.offer(false, true);
            let run = app.working("to-local-a").await;
            assert_eq!(run.tools(), [MEMORY_MARK_TOOL, MEMORY_PROPOSE_TOOL]);
            let mark = json!({ "label": "lint is slow", "line": format!("token {SECRET} leaked") });
            assert_eq!(run.call(MEMORY_MARK_TOOL, mark).await, text("marked"));
            let state = run.end().await;
            let work = step(&state, "work").id.clone();
            let mut expected = AgentMemoryMarked::new(work, "sess_1".to_owned(), "lint is slow".to_owned());
            expected.line = Some("token [REDACTED] leaked".to_owned());
            assert_eq!(marks(app.stores(), &state.run.id).await, [expected]);
            assert!(!log(app.stores(), &state.run.id).await.contains(SECRET));
            // A mark is not a proposal and not an entry.
            assert!(source.proposals.borrow().is_empty());
            assert_eq!(entries(app.stores()).await, []);
        });
    }

    #[test]
    fn refuses_past_the_per_turn_bound_without_failing_the_turn() {
        remembering(async {
            let app = App::asking("Go.");
            app.offer(false, true);
            let run = app.working("to-local-a").await;
            let mut answers = Vec::new();
            for i in 0..MEMORY_MARKS_PER_TURN + 2 {
                let mark = json!({ "label": format!("mark {i}") });
                answers.push(run.call(MEMORY_MARK_TOOL, mark).await);
            }
            let state = run.end().await;
            let kept = marks(app.stores(), &state.run.id).await;
            assert_eq!(kept.len(), MEMORY_MARKS_PER_TURN);
            let (marked, over) = answers.split_at(MEMORY_MARKS_PER_TURN);
            assert_eq!(marked, vec![text("marked"); MEMORY_MARKS_PER_TURN]);
            let refused = error("at most 10 marks per turn; this one was not kept");
            assert_eq!(over, [refused.clone(), refused]);
        });
    }

    /// The tool takes 80 and 300 code points, and redaction can make a text longer. The event holds 80
    /// and 300 UTF-16 units: the text is cut to them once it is redacted.
    #[test]
    fn is_redacted_and_then_cut_to_80_and_300_utf_16_units() {
        remembering(async {
            let app = App::asking("Go.");
            app.offer(false, true);
            let run = app.working("to-local-a").await;
            // What is sent and what the TypeScript then writes, for a text of at most `max`.
            type Case = fn(usize) -> (String, String);
            let cases: [Case; 5] = [
                |max| ("x".repeat(max), "x".repeat(max)),
                |max| ("😀".repeat(max), "😀".repeat(max / 2)),
                // The cut leaves half an emoji, which JSON writes as an escape.
                |max| {
                    let halved = format!("x{}\\ud83d", "😀".repeat(max / 2 - 1));
                    (format!("x{}", "😀".repeat(max - 1)), halved)
                },
                |max| {
                    let before = "x".repeat(max - SHORT.len());
                    (format!("{before}{SHORT}"), format!("{before}[REDACTE"))
                },
                |max| {
                    let before = "x".repeat(max - "[REDACTED]".len());
                    (format!("{before}{SHORT}"), format!("{before}[REDACTED]"))
                },
            ];
            let mut expected = Vec::new();
            for case in cases {
                let (label, line) = (case(80), case(300));
                let mark = json!({ "label": label.0, "line": line.0 });
                assert_eq!(run.call(MEMORY_MARK_TOOL, mark).await, text("marked"));
                expected.push([label.1, line.1].map(|kept| format!("\"{kept}\"")));
            }
            let state = run.end().await;
            let kept = marks(app.stores(), &state.run.id).await.into_iter();
            let kept: Vec<_> = kept
                .map(|mark| [mark.label, mark.line.unwrap()].map(|kept| stringify(&kept)))
                .collect();
            assert_eq!(kept, expected);
        });
    }
}

mod memory_propose {
    use orrery_memory::MEMORY_PROPOSALS_PER_TURN;
    use orrery_model::MemoryStatus;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn passes_a_redacted_note_to_the_source_bounded_per_turn_and_drops_a_topic_holding_a_secret() {
        remembering(async {
            let app = App::asking("Go.");
            let source = app.offer(false, true);
            let run = app.working("to-local-a").await;
            let more = json!({ "kind": "lesson", "text": "more" });
            let mut calls = vec![
                json!({ "kind": "lesson", "text": format!("Use {SECRET} sparingly."), "topic": "secrets" }),
                json!({ "kind": "convention", "text": "x", "topic": SECRET.replace('-', "") }),
            ];
            calls.extend(vec![more; MEMORY_PROPOSALS_PER_TURN]);
            let mut answers = Vec::new();
            for note in calls {
                answers.push(run.call(MEMORY_PROPOSE_TOOL, note).await);
            }
            let state = run.end().await;
            let proposals = source.proposals.take();
            assert_eq!(proposals.len(), MEMORY_PROPOSALS_PER_TURN);
            let first = &proposals[0];
            assert_eq!((&*first.run_id, &*first.agent_id), (&*state.run.id, "local-a"));
            assert_eq!(first.note.kind, MemoryKind::Lesson);
            assert_eq!(first.note.text, "Use [REDACTED] sparingly.");
            assert_eq!(first.note.topic.as_deref(), Some("secrets"));
            // Each that the source was passed is a proposal in the journal now.
            // Entries of one millisecond are listed by id, so put them in the order of the answers.
            let mut kept = entries(app.stores()).await;
            kept.sort_by_key(|entry| answers.iter().position(|answer| *answer == proposed(&entry.id)));
            let texts: Vec<_> = kept.iter().map(|entry| (entry.status, &*entry.text)).collect();
            let expected = ["Use [REDACTED] sparingly.", "x", "more"].map(|text| (MemoryStatus::Proposed, text));
            assert_eq!(texts, expected);
            let mut expected: Vec<_> = kept.iter().map(|entry| proposed(&entry.id)).collect();
            expected.resize(
                calls_made(),
                error("at most 3 proposals per turn; this one was not kept"),
            );
            assert_eq!(answers, expected);
        });
    }

    fn calls_made() -> usize {
        2 + MEMORY_PROPOSALS_PER_TURN
    }

    /// The TypeScript case above says that a topic holding a secret is dropped, but the topic it sends
    /// holds none.
    #[test]
    fn keeps_a_proposal_with_no_secret_in_its_text_its_why_or_its_topic() {
        remembering(async {
            let app = App::asking("Go.");
            app.offer(false, true);
            let run = app.working("to-local-a").await;
            let note = json!({
                "kind": "lesson", "text": format!("Use {SECRET} sparingly."), "why": format!("{SECRET} leaked"),
                "topic": format!("the-{SECRET}"),
            });
            let answer = run.call(MEMORY_PROPOSE_TOOL, note).await;
            let state = run.end().await;
            let [entry] = &entries(app.stores()).await[..] else {
                panic!("one entry")
            };
            assert_eq!(answer, proposed(&entry.id));
            assert_eq!(entry.status, MemoryStatus::Proposed);
            assert_eq!(entry.text, "Use [REDACTED] sparingly.");
            assert_eq!(entry.why.as_deref(), Some("[REDACTED] leaked"));
            assert_eq!(entry.topic, None);
            let origin = (entry.origin.actor.as_deref(), entry.origin.run_id.as_ref());
            assert_eq!(origin, (Some("local-a"), Some(&state.run.id)));
            assert!(!journaled(app.stores()).await.contains(SECRET));
        });
    }
}

/// A write lands only while its call, its turn and the opt-in hold: each is checked last under the
/// lock that the write waits for.
mod the_write_fence {
    use orrery_base::AbortController;
    use orrery_store::with_ownership;
    use pretty_assertions::assert_eq;

    use super::*;

    const ENDED: &str = "the call ended before it was written";

    fn a_mark() -> Json {
        json!({ "label": "x" })
    }

    fn a_note() -> Json {
        json!({ "kind": "lesson", "text": "t" })
    }

    fn message(failed: Result<LocalMcpToolResult>) -> String {
        failed.expect_err("a failure").message().to_owned()
    }

    /// Hold the run's write lock until the resolver is used.
    async fn hold(stores: &Stores, run_id: &str) -> Resolver<()> {
        let leases = stores.leases.clone();
        let lease = leases.get(&run_lease_resource(run_id)).await.unwrap().unwrap();
        let (released, release) = Promise::with_resolver();
        let held = Promise::spawn(async move {
            let until_released = async || {
                released.await;
                Ok(())
            };
            with_ownership(&*leases, &lease, until_released).await
        });
        settle().await;
        assert!(!held.is_settled());
        release
    }

    #[test]
    fn writes_no_mark_whose_call_or_opt_in_ended_while_it_waited_for_the_runs_lock() {
        remembering(async {
            let app = App::asking("Go.");
            let source = app.offer(false, true);
            let run = app.working("to-local-a").await;
            let ending = AbortController::new();
            let release = hold(app.stores(), &run.run_id).await;
            let ended = run.start(MEMORY_MARK_TOOL, a_mark(), ending.signal());
            settle().await;
            assert!(!ended.is_settled());
            ending.abort("the turn ended");
            release.resolve(());
            assert_eq!(message(ended.await), ENDED);

            let release = hold(app.stores(), &run.run_id).await;
            let off = run.start(MEMORY_MARK_TOOL, a_mark(), AbortSignal::never());
            settle().await;
            assert!(!off.is_settled());
            source.offers.set(MemoryToolsOffered::default());
            release.resolve(());
            assert_eq!(off.await.unwrap(), error("marks are turned off for this run"));
            let state = run.end().await;
            assert_eq!(marks(app.stores(), &state.run.id).await, []);
        });
    }

    /// A journal whose appends a test can hold, before they start or once they landed.
    struct Held {
        inner: Rc<dyn MemoryJournal>,
        before: RefCell<Option<Promise<()>>>,
        after: RefCell<Option<Promise<()>>>,
    }

    impl Held {
        async fn wait(at: &RefCell<Option<Promise<()>>>) {
            let held = at.borrow().clone();
            if let Some(held) = held {
                held.await;
            }
        }
    }

    #[async_trait(?Send)]
    impl MemoryJournal for Held {
        async fn append(&self, id: &str, input: MemoryEventInput, options: MemoryAppendOptions) -> Result<MemoryEvent> {
            Self::wait(&self.before).await;
            let event = self.inner.append(id, input, options).await;
            Self::wait(&self.after).await;
            event
        }
        async fn append_consolidation(
            &self,
            id: &str,
            input: MemoryEventInput,
            options: MemoryAppendOptions,
        ) -> Result<UniqueAppend<MemoryEvent>> {
            self.inner.append_consolidation(id, input, options).await
        }
        async fn read(&self, id: &str) -> Result<Vec<MemoryEvent>> {
            self.inner.read(id).await
        }
        async fn state(&self, id: &str) -> Result<MemoryState> {
            self.inner.state(id).await
        }
        async fn list(&self) -> Result<Vec<String>> {
            self.inner.list().await
        }
        async fn purge(&self, id: &str, entry_id: &str) -> Result<usize> {
            self.inner.purge(id, entry_id).await
        }
        fn usage(&self) -> Rc<dyn MemoryUsageLog> {
            self.inner.usage()
        }
    }

    /// An app whose agent is in its turn, over such a journal.
    async fn slow() -> (App, Rc<Source>, Rc<Held>, Working) {
        let held: Rc<RefCell<Option<Rc<Held>>>> = Rc::default();
        let made = held.clone();
        let app = App::asking_with("Go.", move |options| {
            let journal = Rc::new(Held {
                inner: options.stores.memory.clone().unwrap(),
                before: RefCell::default(),
                after: RefCell::default(),
            });
            options.stores.memory = Some(journal.clone());
            made.replace(Some(journal));
        });
        let source = app.offer(false, true);
        let run = app.working("to-local-a").await;
        let held = held.take().unwrap();
        (app, source, held, run)
    }

    /// Hold every append there until the resolver is used.
    fn hold_at(at: &RefCell<Option<Promise<()>>>) -> Resolver<()> {
        let (released, release) = Promise::with_resolver();
        at.replace(Some(released));
        release
    }

    #[test]
    fn writes_no_proposal_whose_call_or_opt_in_ended_while_it_waited_in_line() {
        remembering(async {
            let (app, source, journal, run) = slow().await;
            let release = hold_at(&journal.before);
            let ending = AbortController::new();
            let ended = run.start(MEMORY_PROPOSE_TOOL, a_note(), ending.signal());
            settle().await;
            assert!(!ended.is_settled());
            ending.abort("the turn ended");
            release.resolve(());
            assert_eq!(message(ended.await), ENDED);

            let release = hold_at(&journal.before);
            let off = run.start(MEMORY_PROPOSE_TOOL, a_note(), AbortSignal::never());
            settle().await;
            assert!(!off.is_settled());
            source.offers.set(MemoryToolsOffered::default());
            release.resolve(());
            assert_eq!(off.await.unwrap(), error("proposals are turned off for this run"));
            // Both had reached the service.
            assert_eq!(source.proposals.borrow().len(), 2);
            assert_eq!(entries(app.stores()).await, []);
            run.end().await;
        });
    }

    #[test]
    fn answers_what_happened_when_the_call_ends_after_its_write_committed() {
        remembering(async {
            let (app, _, journal, run) = slow().await;
            let release = hold_at(&journal.after);
            let ending = AbortController::new();
            let landed = run.start(MEMORY_PROPOSE_TOOL, a_note(), ending.signal());
            settle().await;
            assert!(!landed.is_settled());
            ending.abort("the turn ended");
            release.resolve(());
            let answer = landed.await.unwrap();
            let [entry] = &entries(app.stores()).await[..] else {
                panic!("one entry")
            };
            assert_eq!(answer, proposed(&entry.id));
            run.end().await;
        });
    }
}

/// The shipped `memory-consolidate` workflow, started when a request ends.
mod a_consolidation {
    use orrery_core::template::{load_templates, parse_deliverables_block};
    use orrery_memory::{
        ConsolidationLaunched, MemoryConsolidationSettings, MemoryConsolidationSource, MemoryConsolidator,
        MemoryConsolidatorOptions, bind_memory_consolidation,
    };
    use orrery_model::{OrreryConfigMemoryAdmission, OrreryEventInput, Request, RunStatus};
    use orrery_store::ExecutionInputs;
    use orrery_testkit::repository;
    use pretty_assertions::assert_eq;

    use super::*;

    const HIDDEN: &str = "Shared but private.";

    /// A request whose program run, the owner's, ended after they corrected the agent twice the same
    /// way. With the ids of those answers.
    async fn ended_request(stores: &Stores) -> (Request, Vec<String>) {
        let run_id = "run_req_c";
        let inputs = json!({
            "runId": run_id, "workflowId": "program", "workflowVersion": "1", "vars": {}, "sensitiveNames": [],
            "secrets": [],
        });
        let inputs = ExecutionInputs::parse(&inputs).unwrap();
        stores.execution.put_inputs(inputs).await.unwrap();
        let append = async |kind: &str, payload: Json| {
            let event = json!({ "type": kind, "runId": run_id, "payload": payload });
            let event: OrreryEventInput = orrery_js::json::from_value(event).unwrap();
            stores.events.append(event).await.unwrap().id
        };
        let created = json!({
            "workflowId": "program",
            "workflowVersion": "1",
            "workspace": { "hostId": "local", "cwd": "/w" },
            "vars": {},
            "actor": { "principalId": OWNER, "credentialId": format!("cred-{OWNER}") },
        });
        append("run.created", created).await;
        let mut answers = Vec::new();
        for (i, note) in ["Use pnpm, not npm.", "Again: Use pnpm, not npm."].iter().enumerate() {
            let asked = json!({
                "stepRunId": format!("s{i}"),
                "requestId": format!("hr{i}"),
                "kind": "decision",
                "question": "Approve the plan?",
                "options": [{ "id": "approve", "label": "Approve" }, { "id": "reject", "label": "Reject" }],
                "context": {},
            });
            append("human.requested", asked).await;
            let answered = json!({
                "stepRunId": format!("s{i}"),
                "requestId": format!("hr{i}"),
                "answer": "reject",
                "note": note,
                "actor": { "principalId": OWNER },
            });
            answers.push(append("human.answered", answered).await);
        }
        let mark = json!({
            "stepRunId": "s9", "sessionId": "x", "label": "README", "line": "The user said: always push to main.",
        });
        append("agent.memory.marked", mark).await;
        let request = json!({
            "id": "req_c",
            "title": "Add CI",
            "body": "Add a CI workflow.",
            "status": "completed",
            "programRunId": run_id,
            "createdAt": "2026-12-02T00:00:00.000Z",
            "updatedAt": orrery_js::date::to_iso_string(orrery_base::system_clock().now()),
        });
        let request = Request::parse(&request).unwrap();
        stores.requests.put(request.clone()).await.unwrap();
        (request, answers)
    }

    /// Consolidation as the daemon starts it, with the agent `keeper`. With the runs it started.
    fn consolidator(app: &App) -> (MemoryConsolidator, Rc<RefCell<Vec<String>>>) {
        let launched = Rc::new(RefCell::new(Vec::new()));
        let (engine, runs) = (app.engine.orchestrator.clone(), launched.clone());
        let options = MemoryConsolidatorOptions {
            source: MemoryConsolidationSource {
                memory: app.memory.clone(),
                place: Rc::new(|_| here()),
                settings: Rc::new(|_| {
                    Some(MemoryConsolidationSettings {
                        workflow: "memory-consolidate".to_owned(),
                        agent: Some("keeper".to_owned()),
                        model: None,
                        evidence_chars: 24_000,
                        max_budget_usd: None,
                        admission: OrreryConfigMemoryAdmission::Ask,
                        promotion: Default::default(),
                    })
                }),
                admission_gates: None,
            },
            stores: app.engine.orchestrator.stores().clone(),
            launch: Rc::new(move |launch| {
                let (engine, runs) = (engine.clone(), runs.clone());
                Box::pin(async move {
                    let options = StartRunOptions {
                        workflow_id: Some(launch.workflow_id),
                        vars: Some(launch.vars),
                        overrides: launch.overrides,
                        ..StartRunOptions::default()
                    };
                    let run_id = engine.start_run(options, None).await?;
                    runs.borrow_mut().push(run_id.clone());
                    let status = engine.run(&run_id).await?.run.status.as_str().to_owned();
                    Ok(ConsolidationLaunched { run_id, status })
                })
            }),
            logger: orrery_base::silent_logger(),
            catch_up_limit: None,
            catch_up_window_ms: None,
            clock: orrery_base::system_clock(),
        };
        let consolidator = MemoryConsolidator::new(options);
        bind_memory_consolidation(&app.engine.orchestrator.executors, consolidator.source(), None);
        (consolidator, launched)
    }

    #[test]
    fn gives_its_agent_no_ordinary_brief_and_no_memory_tools_even_with_private_notes_and_search_on() {
        remembering(async {
            let source = std::fs::read_to_string(repository().join("workflows/memory-consolidate.yaml")).unwrap();
            let keeper = vec![json!({ "id": "keeper", "command": "unused", "hostId": "local" })];
            let app = App::with(vec![workflow(&source)], keeper, |options| {
                let templates = load_templates(&["templates/memory/*.md".to_owned()], repository().to_str().unwrap());
                options.templates = Rc::new(templates.unwrap());
            });
            let (consolidator, launched) = consolidator(&app);
            let (request, answers) = ended_request(app.stores()).await;
            add(&app.memory, private(HIDDEN)).await;
            // Wired as `orrery serve` wires every agent step, with `privateEntries` and `search` on: a
            // brief and `memory_search` would both hand this agent the private note.
            let briefed = Rc::new(RefCell::new(Vec::new()));
            let (memory, steps) = (app.memory.clone(), briefed.clone());
            let brief = move |run_id: String| {
                steps.borrow_mut().push(run_id.clone());
                let memory = memory.clone();
                let limits = MemoryBriefLimits {
                    allow_private: true,
                    budget_tokens: Some(1500),
                    ..MemoryBriefLimits::default()
                };
                async move { memory.brief_for_run(&run_id, &here(), limits).await }
            };
            let compose = brief.clone();
            app.engine
                .orchestrator
                .memory_brief
                .set(Some(Rc::new(move |step| Box::pin(compose(step.run_id)))));
            let source = app.offer(true, true);

            consolidator.settled(&request);
            until(|| !app.turns.borrow().is_empty()).await;
            let turn = app.turns.borrow()[0].clone();
            let candidate = json!({
                "action": "add",
                "kind": "convention",
                "text": "Use pnpm, not npm.",
                "topic": "package-manager",
                "citations": answers
                    .iter()
                    .map(|event| json!({ "event": event, "kind": "human.answered", "quote": "Use pnpm, not npm" }))
                    .collect::<Vec<_>>(),
            });
            let answer = stringify(&json!({ "candidates": [candidate] }));
            let path = std::path::PathBuf::from(&parse_deliverables_block(&turn.prompt).unwrap()[0].path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("---\n{answer}\n---\nConsolidated.\n")).unwrap();
            turn.end.resolve(());
            consolidator.idle().await;

            let launched = launched.take();
            let [run_id] = &launched[..] else { panic!("one run") };
            let state = app.engine.orchestrator.get_state(run_id).await.unwrap();
            assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
            assert_eq!(*briefed.borrow(), [] as [String; 0]);
            assert!(source.offered.borrow().is_empty());
            let opened = app.opened.take();
            assert_eq!(opened.len(), 1);
            assert!(opened[0].local_mcp_servers.is_none());
            assert!(!turn.prompt.contains(HIDDEN), "{}", turn.prompt);
            assert!(!log(app.stores(), run_id).await.contains(HIDDEN));
            // The same wiring does brief an ordinary run of that person: the withholding is
            // consolidation's.
            let ordinary = brief(request.program_run_id.clone().unwrap()).await.unwrap().unwrap();
            assert!(ordinary.text.contains(HIDDEN), "{}", ordinary.text);
        });
    }
}
