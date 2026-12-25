//! The audit trail's hooks (#1145). From packages/agents/test/claude-sdk-audit-1145.test.ts, the parts that
//! need no session.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{AbortController, json};
use orrery_claude::adapter::Hooks;
use orrery_claude::audit_hooks::*;
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::{AgentReport, AgentReportInput, ReportText};
use orrery_js::json::{stringify, to_value};
use orrery_model::redact::SecretNeedles;
use orrery_model::{AGENT_REPORT_INGRESS, ReportOmission};
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::support::run;

/// A report as the TypeScript writes it.
fn written(input: &AgentReportInput) -> Value {
    let mut out = Map::new();
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            out.insert(key.to_owned(), value);
        }
    };
    let text = |text: &ReportText| match text {
        ReportText::Text(text) => json!(text),
        ReportText::Omitted(omitted) => to_value(omitted),
    };
    let some = |text: &str| Some(json!(text));
    set("kind", some(input.report.kind()));
    set("turnId", input.turn_id.as_deref().and_then(some));
    match &input.report {
        AgentReport::ToolResult {
            tool_use_id,
            tool,
            outcome,
            duration_ms,
            output,
            output_omitted,
        } => {
            set("toolUseId", some(tool_use_id));
            set("tool", some(tool));
            set("outcome", some(outcome.as_str()));
            // A whole number is written as one.
            set("durationMs", duration_ms.map(|ms| to_value(&(ms as i64))));
            set("output", output.clone());
            set("outputOmitted", output_omitted.as_ref().map(to_value));
        }
        AgentReport::PermissionDenied {
            tool_use_id,
            tool,
            reason,
        } => {
            set("toolUseId", some(tool_use_id));
            set("tool", some(tool));
            set("reason", some(reason));
        }
        AgentReport::ConfigChange { source, path } => {
            set("source", some(source));
            set("path", path.as_deref().and_then(some));
        }
        AgentReport::FileChanged { path, change } => {
            set("path", some(path));
            set("change", some(change.as_str()));
        }
        AgentReport::Subagent {
            phase,
            agent_id,
            agent_type,
        } => {
            set("phase", some(phase.as_str()));
            set("agentId", some(agent_id));
            set("agentType", some(agent_type));
        }
        AgentReport::PromptSubmitted { source, prompt } => {
            set("source", source.as_deref().and_then(some));
            set("prompt", Some(text(prompt)));
        }
        AgentReport::Compaction {
            phase,
            trigger,
            summary,
        } => {
            set("phase", some(phase.as_str()));
            set("trigger", some(trigger.as_str()));
            set("summary", summary.as_ref().map(text));
        }
        AgentReport::HookRun { .. } | AgentReport::FileDiff { .. } => unreachable!("Codex reports these"),
    }
    Value::Object(out)
}

#[test]
fn reads_each_audited_event_and_nothing_else_as_the_typescript_does() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Given {
        input: Value,
        turn_id: Option<String>,
        #[serde(default)]
        secrets: Vec<String>,
    }
    orrery_vectors::load("claude/audit.report").check_values(|case| {
        let Given { input, turn_id, .. } = case.input();
        claude_sdk_audit_report(input, turn_id).map_or_else(Answer::undefined, |report| Answer::json(&written(&report)))
    });
    orrery_vectors::load("claude/audit.notice").check(|case| {
        claude_sdk_audit_notice(&case.input())
            .map_or_else(Answer::undefined, |notice| Answer::json(&SessionUpdate::Notice(notice)))
    });
    orrery_vectors::load("claude/audit.needles").check(|case| Answer::json(&secret_needles(&case.input::<Vec<_>>())));
    orrery_vectors::load("claude/audit.redacted").check_values(|case| {
        let Given { input, secrets, .. } = case.input();
        let report = claude_sdk_audit_report(input, Some("turn".to_owned())).unwrap();
        let needles = SecretNeedles::new(secret_needles(&secrets));
        Answer::json(&written(&redact_audit_report(report, &needles)))
    });
}

struct Audited {
    audit: ClaudeSdkAudit,
    reports: Rc<RefCell<Vec<AgentReportInput>>>,
}

/// The hooks of a session that keeps diagnostics.
fn audited(secret: Option<&str>) -> Audited {
    let reports = Rc::new(RefCell::new(Vec::new()));
    let got = Rc::clone(&reports);
    let audit = claude_sdk_audit_hooks(ClaudeSdkAuditOptions {
        report: Some(Rc::new(move |report| got.borrow_mut().push(report))),
        notice: None,
        turn_id: Rc::new(|| Some("t".to_owned())),
        secret_values: secret.map(str::to_owned).into_iter().collect(),
        on_dropped: None,
    });
    Audited { audit, reports }
}

/// What the event's hook answers.
async fn fire(hooks: &Hooks, event: &str, mut input: Value) -> Value {
    input["hook_event_name"] = json!(event);
    let [matcher] = hooks[event].as_slice() else {
        panic!("one matcher");
    };
    assert!(!matcher.blocks_on_failure);
    matcher.hooks[0](input, None, AbortController::new().signal()).await
}

fn result(id: &str, response: Value) -> Value {
    json!({ "tool_name": "Read", "tool_input": {}, "tool_use_id": id, "tool_response": response })
}

impl Audited {
    /// The one report for a tool that answered `response`.
    async fn result(&self, response: Value) -> Value {
        assert_eq!(
            fire(&self.audit.hooks, "PostToolUse", result("r", response)).await,
            json!({})
        );
        self.audit.flush();
        written(&self.reports.borrow_mut().pop().unwrap())
    }
}

#[test]
fn answers_nothing_whatever_the_event_holds() {
    run(async {
        let Audited { audit, reports } = audited(None);
        let events: Vec<_> = audit.hooks.keys().copied().collect();
        assert_eq!(events, CLAUDE_SDK_AUDIT_EVENTS);
        for event in CLAUDE_SDK_AUDIT_EVENTS {
            assert_eq!(fire(&audit.hooks, event, json!({})).await, json!({}));
        }
        audit.flush();
        assert!(reports.borrow().is_empty());
    });
}

#[test]
fn registers_no_hook_at_all_with_neither_reports_nor_notices_wanted() {
    let audit = claude_sdk_audit_hooks(ClaudeSdkAuditOptions {
        report: None,
        notice: None,
        turn_id: Rc::new(|| None),
        secret_values: Vec::new(),
        on_dropped: None,
    });
    assert!(audit.hooks.is_empty());
}

#[test]
fn a_notice_holds_fixed_text_and_safe_categories_only_with_diagnostics_off() {
    // A dummy secret where a cut at 500 characters would fall, and in a private path too.
    const DUMMY: &str = "dummy-secret-straddle-1145";
    let straddling = format!("{}{DUMMY}{}", "r".repeat(490), "r".repeat(50));
    run(async {
        let got = Rc::new(RefCell::new(Vec::new()));
        let told = Rc::clone(&got);
        let hooks = claude_sdk_audit_hooks(ClaudeSdkAuditOptions {
            report: None,
            notice: Some(Rc::new(move |update| told.borrow_mut().push(to_value(&update)))),
            turn_id: Rc::new(|| Some("t".to_owned())),
            secret_values: vec![DUMMY.to_owned()],
            on_dropped: None,
        })
        .hooks;
        let events: Vec<_> = hooks.keys().copied().collect();
        assert_eq!(events, CLAUDE_SDK_NOTICE_EVENTS);
        let denied = json!({
            "tool_name": format!("mcp__{DUMMY}__x"), "tool_input": { DUMMY: 1 }, "tool_use_id": "d", "reason": straddling,
        });
        fire(&hooks, "PermissionDenied", denied).await;
        let path = format!("/home/someone/private/{DUMMY}/.claude/settings.json");
        fire(
            &hooks,
            "ConfigChange",
            json!({ "source": "user_settings", "file_path": path }),
        )
        .await;
        fire(
            &hooks,
            "PostCompact",
            json!({ "trigger": "auto", "compact_summary": straddling }),
        )
        .await;
        let got = got.borrow();
        assert_eq!(got.len(), 3);
        let all = stringify(&*got);
        for part in [
            &DUMMY[..6],
            &DUMMY[DUMMY.len() - 6..],
            "rrrr",
            "/home/someone",
            "private",
            "[REDACTED]",
        ] {
            assert!(!all.contains(part), "{part} is in {all}");
        }
        assert_eq!(got[0]["title"], "Claude Code denied a call to an MCP tool");
        assert_eq!(
            got[1],
            json!({ "sessionUpdate": "notice", "severity": "info", "title": "Claude Code's user settings changed" })
        );
    });
}

/// A dummy secret JSON writes differently: a quote, a backslash and a newline.
const ODD: &str = "odd\"secret\\value\n1145";

#[test]
fn redacts_a_structured_output_value_by_value_keys_included_before_anything_serializes_it() {
    run(async {
        let audited = audited(Some(ODD));
        let report = audited.result(json!({
            "stdout": format!("line {ODD}"),
            "nested": { ODD: [{ "deeper": ODD }] },
            // A tool that already wrote the secret into JSON text itself.
            "json": stringify(&json!({ "token": ODD })),
        }));
        let report = report.await;
        let out = stringify(&report);
        let quoted = stringify(ODD);
        assert!(
            !out.contains(ODD) && !out.contains(&quoted[1..quoted.len() - 1]),
            "{out}"
        );
        assert_eq!(report["output"]["stdout"], "line [REDACTED]");
        assert_eq!(
            report["output"]["nested"],
            json!({ "[REDACTED]": [{ "deeper": "[REDACTED]" }] })
        );
    });
}

#[test]
fn leaves_out_an_output_past_the_ingress_bound_whole_and_notes_a_long_text_by_its_length() {
    let chars = AGENT_REPORT_INGRESS.chars as usize;
    let huge = "z".repeat(chars + 1);
    run(async {
        let audited = audited(None);
        assert_eq!(audited.result(json!({ "a": huge })).await["outputOmitted"], "too-large");
        let deep = (0..AGENT_REPORT_INGRESS.depth + 2).fold(json!(1), |deep, _| json!([deep]));
        let report = audited.result(deep).await;
        assert_eq!(
            (&report["outputOmitted"], report.get("output")),
            (&json!("too-deep"), None)
        );
    });
    let read = |input: Value| written(&claude_sdk_audit_report(input, None).unwrap());
    let denied = read(json!({
        "hook_event_name": "PermissionDenied", "tool_name": "Bash", "tool_use_id": "d", "reason": huge,
    }));
    assert_eq!(denied["reason"], format!("[left out: {} characters]", chars + 1));
    let prompt = read(json!({ "hook_event_name": "UserPromptSubmit", "prompt": huge }));
    assert_eq!(prompt["prompt"], json!({ "omitted": "too-large" }));
}

#[test]
fn a_structured_output_is_prepared_after_the_hook_has_answered_and_stops_at_the_bound() {
    run(async {
        let Audited { audit, reports } = audited(Some(ODD));
        // 300,000 keys, and a list of 3,000,000 values: far past the bound.
        let wide: Map<String, Value> = (0..300_000).map(|i| (format!("key{i}"), json!(i))).collect();
        let list = vec![json!(1); 3_000_000];
        for (id, response) in [("w", Value::Object(wide)), ("l", Value::Array(list))] {
            let input = result(id, response);
            let started = Instant::now();
            assert_eq!(fire(&audit.hooks, "PostToolUse", input).await, json!({}));
            assert!(started.elapsed() < Duration::from_millis(200));
        }
        // On the hook path nothing was reported yet.
        assert!(reports.borrow().is_empty());
        // Off it, without anybody asking.
        while reports.borrow().len() < 2 {
            tokio::task::yield_now().await;
        }
        for (report, id) in reports.borrow().iter().zip(["w", "l"]) {
            let report = written(report);
            assert_eq!(
                (&report["toolUseId"], &report["outputOmitted"]),
                (&json!(id), &json!("too-large"))
            );
            assert_eq!(report.get("output"), None);
        }
    });
}

#[test]
fn keeps_a_results_record_but_leaves_its_output_out_as_busy_when_too_many_outputs_wait() {
    run(async {
        let Audited { audit, reports } = audited(None);
        for i in 0..=CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS {
            // Without a yield between them, as calls that end together do.
            let input = result(&format!("b{i}"), json!({ "i": i }));
            fire(&audit.hooks, "PostToolUse", input).await;
        }
        audit.flush();
        let reports = reports.borrow();
        assert_eq!(reports.len(), CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS + 1);
        let last = written(&reports[CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS]);
        assert_eq!(last["toolUseId"], format!("b{CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS}"));
        assert_eq!(last["outputOmitted"], to_value(&ReportOmission::Busy));
        assert_eq!(written(&reports[0])["output"], json!({ "i": 0 }));
    });
}
