//! #357: an agent turn's record is the evidence that a prompt may have been sent, so it is synced to
//! durable storage before the prompt goes out; a store that cannot sync it never sends one. From
//! packages/engine/test/dispatch-fence.e2e.test.ts.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{JsonObject, OrreryError, Result, Subscription, json, node_path, system_clock};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, ExecOptions, ExecResult, HostFileSystem, HostSpec, LocalHost,
    OpenSessionOptions, PromptInput, ReadBytesOptions, SpawnAgentOptions, TurnResult, WriteBytesSource,
    mark_host_file_missing,
};
use orrery_core::template::parse_deliverables_block;
use orrery_core::util::frontmatter::serialize_front_matter;
use orrery_model::{AgentSpec, OrreryEvent, OrreryEventInput, OrreryEventType, PermissionPolicy, RunStatus};
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{EventFilter, EventListener, EventRange, EventStore, EventSync, Stores, memory_stores};
use orrery_testkit::{FakeSession, TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::agents::failing_loudly;
use crate::support::{Engine, executors, workflow};

const WORKFLOW: &str = r#"
id: fence
name: Dispatch fence
version: "1"
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Write the note."
    completion: { maxAttempts: 2 }
    produces:
      - { kind: note, path: ".orrery/note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

/// The files of this machine, for a host that starts nothing.
struct Files;

fn io(error: std::io::Error) -> OrreryError {
    let missing = error.kind() == std::io::ErrorKind::NotFound;
    let error = OrreryError::foreign(error);
    if missing { mark_host_file_missing(error) } else { error }
}

#[async_trait(?Send)]
impl HostFileSystem for Files {
    async fn read_file(&self, path: &str) -> Result<String> {
        fs::read_to_string(path).map_err(io)
    }
    async fn read_file_bytes(&self, _: &str, _: ReadBytesOptions) -> Result<Vec<u8>> {
        Err(OrreryError::plain("text-only fixture"))
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        fs::write(path, content).map_err(io)
    }
    async fn write_file_bytes(&self, _: &str, _: WriteBytesSource) -> Result<()> {
        Err(OrreryError::plain("unused"))
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(Path::new(path).exists())
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        Ok(paths.iter().map(|path| Path::new(path).exists()).collect())
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        fs::create_dir_all(path).map_err(io)
    }
}

struct Host(HostSpec);

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.0.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.0
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        Rc::new(Files)
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        Err(OrreryError::plain("this test starts no process"))
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        Err(OrreryError::plain("this test runs no command"))
    }
    fn join_path(&self, parts: &[&str]) -> String {
        node_path::join(parts)
    }
}

type Prompts = Rc<RefCell<Vec<String>>>;

/// The scripted agent: it keeps each prompt it is sent, and then writes a note wherever that prompt
/// asks for one.
struct Scripted(Prompts);

fn play(prompts: &Prompts, input: PromptInput) -> Result<TurnResult> {
    let blocks = input.into_blocks();
    let text: Vec<&str> = blocks.iter().filter_map(|block| block.as_text()).collect();
    let text = text.join("\n");
    prompts.borrow_mut().push(text.clone());
    let data = JsonObject::from_iter([("status".to_owned(), json!("done"))]);
    for deliverable in parse_deliverables_block(&text)? {
        assert_eq!(deliverable.kind, "note");
        let path = Path::new(&deliverable.path);
        fs::create_dir_all(path.parent().expect("a directory")).map_err(io)?;
        fs::write(path, serialize_front_matter(&data, "noted")).map_err(io)?;
    }
    Ok(TurnResult::new(StopReason::EndTurn, 1))
}

#[async_trait(?Send)]
impl SessionFactory for Scripted {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let mut session = FakeSession::new("session", &options.agent.id);
        session.cwd = options.cwd;
        let prompts = self.0.clone();
        session.on_prompt = Some(Box::new(move |input, _| {
            let played = play(&prompts, input);
            Box::pin(async { played })
        }));
        Ok(Rc::new(session))
    }
}

#[derive(Debug, PartialEq)]
struct Synced {
    r#type: OrreryEventType,
    prompts: usize,
}

/// The memory store's events, recording what was synced and how many prompts had gone out by then.
struct Observed {
    events: Rc<dyn EventStore>,
    sync: bool,
    synced: Rc<RefCell<Vec<Synced>>>,
    prompts: Prompts,
}

#[async_trait(?Send)]
impl EventStore for Observed {
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.sync.then_some(self)
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.events.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.events.read(run_id).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.events.read_types(run_id, types).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.events.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.events.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.events.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.events.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventSync for Observed {
    async fn synchronize_event(&self, event: &OrreryEvent) -> Result<OrreryEvent> {
        self.synced.borrow_mut().push(Synced {
            r#type: event.event_type(),
            prompts: self.prompts.borrow().len(),
        });
        let store = self.events.event_sync().expect("a store in memory syncs");
        store.synchronize_event(event).await
    }
}

struct App {
    engine: Engine,
    prompts: Prompts,
    synced: Rc<RefCell<Vec<Synced>>>,
    _dir: TempWorkspace,
}

fn setup(sync: bool) -> App {
    let dir = TempWorkspace::new();
    let (prompts, synced) = (Prompts::default(), Rc::default());
    let base = memory_stores(None);
    let events = Observed {
        events: base.events.clone(),
        sync,
        synced: Rc::clone(&synced),
        prompts: prompts.clone(),
    };
    let agents = AgentRegistry::new(system_clock());
    let machine = Host(LocalHost::new("local".to_owned()).into());
    agents.add_host(Rc::new(machine)).unwrap();
    let scripted = AgentSpec {
        roles: vec!["builder".to_owned()],
        ..AgentSpec::new("scripted".to_owned(), PermissionPolicy::default())
    };
    agents.add_agent(scripted).unwrap();
    let engine = Engine::with([workflow(WORKFLOW)], |options| {
        options.stores = Stores {
            events: Rc::new(events),
            ..base
        };
        options.clock = None;
        options.agents = Rc::new(agents);
        options.executors = Some(failing_loudly(executors([]), "agent"));
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(dir.path().to_str().unwrap())));
        options.session_factory = Rc::new(Scripted(prompts.clone()));
    });
    App {
        engine,
        prompts,
        synced,
        _dir: dir,
    }
}

#[test]
fn syncs_each_turn_record_before_its_prompt_is_sent() {
    local(async {
        let app = setup(true);
        let state = app.engine.start_and_run("fence", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let synced = app.synced.borrow();
        let turns = synced
            .iter()
            .filter(|synced| synced.r#type == OrreryEventType::AgentTurnStarted);
        let turns: Vec<usize> = turns.map(|turn| turn.prompts).collect();
        assert!(!turns.is_empty());
        // The n-th turn was durable while only n-1 prompts had gone out.
        assert_eq!(turns, Vec::from_iter(0..turns.len()));
    });
}

#[test]
fn sends_no_prompt_through_a_store_that_cannot_sync_the_turn_record_and_does_not_retry() {
    local(async {
        let app = setup(false);
        let state = app.engine.start_and_run("fence", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let code = state.run.error.as_ref().map(|error| &*error.code);
        assert_eq!(code, Some("NOT_SUPPORTED"), "{:?}", state.run.error);
        assert_eq!(*app.prompts.borrow(), Vec::<String>::new());
        // The record was written before the sync was refused, so the step counts as dispatched and
        // waits for review instead of being retried.
        let steps = state.step_order.iter().map(|id| &state.steps[id]);
        let builds = steps.filter(|step| step.node_id == "build");
        let builds: Vec<(i64, bool)> = builds.map(|step| (step.attempt, step.dispatched)).collect();
        assert_eq!(builds, [(1, true)]);
    });
}
