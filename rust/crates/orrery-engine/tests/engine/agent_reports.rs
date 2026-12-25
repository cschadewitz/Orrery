//! What an agent reports itself beside its tool calls, through a run: hook runs and applied file
//! diffs, kept only when the agent keeps diagnostics, stamped by Orrery and redacted of the run's
//! secret values. From packages/engine/test/agent-reports-1182.test.ts; its cases that need no run
//! are in crates/orrery-hooks/tests/telemetry.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Listeners, Promise, Result, Subscription, json};
use orrery_claude::tool_telemetry::InProcessHookTelemetry;
use orrery_contracts::agents::{
    AgentReport, AgentReportInput, AgentSession, ConfigOptionValue, FileDiffChange, HookRunStatus, HookTelemetrySource,
    OpenSessionOptions, PromptInput, PromptOptions, ReportListener, SessionConfigOption, TurnResult, UpdateListener,
};
use orrery_js::json::{stringify, to_value};
use orrery_model::HookTelemetryLine;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::ToolTelemetryScope;
use orrery_testkit::{FakeSession, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::{agents, assert_completed, end_turn};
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

const VALUE: &str = "ghp_agent-report-synthetic-secret-1182";
const NOW: &str = "2026-12-02T10:00:00.000Z";

/// Opens sessions that read `secret`, and that in each turn have these calls seen by their hook and
/// send these reports.
pub struct Reporters {
    pub secret: &'static str,
    /// `None`: the session has no hook of Orrery's.
    pub calls: Option<Vec<HookTelemetryLine>>,
    pub reports: Vec<AgentReportInput>,
}

struct Reporting {
    session: FakeSession,
    listeners: Listeners<AgentReportInput>,
    telemetry: Option<InProcessHookTelemetry>,
    calls: Vec<HookTelemetryLine>,
    reports: Vec<AgentReportInput>,
}

#[async_trait(?Send)]
impl SessionFactory for Reporters {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        options.on_secret_values.expect("a session tells its secrets")(&[self.secret.to_owned()]);
        Ok(Rc::new(Reporting {
            session: FakeSession::new("sess_1", &options.agent.id),
            listeners: Listeners::new(),
            telemetry: self.calls.as_ref().map(|_| InProcessHookTelemetry::default()),
            calls: self.calls.clone().unwrap_or_default(),
            reports: self.reports.clone(),
        }))
    }
}

#[async_trait(?Send)]
impl AgentSession for Reporting {
    fn id(&self) -> &str {
        self.session.id()
    }
    fn agent_id(&self) -> &str {
        self.session.agent_id()
    }
    fn host_id(&self) -> &str {
        self.session.host_id()
    }
    fn cwd(&self) -> &str {
        self.session.cwd()
    }
    fn acp_session_id(&self) -> &str {
        self.session.acp_session_id()
    }
    fn closed(&self) -> Promise<()> {
        self.session.closed()
    }
    fn hook_telemetry(&self) -> Option<Rc<dyn HookTelemetrySource>> {
        let telemetry = self.telemetry.clone()?;
        Some(Rc::new(telemetry))
    }
    fn on_report(&self, listener: ReportListener) -> Option<Subscription> {
        Some(self.listeners.subscribe(listener))
    }
    async fn prompt(&self, _: PromptInput, _: PromptOptions) -> Result<TurnResult> {
        for call in &self.calls {
            self.hook().record(call.clone());
        }
        for report in &self.reports {
            self.listeners.emit(report);
        }
        end_turn()
    }
    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.session.on_update(listener)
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
    async fn close(&self) -> Result<()> {
        if self.telemetry.is_some() {
            self.hook().finish().await;
        }
        self.session.close().await
    }
}

impl Reporting {
    fn hook(&self) -> &InProcessHookTelemetry {
        self.telemetry.as_ref().expect("a session with a hook")
    }
}

/// A run of one turn by `agent`, whose clock stands at `now`.
pub struct Reported {
    pub engine: Engine,
    pub run_id: String,
    /// The diagnostics that were kept of it.
    pub records: Vec<Json>,
}

impl Reported {
    pub async fn by(agent: &str, diagnostics: Option<Json>, sessions: Reporters, now: &str) -> Self {
        let workspace = TempWorkspace::new();
        let mut configured = json!({ "id": agent, "command": "unused", "roles": ["coder"] });
        if let Some(diagnostics) = diagnostics {
            configured["diagnostics"] = diagnostics;
        }
        let engine = Engine::with([workflow(SINGLE)], |options| {
            options.agents = agents(json!([configured]));
            options.session_factory = Rc::new(sessions);
            options.secret_use = Some(Rc::new(|_, _| Box::pin(async { Ok(()) })));
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(workspace.path().to_string_lossy())));
        });
        let now = orrery_js::date::parse(now).unwrap();
        engine.clock.set(now);
        let state = engine.start_and_run("single", json!({})).await;
        assert_completed(&state);
        let run_id = state.run.id;
        let store = engine.orchestrator.stores().tool_telemetry.clone().unwrap();
        let records = store.list(&ToolTelemetryScope::run(&*run_id), Some(now)).await.unwrap();
        Reported {
            engine,
            run_id,
            records: records.iter().map(to_value).collect(),
        }
    }

    /// The records from this source.
    pub fn from(&self, source: &str) -> Vec<&Json> {
        self.records
            .iter()
            .filter(|record| record["source"] == source)
            .collect()
    }
}

fn reporters() -> Reporters {
    let report = |report| AgentReportInput {
        turn_id: Some("turn_1".to_owned()),
        report,
    };
    Reporters {
        secret: VALUE,
        calls: None,
        reports: vec![
            report(AgentReport::HookRun {
                event: "preToolUse".to_owned(),
                status: HookRunStatus::Failed,
                status_message: Some(format!("hook could not read {VALUE}")),
                handler: Some("/h/.codex/hooks/check.sh".to_owned()),
                duration_ms: Some(5.0),
                possible_fail_open: true,
            }),
            report(AgentReport::FileDiff {
                item_id: "p1".to_owned(),
                path: "/w/.env".to_owned(),
                change: FileDiffChange::Update,
                diff: format!("@@ -1 +1 @@\n-TOKEN=old\n+TOKEN={VALUE}\n"),
            }),
        ],
    }
}

#[test]
fn keeps_nothing_unless_the_agent_keeps_diagnostics() {
    local(async {
        for diagnostics in [None, Some(json!({ "toolCalls": "off" }))] {
            let run = Reported::by("codex", diagnostics, reporters(), NOW).await;
            assert_eq!(run.records, Vec::<Json>::new());
        }
    });
}

#[test]
fn records_a_failed_pre_tool_hook_as_a_possible_fail_open_and_a_files_diff_redacted_and_stamped_by_orrery() {
    local(async {
        let diagnostics = json!({ "toolCalls": "keep", "retainDays": 7 });
        let run = Reported::by("codex", Some(diagnostics), reporters(), NOW).await;
        let events = run.engine.orchestrator.stores().events.read(&run.run_id).await.unwrap();
        let events: Vec<Json> = events.iter().map(to_value).collect();
        let opened = events.iter().find(|event| event["type"] == "agent.session.opened");
        let step_run_id = &opened.unwrap()["payload"]["stepRunId"];
        assert!(step_run_id.is_string());
        let stamped = |seq: i64, report: Json| {
            json!({
                "id": format!("sess_1:report:{seq}"),
                "seq": seq,
                "runId": run.run_id,
                "sessionId": "sess_1",
                "stepRunId": step_run_id,
                "agentId": "codex",
                "source": "agent-reported",
                "receivedAt": NOW,
                "expiresAt": "2026-12-09T10:00:00.000Z",
                "report": report,
            })
        };
        let hook_run = json!({
            "kind": "hook-run",
            "event": { "text": "preToolUse" },
            "status": "failed",
            "possibleFailOpen": true,
            "statusMessage": { "text": "hook could not read [REDACTED]" },
        });
        let file_diff = json!({ "kind": "file-diff", "path": { "text": "/w/.env" }, "change": "update" });
        assert_includes(
            &run.from("agent-reported"),
            json!([stamped(0, hook_run), stamped(1, file_diff)]),
        );
        assert!(!stringify(&json!(run.records)).contains(VALUE));
        // Nothing went into the run's log.
        assert!(!stringify(&json!(events)).contains("TOKEN="));
    });
}
