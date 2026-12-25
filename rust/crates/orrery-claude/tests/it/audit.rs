//! The audit trail of a Claude Agent SDK session (#1145): observe-only hooks for tool results, denials, config
//! changes, watched files, subagents, prompts and compactions, reported beside the pre-tool hook's telemetry
//! lines, only when the agent keeps tool calls. From packages/agents/test/claude-sdk-audit-1145.test.ts.
//!
//! Two things that file does cannot be done here. A listener returns nothing, so none can throw. And a `Value`
//! has no reads to count: that the hook path leaves an output alone shows in its time and in nothing being
//! reported yet, and where the walk stops is `bounded_report_value`'s own test in `orrery-model`.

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
fn takes_the_sessions_secret_values_out_of_every_text() {
    const SECRET: &str = "s3cr3t-value-1145";
    run(async {
        let Audited { audit, reports } = audited(Some(SECRET));
        let denied = json!({
            "tool_name": "Bash", "tool_input": {}, "tool_use_id": "d", "reason": format!("no {SECRET}"),
        });
        fire(&audit.hooks, "PermissionDenied", denied).await;
        audit.flush();
        let got: Vec<Value> = reports.borrow().iter().map(written).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["reason"], "no [REDACTED]");
        assert!(!stringify(&got).contains(SECRET));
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

#[test]
fn a_notice_names_a_built_in_tool_and_anything_else_only_by_category() {
    let notice = |event: &str, mut input: Value| {
        input["hook_event_name"] = json!(event);
        claude_sdk_audit_notice(&input)
    };
    let denied = |tool: &str| {
        let input = json!({ "tool_name": tool, "tool_input": {}, "tool_use_id": "d", "reason": "r" });
        notice("PermissionDenied", input).unwrap().title
    };
    assert_eq!(denied("Write"), "Claude Code denied a call to Write");
    assert_eq!(denied("mcp__srv__tool"), "Claude Code denied a call to an MCP tool");
    assert_eq!(denied("SomethingNew"), "Claude Code denied a call to a tool");
    let elsewhere = notice("ConfigChange", json!({ "source": "elsewhere" }));
    assert_eq!(elsewhere.unwrap().title, "Claude Code's settings changed");
    for event in ["PostToolUse", "PreCompact", "UserPromptSubmit", "SubagentStart"] {
        assert_eq!(notice(event, json!({})), None, "{event}");
    }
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

/// A session's audit trail, over the stand-in.
#[cfg(unix)]
mod session {
    use orrery_contracts::agents::AgentSession;
    use orrery_model::HookTelemetryLine;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::stand::{Heard, Stand, is_uuid, stand, turn};
    use crate::support::agent;

    const SECRET: &str = "s3cr3t-value-1145";
    const LOG: &str = "stand-in.log";

    /// A session that may do anything, and keeps its tool calls or does not.
    async fn open(s: &Stand, keep: bool) -> Rc<dyn AgentSession> {
        s.open_with(&[("STAND_IN_LOG", &s.dir.join(LOG))], |o| {
            let permissions = json!({ "default": "allow", "rules": [] });
            o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": permissions }));
            o.tool_call_telemetry = keep;
            o.secret_values = vec![SECRET.to_owned()];
        })
        .await
    }

    /// The hooks Claude Code called, none of which was answered with anything.
    #[track_caller]
    fn hooks_answered_nothing(s: &Stand) -> Vec<Value> {
        let called = s.log(LOG).into_iter().filter(|line| line.contains_key("hook"));
        called
            .map(|mut line| {
                assert_eq!(line["answer"], json!({}));
                line.remove("hook").unwrap()
            })
            .collect()
    }

    /// The lines of the session's pre-tool hook, from now on.
    fn telemetry_of(session: &Rc<dyn AgentSession>) -> Rc<RefCell<Vec<HookTelemetryLine>>> {
        let lines: Rc<RefCell<Vec<HookTelemetryLine>>> = Rc::default();
        let into = lines.clone();
        let source = session.hook_telemetry().expect("its telemetry");
        source.attach(Rc::new(move |more| {
            into.borrow_mut().extend(more);
            Box::pin(std::future::ready(Ok(())))
        }));
        lines
    }

    #[test]
    fn pairs_every_tool_calls_pre_tool_line_with_its_result_and_reports_the_rest_of_the_turn() {
        stand(async |s| {
            let session = open(s, true).await;
            let pre = telemetry_of(&session);
            let reports: Rc<RefCell<Vec<Value>>> = Rc::default();
            let into = reports.clone();
            let _listening = session
                .on_report(Box::new(move |report| into.borrow_mut().push(written(report))))
                .expect("its reports");
            turn(&session, &format!("audit {SECRET}")).await.unwrap();
            session.close().await.unwrap();

            let reports = reports.take();
            let pre: Vec<_> = pre.take().into_iter().map(|line| line.tool_use_id).collect();
            assert_eq!(pre, [Some("au1".to_owned()), Some("au2".to_owned())]);
            let results = reports.iter().filter(|report| report["kind"] == "tool-result");
            let results: Vec<_> = results.map(|r| json!([r["toolUseId"], r["outcome"]])).collect();
            assert_eq!(results, [json!(["au1", "succeeded"]), json!(["au2", "failed"])]);
            let kinds: Vec<_> = reports.iter().map(|report| &report["kind"]).collect();
            assert_eq!(
                kinds,
                [
                    "prompt-submitted",
                    "tool-result",
                    "tool-result",
                    "permission-denied",
                    "config-change",
                    "file-changed",
                    "subagent",
                    "subagent",
                    "compaction",
                    "compaction",
                ]
            );
            let changed = reports.iter().find(|report| report["kind"] == "config-change").unwrap();
            assert_eq!(changed["source"], "project_settings");
            assert_eq!(changed["path"], s.dir.join(".claude/settings.json"));
            // Every report is of the turn under way, by Orrery's id for it.
            let id = reports[0]["turnId"].as_str().expect("a turn");
            assert!(is_uuid(id), "{id}");
            assert!(reports.iter().all(|report| report["turnId"] == id));
            // Secret values never leave the session in a report.
            assert!(!stringify(&reports).contains(SECRET));
            assert_eq!(hooks_answered_nothing(s).len(), reports.len());
        });
    }

    #[test]
    fn without_kept_tool_calls_observes_only_what_the_timeline_shows_and_offers_no_reports() {
        stand(async |s| {
            let session = open(s, false).await;
            assert!(session.on_report(Box::new(|_| {})).is_none());
            let heard = Heard::of(&session);
            turn(&session, &format!("audit {SECRET}")).await.unwrap();
            assert_eq!(
                hooks_answered_nothing(s),
                ["PermissionDenied", "ConfigChange", "PostCompact"]
            );
            let texts: Vec<_> = heard
                .summaries("notice")
                .into_iter()
                .map(|notice| notice.text)
                .collect();
            assert_eq!(
                texts,
                [
                    "Claude Code denied a call to Bash. Claude Code refused this call itself, before Orrery was asked.",
                    "Claude Code's project settings changed",
                    "Claude Code compacted the conversation. Compaction was asked for.",
                ]
                .map(|text| Some(text.to_owned()))
            );
            // Nothing the stand-in supplied reaches the timeline: no reason, no path, no part of the secret.
            let events = heard.events();
            let notices = events.iter().filter(|event| event.summary.kind == "notice");
            let shown: String = notices
                .map(|event| format!("{}{}", stringify(&event.summary), stringify(&event.raw)))
                .collect();
            for part in [&SECRET[..6], "classifier", s.dir.path()] {
                assert!(!shown.contains(part), "{part} is in {shown}");
            }
        });
    }
}
