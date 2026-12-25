//! The audit trail of a Claude Agent SDK session (#1145): observe-only in-process hooks for what Claude
//! Code reports beside the pre-tool decision, handed to the engine as agent reports
//! (`AgentSession::on_report`, the shape #1182 keeps for Codex) and stored with the session's tool-call
//! telemetry when the agent keeps it (`diagnostics.toolCalls: keep`).
//!
//! Every callback here answers `{}`, at once and whatever happens: it never decides, blocks, adds
//! context or changes input. Only `PreToolUse` decides (`permission_bridge`). A report that cannot be
//! built is dropped; the answer is already `{}`.
//!
//! Ingress is bounded before anything else is done (`AGENT_REPORT_INGRESS`): a text past the bound is
//! replaced by a note of its length, and a tool's output is taken only while it stays within the bound,
//! otherwise left out whole and marked so. The work one report costs here, and in the engine after it,
//! is bounded by those limits, never by what Claude Code sent.
//!
//! A tool's output stays structured: it is redacted value by value, keys included, and only the engine
//! serializes it, after its own redaction. Serializing first could change how a secret value is written
//! (escaped quotes, backslashes, control characters) so that a redactor looking for the value no longer
//! finds it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use orrery_base::json;
use orrery_contracts::acp::{Notice, SessionUpdate};
use orrery_contracts::agents::{
    AgentReport, AgentReportInput, CompactionPhase, CompactionTrigger, FileChangedChange, ReportText, SubagentPhase,
    ToolResultOutcome,
};
use orrery_js::json::stringify;
use orrery_js::string;
use orrery_model::redact::SecretNeedles;
use orrery_model::tool_telemetry::{bounded_report_text, bounded_report_value};
use orrery_model::{ReportOmission, TelemetryOmitted};
use serde_json::Value;

use crate::adapter::{HookCallback, HookMatcher, Hooks};
use crate::js::{number_of, text_of};

/// The events the audit trail observes, in the order the SDK lists them.
pub const CLAUDE_SDK_AUDIT_EVENTS: [&str; 10] = [
    "PostToolUse",
    "PostToolUseFailure",
    "UserPromptSubmit",
    "SubagentStart",
    "SubagentStop",
    "PreCompact",
    "PostCompact",
    "PermissionDenied",
    "ConfigChange",
    "FileChanged",
];

/// The events the run's timeline is told about (#1145), whether or not the agent keeps diagnostics: a
/// call Claude Code denied itself, a settings change, a compaction. Each becomes an ACP `notice` in the
/// session's updates, so the run log keeps it as an `agent.update` and the app shows it as a row of its
/// own.
///
/// The run log is durable and kept with diagnostics off, so a notice holds only fixed text and safe
/// categories, never text Claude Code supplied: no denial reason, no file path, no summary, and a tool
/// named only when it is one of Claude Code's own built-in tools. What the source said is in the
/// diagnostics record (`permission-denied`, `config-change`), kept only when the agent keeps tool calls.
pub const CLAUDE_SDK_NOTICE_EVENTS: [&str; 3] = ["PermissionDenied", "ConfigChange", "PostCompact"];

/// Claude Code's built-in tools: the only tool names a notice repeats.
const BUILT_IN_TOOLS: [&str; 16] = [
    "Agent",
    "Bash",
    "BashOutput",
    "Edit",
    "ExitPlanMode",
    "Glob",
    "Grep",
    "KillShell",
    "MultiEdit",
    "NotebookEdit",
    "Read",
    "Task",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
    "Write",
];

/// How a notice names a tool: a built-in by its name, anything else by category only.
fn tool_category(name: Option<&str>) -> &'static str {
    match name {
        Some(name) if name.starts_with("mcp__") => "an MCP tool",
        Some(name) => BUILT_IN_TOOLS
            .into_iter()
            .find(|tool| *tool == name)
            .unwrap_or("a tool"),
        None => "a tool",
    }
}

fn event_of(input: &Value) -> Option<&str> {
    text_of(input.get("hook_event_name"))
}

fn trigger_of(input: &Value) -> Option<CompactionTrigger> {
    match text_of(input.get("trigger"))? {
        "manual" => Some(CompactionTrigger::Manual),
        "auto" => Some(CompactionTrigger::Auto),
        _ => None,
    }
}

/// The timeline notice for one hook input, or `None` for an event it does not show. Fixed text only.
pub fn claude_sdk_audit_notice(input: &Value) -> Option<Notice> {
    match event_of(input)? {
        "PermissionDenied" => {
            let tool = tool_category(text_of(input.get("tool_name")));
            Some(
                Notice::new("warning", format!("Claude Code denied a call to {tool}"))
                    .with_description("Claude Code refused this call itself, before Orrery was asked."),
            )
        }
        "ConfigChange" => {
            let source = match text_of(input.get("source")) {
                Some("user_settings") => "user settings",
                Some("project_settings") => "project settings",
                Some("local_settings") => "local settings",
                Some("policy_settings") => "managed policy settings",
                Some("skills") => "skills",
                _ => "settings",
            };
            Some(Notice::new("info", format!("Claude Code's {source} changed")))
        }
        "PostCompact" => {
            let description = match trigger_of(input)? {
                CompactionTrigger::Auto => "It ran out of room and compacted on its own.",
                CompactionTrigger::Manual => "Compaction was asked for.",
            };
            Some(Notice::new("info", "Claude Code compacted the conversation").with_description(description))
        }
        _ => None,
    }
}

/// A short text field within the ingress bound, or a note of its length.
fn short_text(input: &mut Value, key: &str) -> Option<String> {
    let text = taken_text(input, key)?;
    let length = string::len(&text);
    Some(bounded_report_text(text).unwrap_or_else(|_| format!("[left out: {length} characters]")))
}

/// The string under `key`, taken out of `input`.
fn taken_text(input: &mut Value, key: &str) -> Option<String> {
    match input.get_mut(key).map(Value::take) {
        Some(Value::String(text)) => Some(text),
        _ => None,
    }
}

fn report_text(text: String) -> ReportText {
    match bounded_report_text(text) {
        Ok(text) => ReportText::Text(text),
        Err(omitted) => ReportText::Omitted(TelemetryOmitted { omitted }),
    }
}

/// The field a tool result's output is in: its response, or its error.
fn output_key(event: &str) -> Option<&'static str> {
    match event {
        "PostToolUse" => Some("tool_response"),
        "PostToolUseFailure" => Some("error"),
        _ => None,
    }
}

/// The report for one hook input, or `None` when it is not one the audit trail reads. Bounded (see the
/// module's comment), not yet redacted.
pub fn claude_sdk_audit_report(mut input: Value, turn_id: Option<String>) -> Option<AgentReportInput> {
    let event = event_of(&input)?.to_owned();
    let i = &mut input;
    let filled = |text: &String| !text.is_empty();
    let report = match event.as_str() {
        "PostToolUse" | "PostToolUseFailure" => {
            let tool_use_id = short_text(i, "tool_use_id").filter(filled)?;
            let tool = short_text(i, "tool_name").filter(filled)?;
            let output = output_key(&event).and_then(|key| i.get_mut(key)).map(Value::take);
            let (output, output_omitted) = match output.map(bounded_report_value) {
                None => (None, None),
                Some(Ok(output)) => (Some(output), None),
                Some(Err(why)) => (None, Some(why)),
            };
            AgentReport::ToolResult {
                tool_use_id,
                tool,
                outcome: if event == "PostToolUse" {
                    ToolResultOutcome::Succeeded
                } else if i.get("is_interrupt") == Some(&Value::Bool(true)) {
                    ToolResultOutcome::Interrupted
                } else {
                    ToolResultOutcome::Failed
                },
                duration_ms: number_of(i.get("duration_ms")).filter(|ms| *ms >= 0.0),
                output,
                output_omitted,
            }
        }
        "PermissionDenied" => AgentReport::PermissionDenied {
            tool_use_id: short_text(i, "tool_use_id").filter(filled)?,
            tool: short_text(i, "tool_name").filter(filled)?,
            reason: short_text(i, "reason").unwrap_or_default(),
        },
        "ConfigChange" => AgentReport::ConfigChange {
            source: short_text(i, "source").filter(filled)?,
            path: short_text(i, "file_path"),
        },
        "FileChanged" => AgentReport::FileChanged {
            path: short_text(i, "file_path").filter(filled)?,
            change: match text_of(i.get("event"))? {
                "change" => FileChangedChange::Change,
                "add" => FileChangedChange::Add,
                "unlink" => FileChangedChange::Unlink,
                _ => return None,
            },
        },
        "SubagentStart" | "SubagentStop" => AgentReport::Subagent {
            phase: if event == "SubagentStart" {
                SubagentPhase::Start
            } else {
                SubagentPhase::Stop
            },
            agent_id: short_text(i, "agent_id").filter(filled)?,
            agent_type: short_text(i, "agent_type").unwrap_or_default(),
        },
        "UserPromptSubmit" => AgentReport::PromptSubmitted {
            prompt: report_text(taken_text(i, "prompt")?),
            source: short_text(i, "source"),
        },
        "PreCompact" | "PostCompact" => AgentReport::Compaction {
            trigger: trigger_of(i)?,
            phase: if event == "PreCompact" {
                CompactionPhase::Pre
            } else {
                CompactionPhase::Post
            },
            summary: (event == "PostCompact")
                .then(|| taken_text(i, "compact_summary"))
                .flatten()
                .map(report_text),
        },
        _ => return None,
    };
    Some(AgentReportInput { turn_id, report })
}

/// The needles a session's secret values are looked for as: each value, and each as it reads inside a
/// JSON string, for a value a tool already put into JSON text itself.
pub fn secret_needles(values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |needle: String| {
        if !needle.is_empty() && !out.contains(&needle) {
            out.push(needle);
        }
    };
    for value in values.iter().filter(|value| !value.is_empty()) {
        add(value.clone());
        let quoted = stringify(value);
        add(quoted[1..quoted.len() - 1].to_owned());
    }
    out
}

/// The report with the session's secret values taken out: every text, and in a structured output every
/// string value and key, before anything serializes it.
pub fn redact_audit_report(report: AgentReportInput, needles: &SecretNeedles) -> AgentReportInput {
    if needles.is_empty() {
        return report;
    }
    let text = |text: String| needles.text(&text).into_owned();
    let read = |read: ReportText| match read {
        ReportText::Text(said) => ReportText::Text(text(said)),
        omitted @ ReportText::Omitted(_) => omitted,
    };
    AgentReportInput {
        turn_id: report.turn_id.map(text),
        report: match report.report {
            AgentReport::ToolResult {
                tool_use_id,
                tool,
                outcome,
                duration_ms,
                output,
                output_omitted,
            } => AgentReport::ToolResult {
                tool_use_id: text(tool_use_id),
                tool: text(tool),
                outcome,
                duration_ms,
                output: output.map(|output| needles.json(&output)),
                output_omitted,
            },
            AgentReport::PermissionDenied {
                tool_use_id,
                tool,
                reason,
            } => AgentReport::PermissionDenied {
                tool_use_id: text(tool_use_id),
                tool: text(tool),
                reason: text(reason),
            },
            AgentReport::ConfigChange { source, path } => AgentReport::ConfigChange {
                source: text(source),
                path: path.map(text),
            },
            AgentReport::FileChanged { path, change } => AgentReport::FileChanged {
                path: text(path),
                change,
            },
            AgentReport::Subagent {
                phase,
                agent_id,
                agent_type,
            } => AgentReport::Subagent {
                phase,
                agent_id: text(agent_id),
                agent_type: text(agent_type),
            },
            AgentReport::PromptSubmitted { source, prompt } => AgentReport::PromptSubmitted {
                source: source.map(text),
                prompt: read(prompt),
            },
            AgentReport::Compaction {
                phase,
                trigger,
                summary,
            } => AgentReport::Compaction {
                phase,
                trigger,
                summary: summary.map(read),
            },
            // The Codex driver's own reports, which never come from here.
            codex @ (AgentReport::HookRun { .. } | AgentReport::FileDiff { .. }) => codex,
        },
    }
}

/// How many structured outputs may wait to be prepared; past it a result's output is `busy`.
pub const CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS: usize = 32;
/// How many reports may wait in all; past it a report is dropped and counted.
pub const CLAUDE_SDK_AUDIT_QUEUE: usize = 1_000;

pub struct ClaudeSdkAuditOptions {
    /// Receives each report, when the agent keeps diagnostics. Without it only the notice events are
    /// observed, and nothing is reported.
    pub report: Option<Rc<dyn Fn(AgentReportInput)>>,
    /// Receives each timeline notice (#1145), redacted.
    pub notice: Option<Rc<dyn Fn(SessionUpdate)>>,
    /// Orrery's id of the turn under way, if any.
    pub turn_id: Rc<dyn Fn() -> Option<String>>,
    /// The values the session's secret references were delivered: taken out of every text.
    pub secret_values: Vec<String>,
    /// Told how many reports were dropped because the queue was full.
    pub on_dropped: Option<Rc<dyn Fn(usize)>>,
}

/// The observe-only hooks, and the queue their reports wait in.
///
/// On the hook path only work whose size is already known is done: reading the event's fields, checking
/// each text's length. A structured tool output (an object or an array, whose size is not known without
/// walking it) is never touched there: the hook keeps it, answers `{}`, and the output is prepared
/// afterwards, off the hook path, by a bounded walk that stops at `AGENT_REPORT_INGRESS`
/// ([`bounded_report_value`]). At most [`CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS`] outputs wait at once; a
/// result arriving past that keeps its record, with its output left out as `busy`, and nothing of it
/// held. Reports are handed over in the order the hooks ran.
pub struct ClaudeSdkAudit {
    /// The hooks to give the SDK beside `PreToolUse`: one observe-only callback per audited event.
    pub hooks: Hooks,
    trail: Rc<Trail>,
}

impl ClaudeSdkAudit {
    /// Prepare and hand over every report still waiting, now. The session calls it as it closes.
    pub fn flush(&self) {
        self.trail.flush();
    }
}

struct Trail {
    options: ClaudeSdkAuditOptions,
    needles: SecretNeedles,
    queue: RefCell<VecDeque<Waiting>>,
    deferred: Cell<usize>,
    dropped: Cell<usize>,
    scheduled: Cell<bool>,
}

struct Waiting {
    report: AgentReportInput,
    structured: Option<Value>,
}

pub fn claude_sdk_audit_hooks(options: ClaudeSdkAuditOptions) -> ClaudeSdkAudit {
    let events: &[&'static str] = if options.report.is_some() {
        &CLAUDE_SDK_AUDIT_EVENTS
    } else if options.notice.is_some() {
        &CLAUDE_SDK_NOTICE_EVENTS
    } else {
        &[]
    };
    let trail = Rc::new(Trail {
        needles: SecretNeedles::new(secret_needles(&options.secret_values)),
        options,
        queue: RefCell::default(),
        deferred: Cell::default(),
        dropped: Cell::default(),
        scheduled: Cell::default(),
    });
    let observing = Rc::clone(&trail);
    let observe: HookCallback = Rc::new(move |input, _, _| {
        observing.observe(input);
        Box::pin(std::future::ready(json!({})))
    });
    let hooks = events
        .iter()
        .map(|event| (*event, vec![HookMatcher::observing(Rc::clone(&observe))]))
        .collect();
    ClaudeSdkAudit { hooks, trail }
}

impl Trail {
    fn observe(self: &Rc<Self>, mut input: Value) {
        // The timeline's notice first: small, and never waiting on the queue.
        if let Some(tell) = &self.options.notice
            && let Some(mut notice) = claude_sdk_audit_notice(&input)
        {
            // Fixed text only, so nothing to redact; it goes through the redactor anyway.
            for text in std::iter::once(&mut notice.title).chain(&mut notice.description) {
                *text = self.needles.text(text).into_owned();
            }
            tell(SessionUpdate::Notice(notice));
        }
        if self.options.report.is_none() {
            return;
        }
        if self.queue.borrow().len() >= CLAUDE_SDK_AUDIT_QUEUE {
            self.dropped.set(self.dropped.get() + 1);
            return;
        }
        // A structured output is taken out first: that is prepared off the hook path.
        let structured = event_of(&input)
            .and_then(output_key)
            .filter(|key| input.get(*key).is_some_and(|raw| raw.is_object() || raw.is_array()))
            .and_then(|key| input.as_object_mut()?.shift_remove(key));
        let Some(mut report) = claude_sdk_audit_report(input, (self.options.turn_id)()) else {
            return;
        };
        let structured = structured.filter(|_| {
            let room = self.deferred.get() < CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS;
            if room {
                self.deferred.set(self.deferred.get() + 1);
            } else {
                left_out(&mut report, ReportOmission::Busy);
            }
            room
        });
        self.queue.borrow_mut().push_back(Waiting { report, structured });
        if !self.scheduled.replace(true) {
            let trail = Rc::clone(self);
            tokio::task::spawn_local(async move {
                tokio::task::yield_now().await;
                trail.flush();
            });
        }
    }

    fn flush(&self) {
        self.scheduled.set(false);
        loop {
            let Some(Waiting { mut report, structured }) = self.queue.borrow_mut().pop_front() else {
                break;
            };
            if let Some(structured) = structured {
                self.deferred.set(self.deferred.get() - 1);
                match bounded_report_value(structured) {
                    Ok(value) => {
                        if let AgentReport::ToolResult { output, .. } = &mut report.report {
                            *output = Some(value);
                        }
                    }
                    Err(why) => left_out(&mut report, why),
                }
            }
            if let Some(tell) = &self.options.report {
                tell(redact_audit_report(report, &self.needles));
            }
        }
        let dropped = self.dropped.take();
        if dropped > 0
            && let Some(tell) = &self.options.on_dropped
        {
            tell(dropped);
        }
    }
}

fn left_out(report: &mut AgentReportInput, why: ReportOmission) {
    if let AgentReport::ToolResult { output_omitted, .. } = &mut report.report {
        *output_omitted = Some(why);
    }
}
