//! The whole channel but the orchestrator: a hook writes to a real spool, and the attached store has
//! what Orrery made of it.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::rc::Rc;

use orrery_base::{FakeClock, Json, json};
use orrery_contracts::agents::{HookTelemetrySource as _, ProtectedPaths};
use orrery_guards::hook_telemetry::{
    HookTelemetrySpool, OpenHookTelemetrySpoolOptions, open_hook_telemetry_spool, record_hook_telemetry,
};
use orrery_hooks::hook_telemetry_ingest::{AttachHookTelemetryOptions, HookTelemetryScope, attach_hook_telemetry};
use orrery_js::{date, json as js};
use orrery_model::{DiagnosticsRecord, HookTelemetryDecision, HookTelemetryLine, ToolCallTelemetry};
use orrery_run::execution_inputs::execution_logger;
use orrery_store::{InMemoryToolTelemetryStore, ToolTelemetryScope, ToolTelemetryStore};
use orrery_testkit::{Lines, assert_includes, local};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::fakes::redaction;
use crate::tool_calls::{VALUE, line};

const NOW: &str = "2026-11-23T10:00:00.000Z";

/// A spool in a directory as Orrery keeps one: owner-only, inside an agent-denied path.
async fn open_spool() -> (HookTelemetrySpool, TempDir) {
    let made = TempDir::new().unwrap();
    let root = made.path().canonicalize().unwrap().to_str().unwrap().to_owned();
    let dir = format!("{root}/private-execution/tool-hooks");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let spool = open_hook_telemetry_spool(OpenHookTelemetrySpoolOptions {
        dir,
        protected_paths: ProtectedPaths {
            read_only: vec![root.clone()],
            no_access: vec![format!("{root}/private-execution")],
            agent_areas: None,
        },
        on_report: None,
    });
    (spool.await.unwrap(), made)
}

/// Lets `hook` write to a session's spool, which a run that knows `secrets` keeps for a week, and
/// gives what the store has once the session is over.
async fn kept(
    secrets: &[&str],
    hook: impl AsyncFnOnce(&HookTelemetrySpool, &RefCell<String>),
) -> Vec<ToolCallTelemetry> {
    let (spool, _dir) = open_spool().await;
    let store = Rc::new(InMemoryToolTelemetryStore::new());
    let step = Rc::new(RefCell::new("step_1".to_owned()));
    let attached = attach_hook_telemetry(AttachHookTelemetryOptions {
        spool: Rc::new(spool.clone()),
        store: store.clone(),
        scope: HookTelemetryScope {
            run_id: "run_1".to_owned(),
            session_id: "sess_1".to_owned(),
            agent_id: "claude".to_owned(),
            step_run_id: {
                let step = step.clone();
                Rc::new(move || Some(step.borrow().clone()))
            },
            retain_days: 7,
        },
        redact: redaction(secrets),
        clock: Rc::new(FakeClock::at(date::parse(NOW).unwrap())),
        logger: Lines::new(),
        interval_ms: None,
    });
    hook(&spool, &step).await;
    spool.finish().await;
    attached.end();
    assert!(!fs::exists(spool.file()).unwrap());
    let records = store
        .list(&ToolTelemetryScope::run("run_1"), date::parse(NOW))
        .await
        .unwrap();
    let calls = records.into_iter().map(|record| match record {
        DiagnosticsRecord::HookReported(call) => call,
        other => panic!("{other:?}"),
    });
    calls.collect()
}

#[test]
fn what_the_hook_reported_is_stored_scoped_by_orrery_redacted_and_marked_as_reported() {
    local(async {
        let records = kept(&[VALUE], async |spool, _| {
            let read = HookTelemetryLine {
                tool: "Read".to_owned(),
                decision: HookTelemetryDecision::Allow,
                input: Some(json!({ "path": "a.ts" })),
                ..line()
            };
            // The hook's lines, and one the agent forged to land in another run.
            let mut forged = js::to_value(&line());
            forged["runId"] = json!("run_other");
            let blocked = HookTelemetryLine {
                decision: HookTelemetryDecision::Block,
                hook_error: Some(format!("context unreadable: {VALUE}")),
                ..line()
            };
            assert!(record_hook_telemetry(spool.target(), &line()));
            assert!(record_hook_telemetry(spool.target(), &read));
            assert!(record_hook_telemetry(spool.target(), &forged));
            assert!(record_hook_telemetry(spool.target(), &blocked));
        })
        .await;
        let seen: Vec<_> = records
            .iter()
            .map(|record| (record.seq, record.tool.text.as_str(), record.decision.as_str()))
            .collect();
        assert_eq!(seen, [(0, "Bash", "ask"), (1, "Read", "allow"), (2, "Bash", "block")]);
        for record in &records {
            assert_includes(
                record,
                json!({
                    "runId": "run_1",
                    "sessionId": "sess_1",
                    "stepRunId": "step_1",
                    "agentId": "claude",
                    "source": "hook-reported",
                    "receivedAt": "2026-11-23T10:00:00.000Z",
                    "expiresAt": "2026-11-30T10:00:00.000Z",
                    "reportedAt": "2026-11-23T10:00:00.000Z",
                }),
            );
        }
        assert_includes(
            &records[0],
            json!({ "rule": { "text": "ask-network" }, "latencyMs": 7 }),
        );
        assert!(!js::stringify(&records).contains(VALUE));
        assert!(records[0].title.as_ref().unwrap().text.contains("[REDACTED]"));
        assert!(records[0].input.as_ref().unwrap().text.contains("[REDACTED]"));
        let error = records[2].hook_error.as_ref().unwrap();
        assert_eq!(error.text, "context unreadable: [REDACTED]");
    });
}

#[test]
fn a_line_belongs_to_the_step_the_session_serves_when_it_is_drained() {
    local(async {
        let records = kept(&[], async |spool, step| {
            record_hook_telemetry(spool.target(), &line());
            spool.drain().await;
            step.replace("step_2".to_owned());
            record_hook_telemetry(spool.target(), &line());
        })
        .await;
        let steps: Vec<_> = records
            .iter()
            .map(|record| (record.seq, record.step_run_id.as_deref()))
            .collect();
        assert_eq!(steps, [(0, Some("step_1")), (1, Some("step_2"))]);
    });
}

#[test]
fn secrets_are_redacted_in_values_and_keys_as_the_runs_logger_does() {
    const AGENT_SECRET: &str = "agent-env-secret-value-0001";
    const MCP_SECRET: &str = "mcp-server-secret-value-0002";
    let secrets = [AGENT_SECRET, MCP_SECRET];
    let input = json!({ "body": format!("token {AGENT_SECRET} and {MCP_SECRET}"), MCP_SECRET: "as a key" });
    let reported = HookTelemetryLine {
        tool: "mcp__github__create_issue".to_owned(),
        title: Some(format!("github: create_issue {MCP_SECRET}")),
        input: Some(input.clone()),
        hook_error: Some(format!("env had {AGENT_SECRET}")),
        decision: HookTelemetryDecision::Block,
        ..line()
    };
    // The same text through the run's logger.
    let lines = Lines::new();
    let logger = execution_logger(lines.clone(), Rc::new(move || secrets.map(Json::from).to_vec()));
    logger.info(
        "tool call",
        json!({ "tool": reported.tool, "title": reported.title, "input": input, "hookError": reported.hook_error }),
    );
    let logged = Json::Object(lines.take().remove(0).fields);

    let records = local(kept(&secrets, async |spool, _| {
        assert!(record_hook_telemetry(spool.target(), &reported));
    }));
    let [record] = &records[..] else { panic!("{records:?}") };
    for secret in secrets {
        assert!(!js::stringify(record).contains(secret));
        assert!(!js::stringify(&logged).contains(secret));
    }
    assert_eq!(record.title.as_ref().unwrap().text, "github: create_issue [REDACTED]");
    assert_eq!(record.hook_error.as_ref().unwrap().text, "env had [REDACTED]");
    let stored = js::parse(&record.input.as_ref().unwrap().text).unwrap();
    assert_eq!(
        stored,
        json!({ "body": "token [REDACTED] and [REDACTED]", "[REDACTED]": "as a key" })
    );
    // The logger said the same thing about the same input.
    assert_eq!(logged["input"], stored);
}
