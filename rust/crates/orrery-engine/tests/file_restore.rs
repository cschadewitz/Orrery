//! From packages/engine/test/file-restore-1139.test.ts: restoring an interrupted step's files to
//! its file checkpoint, as far as `restore_step_files` does it. Recording a turn's checkpoint and
//! refusing a second restore are the orchestrator's.

use std::cell::{Cell, RefCell};
use std::fs;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result, Subscription, system_clock};
use orrery_claude::file_checkpoints::file_digest;
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, FileCheckpoints, FileEditListener, FileRewindApplied, FileRewindPreview,
    OpenSessionOptions,
};
use orrery_engine::file_restore::{StepFileRestoreOptions, restore_step_files, uncheckpointed_calls};
use orrery_js::json::{from_value, to_value};
use orrery_model::{
    AgentSpec, FileCheckpoint, FileRestore, McpServerConfig, OrreryEvent, OrreryEventPayload, PermissionPolicy,
    StepRun, StepStatus,
};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_testkit::agents::ScriptedHost;
use orrery_testkit::{FakeSession, Lines, local};

use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

const CHECKPOINT: &str = "6f1c2a3b-4d5e-4f60-8a71-92b3c4d5e6f7";
const CLAUDE_SESSION: &str = "0a1b2c3d-4e5f-4a6b-8c7d-8e9f0a1b2c3d";

fn checkpoint() -> Value {
    json!({ "id": CHECKPOINT, "session": CLAUDE_SESSION })
}

type Preview = Box<dyn Fn() -> Result<FileRewindPreview>>;
type Rewind = Box<dyn Fn() -> Result<FileRewindApplied>>;

/// What Claude Code answers, and what it was asked.
struct ClaudeCode {
    preview: RefCell<Preview>,
    rewind: RefCell<Rewind>,
    previews: RefCell<Vec<String>>,
    rewinds: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl FileCheckpoints for ClaudeCode {
    fn session_id(&self) -> &str {
        CLAUDE_SESSION
    }
    fn observe(&self, _: FileEditListener) -> Subscription {
        panic!("a restore watches no edits")
    }
    async fn preview(&self, checkpoint: &str) -> Result<FileRewindPreview> {
        self.previews.borrow_mut().push(checkpoint.to_owned());
        (self.preview.borrow())()
    }
    async fn rewind(&self, checkpoint: &str) -> Result<FileRewindApplied> {
        self.rewinds.borrow_mut().push(checkpoint.to_owned());
        (self.rewind.borrow())()
    }
}

struct Factory {
    claude: Rc<ClaudeCode>,
    checkpoints: Cell<bool>,
    fail: RefCell<Option<OrreryError>>,
    /// The options of each session that was opened, and the session.
    opened: RefCell<Vec<(Value, Rc<FakeSession>)>>,
}

#[async_trait(?Send)]
impl SessionFactory for Factory {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        if let Some(error) = self.fail.borrow().clone() {
            return Err(error);
        }
        let mut session = FakeSession::new("sess_1", &options.agent.id);
        session.file_checkpoints = self
            .checkpoints
            .get()
            .then(|| self.claude.clone() as Rc<dyn FileCheckpoints>);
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

type Appended = Rc<dyn Fn(&OrreryEventPayload) -> Result<()>>;

struct App {
    dir: TempDir,
    a: String,
    notes: String,
    claude: Rc<ClaudeCode>,
    factory: Rc<Factory>,
    events: Vec<OrreryEvent>,
    /// Called for each event before it counts as recorded.
    appending: RefCell<Appended>,
    recorded: Rc<RefCell<Vec<OrreryEventPayload>>>,
}

fn event(kind: &str, payload: Value) -> OrreryEvent {
    from_value(json!({
        "id": "e", "seq": 0, "runId": "r", "at": "2026-12-01T00:00:00.000Z", "type": kind, "payload": payload,
    }))
    .unwrap()
}

/// A run whose interpreter died inside `work` after Claude edited `a.ts`, created `notes.md`, ran a
/// shell command and an MCP tool: the files on disk hold what Claude's edits left.
async fn interrupted() -> App {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let (a, notes) = (path("a.ts"), path("notes.md"));
    let mut events = vec![
        event(
            "agent.session.opened",
            json!({ "stepRunId": "s_w", "sessionId": "ses_a", "agentId": "claude", "hostId": "local", "cwd": dir.path() }),
        ),
        event(
            "agent.turn.started",
            json!({
                "stepRunId": "s_w", "sessionId": "ses_a", "promptHash": "h", "promptPreview": "do it", "followUp": 0,
                "fileCheckpoint": checkpoint(),
            }),
        ),
    ];
    let call = |id: &str, title: &str, kind: &str, args: Option<Value>| {
        let mut update = json!({ "kind": "tool_call", "toolCallId": id, "title": title, "toolKind": kind });
        if let Some(args) = args {
            let text = args.to_string();
            update["args"] = json!({ "text": text, "length": text.len() });
        }
        event(
            "agent.update",
            json!({ "stepRunId": "s_w", "sessionId": "ses_a", "update": update }),
        )
    };
    let observed = async |id: &str, phase: &str, path: &str| {
        event(
            "agent.file.observed",
            json!({
                "stepRunId": "s_w", "sessionId": "ses_a", "toolCallId": id, "phase": phase, "path": path,
                "digest": file_digest(path).await,
            }),
        )
    };
    fs::write(&a, "export const a = 1;\n").unwrap();
    events.push(call("t1", "Edit", "edit", Some(json!({ "file_path": a }))));
    events.push(observed("t1", "before", &a).await);
    fs::write(&a, "export const a = 2;\n").unwrap();
    events.push(observed("t1", "after", &a).await);
    events.push(call("t2", "Write", "edit", Some(json!({ "file_path": notes }))));
    events.push(observed("t2", "before", &notes).await);
    fs::write(&notes, "# notes\n").unwrap();
    events.push(observed("t2", "after", &notes).await);
    events.push(call(
        "t3",
        "Bash",
        "execute",
        Some(json!({ "command": "npm version patch" })),
    ));
    events.push(call("t4", "mcp__db__migrate", "other", None));
    // A second edit of a.ts: the last digest moves on, the first stays what the step began from.
    events.push(observed("t5", "before", &a).await);
    fs::write(&a, "export const a = 3;\n").unwrap();
    events.push(observed("t5", "after", &a).await);
    // A later turn of the same step names its own checkpoint; the step's first one is what counts.
    events.push(event(
        "agent.turn.started",
        json!({
            "stepRunId": "s_w", "sessionId": "ses_a", "promptHash": "h2", "promptPreview": "fix it", "followUp": 1,
            "fileCheckpoint": { "id": "7e2d3c4b-5a69-4b70-9c81-a3b4c5d6e7f8", "session": CLAUDE_SESSION },
        }),
    ));

    let files = vec![a.clone(), notes.clone()];
    let put_back = (a.clone(), notes.clone());
    let claude = Rc::new(ClaudeCode {
        preview: RefCell::new(Box::new(move || {
            Ok(FileRewindPreview {
                can_rewind: true,
                files: files.clone(),
                insertions: Some(3),
                deletions: Some(1),
                ..FileRewindPreview::default()
            })
        })),
        rewind: RefCell::new(Box::new(move || {
            fs::write(&put_back.0, "export const a = 1;\n").unwrap();
            fs::remove_file(&put_back.1).unwrap();
            Ok(wound_back(0))
        })),
        previews: RefCell::default(),
        rewinds: RefCell::default(),
    });
    App {
        dir,
        a,
        notes,
        factory: Rc::new(Factory {
            claude: claude.clone(),
            checkpoints: Cell::new(true),
            fail: RefCell::default(),
            opened: RefCell::default(),
        }),
        claude,
        events,
        appending: RefCell::new(Rc::new(|_| Ok(()))),
        recorded: Rc::default(),
    }
}

fn wound_back(skipped_links: i64) -> FileRewindApplied {
    FileRewindApplied {
        can_rewind: true,
        skipped_links: Some(skipped_links),
        ..FileRewindApplied::default()
    }
}

impl App {
    async fn attempt(&self, exclusive: bool) -> Result<FileRestore> {
        let agents = AgentRegistry::new(system_clock());
        agents.add_host(ScriptedHost::new(|_| async {}))?;
        let no_rules = PermissionPolicy {
            default: None,
            rules: Vec::new(),
        };
        agents.add_agent(AgentSpec {
            mcp_servers: vec![McpServerConfig::new("db".to_owned(), "db".to_owned())],
            ..AgentSpec::new("claude".to_owned(), no_rules)
        })?;
        let step = StepRun {
            file_checkpoint: Some(from_value::<FileCheckpoint>(checkpoint()).unwrap()),
            ..StepRun::new(
                "s_w".to_owned(),
                "r".to_owned(),
                "work".to_owned(),
                "agent".to_owned(),
                1,
                StepStatus::Running,
                "2026-12-01T00:00:00.000Z".to_owned(),
            )
        };
        let (appending, recorded) = (self.appending.borrow().clone(), self.recorded.clone());
        restore_step_files(StepFileRestoreOptions {
            events: &self.events,
            step: &step,
            agents: Rc::new(agents),
            session_factory: self.factory.clone(),
            authorize_secret_use: None,
            actor: Some(from_value(json!({ "principalId": "operator" })).unwrap()),
            exclusive,
            append: Rc::new(move |payload| {
                let appended = appending(&payload).map(|()| recorded.borrow_mut().push(payload));
                Box::pin(async { appended })
            }),
            logger: Lines::new(),
            clock: system_clock(),
        })
        .await
    }

    async fn restore(&self) -> Value {
        to_value(&self.attempt(true).await.unwrap())
    }

    fn recorded(&self) -> Vec<Value> {
        self.recorded
            .borrow()
            .iter()
            .map(|payload| json!({ "type": payload.event_type().as_str(), "payload": to_value(payload) }))
            .collect()
    }

    fn types(&self) -> Vec<String> {
        let recorded = self.recorded();
        recorded
            .iter()
            .map(|e| e["type"].as_str().unwrap().to_owned())
            .collect()
    }

    fn a_holds(&self) -> String {
        fs::read_to_string(&self.a).unwrap()
    }

    fn all_closed(&self) -> bool {
        let opened = self.factory.opened.borrow();
        opened.iter().all(|(_, session)| session.closed().is_settled())
    }

    fn files(&self, a: &str, notes: &str) -> Value {
        json!([{ "path": self.a, "status": a }, { "path": self.notes, "status": notes }])
    }
}

fn not_restored() -> Value {
    json!([
        { "toolCallId": "t3", "title": "Bash", "command": "npm version patch" },
        { "toolCallId": "t4", "title": "mcp__db__migrate" },
    ])
}

const STARTED_AND_ENDED: [&str; 2] = ["step.files.restore.started", "step.files.restored"];

#[test]
fn puts_back_exactly_what_each_file_held_before_the_step_in_the_resumed_session() {
    local(async {
        let app = interrupted().await;
        let restore = app.restore().await;

        // Claude Code's session resumed, required, where the step ran; no MCP server, no turn.
        assert_eq!(app.factory.opened.borrow().len(), 1);
        assert_eq!(
            app.factory.opened.borrow()[0].0,
            json!({
                "resumeSessionId": CLAUDE_SESSION, "requireContextRecovery": true, "cwd": app.dir.path(),
                "agent": "claude", "mcpServers": 0, "host": "local",
            })
        );
        assert_eq!(*app.claude.previews.borrow(), [CHECKPOINT]);
        assert_eq!(*app.claude.rewinds.borrow(), [CHECKPOINT]);
        assert!(app.all_closed());

        // Byte for byte what the step began from; the file it created is gone.
        assert_eq!(app.a_holds(), "export const a = 1;\n");
        assert!(!fs::exists(&app.notes).unwrap());
        assert_eq!(
            restore,
            json!({
                "outcome": "restored", "checkpoint": checkpoint(), "files": app.files("restored", "restored"),
                "skippedLinks": 0, "notRestored": not_restored(),
            })
        );
        let mut ended = restore;
        ended["stepRunId"] = json!("s_w");
        assert_eq!(
            app.recorded(),
            [
                json!({
                    "type": "step.files.restore.started",
                    "payload": {
                        "stepRunId": "s_w", "checkpoint": checkpoint(), "files": [app.a, app.notes],
                        "actor": { "principalId": "operator" },
                    },
                }),
                json!({ "type": "step.files.restored", "payload": ended }),
            ]
        );
    });
}

#[test]
fn someones_edit_after_the_interruption_survives_and_nothing_is_recorded() {
    local(async {
        let app = interrupted().await;
        fs::write(&app.a, "export const a = 42; // mine\n").unwrap();
        assert_eq!(
            app.restore().await,
            json!({
                "outcome": "refused", "checkpoint": checkpoint(), "files": app.files("changed", "ours"),
                "notRestored": not_restored(),
                "reason": "1 of the files Claude Code would put back is not as Claude's last edit left it; nothing was restored, so no later change is lost",
            })
        );
        assert!(app.claude.rewinds.borrow().is_empty());
        assert!(app.all_closed());
        assert_eq!(app.a_holds(), "export const a = 42; // mine\n");
        assert_eq!(fs::read_to_string(&app.notes).unwrap(), "# notes\n");
        assert!(app.recorded().is_empty());

        // A refusal recorded nothing, so restoring stays open once the files are Claude's again.
        fs::write(&app.a, "export const a = 3;\n").unwrap();
        assert_eq!(app.restore().await["outcome"], "restored");
    });
}

#[test]
fn refuses_when_claude_code_would_put_back_a_file_orrery_never_saw_an_edit_of() {
    local(async {
        let app = interrupted().await;
        let stranger = app.dir.path().join("stranger.txt").to_str().unwrap().to_owned();
        fs::write(&stranger, "not ours\n").unwrap();
        let files = vec![app.a.clone(), stranger.clone()];
        *app.claude.preview.borrow_mut() = Box::new(move || {
            Ok(FileRewindPreview {
                can_rewind: true,
                files: files.clone(),
                ..FileRewindPreview::default()
            })
        });
        let restore = app.restore().await;
        assert_eq!(restore["outcome"], "refused");
        assert_eq!(
            restore["files"],
            json!([{ "path": app.a, "status": "ours" }, { "path": stranger, "status": "unobserved" }])
        );
        assert!(app.claude.rewinds.borrow().is_empty());
        assert_eq!(fs::read_to_string(&stranger).unwrap(), "not ours\n");
    });
}

#[test]
fn refuses_when_claude_code_cannot_wind_back_or_would_put_back_nothing() {
    local(async {
        let app = interrupted().await;
        *app.claude.preview.borrow_mut() = Box::new(|| {
            Ok(FileRewindPreview {
                error: Some("No file checkpoint found for this message.".to_owned()),
                ..FileRewindPreview::default()
            })
        });
        let reason = async || {
            let restore = app.restore().await;
            assert_eq!(restore["outcome"], "refused");
            restore["reason"].as_str().unwrap().to_owned()
        };
        assert_eq!(reason().await, "No file checkpoint found for this message.");
        *app.claude.preview.borrow_mut() = Box::new(|| {
            Ok(FileRewindPreview {
                can_rewind: true,
                ..FileRewindPreview::default()
            })
        });
        assert!(reason().await.contains("changed no file"));
        app.factory.checkpoints.set(false);
        assert!(reason().await.contains("does not keep file checkpoints now"));
        assert!(app.claude.rewinds.borrow().is_empty());
        assert!(app.all_closed());
        assert!(app.recorded().is_empty());
    });
}

#[test]
fn a_session_that_will_not_resume_fails_with_nothing_written_or_recorded() {
    local(async {
        let app = interrupted().await;
        *app.factory.fail.borrow_mut() = Some(OrreryError::new(
            ErrorCode::AgentTransport,
            "agent claude: could not load the earlier session",
        ));
        let error = app.attempt(true).await.unwrap_err();
        assert_eq!(*error.code(), ErrorCode::AgentTransport);
        assert!(app.recorded().is_empty());
        assert_eq!(app.a_holds(), "export const a = 3;\n");
    });
}

#[test]
fn a_lost_answer_is_recorded_as_uncertain() {
    local(async {
        let app = interrupted().await;
        *app.claude.rewind.borrow_mut() =
            Box::new(|| Err(OrreryError::new(ErrorCode::AgentTransport, "Claude Code exited")));
        assert_eq!(
            app.restore().await,
            json!({
                "outcome": "uncertain", "checkpoint": checkpoint(), "files": app.files("unconfirmed", "unconfirmed"),
                "notRestored": not_restored(), "reason": "Claude Code exited",
            })
        );
        assert_eq!(app.types(), STARTED_AND_ENDED);
    });
}

#[test]
fn an_outcome_that_cannot_be_recorded_leaves_the_restore_started() {
    local(async {
        let app = interrupted().await;
        // The log refuses every write after the first.
        *app.appending.borrow_mut() = Rc::new(|payload| match payload {
            OrreryEventPayload::StepFilesRestored(_) => Err(OrreryError::plain("disk full")),
            _ => Ok(()),
        });
        assert_eq!(app.attempt(true).await.unwrap_err().message(), "disk full");
        assert_eq!(app.types(), ["step.files.restore.started"]);
        assert_eq!(app.a_holds(), "export const a = 1;\n");
        assert!(app.all_closed());
    });
}

#[test]
fn restores_nothing_unless_the_operator_says_nothing_else_is_editing_the_files() {
    local(async {
        let app = interrupted().await;
        let restore = to_value(&app.attempt(false).await.unwrap());
        assert_eq!(restore["outcome"], "refused");
        let reason = restore["reason"].as_str().unwrap();
        assert!(
            reason.contains("Orrery cannot keep other writers out of the workspace"),
            "{reason}"
        );
        assert!(app.factory.opened.borrow().is_empty());
        assert!(app.recorded().is_empty());
        assert_eq!(app.a_holds(), "export const a = 3;\n");
    });
}

#[test]
fn an_edit_after_the_preview_and_before_the_rewind_withdraws_the_restore_and_survives() {
    local(async {
        let app = interrupted().await;
        // Someone saves a.ts in the moment between the first check and the handoff to Claude Code.
        let a = app.a.clone();
        *app.appending.borrow_mut() = Rc::new(move |payload| {
            if let OrreryEventPayload::StepFilesRestoreStarted(_) = payload {
                fs::write(&a, "export const a = 42; // mine\n").unwrap();
            }
            Ok(())
        });
        let restore = app.restore().await;
        assert_eq!(restore["outcome"], "withdrawn");
        assert_eq!(restore["files"], app.files("changed", "ours"));
        let reason = restore["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("changed after the restore started: 1 of the files"),
            "{reason}"
        );
        assert_eq!(*app.claude.previews.borrow(), [CHECKPOINT]);
        assert!(app.claude.rewinds.borrow().is_empty());
        assert_eq!(app.a_holds(), "export const a = 42; // mine\n");
        assert_eq!(fs::read_to_string(&app.notes).unwrap(), "# notes\n");
        assert_eq!(app.types(), STARTED_AND_ENDED);
    });
}

#[test]
fn an_edit_made_while_claude_code_writes_shows_only_when_its_bytes_survive() {
    local(async {
        // What a.ts holds once Claude Code and somebody else both wrote it, and what a restore says.
        for (writes, outcome, status) in [
            (
                ["export const a = 1;\n", "export const a = 99; // racing\n"],
                "partial",
                "unconfirmed",
            ),
            (
                ["export const a = 99; // lost\n", "export const a = 1;\n"],
                "restored",
                "restored",
            ),
        ] {
            let app = interrupted().await;
            let (a, notes) = (app.a.clone(), app.notes.clone());
            *app.claude.rewind.borrow_mut() = Box::new(move || {
                for content in writes {
                    fs::write(&a, content).unwrap();
                }
                fs::remove_file(&notes).unwrap();
                Ok(wound_back(0))
            });
            let restore = app.restore().await;
            assert_eq!(restore["outcome"], outcome);
            assert_eq!(restore["files"], app.files(status, "restored"));
        }
    });
}

#[test]
fn tells_a_refused_rewind_that_changed_nothing_from_one_that_put_back_only_some_files() {
    local(async {
        let refused = interrupted().await;
        *refused.claude.rewind.borrow_mut() = Box::new(|| {
            Ok(FileRewindApplied {
                error: Some("Rewind failed".to_owned()),
                ..FileRewindApplied::default()
            })
        });
        let restore = refused.restore().await;
        assert_eq!(restore["outcome"], "failed");
        assert_eq!(restore["reason"], "Rewind failed");
        assert_eq!(restore["files"], refused.files("unconfirmed", "unconfirmed"));
        assert_eq!(refused.a_holds(), "export const a = 3;\n");

        let some = interrupted().await;
        let a = some.a.clone();
        *some.claude.rewind.borrow_mut() = Box::new(move || {
            fs::write(&a, "export const a = 1;\n").unwrap();
            Ok(wound_back(1))
        });
        let restore = some.restore().await;
        assert_eq!(restore["outcome"], "partial");
        assert_eq!(restore["skippedLinks"], 1);
        assert_eq!(restore["files"], some.files("restored", "unconfirmed"));
    });
}

#[test]
fn lists_a_call_once_and_claims_no_command_from_a_body_cut_at_the_logs_bound() {
    let update = |id: &str, text: Option<&str>| {
        let mut update = json!({ "kind": "tool_call", "toolCallId": id, "title": "Bash", "toolKind": "execute" });
        if let Some(text) = text {
            update["args"] = json!({ "text": text, "length": 5000 });
        }
        event(
            "agent.update",
            json!({ "stepRunId": "s", "sessionId": "x", "update": update }),
        )
    };
    let events = [
        update("a", Some(r#"{"command":"rm -"#)),
        update("a", Some(r#"{"command":"x"}"#)),
        update("b", None),
    ];
    assert_eq!(
        to_value(&uncheckpointed_calls(&events, "s")),
        json!([{ "toolCallId": "a", "title": "Bash" }, { "toolCallId": "b", "title": "Bash" }])
    );
}
