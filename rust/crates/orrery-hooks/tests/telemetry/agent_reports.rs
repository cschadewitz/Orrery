//! What an agent reports itself: hook runs and applied file diffs (#1182), and the Claude Agent SDK
//! route's audit trail (#1145). The tests that go through a run are orrery-engine's.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{FakeClock, Json, LogLevel, Logger, OrreryError, Promise, Resolver, json, silent_logger};
use orrery_contracts::agents::session::{
    AgentReport, AgentReportInput, CompactionPhase, CompactionTrigger, FileChangedChange, FileDiffChange,
    HookRunStatus, ReportText, SubagentPhase, ToolResultOutcome,
};
use orrery_hooks::hook_telemetry_ingest::{
    AttachAgentReportsOptions, AttachedAgentReports, HOOK_TELEMETRY_DRAIN_MS, TelemetryRecordOptions,
    agent_report_records, attach_agent_reports,
};
use orrery_hooks::hooks::HookEnvelopeRedaction;
use orrery_js::json::{self as js, Exotic};
use orrery_js::{date, string};
use orrery_model::tool_telemetry::bounded_report_value;
use orrery_model::{AGENT_REPORT_INGRESS, AGENT_REPORT_LIMITS, AgentReportBuffer, ReportOmission};
use orrery_store::ToolTelemetryStore;
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{Lines, assert_includes, local, local_paused, settle, until};
use pretty_assertions::assert_eq;

use crate::fakes::{FakeStore, Reporting, no_redaction, record_scope, redaction, scope};

const NOW: &str = "2026-12-02T10:00:00.000Z";

fn now() -> i64 {
    date::parse(NOW).unwrap()
}

/// The stored records of `reports`, as JSON, the first with the sequence `first_seq`.
fn records(
    reports: &[AgentReportInput],
    redact: &HookEnvelopeRedaction,
    first_seq: i64,
    keep_outputs: bool,
) -> Vec<Json> {
    let options = TelemetryRecordOptions {
        first_seq,
        now: now(),
        redact,
    };
    let records = agent_report_records(reports, &record_scope("agent", None), &options, keep_outputs);
    records.iter().map(js::to_value).collect()
}

fn input(report: AgentReport) -> AgentReportInput {
    AgentReportInput { turn_id: None, report }
}

fn in_turn(report: AgentReport) -> AgentReportInput {
    AgentReportInput {
        turn_id: Some("turn_1".to_owned()),
        report,
    }
}

fn file_diff(item_id: &str, path: &str, diff: &str) -> AgentReport {
    AgentReport::FileDiff {
        item_id: item_id.to_owned(),
        path: path.to_owned(),
        change: FileDiffChange::Add,
        diff: diff.to_owned(),
    }
}

fn tool_result(tool_use_id: &str, tool: &str, output: Json) -> AgentReport {
    AgentReport::ToolResult {
        tool_use_id: tool_use_id.to_owned(),
        tool: tool.to_owned(),
        outcome: ToolResultOutcome::Succeeded,
        duration_ms: None,
        output: Some(output),
        output_omitted: None,
    }
}

fn prompt(text: &str) -> AgentReport {
    AgentReport::PromptSubmitted {
        source: None,
        prompt: ReportText::Text(text.to_owned()),
    }
}

#[test]
fn a_failed_hook_and_a_files_diff_are_redacted_and_stamped_by_orrery() {
    const VALUE: &str = "ghp_agent-report-synthetic-secret-1182";
    let hook = in_turn(AgentReport::HookRun {
        event: "preToolUse".to_owned(),
        status: HookRunStatus::Failed,
        status_message: Some(format!("hook could not read {VALUE}")),
        handler: Some("/h/.codex/hooks/check.sh".to_owned()),
        duration_ms: Some(5.0),
        possible_fail_open: true,
    });
    let diff = in_turn(AgentReport::FileDiff {
        item_id: "p1".to_owned(),
        path: "/w/.env".to_owned(),
        change: FileDiffChange::Update,
        diff: format!("@@ -1 +1 @@\n-TOKEN=old\n+TOKEN={VALUE}\n"),
    });
    let text = |text: &str| json!({ "text": text, "length": text.len() });
    let stamped = |seq: i64, report: Json| {
        json!({
            "v": 1,
            "id": format!("sess_1:report:{seq}"),
            "runId": "run_1",
            "sessionId": "sess_1",
            "agentId": "agent",
            "seq": seq,
            "source": "agent-reported",
            "receivedAt": NOW,
            "expiresAt": "2026-12-03T10:00:00.000Z",
            "report": report,
        })
    };
    assert_eq!(
        records(&[hook, diff], &redaction(&[VALUE]), 0, false),
        [
            stamped(
                0,
                json!({
                    "kind": "hook-run",
                    "turnId": text("turn_1"),
                    "event": text("preToolUse"),
                    "status": "failed",
                    "statusMessage": text("hook could not read [REDACTED]"),
                    "handler": text("/h/.codex/hooks/check.sh"),
                    "durationMs": 5,
                    "possibleFailOpen": true,
                }),
            ),
            stamped(
                1,
                json!({
                    "kind": "file-diff",
                    "turnId": text("turn_1"),
                    "itemId": text("p1"),
                    "path": text("/w/.env"),
                    "change": "update",
                    "diff": text("@@ -1 +1 @@\n-TOKEN=old\n+TOKEN=[REDACTED]\n"),
                }),
            ),
        ]
    );
}

#[test]
fn a_long_diff_is_cut_to_its_bound_and_keeps_the_length_it_had() {
    let diff = "+".repeat(AGENT_REPORT_LIMITS.diff as usize + 10);
    let records = records(&[input(file_diff("p1", "/w/big", &diff))], &no_redaction(), 3, false);
    assert_eq!(records[0]["id"], "sess_1:report:3");
    let kept = &records[0]["report"]["diff"];
    assert_eq!(kept["length"], diff.len());
    assert_eq!(kept["text"].as_str().unwrap().len(), AGENT_REPORT_LIMITS.diff as usize);
}

#[test]
fn every_text_the_agent_supplied_is_redacted_and_bounded_in_the_stored_form() {
    const VALUE: &str = "ghp_agent-report-synthetic-secret-1182";
    let limits = AGENT_REPORT_LIMITS;
    let long = |max: i64| format!("{VALUE} ").repeat(max as usize / VALUE.len() + 3);
    let hook = AgentReportInput {
        turn_id: Some(long(limits.turn_id)),
        report: AgentReport::HookRun {
            event: long(limits.event),
            status: HookRunStatus::Failed,
            status_message: Some(long(limits.status_message)),
            handler: Some(long(limits.handler)),
            duration_ms: None,
            possible_fail_open: true,
        },
    };
    let diff = AgentReportInput {
        turn_id: Some(VALUE.to_owned()),
        report: file_diff(&long(limits.item_id), &long(limits.path), &long(limits.diff)),
    };
    let records = records(&[hook, diff], &redaction(&[VALUE]), 0, false);
    assert!(!js::stringify(&records).contains(VALUE));
    let mut checked = 0;
    for (field, value) in records.iter().flat_map(|record| record["report"].as_object().unwrap()) {
        let Some(text) = value.get("text").and_then(Json::as_str) else {
            continue;
        };
        let limit = match field.as_str() {
            "turnId" => limits.turn_id,
            "event" => limits.event,
            "statusMessage" => limits.status_message,
            "handler" => limits.handler,
            "itemId" => limits.item_id,
            "path" => limits.path,
            "diff" => limits.diff,
            other => panic!("{other}"),
        };
        assert!(string::len(text) as i64 <= limit, "{field}");
        checked += 1;
    }
    assert_eq!(checked, 8);
    assert_eq!(records[1]["report"]["turnId"]["text"], "[REDACTED]");
}

/// A dummy secret that JSON writes differently: a quote and a backslash.
const QUOTED: &str = r#"sk-ant-synthetic"audit\secret-1145"#;

/// One turn of the Claude Agent SDK route, with the secret nested as a value and as a key.
fn audit_trail() -> Vec<AgentReportInput> {
    let reports = [
        AgentReport::PromptSubmitted {
            source: Some("sdk".to_owned()),
            prompt: ReportText::Text(format!("do it with {QUOTED}")),
        },
        AgentReport::ToolResult {
            tool_use_id: "t1".to_owned(),
            tool: "Bash".to_owned(),
            outcome: ToolResultOutcome::Succeeded,
            duration_ms: Some(2.0),
            output: Some(
                json!({ "stdout": format!("token is {QUOTED}"), "env": { QUOTED: [format!("a {QUOTED} b")] } }),
            ),
            output_omitted: None,
        },
        AgentReport::ToolResult {
            tool_use_id: "t2".to_owned(),
            tool: "Bash".to_owned(),
            outcome: ToolResultOutcome::Failed,
            duration_ms: None,
            output: Some(json!(format!("exit 1 {QUOTED}"))),
            output_omitted: None,
        },
        AgentReport::PermissionDenied {
            tool_use_id: "t3".to_owned(),
            tool: "Bash".to_owned(),
            reason: format!("classifier saw {QUOTED}"),
        },
        AgentReport::ConfigChange {
            source: "project_settings".to_owned(),
            path: Some("/w/.claude/settings.json".to_owned()),
        },
        AgentReport::FileChanged {
            path: "/w/.envrc".to_owned(),
            change: FileChangedChange::Change,
        },
        AgentReport::Subagent {
            phase: SubagentPhase::Start,
            agent_id: "sub-1".to_owned(),
            agent_type: "general-purpose".to_owned(),
        },
        AgentReport::Compaction {
            phase: CompactionPhase::Post,
            trigger: CompactionTrigger::Auto,
            summary: Some(ReportText::Text(format!("we used {QUOTED}"))),
        },
        AgentReport::ToolResult {
            tool_use_id: "t4".to_owned(),
            tool: "Bash".to_owned(),
            outcome: ToolResultOutcome::Interrupted,
            duration_ms: None,
            output: None,
            output_omitted: Some(ReportOmission::Busy),
        },
    ];
    reports.into_iter().map(in_turn).collect()
}

const REDACTED_OUTPUT: &str = r#"{"stdout":"token is [REDACTED]","env":{"[REDACTED]":["a [REDACTED] b"]}}"#;

fn fingerprint(text: &str) -> Json {
    json!({ "sha256": sha256_hex(text), "length": text.len() })
}

/// The stored reports of the audit trail; no secret value is in them, however it is written.
fn stored_audit_trail(keep_outputs: bool) -> Vec<Json> {
    let mut records = records(&audit_trail(), &redaction(&[QUOTED]), 0, keep_outputs);
    let text = js::stringify(&records);
    assert!(!text.contains(QUOTED));
    assert!(!text.contains(js::quote(QUOTED).trim_matches('"')));
    records.iter_mut().map(|record| record["report"].take()).collect()
}

#[test]
fn outputs_prompts_and_summaries_are_fingerprints_of_the_redacted_text_by_default() {
    let reports = stored_audit_trail(false);
    let text = |text: &str| json!({ "text": text, "length": text.len() });
    let turn = text("turn_1");
    assert_eq!(
        reports,
        [
            json!({
                "kind": "prompt-submitted",
                "turnId": turn,
                "source": text("sdk"),
                "prompt": fingerprint("do it with [REDACTED]"),
            }),
            json!({
                "kind": "tool-result",
                "turnId": turn,
                "toolUseId": text("t1"),
                "tool": text("Bash"),
                "outcome": "succeeded",
                "durationMs": 2,
                "output": fingerprint(REDACTED_OUTPUT),
            }),
            json!({
                "kind": "tool-result",
                "turnId": turn,
                "toolUseId": text("t2"),
                "tool": text("Bash"),
                "outcome": "failed",
                "output": fingerprint("exit 1 [REDACTED]"),
            }),
            json!({
                "kind": "permission-denied",
                "turnId": turn,
                "toolUseId": text("t3"),
                "tool": text("Bash"),
                "reason": text("classifier saw [REDACTED]"),
            }),
            json!({
                "kind": "config-change",
                "turnId": turn,
                "source": text("project_settings"),
                "path": text("/w/.claude/settings.json"),
            }),
            json!({ "kind": "file-changed", "turnId": turn, "path": text("/w/.envrc"), "change": "change" }),
            json!({
                "kind": "subagent",
                "turnId": turn,
                "phase": "start",
                "agentId": text("sub-1"),
                "agentType": text("general-purpose"),
            }),
            json!({
                "kind": "compaction",
                "turnId": turn,
                "phase": "post",
                "trigger": "auto",
                "summary": fingerprint("we used [REDACTED]"),
            }),
            json!({
                "kind": "tool-result",
                "turnId": turn,
                "toolUseId": text("t4"),
                "tool": text("Bash"),
                "outcome": "interrupted",
                "output": { "omitted": "busy" },
            }),
        ]
    );
}

#[test]
fn a_tools_output_is_kept_as_redacted_text_only_when_the_agent_keeps_outputs() {
    let reports = stored_audit_trail(true);
    let kept = |text: &str| {
        let mut kept = fingerprint(text);
        kept["text"] = json!({ "text": text, "length": text.len() });
        kept
    };
    assert_eq!(reports[1]["output"], kept(REDACTED_OUTPUT));
    assert_eq!(reports[2]["output"], kept("exit 1 [REDACTED]"));
    // A prompt and a summary stay fingerprints.
    assert_eq!(reports[0]["prompt"], fingerprint("do it with [REDACTED]"));
    assert_eq!(reports[7]["summary"], fingerprint("we used [REDACTED]"));
}

#[test]
fn a_kept_output_is_cut_to_its_bound_and_keeps_the_length_it_had() {
    let output = "x".repeat(AGENT_REPORT_LIMITS.output as usize + 10);
    let records = records(
        &[input(tool_result("t", "Read", json!(output)))],
        &no_redaction(),
        0,
        true,
    );
    let kept = &records[0]["report"]["output"];
    assert_includes(kept, fingerprint(&output));
    assert_eq!(kept["text"]["length"], output.len());
    let text = kept["text"]["text"].as_str().unwrap();
    assert_eq!(text.len(), AGENT_REPORT_LIMITS.output as usize);
}

#[test]
fn an_oversized_or_deep_reports_content_is_left_out_before_it_is_redacted_or_hashed() {
    // The largest thing redaction was handed, by its JSON length.
    let largest = Rc::new(Cell::new(0));
    let redact = HookEnvelopeRedaction::new({
        let largest = largest.clone();
        move |value| {
            largest.set(largest.get().max(js::stringify(&value).len()));
            value
        }
    });
    let deep = (0..AGENT_REPORT_INGRESS.depth + 5).fold(json!("x"), |inner, _| json!({ "d": inner }));
    let huge = "y".repeat(AGENT_REPORT_INGRESS.chars as usize + 1);
    let records = records(
        &[
            input(tool_result("t1", "Read", json!({ "lines": [huge] }))),
            input(tool_result("t2", "Read", deep)),
            // A wide array is refused on its length, before any item is visited.
            input(tool_result("t3", "Read", Json::Array(vec![json!(0); 5_000_000]))),
            input(prompt(&huge)),
            input(AgentReport::PermissionDenied {
                tool_use_id: "t4".to_owned(),
                tool: "Bash".to_owned(),
                reason: huge.clone(),
            }),
        ],
        &redact,
        0,
        true,
    );
    let outputs: Vec<_> = records[..3]
        .iter()
        .map(|record| record["report"]["output"].clone())
        .collect();
    assert_eq!(
        outputs,
        ["too-large", "too-deep", "too-large"].map(|why| json!({ "omitted": why }))
    );
    assert_eq!(records[3]["report"]["prompt"], json!({ "omitted": "too-large" }));
    let note = format!("[left out: {} characters]", huge.len());
    assert_eq!(
        records[4]["report"]["reason"],
        json!({ "text": note, "length": huge.len() })
    );
    // Redaction only ever saw the short fields, never the left-out content.
    assert!(largest.get() < 100, "{}", largest.get());
    assert!(js::stringify(&records).len() < 10_000);
}

#[test]
fn a_reported_value_is_bounded_together_and_holds_plain_data_only() {
    let chars = AGENT_REPORT_INGRESS.chars as usize;
    let depth = AGENT_REPORT_INGRESS.depth;
    let nested = |levels: i64| (0..levels).fold(json!(1), |inner, _| json!([inner]));
    let omitted = |value: Json| bounded_report_value(value).err();
    assert_eq!(omitted(nested(depth)), None);
    assert_eq!(omitted(nested(depth + 1)), Some(ReportOmission::TooDeep));
    // A string's characters are UTF-16 units; a list takes one for each item, a key its own and one more.
    assert_eq!(omitted(json!("🙂".repeat(chars / 2))), None);
    assert_eq!(
        omitted(json!("🙂".repeat(chars / 2 + 1))),
        Some(ReportOmission::TooLarge)
    );
    assert_eq!(omitted(json!(["a".repeat(chars - 1)])), None);
    assert_eq!(omitted(json!(["a".repeat(chars)])), Some(ReportOmission::TooLarge));
    assert_eq!(omitted(json!({ "key": "a".repeat(chars - 4) })), None);
    assert_eq!(
        omitted(json!({ "key": "a".repeat(chars - 3) })),
        Some(ReportOmission::TooLarge)
    );
    let odd = json!({
        "undefined": Exotic::Undefined.into_value(),
        "nan": Exotic::NaN.into_value(),
        "infinity": [Exotic::Infinity.into_value(), Exotic::NegativeInfinity.into_value()],
        "date": Exotic::Instance("Date".to_owned()).into_value(),
        "plain": [null, true, 1.5, "text"],
    });
    assert_eq!(
        bounded_report_value(&odd).unwrap(),
        json!({
            "undefined": null,
            "nan": "[non-finite number]",
            "infinity": ["[non-finite number]", "[non-finite number]"],
            "date": "[not plain data]",
            "plain": [null, true, 1.5, "text"],
        })
    );
}

fn attach(
    session: &Reporting,
    store: Rc<dyn ToolTelemetryStore>,
    logger: Rc<dyn Logger>,
    change: impl FnOnce(&mut AttachAgentReportsOptions),
) -> Option<AttachedAgentReports> {
    let mut options = AttachAgentReportsOptions {
        store,
        scope: scope("agent"),
        redact: no_redaction(),
        clock: Rc::new(FakeClock::at(now())),
        logger,
        interval_ms: None,
        keep_outputs: false,
        buffer: None,
    };
    change(&mut options);
    attach_agent_reports(session, options)
}

fn records_only(records: i64) -> Option<AgentReportBuffer> {
    Some(AgentReportBuffer {
        records,
        chars: 1_000_000,
    })
}

#[test]
fn one_batch_at_a_time_goes_to_a_slow_store_and_what_overflows_the_buffer_is_dropped_and_said() {
    local(async {
        let release: Rc<RefCell<Option<Resolver<()>>>> = Rc::default();
        let store = FakeStore::new({
            let release = release.clone();
            move || {
                let (released, resolver) = Promise::with_resolver();
                release.replace(Some(resolver));
                Box::pin(async move {
                    released.await;
                    Ok(())
                })
            }
        });
        let release = || release.borrow().as_ref().unwrap().resolve(());
        let (session, log) = (Reporting::new(), Lines::new());
        let send = |count: usize| {
            for index in 0..count {
                session.send(&input(file_diff(&format!("p{index}"), "/w/f", "+x")));
            }
        };
        let attached = attach(&session, store.clone(), log.clone(), |options| {
            options.interval_ms = Some(5);
            options.buffer = records_only(3);
        });
        send(10); // 3 kept, 7 dropped
        until(|| store.batches.borrow().len() == 1).await;
        send(10); // the write is still pending: 3 more kept, 7 dropped
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(store.batches.borrow().len(), 1);
        let stopped = attached.unwrap().stop();
        release();
        until(|| store.batches.borrow().len() == 2).await;
        release();
        stopped.await;
        assert_eq!(store.most_in_flight.get(), 1);
        assert_eq!(store.seqs(), [[0, 1, 2], [3, 4, 5]]);
        let said = log.take();
        let dropped: Vec<_> = said.iter().map(|line| line.fields["dropped"].clone()).collect();
        assert_eq!(dropped, [json!(7), json!(7)]);
        assert!(
            said.iter()
                .all(|line| line.level == LogLevel::Warn && line.message.contains("dropped"))
        );
    });
}

#[test]
fn a_report_into_a_full_buffer_is_refused_before_any_work_on_it() {
    local(async {
        let redactions = Rc::new(Cell::new(0));
        let (session, store) = (Reporting::new(), FakeStore::keeping());
        let attached = attach(&session, store.clone(), silent_logger(), |options| {
            let redactions = redactions.clone();
            options.redact = HookEnvelopeRedaction::new(move |value| {
                redactions.set(redactions.get() + 1);
                value
            });
            options.interval_ms = Some(60_000);
            options.buffer = records_only(1);
        });
        session.send(&input(prompt("p")));
        let after = redactions.get();
        assert!(after > 0);
        session.send(&input(prompt("p")));
        session.send(&input(prompt("p")));
        assert_eq!(redactions.get(), after);
        attached.unwrap().stop().await;
        assert_eq!(store.seqs(), [[0]]);
    });
}

#[test]
fn the_buffer_counts_the_text_its_records_keep_and_a_dropped_report_takes_no_sequence() {
    local(async {
        let (session, store) = (Reporting::new(), FakeStore::keeping());
        let attached = attach(&session, store.clone(), silent_logger(), |options| {
            options.keep_outputs = true;
            options.buffer = Some(AgentReportBuffer {
                records: 100,
                chars: 20,
            });
        });
        // "t", "Read" and the kept output "12345": ten characters.
        let ten = input(tool_result("t", "Read", json!("12345")));
        session.send(&ten);
        session.send(&input(tool_result("t", "Read", json!("123456"))));
        session.send(&ten);
        // A fingerprint without its text takes nothing, so this one still fits.
        session.send(&input(prompt("a prompt longer than all that is left")));
        attached.unwrap().stop().await;
        let kinds: Vec<_> = store.batches.borrow()[0]
            .iter()
            .map(|record| js::to_value(record)["report"]["kind"].clone())
            .collect();
        assert_eq!(kinds, ["tool-result", "tool-result", "prompt-submitted"]);
        assert_eq!(store.seqs(), [[0, 1, 2]]);
    });
}

#[test]
fn reports_wait_for_the_next_batch_until_the_attachment_stops() {
    local_paused(async {
        let (session, store) = (Reporting::new(), FakeStore::keeping());
        let attached = attach(&session, store.clone(), silent_logger(), |_| {});
        session.send(&input(prompt("one")));
        settle().await;
        assert!(store.seqs().is_empty());
        tokio::time::sleep(Duration::from_millis(HOOK_TELEMETRY_DRAIN_MS + 1)).await;
        assert_eq!(store.seqs(), [[0]]);
        session.send(&input(prompt("two")));
        attached.unwrap().stop().await;
        assert_eq!(store.seqs(), [[0], [1]]);
        assert!(session.listeners().is_empty());
    });
}

#[test]
fn a_write_that_fails_drops_its_batch_and_says_so() {
    local(async {
        let store = FakeStore::new(|| Box::pin(async { Err(OrreryError::plain("disk full")) }));
        let (session, log) = (Reporting::new(), Lines::new());
        let attached = attach(&session, store.clone(), log.clone(), |_| {});
        session.send(&input(prompt("one")));
        session.send(&input(prompt("two")));
        attached.unwrap().stop().await;
        let said = log.take();
        assert_eq!(said.len(), 1);
        assert_eq!(
            said[0].message,
            "agent-reported diagnostics could not be stored; the records are dropped"
        );
        assert_eq!(
            json!(said[0].fields),
            json!({ "sessionId": "sess_1", "records": 2, "error": "disk full" })
        );
    });
}

#[test]
fn a_session_whose_agent_announces_no_reports_has_nothing_attached() {
    local(async {
        let attached = attach(&Reporting(None), FakeStore::keeping(), silent_logger(), |_| {});
        assert!(attached.is_none());
    });
}
