//! The Claude Agent SDK route's audit trail through a run: each tool call's pre-tool record and its
//! result side by side, and denials, config changes, subagents, prompts and compactions beside them.
//! Tool outputs, prompts and summaries are fingerprints of the redacted text unless the agent keeps
//! outputs, and only outputs are ever kept as text. No secret value reaches the store. From
//! packages/engine/test/claude-audit-trail-1145.test.ts; its cases that need no run are in
//! crates/orrery-hooks/tests/telemetry.

use orrery_base::{Json, json};
use orrery_contracts::agents::{
    AgentReport, AgentReportInput, CompactionPhase, CompactionTrigger, FileChangedChange, ReportText, SubagentPhase,
    ToolResultOutcome,
};
use orrery_js::json::{from_value, stringify};
use orrery_model::HookTelemetryLine;
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::agent_reports::{Reported, Reporters};

/// A dummy secret that JSON writes differently: a quote and a backslash.
const VALUE: &str = r#"sk-ant-synthetic"audit\secret-1145"#;
const NOW: &str = "2026-12-03T10:00:00.000Z";
const REDACTED_OUTPUT: &str = r#"{"stdout":"token is [REDACTED]","env":{"[REDACTED]":["a [REDACTED] b"]}}"#;

fn reports() -> Vec<AgentReportInput> {
    let text = str::to_owned;
    // A structured output with the secret nested as a value and as a key.
    let output = json!({ "stdout": format!("token is {VALUE}"), "env": { VALUE: [format!("a {VALUE} b")] } });
    let reports = [
        AgentReport::PromptSubmitted {
            source: Some(text("sdk")),
            prompt: ReportText::Text(format!("do it with {VALUE}")),
        },
        AgentReport::ToolResult {
            tool_use_id: text("t1"),
            tool: text("Bash"),
            outcome: ToolResultOutcome::Succeeded,
            duration_ms: Some(2.0),
            output: Some(output),
            output_omitted: None,
        },
        AgentReport::ToolResult {
            tool_use_id: text("t2"),
            tool: text("Bash"),
            outcome: ToolResultOutcome::Failed,
            duration_ms: None,
            output: Some(json!(format!("exit 1 {VALUE}"))),
            output_omitted: None,
        },
        AgentReport::PermissionDenied {
            tool_use_id: text("t3"),
            tool: text("Bash"),
            reason: format!("classifier saw {VALUE}"),
        },
        AgentReport::ConfigChange {
            source: text("project_settings"),
            path: Some(text("/w/.claude/settings.json")),
        },
        AgentReport::FileChanged {
            path: text("/w/.envrc"),
            change: FileChangedChange::Change,
        },
        AgentReport::Subagent {
            phase: SubagentPhase::Start,
            agent_id: text("sub-1"),
            agent_type: text("general-purpose"),
        },
        AgentReport::Compaction {
            phase: CompactionPhase::Post,
            trigger: CompactionTrigger::Auto,
            summary: Some(ReportText::Text(format!("we used {VALUE}"))),
        },
    ];
    let report = |report| AgentReportInput {
        turn_id: Some(text("turn_1")),
        report,
    };
    reports.map(report).into()
}

fn call(tool_use_id: &str) -> HookTelemetryLine {
    let line = json!({
        "v": 1,
        "at": NOW,
        "tool": "Bash",
        "toolUseId": tool_use_id,
        "input": { "command": format!("echo {VALUE}") },
        "decision": "allow",
        "rule": "policy",
        "latencyMs": 1,
    });
    from_value(line).unwrap()
}

async fn run(diagnostics: Json) -> Reported {
    let sessions = Reporters {
        secret: VALUE,
        calls: Some(vec![call("t1"), call("t2")]),
        reports: reports(),
    };
    Reported::by("claude", Some(diagnostics), sessions, NOW).await
}

/// What the agent's first report of this kind was kept as.
fn first<'a>(run: &'a Reported, kind: &str) -> &'a Json {
    let reports = run.from("agent-reported").into_iter().map(|record| &record["report"]);
    let mut reports = reports.filter(|report| report["kind"] == kind);
    reports.next().unwrap_or_else(|| panic!("no {kind}"))
}

#[track_caller]
fn assert_keeps_no_secret(run: &Reported) {
    let kept = stringify(&json!(run.records));
    assert!(!kept.contains(VALUE), "{kept}");
    let serialized = stringify(&json!(VALUE));
    assert!(!kept.contains(serialized.trim_matches('"')), "{kept}");
}

#[test]
fn keeps_a_result_beside_each_pre_tool_record_and_the_rest_of_the_turn() {
    local(async {
        let run = run(json!({ "toolCalls": "keep" })).await;
        let calls = run.from("hook-reported");
        assert_includes(
            &calls,
            json!([{ "toolUseId": { "text": "t1" } }, { "toolUseId": { "text": "t2" } }]),
        );
        let result = |tool_use_id: &str, outcome: &str| {
            let tool_use_id = json!({ "text": tool_use_id });
            json!({ "report": { "kind": "tool-result", "toolUseId": tool_use_id, "outcome": outcome } })
        };
        let kind = |kind: &str| json!({ "report": { "kind": kind } });
        assert_includes(
            &run.from("agent-reported"),
            json!([
                kind("prompt-submitted"),
                result("t1", "succeeded"),
                result("t2", "failed"),
                kind("permission-denied"),
                kind("config-change"),
                kind("file-changed"),
                kind("subagent"),
                kind("compaction"),
            ]),
        );
        assert_includes(
            first(&run, "config-change"),
            json!({ "source": { "text": "project_settings" }, "path": { "text": "/w/.claude/settings.json" } }),
        );
        assert_includes(
            first(&run, "permission-denied"),
            json!({ "reason": { "text": "classifier saw [REDACTED]" } }),
        );
    });
}

#[test]
fn keeps_outputs_prompts_and_summaries_as_fingerprints_of_the_redacted_text_by_default() {
    local(async {
        let run = run(json!({ "toolCalls": "keep" })).await;
        let fingerprint = |text: &str| json!({ "sha256": sha256_hex(text), "length": text.len() });
        assert_eq!(first(&run, "tool-result")["output"], fingerprint(REDACTED_OUTPUT));
        let prompt = &first(&run, "prompt-submitted")["prompt"];
        assert_eq!(*prompt, fingerprint("do it with [REDACTED]"));
        assert!(!stringify(&json!(run.records)).contains("token is"));
        assert_keeps_no_secret(&run);
    });
}

#[test]
fn keeps_a_tools_output_as_redacted_text_only_when_the_agent_keeps_outputs() {
    local(async {
        let run = run(json!({ "toolCalls": "keep", "toolOutputs": "keep" })).await;
        assert_eq!(first(&run, "tool-result")["output"]["text"]["text"], REDACTED_OUTPUT);
        // A prompt and a summary stay fingerprints.
        for text in [
            &first(&run, "prompt-submitted")["prompt"],
            &first(&run, "compaction")["summary"],
        ] {
            assert!(text["sha256"].is_string() && text.get("text").is_none(), "{text}");
        }
        assert_keeps_no_secret(&run);
    });
}

#[test]
fn keeps_nothing_unless_the_agent_keeps_tool_calls() {
    local(async {
        let run = run(json!({ "toolCalls": "off", "toolOutputs": "keep" })).await;
        assert_eq!(run.records, Vec::<Json>::new());
    });
}
