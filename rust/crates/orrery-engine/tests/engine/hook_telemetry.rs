//! Tool-call telemetry from a native pre-tool hook, through a run (#1000): off unless the agent keeps
//! it, stamped with the run and session by Orrery, redacted of the session's secret values, and marked
//! as reported by the hook. From packages/engine/test/hook-telemetry-1000.test.ts; its cases that need
//! no run are in crates/orrery-hooks/tests/telemetry.

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, LogLevel, Logger, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, ProtectedPaths};
use orrery_guards::hook_telemetry::{
    HookTelemetrySpool, OpenHookTelemetrySpoolOptions, open_hook_telemetry_spool, record_hook_telemetry,
};
use orrery_js::date;
use orrery_js::json::{parse, stringify};
use orrery_model::{DiagnosticsRecord, OrreryEventType, ToolCallTelemetry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::ToolTelemetryScope;
use orrery_testkit::{Lines, TempWorkspace, assert_includes, local, until};
use pretty_assertions::assert_eq;

use crate::sessions::{agents_with_secrets, assert_completed, end_turn, payloads, session};
use crate::support::{Engine, workflow};

const SINGLE: &str = r#"
id: single
name: Single
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

const VALUE: &str = "ghp_telemetry-value-that-must-not-be-kept-42";

/// The runs' fake clock. Reads pass it too: the store drops what has expired by the time it is read.
const NOW: &str = "2026-11-23T10:00:00.000Z";

fn now() -> i64 {
    date::parse(NOW).unwrap()
}

/// A line of the hook, with `over` in place of some of its fields.
fn line(over: Json) -> Json {
    let command = format!(r#"curl -H "Authorization: {VALUE}" https://example.test"#);
    let mut line = json!({
        "v": 1,
        "at": NOW,
        "tool": "Bash",
        "title": command,
        "input": { "command": command },
        "decision": "ask",
        "rule": "ask-network",
        "latencyMs": 7,
    });
    for (field, value) in over.as_object().unwrap() {
        line[field] = value.clone();
    }
    line
}

/// What a session does in its turn: its hook writes to the spool, and it writes to its logger.
type Turn = Rc<dyn Fn(&HookTelemetrySpool, &dyn Logger)>;

/// Opens sessions as the hook session does when the agent keeps tool calls: with a spool, made before
/// the agent starts, handed to the hook and finished when the session ends.
struct Hooked {
    /// The secret values that each session read.
    secrets: Vec<String>,
    turn: Turn,
    root: PathBuf,
    opened: Cell<usize>,
}

impl Hooked {
    /// Where the spools are: owner-only, inside an agent-denied path.
    fn spools(&self) -> PathBuf {
        self.root.join("private-execution/tool-hooks")
    }

    fn no_spool_is_left(&self) -> bool {
        fs::read_dir(self.spools()).unwrap().next().is_none()
    }
}

#[async_trait(?Send)]
impl SessionFactory for Hooked {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        options.on_secret_values.as_ref().expect("a run hears of secrets")(&self.secrets);
        let path = |path: PathBuf| path.to_str().unwrap().to_owned();
        let spool = open_hook_telemetry_spool(OpenHookTelemetrySpoolOptions {
            dir: path(self.spools()),
            protected_paths: ProtectedPaths {
                read_only: vec![path(self.root.clone())],
                no_access: vec![path(self.root.join("private-execution"))],
                agent_areas: None,
            },
            on_report: None,
        });
        let spool = spool.await?;
        self.opened.set(self.opened.get() + 1);
        let mut session = session(&options, 1);
        session.hook_telemetry = Some(Rc::new(spool.clone()));
        let turn = self.turn.clone();
        let logger = options.logger.expect("a session gets the run's logger");
        session.on_prompt = Some(Box::new(move |_, _| {
            turn(&spool, &*logger);
            Box::pin(async { end_turn() })
        }));
        Ok(Rc::new(session))
    }
}

/// A run of one turn, after its session has ended.
struct Ran {
    engine: Engine,
    run_id: String,
    sessions: Rc<Hooked>,
    logged: Rc<Lines>,
    _dir: TempWorkspace,
}

impl Ran {
    /// `agent` has what is configured of the agent beside its id and role.
    async fn by(mut agent: Json, secrets: &[&str], turn: Turn) -> Self {
        let dir = TempWorkspace::new();
        let sessions = Rc::new(Hooked {
            secrets: secrets.iter().map(|&secret| secret.to_owned()).collect(),
            turn,
            root: dir.path().to_owned(),
            opened: Cell::new(0),
        });
        fs::create_dir_all(sessions.spools()).unwrap();
        fs::set_permissions(sessions.spools(), fs::Permissions::from_mode(0o700)).unwrap();

        agent["id"] = json!("claude");
        agent["command"] = json!("unused");
        agent["roles"] = json!(["coder"]);
        let from_env = |name: &str| json!({ "host": "local", "provider": "env", "name": name });
        let configured = json!({ "token": from_env("ORRERY_TOKEN"), "gh": from_env("ORRERY_GH") });
        let logged = Lines::new();
        let engine = Engine::with([workflow(SINGLE)], |options| {
            options.agents = agents_with_secrets(json!([agent]), configured);
            options.session_factory = sessions.clone();
            options.secret_use = Some(Rc::new(|_, _| Box::pin(async { Ok(()) })));
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(dir.path().to_string_lossy())));
            options.logger = Some(logged.clone());
        });
        engine.clock.set(now());
        let state = engine.start_and_run("single", json!({})).await;
        assert_completed(&state);
        until(|| sessions.no_spool_is_left()).await;
        Ran {
            engine,
            run_id: state.run.id,
            sessions,
            logged,
            _dir: dir,
        }
    }

    /// What was kept of the tool calls that the hook reported.
    async fn kept(&self) -> Vec<ToolCallTelemetry> {
        let store = self.engine.orchestrator.stores().tool_telemetry.clone().unwrap();
        let scope = ToolTelemetryScope::run(&*self.run_id);
        let records = store.list(&scope, Some(now())).await.unwrap();
        let calls = records.into_iter().filter_map(|record| match record {
            DiagnosticsRecord::HookReported(call) => Some(call),
            _ => None,
        });
        calls.collect()
    }
}

/// An agent's `diagnostics`, whose environment has a secret.
fn with_diagnostics(diagnostics: Option<Json>) -> Json {
    let mut agent = json!({ "env": { "TOKEN": { "secret": "token" } } });
    if let Some(diagnostics) = diagnostics {
        agent["diagnostics"] = diagnostics;
    }
    agent
}

/// The hook's lines, and one the agent forged to land in another run.
fn three_calls_and_a_forged_one() -> Turn {
    Rc::new(|spool, _| {
        let read = json!({ "tool": "Read", "decision": "allow", "input": { "path": "a.ts" } });
        let blocked = json!({ "decision": "block", "hookError": format!("context unreadable: {VALUE}") });
        for over in [json!({}), read, json!({ "runId": "run_other" }), blocked] {
            assert!(record_hook_telemetry(spool.target(), &line(over)));
        }
    })
}

#[test]
fn keeps_nothing_unless_the_agent_keeps_tool_calls() {
    local(async {
        for diagnostics in [None, Some(json!({ "toolCalls": "off" }))] {
            let agent = with_diagnostics(diagnostics);
            let ran = Ran::by(agent, &[VALUE], three_calls_and_a_forged_one()).await;
            assert_eq!(ran.sessions.opened.get(), 1);
            let store = ran.engine.orchestrator.stores().tool_telemetry.clone().unwrap();
            let scope = ToolTelemetryScope::run(&*ran.run_id);
            assert!(store.list(&scope, Some(now())).await.unwrap().is_empty());
            assert!(store.runs(Some(now())).await.unwrap().is_empty());
        }
    });
}

#[test]
fn stores_what_the_hook_reported_scoped_by_orrery_redacted_and_marked_as_reported() {
    local(async {
        let agent = with_diagnostics(Some(json!({ "toolCalls": "keep", "retainDays": 7 })));
        let ran = Ran::by(agent, &[VALUE], three_calls_and_a_forged_one()).await;
        let records = ran.kept().await;
        let seen: Vec<_> = records
            .iter()
            .map(|record| (record.seq, record.tool.text.as_str(), record.decision.as_str()))
            .collect();
        assert_eq!(seen, [(0, "Bash", "ask"), (1, "Read", "allow"), (2, "Bash", "block")]);
        let opened = payloads(&ran.engine, &ran.run_id, OrreryEventType::AgentSessionOpened).await;
        let step_run_id = &opened[0]["stepRunId"];
        assert!(step_run_id.is_string());
        for record in &records {
            assert_includes(
                record,
                json!({
                    "runId": ran.run_id,
                    "sessionId": "sess_1",
                    "stepRunId": step_run_id,
                    "agentId": "claude",
                    "source": "hook-reported",
                    "receivedAt": NOW,
                    "expiresAt": "2026-11-30T10:00:00.000Z",
                    "reportedAt": NOW,
                }),
            );
        }
        assert_includes(
            &records[0],
            json!({ "rule": { "text": "ask-network" }, "latencyMs": 7 }),
        );
        assert!(!stringify(&records).contains(VALUE));
        assert!(records[0].title.as_ref().unwrap().text.contains("[REDACTED]"));
        assert!(records[0].input.as_ref().unwrap().text.contains("[REDACTED]"));
        let error = records[2].hook_error.as_ref().unwrap();
        assert_eq!(error.text, "context unreadable: [REDACTED]");
        // Nothing went into the run's log.
        let events = ran.engine.orchestrator.stores().events.read(&ran.run_id).await.unwrap();
        assert!(!stringify(&events).contains("hook-reported"));
    });
}

#[test]
fn redacts_the_secrets_of_the_agent_and_of_its_mcp_servers_in_values_and_keys_as_the_sessions_logger_does() {
    const AGENT_SECRET: &str = "agent-env-secret-value-0001";
    const MCP_SECRET: &str = "mcp-server-secret-value-0002";
    local(async {
        let github = json!({ "name": "github", "command": "gh-mcp", "env": { "GH_TOKEN": { "secret": "gh" } } });
        let mut agent = with_diagnostics(Some(json!({ "toolCalls": "keep" })));
        agent["mcpServers"] = json!([github]);
        let turn: Turn = Rc::new(|spool, logger| {
            let body = format!("token {AGENT_SECRET} and {MCP_SECRET}");
            let mut reported = json!({
                "tool": "mcp__github__create_issue",
                "title": format!("github: create_issue {MCP_SECRET}"),
                "input": { "body": body, MCP_SECRET: "as a key" },
                "hookError": format!("env had {AGENT_SECRET}"),
            });
            // The same text through the session's logger, which the run redacts.
            logger.info("tool call", reported.clone());
            reported["decision"] = json!("block");
            assert!(record_hook_telemetry(spool.target(), &line(reported)));
        });
        let ran = Ran::by(agent, &[AGENT_SECRET, MCP_SECRET], turn).await;
        let [record] = &ran.kept().await[..] else {
            panic!("one record")
        };
        let mut logged = ran.logged.all().into_iter();
        let logged = logged.find(|line| line.message == "tool call").unwrap();
        assert_eq!(logged.level, LogLevel::Info);
        for secret in [AGENT_SECRET, MCP_SECRET] {
            assert!(!stringify(record).contains(secret));
            assert!(!stringify(&logged.fields).contains(secret));
        }
        assert_eq!(record.title.as_ref().unwrap().text, "github: create_issue [REDACTED]");
        assert_eq!(record.hook_error.as_ref().unwrap().text, "env had [REDACTED]");
        let input = parse(&record.input.as_ref().unwrap().text).unwrap();
        let redacted = json!({ "body": "token [REDACTED] and [REDACTED]", "[REDACTED]": "as a key" });
        assert_eq!(input, redacted);
        // The logger said the same thing about the same input.
        assert_eq!(logged.fields["input"], input);
    });
}
