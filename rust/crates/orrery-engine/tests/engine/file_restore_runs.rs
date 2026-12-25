//! A step's file checkpoint and the restore of its files, as a run records them: each turn's
//! checkpoint before its prompt, each file its agent's edit tools changed, and one restore at most.
//! From packages/engine/test/file-restore-1139.test.ts; what a restore itself does to the files is in
//! tests/file_restore.rs.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::recovery_preview::preview_recovery;
use orrery_base::{ErrorCode, Json, OrreryError, Result, Subscription, json};
use orrery_claude::file_checkpoints::file_digest;
use orrery_contracts::agents::{
    AgentSession, FileCheckpoints, FileEditListener, FileEditObservation, FileEditPhase, FileRewindApplied,
    FileRewindPreview, OpenSessionOptions, PromptOptions,
};
use orrery_js::json::{from_value, to_value};
use orrery_model::{
    EffectReviewDecision, FileCheckpoint, MutationActor, OrreryEvent, OrreryEventInput, OrreryEventPayload,
    OrreryEventType, StepRun,
};
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, RestoreFilesOptions, RestoredFiles, SessionFactory, SessionOrigin,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{EventFilter, EventListener, EventStore, EventSync};
use orrery_testkit::{FakeSession, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::{agents, assert_completed, end_turn};
use crate::support::{Engine, workflow};

const WORKFLOW: &str = r#"
id: single
name: Single
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

const CHECKPOINT: &str = "6f1c2a3b-4d5e-4f60-8a71-92b3c4d5e6f7";
const CLAUDE_SESSION: &str = "0a1b2c3d-4e5f-4a6b-8c7d-8e9f0a1b2c3d";

/// What `a.ts` holds before the step, after its first edit and after its last.
const BEFORE: &str = "export const a = 1;\n";
const EDITED: &str = "export const a = 2;\n";
const LEFT: &str = "export const a = 3;\n";

fn checkpoint() -> Json {
    json!({ "id": CHECKPOINT, "session": CLAUDE_SESSION })
}

type Rewind = Rc<dyn Fn() -> Result<FileRewindApplied>>;

/// Claude Code in every session of the test: its file checkpoints, and what it was asked.
struct ClaudeCode {
    a: PathBuf,
    notes: PathBuf,
    rewind: RefCell<Rewind>,
    listeners: RefCell<Vec<FileEditListener>>,
    previews: RefCell<Vec<String>>,
    rewinds: RefCell<Vec<String>>,
    prompts: RefCell<Vec<PromptOptions>>,
}

impl ClaudeCode {
    async fn tell(&self, phase: FileEditPhase) {
        let path = text(&self.a);
        let observation = FileEditObservation {
            tool_use_id: "toolu_w".to_owned(),
            phase,
            digest: file_digest(&path).await,
            path,
        };
        let listeners = self.listeners.borrow().clone();
        for listener in listeners {
            listener(observation.clone()).await;
        }
    }
}

#[async_trait(?Send)]
impl FileCheckpoints for ClaudeCode {
    fn session_id(&self) -> &str {
        CLAUDE_SESSION
    }
    fn observe(&self, listener: FileEditListener) -> Subscription {
        self.listeners.borrow_mut().push(listener);
        Subscription::none()
    }
    async fn preview(&self, checkpoint: &str) -> Result<FileRewindPreview> {
        self.previews.borrow_mut().push(checkpoint.to_owned());
        Ok(FileRewindPreview {
            can_rewind: true,
            files: vec![text(&self.a), text(&self.notes)],
            insertions: Some(3),
            deletions: Some(1),
            error: None,
        })
    }
    async fn rewind(&self, checkpoint: &str) -> Result<FileRewindApplied> {
        self.rewinds.borrow_mut().push(checkpoint.to_owned());
        let rewind = self.rewind.borrow().clone();
        rewind()
    }
}

struct Factory {
    claude: Rc<ClaudeCode>,
    /// Whether its sessions keep file checkpoints.
    checkpoints: Cell<bool>,
    /// What each session was opened with, and the session.
    opened: RefCell<Vec<(Json, Rc<FakeSession>)>>,
}

#[async_trait(?Send)]
impl SessionFactory for Factory {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let n = self.opened.borrow().len() + 1;
        let mut session = FakeSession::new(&format!("sess_{n}"), &options.agent.id);
        if self.checkpoints.get() {
            session.file_checkpoints = Some(self.claude.clone());
        }
        let claude = self.claude.clone();
        session.on_prompt = Some(Box::new(move |_, options| {
            let claude = claude.clone();
            Box::pin(async move {
                claude.prompts.borrow_mut().push(options);
                // Claude's Write tool, seen before and after it runs.
                claude.tell(FileEditPhase::Before).await;
                fs::write(&claude.a, EDITED).unwrap();
                claude.tell(FileEditPhase::After).await;
                end_turn()
            })
        }));
        let session = Rc::new(session);
        let asked = json!({
            "resumeSessionId": options.resume_session_id,
            "requireContextRecovery": options.require_context_recovery,
            "cwd": options.cwd,
            "agent": options.agent.id,
            "mcpServers": options.agent.mcp_servers.len(),
            "host": options.host.id(),
        });
        self.opened.borrow_mut().push((asked, session.clone()));
        Ok(session)
    }
}

/// The engine's own log, but that it takes nothing while it is `full`, and that somebody does
/// something the moment a restore is recorded as started.
struct Log {
    inner: Rc<dyn EventStore>,
    full: Rc<Cell<bool>>,
    on_restore_started: Rc<RefCell<Option<Box<dyn FnOnce()>>>>,
}

#[async_trait(?Send)]
impl EventStore for Log {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        if self.full.get() {
            return Err(OrreryError::plain("disk full"));
        }
        let started = matches!(input.payload, OrreryEventPayload::StepFilesRestoreStarted(_));
        let event = self.inner.append(input).await?;
        if started && let Some(act) = self.on_restore_started.take() {
            act();
        }
        Ok(event)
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

struct App {
    engine: Engine,
    dir: TempWorkspace,
    claude: Rc<ClaudeCode>,
    factory: Rc<Factory>,
    full: Rc<Cell<bool>>,
    on_restore_started: Rc<RefCell<Option<Box<dyn FnOnce()>>>>,
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn wound_back() -> Result<FileRewindApplied> {
    Ok(FileRewindApplied {
        can_rewind: true,
        skipped_links: Some(0),
        error: None,
    })
}

impl App {
    fn new() -> Self {
        let dir = TempWorkspace::new();
        let (a, notes) = (dir.join("a.ts"), dir.join("notes.md"));
        let original = (a.clone(), notes.clone());
        let claude = Rc::new(ClaudeCode {
            a,
            notes,
            // What each file held before the step's first edit of it. The step made `notes.md`.
            rewind: RefCell::new(Rc::new(move || {
                fs::write(&original.0, BEFORE).unwrap();
                fs::remove_file(&original.1).unwrap();
                wound_back()
            })),
            listeners: RefCell::default(),
            previews: RefCell::default(),
            rewinds: RefCell::default(),
            prompts: RefCell::default(),
        });
        let factory = Rc::new(Factory {
            claude: claude.clone(),
            checkpoints: Cell::new(true),
            opened: RefCell::default(),
        });
        let (full, on_restore_started) = (Rc::new(Cell::new(false)), Rc::default());
        let engine = Engine::with([workflow(WORKFLOW)], |options| {
            options.agents = agents(json!([{ "id": "claude", "command": "unused", "roles": ["coder"] }]));
            options.session_factory = factory.clone();
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(dir.path().to_string_lossy())));
            options.stores.events = Rc::new(Log {
                inner: options.stores.events.clone(),
                full: full.clone(),
                on_restore_started: Rc::clone(&on_restore_started),
            });
        });
        App {
            engine,
            dir,
            claude,
            factory,
            full,
            on_restore_started,
        }
    }

    /// A run whose interpreter died inside `work` after Claude edited `a.ts`, created `notes.md`, ran
    /// a shell command and an MCP tool: the files on disk hold what Claude's edits left.
    async fn interrupted(&self, checkpointed: bool) -> String {
        let (a, notes) = (text(&self.claude.a), text(&self.claude.notes));
        fs::write(&a, BEFORE).unwrap();
        let run_id = self.engine.open("single").await;
        let record = async |mut event: Json| {
            // The store gives it its own.
            event["id"] = json!("e");
            event["seq"] = json!(0);
            event["runId"] = json!(run_id);
            event["at"] = json!("2026-12-01T00:00:00.000Z");
            let event: OrreryEvent = from_value(event).unwrap();
            self.engine.record(&run_id, event.payload).await;
        };
        let turn = |hash: &str, preview: &str, follow_up: i64, id: &str| {
            let mut turn = json!({
                "stepRunId": "s_w", "sessionId": "ses_a", "promptHash": hash, "promptPreview": preview,
                "followUp": follow_up,
            });
            if checkpointed {
                turn["fileCheckpoint"] = json!({ "id": id, "session": CLAUDE_SESSION });
            }
            json!({ "type": "agent.turn.started", "payload": turn })
        };
        let observed = async |id: &str, phase: &str, path: &str| {
            let payload = json!({
                "stepRunId": "s_w", "sessionId": "ses_a", "toolCallId": id, "phase": phase, "path": path,
                "digest": file_digest(path).await,
            });
            record(json!({ "type": "agent.file.observed", "payload": payload })).await;
        };
        let call = async |id: &str, title: &str, kind: &str, args: Option<Json>| {
            let mut update = json!({ "kind": "tool_call", "toolCallId": id, "title": title, "toolKind": kind });
            if let Some(args) = args {
                let text = args.to_string();
                update["args"] = json!({ "text": text, "length": text.len() });
            }
            let payload = json!({ "stepRunId": "s_w", "sessionId": "ses_a", "update": update });
            record(json!({ "type": "agent.update", "payload": payload })).await;
        };
        record(json!({ "type": "run.started", "payload": {} })).await;
        self.engine.step(&run_id, "s_w", "work", "agent").await;
        let opened = json!({
            "stepRunId": "s_w", "sessionId": "ses_a", "agentId": "claude", "hostId": "local", "cwd": self.dir.path(),
        });
        record(json!({ "type": "agent.session.opened", "payload": opened })).await;
        record(turn("h", "do it", 0, CHECKPOINT)).await;
        call("t1", "Edit", "edit", Some(json!({ "file_path": a }))).await;
        observed("t1", "before", &a).await;
        fs::write(&a, EDITED).unwrap();
        observed("t1", "after", &a).await;
        call("t2", "Write", "edit", Some(json!({ "file_path": notes }))).await;
        observed("t2", "before", &notes).await;
        fs::write(&notes, "# notes\n").unwrap();
        observed("t2", "after", &notes).await;
        call("t3", "Bash", "execute", Some(json!({ "command": "npm version patch" }))).await;
        call("t4", "mcp__db__migrate", "other", None).await;
        // A second edit of a.ts: the last digest moves on, the first stays what the step began from.
        observed("t5", "before", &a).await;
        fs::write(&a, LEFT).unwrap();
        observed("t5", "after", &a).await;
        // A later turn of the same step names its own checkpoint; the step's first one is what counts.
        if checkpointed {
            record(turn("h2", "fix it", 1, "7e2d3c4b-5a69-4b70-9c81-a3b4c5d6e7f8")).await;
        }
        run_id
    }

    /// `restoreFiles`, when the operator says nothing else writes the files until it ends.
    async fn restore(&self, run_id: &str, step_run_id: &str) -> Result<RestoredFiles> {
        let options = RestoreFilesOptions {
            actor: Some(MutationActor::new("operator".to_owned())),
            exclusive: true,
        };
        self.engine
            .orchestrator
            .restore_files(run_id, step_run_id, options)
            .await
    }

    #[track_caller]
    fn assert_refused(refused: Result<RestoredFiles>, why: &str) {
        let refused = refused.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::RunState);
        assert!(refused.message().contains(why), "{}", refused.message());
    }

    async fn events(&self, run_id: &str) -> Vec<Json> {
        let events = self.engine.orchestrator.stores().events.read(run_id).await.unwrap();
        events.iter().map(to_value).collect()
    }

    async fn restore_events(&self, run_id: &str) -> Vec<Json> {
        let mut events = self.events(run_id).await;
        events.retain(|event| event["type"].as_str().unwrap().starts_with("step.files."));
        events
    }

    /// What a recovery preview says of the interrupted step.
    async fn uncertain(&self, run_id: &str) -> Json {
        let stores = self.engine.orchestrator.stores();
        let preview = preview_recovery(stores, run_id, Default::default()).await.unwrap();
        to_value(&preview.uncertain[0])
    }

    async fn step(&self, run_id: &str, node_id: &str) -> StepRun {
        let state = self.engine.orchestrator.get_state(run_id).await.unwrap();
        let mut steps = state.steps.into_values();
        steps.find(|step| step.node_id == node_id).unwrap()
    }

    fn a_holds(&self) -> String {
        fs::read_to_string(&self.claude.a).unwrap()
    }

    fn opened(&self) -> usize {
        self.factory.opened.borrow().len()
    }

    fn files(&self, a: &str, notes: &str) -> Json {
        json!([{ "path": self.claude.a, "status": a }, { "path": self.claude.notes, "status": notes }])
    }
}

#[test]
fn records_each_turns_checkpoint_before_the_prompt_sends_the_same_id_and_records_each_edits_file() {
    local(async {
        let app = App::new();
        fs::write(&app.claude.a, BEFORE).unwrap();
        let state = app.engine.start_and_run("single", json!({})).await;
        assert_completed(&state);
        let events = app.events(&state.run.id).await;
        let of = |event_type: OrreryEventType| {
            let events = events.iter().filter(move |event| event["type"] == event_type.as_str());
            events.map(|event| &event["payload"]).collect::<Vec<_>>()
        };
        let started = of(OrreryEventType::AgentTurnStarted);
        assert_eq!(started.len(), 1);
        let recorded: FileCheckpoint = from_value(started[0]["fileCheckpoint"].clone()).unwrap();
        assert_eq!(recorded.session, CLAUDE_SESSION);
        assert_eq!(
            app.claude.prompts.borrow()[0].file_checkpoint,
            Some(recorded.id.clone())
        );
        let work = app.step(&state.run.id, "work").await;
        assert_eq!(work.file_checkpoint, Some(recorded));

        let observed = of(OrreryEventType::AgentFileObserved);
        let seen = |phase: &str| {
            let path = &app.claude.a;
            json!({ "stepRunId": work.id, "toolCallId": "toolu_w", "phase": phase, "path": path })
        };
        assert_includes(&observed, json!([seen("before"), seen("after")]));
        assert_ne!(observed[0]["digest"], observed[1]["digest"]);
        assert_eq!(observed[1]["digest"], file_digest(&text(&app.claude.a)).await);
        // The checkpoint was on record before Claude could change anything.
        let types: Vec<&str> = events.iter().map(|event| event["type"].as_str().unwrap()).collect();
        let at = |wanted: &str| types.iter().position(|kind| *kind == wanted).unwrap();
        assert!(at("agent.turn.started") < at("agent.file.observed"), "{types:?}");
    });
}

#[test]
fn a_session_without_checkpoints_gets_no_id_and_its_turns_record_none() {
    local(async {
        let app = App::new();
        app.factory.checkpoints.set(false);
        let state = app.engine.start_and_run("single", json!({})).await;
        let events = app.events(&state.run.id).await;
        let started = events.iter().find(|event| event["type"] == "agent.turn.started");
        assert_eq!(started.unwrap()["payload"].get("fileCheckpoint"), None);
        assert!(events.iter().all(|event| event["type"] != "agent.file.observed"));
        assert_eq!(app.claude.prompts.borrow()[0].file_checkpoint, None);
    });
}

#[test]
fn reviewing_the_step_touches_no_file_and_opens_no_session() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted(true).await;
        assert_includes(
            &app.uncertain(&run_id).await,
            json!({ "stepRunId": "s_w", "fileCheckpoint": true }),
        );
        let reviewed =
            app.engine
                .orchestrator
                .review_effect(&run_id, "s_w", EffectReviewDecision::Abandon, Default::default());
        reviewed.await.unwrap();
        assert_eq!(app.opened(), 0);
        assert_eq!(app.a_holds(), LEFT);
        assert_eq!(fs::read_to_string(&app.claude.notes).unwrap(), "# notes\n");
        assert_eq!(app.restore_events(&run_id).await, Vec::<Json>::new());
    });
}

#[test]
fn puts_back_exactly_what_each_file_held_before_the_step_in_the_resumed_session_once() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted(true).await;
        let RestoredFiles { state, restore } = app.restore(&run_id, "s_w").await.unwrap();

        {
            let opened = app.factory.opened.borrow();
            assert_eq!(opened.len(), 1);
            let (asked, session) = &opened[0];
            // Claude Code's session resumed, required, where the step ran; no MCP server, no turn.
            assert_eq!(
                *asked,
                json!({
                    "resumeSessionId": CLAUDE_SESSION,
                    "requireContextRecovery": true,
                    "cwd": app.dir.path(),
                    "agent": "claude",
                    "mcpServers": 0,
                    "host": "local",
                })
            );
            assert_eq!(*app.claude.previews.borrow(), [CHECKPOINT]);
            assert_eq!(*app.claude.rewinds.borrow(), [CHECKPOINT]);
            assert!(app.claude.prompts.borrow().is_empty());
            assert_eq!(session.closes.get(), 1);
        }

        // Byte for byte what the step began from; the file it created is gone.
        assert_eq!(app.a_holds(), BEFORE);
        assert!(!app.claude.notes.exists());

        let ended = json!({
            "outcome": "restored",
            "checkpoint": checkpoint(),
            "files": app.files("restored", "restored"),
            "skippedLinks": 0,
            "notRestored": [
                { "toolCallId": "t3", "title": "Bash", "command": "npm version patch" },
                { "toolCallId": "t4", "title": "mcp__db__migrate" },
            ],
        });
        assert_eq!(to_value(&restore), ended);
        let mut recorded = app.restore_events(&run_id).await;
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0]["type"], "step.files.restore.started");
        assert_eq!(
            recorded[0]["payload"],
            json!({
                "stepRunId": "s_w",
                "checkpoint": checkpoint(),
                "files": [app.claude.a, app.claude.notes],
                "actor": { "principalId": "operator" },
            })
        );
        assert_eq!(recorded[1]["type"], "step.files.restored");
        let payload = recorded[1]["payload"].as_object_mut().unwrap();
        assert_eq!(payload.remove("stepRunId"), Some(json!("s_w")));
        assert_eq!(recorded[1]["payload"], ended);
        assert_includes(
            &state.steps["s_w"].files_restore,
            json!({ "state": "ended", "outcome": "restored" }),
        );

        // A second restore is refused before anything is opened.
        App::assert_refused(app.restore(&run_id, "s_w").await, "already restored");
        assert_eq!(app.opened(), 1);

        assert_eq!(
            app.uncertain(&run_id).await["filesRestore"],
            json!({ "state": "restored", "restored": 2, "unconfirmed": 0, "notRestored": 2 })
        );
    });
}

#[test]
fn a_refused_restore_records_nothing_so_restoring_stays_open_once_the_files_are_claudes_again() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted(true).await;
        // The operator fixes a.ts by hand before restoring.
        fs::write(&app.claude.a, "export const a = 42; // mine\n").unwrap();
        let refused = app.restore(&run_id, "s_w").await.unwrap().restore;
        assert_includes(
            &refused,
            json!({ "outcome": "refused", "files": app.files("changed", "ours") }),
        );
        assert!(app.claude.rewinds.borrow().is_empty());
        assert_eq!(app.a_holds(), "export const a = 42; // mine\n");
        assert_eq!(app.restore_events(&run_id).await, Vec::<Json>::new());

        fs::write(&app.claude.a, LEFT).unwrap();
        let restore = app.restore(&run_id, "s_w").await.unwrap().restore;
        assert_includes(&restore, json!({ "outcome": "restored" }));
    });
}

#[test]
fn a_restore_whose_outcome_is_unknown_is_never_repeated() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted(true).await;
        *app.claude.rewind.borrow_mut() =
            Rc::new(|| Err(OrreryError::new(ErrorCode::AgentTransport, "Claude Code exited")));
        let restore = to_value(&app.restore(&run_id, "s_w").await.unwrap().restore);
        assert_includes(
            &restore,
            json!({
                "outcome": "uncertain",
                "files": app.files("unconfirmed", "unconfirmed"),
                "reason": "Claude Code exited",
            }),
        );
        assert_eq!(restore.get("skippedLinks"), None);
        assert_includes(
            &app.restore_events(&run_id).await,
            json!([{ "type": "step.files.restore.started" }, { "type": "step.files.restored" }]),
        );
        App::assert_refused(
            app.restore(&run_id, "s_w").await,
            "already ran (uncertain); check the files yourself",
        );
        assert_eq!(app.opened(), 1);
    });
}

#[test]
fn an_outcome_that_cannot_be_recorded_leaves_the_restore_started_and_it_is_not_repeated() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted(true).await;
        // The rewind runs; the log refuses every write after it.
        let (full, a, notes) = (app.full.clone(), app.claude.a.clone(), app.claude.notes.clone());
        *app.claude.rewind.borrow_mut() = Rc::new(move || {
            fs::write(&a, BEFORE).unwrap();
            fs::remove_file(&notes).unwrap();
            full.set(true);
            wound_back()
        });
        let error = app.restore(&run_id, "s_w").await.unwrap_err();
        assert!(error.message().contains("disk full"), "{}", error.message());
        app.full.set(false);

        assert_includes(
            &app.restore_events(&run_id).await,
            json!([{ "type": "step.files.restore.started" }]),
        );
        assert_includes(
            &app.step(&run_id, "work").await.files_restore,
            json!({ "state": "started", "files": [app.claude.a, app.claude.notes] }),
        );
        assert_eq!(app.uncertain(&run_id).await["filesRestore"]["state"], "started");

        App::assert_refused(app.restore(&run_id, "s_w").await, "outcome is unknown");
        assert_eq!(app.opened(), 1);
    });
}

#[test]
fn a_withdrawn_restore_may_be_tried_again_once_the_file_is_claudes_again() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted(true).await;
        // Someone saves a.ts in the moment between the first check and the handoff to Claude Code.
        let a = app.claude.a.clone();
        *app.on_restore_started.borrow_mut() = Some(Box::new(move || {
            fs::write(&a, "export const a = 42; // mine\n").unwrap();
        }));
        let RestoredFiles { state, restore } = app.restore(&run_id, "s_w").await.unwrap();
        let restore = to_value(&restore);
        assert_includes(
            &restore,
            json!({ "outcome": "withdrawn", "files": app.files("changed", "ours") }),
        );
        let reason = restore["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("changed after the restore started: 1 of the files"),
            "{reason}"
        );
        assert_eq!(*app.claude.previews.borrow(), [CHECKPOINT]);
        assert!(app.claude.rewinds.borrow().is_empty());
        assert_eq!(app.a_holds(), "export const a = 42; // mine\n");
        assert_eq!(fs::read_to_string(&app.claude.notes).unwrap(), "# notes\n");
        assert_includes(
            &app.restore_events(&run_id).await,
            json!([{ "type": "step.files.restore.started" }, { "type": "step.files.restored" }]),
        );
        assert_includes(
            &state.steps["s_w"].files_restore,
            json!({ "state": "ended", "outcome": "withdrawn" }),
        );

        // Claude Code was never asked, so a later restore may be tried.
        fs::write(&app.claude.a, LEFT).unwrap();
        let restore = app.restore(&run_id, "s_w").await.unwrap().restore;
        assert_includes(&restore, json!({ "outcome": "restored" }));
        assert_eq!(app.a_holds(), BEFORE);
    });
}

#[test]
fn refuses_a_step_without_a_checkpoint_and_one_that_finished() {
    local(async {
        let none = App::new();
        let run_id = none.interrupted(false).await;
        App::assert_refused(none.restore(&run_id, "s_w").await, "no file checkpoint");
        assert_eq!(none.opened(), 0);

        let done = App::new();
        fs::write(&done.claude.a, BEFORE).unwrap();
        let state = done.engine.start_and_run("single", json!({})).await;
        let work = done.step(&state.run.id, "work").await;
        App::assert_refused(done.restore(&state.run.id, &work.id).await, "only an interrupted step");
        assert_eq!(done.opened(), 1);
    });
}
