//! The engine's end of the hook telemetry channel (#1000): turning validated spool lines into
//! stored, run- and session-scoped records.
//!
//! The spool (`hook_telemetry` in orrery-guards) has already dropped every line that is not a valid
//! v1 line. Here, for each one:
//!
//! - **Where it belongs comes from Orrery**: run, session, step, agent, sequence, receipt time and
//!   expiry are stamped from the session the spool belongs to. Nothing in the line can name another
//!   run or session.
//! - **Secret values are redacted** (#336): every text field, and the call's input before and after it
//!   is encoded and cut, goes through the same redaction as the run's log, with the secret values the
//!   run's sessions resolved and its sensitive inputs.
//! - **Everything is bounded** (`TOOL_TELEMETRY_LIMITS`), keeping the length it had.
//! - **It is marked `hook-reported`**: what the hook says it saw and decided.
//!
//! What an agent reports itself (#1182, #1145) is kept beside those records, in the same way.
//!
//! A store write that fails drops the batch; telemetry never fails a step or a session.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use orrery_base::{Clock, Json, Logger, Promise, Subscription, json, spawn};
use orrery_contracts::agents::session as reported;
use orrery_contracts::agents::{AgentReportInput, AgentSession, HookTelemetrySource};
use orrery_core::events::tool_call_body_up_to;
use orrery_js::json::{self as js, Exotic, Map};
use orrery_js::{date, string};
use orrery_model::{
    AGENT_REPORT_BUFFER, AGENT_REPORT_INGRESS, AGENT_REPORT_LIMITS, AgentReport, AgentReportBuffer,
    AgentReportCompaction, AgentReportCompactionPhase, AgentReportCompactionTrigger, AgentReportConfigChange,
    AgentReportFileChanged, AgentReportFileChangedChange, AgentReportFileDiff, AgentReportFileDiffChange,
    AgentReportHookRun, AgentReportHookRunStatus, AgentReportPermissionDenied, AgentReportPromptSubmitted,
    AgentReportPromptSubmittedPromptSha256, AgentReportSubagent, AgentReportSubagentPhase, AgentReportTelemetry,
    AgentReportToolResult, AgentReportToolResultOutcome, AgentReportToolResultOutput, DiagnosticsRecord,
    HookTelemetryLine, ReportOmission, TOOL_TELEMETRY_LIMITS, TelemetryDigest, TelemetryOmitted, TelemetryText,
    ToolCallTelemetry,
};
use orrery_store::ToolTelemetryStore;
use orrery_sys::crypto;
use tokio::task::AbortHandle;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use crate::hooks::HookEnvelopeRedaction;

/// How often a running session's spool is drained.
pub const HOOK_TELEMETRY_DRAIN_MS: u64 = 5_000;

/// How often, at most, one store's expired records are removed.
const PRUNE_EVERY_MS: i64 = 60 * 60 * 1000;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Whose records a session's are.
#[derive(Clone)]
pub struct HookTelemetryScope {
    pub run_id: String,
    pub session_id: String,
    pub agent_id: String,
    /// The step the session serves now; a per-run session moves from step to step.
    pub step_run_id: Rc<dyn Fn() -> Option<String>>,
    /// `agents[].diagnostics.retainDays`.
    pub retain_days: i64,
}

impl HookTelemetryScope {
    /// The scope with the step the session serves now.
    fn now(&self) -> TelemetryRecordScope {
        TelemetryRecordScope {
            run_id: self.run_id.clone(),
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            step_run_id: (self.step_run_id)(),
            retain_days: self.retain_days,
        }
    }
}

/// Where one batch of records belongs: a [`HookTelemetryScope`] at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelemetryRecordScope {
    pub run_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub step_run_id: Option<String>,
    pub retain_days: i64,
}

/// How one batch of records is stamped and redacted.
pub struct TelemetryRecordOptions<'a> {
    pub first_seq: i64,
    /// `Date.now()`, when the batch was received.
    pub now: i64,
    pub redact: &'a HookEnvelopeRedaction,
}

impl TelemetryRecordOptions<'_> {
    fn received_at(&self) -> String {
        date::to_iso_string(self.now)
    }

    fn expires_at(&self, scope: &TelemetryRecordScope) -> String {
        date::to_iso_string(self.now + scope.retain_days * DAY_MS)
    }
}

/// Build the stored records for a batch of lines. Pure apart from `redact`.
pub fn tool_telemetry_records(
    lines: &[HookTelemetryLine],
    scope: &TelemetryRecordScope,
    options: &TelemetryRecordOptions<'_>,
) -> Vec<ToolCallTelemetry> {
    let redact = options.redact;
    let limits = TOOL_TELEMETRY_LIMITS;
    let text = |value: &str, max| telemetry_text(redact.text(value), max);
    let field = |value: &Option<String>, max| value.as_deref().map(|value| text(value, max));
    let record = |(seq, line): (i64, &HookTelemetryLine)| {
        // Redact the value, then the encoded and cut text: a value can be split by the cut, or
        // appear only once encoded (an escaped quote, a newline).
        let input = line.input.clone().map(|input| redact.value(input));
        let body = tool_call_body_up_to(input.as_ref(), limits.input as usize);
        ToolCallTelemetry {
            id: format!("{}:{seq}", scope.session_id),
            run_id: scope.run_id.clone(),
            session_id: scope.session_id.clone(),
            step_run_id: scope.step_run_id.clone(),
            agent_id: scope.agent_id.clone(),
            seq,
            received_at: options.received_at(),
            expires_at: options.expires_at(scope),
            reported_at: line.at.clone(),
            tool: text(&line.tool, limits.tool),
            tool_use_id: field(&line.tool_use_id, limits.tool_use_id),
            kind: field(&line.kind, limits.kind),
            title: field(&line.title, limits.title),
            input: body.map(|body| TelemetryText {
                text: redact.text(&body.text),
                length: body.length,
            }),
            decision: line.decision,
            rule: field(&line.rule, limits.rule),
            latency_ms: line.latency_ms,
            hook_error: field(&line.hook_error, limits.hook_error),
        }
    };
    (options.first_seq..).zip(lines).map(record).collect()
}

pub struct AttachHookTelemetryOptions {
    pub spool: Rc<dyn HookTelemetrySource>,
    pub store: Rc<dyn ToolTelemetryStore>,
    pub scope: HookTelemetryScope,
    /// The run's redaction: its sessions' resolved secret values and its sensitive inputs.
    pub redact: HookEnvelopeRedaction,
    pub clock: Rc<dyn Clock>,
    pub logger: Rc<dyn Logger>,
    /// [`HOOK_TELEMETRY_DRAIN_MS`] when absent.
    pub interval_ms: Option<u64>,
}

/// Attach the store as the spool's consumer and drain it every few seconds until the session closes:
/// keep what this returns until then, and end it. The session's own `finish()` does the last drain.
#[must_use = "dropping it stops the drains"]
pub fn attach_hook_telemetry(options: AttachHookTelemetryOptions) -> Subscription {
    let AttachHookTelemetryOptions {
        spool,
        store,
        scope,
        redact,
        clock,
        logger,
        interval_ms,
    } = options;
    let next_seq = Cell::new(0);
    spool.attach(Rc::new(move |lines| {
        let now = clock.now();
        let first_seq = next_seq.get();
        let options = TelemetryRecordOptions {
            first_seq,
            now,
            redact: &redact,
        };
        let records = tool_telemetry_records(&lines, &scope.now(), &options);
        next_seq.set(first_seq + lines.len() as i64);
        let (store, logger, session_id) = (store.clone(), logger.clone(), scope.session_id.clone());
        Box::pin(async move {
            let count = records.len();
            let records = records.into_iter().map(DiagnosticsRecord::from).collect();
            if let Err(error) = store.append(records).await {
                logger.warn(
                    "tool telemetry could not be stored; the records are dropped",
                    json!({ "sessionId": session_id, "records": count, "error": error.message() }),
                );
                return Err(error);
            }
            if prune_due(&store, now) {
                spawn(async move {
                    if let Err(error) = store.prune(now).await {
                        logger.warn(
                            "expired tool telemetry could not be removed",
                            json!({ "error": error.message() }),
                        );
                    }
                });
            }
            Ok(())
        })
    }));
    let timer = Interval::new(interval_ms, move || {
        let spool = spool.clone();
        spawn(async move { spool.drain().await });
    });
    Subscription::new(move || drop(timer))
}

/// Whether `store`'s expired records are to be removed now. A yes counts as having done it.
fn prune_due(store: &Rc<dyn ToolTelemetryStore>, now: i64) -> bool {
    thread_local! {
        /// When each store that is still in use was last pruned.
        static LAST_PRUNE: RefCell<Vec<(Weak<dyn ToolTelemetryStore>, i64)>> = const { RefCell::new(Vec::new()) };
    }
    let store = Rc::downgrade(store);
    LAST_PRUNE.with_borrow_mut(|pruned| {
        pruned.retain(|(known, _)| known.strong_count() > 0);
        let last = pruned.iter_mut().find(|(known, _)| known.ptr_eq(&store));
        let due = now - last.as_ref().map_or(0, |(_, at)| *at) >= PRUNE_EVERY_MS;
        match last {
            Some((_, at)) if due => *at = now,
            None if due => pruned.push((store, now)),
            _ => {}
        }
        due
    })
}

/// `setInterval`. Dropping it is `clearInterval`.
struct Interval(AbortHandle);

impl Interval {
    /// Every `ms`, or [`HOOK_TELEMETRY_DRAIN_MS`].
    fn new(ms: Option<u64>, run: impl Fn() + 'static) -> Self {
        let period = Duration::from_millis(ms.unwrap_or(HOOK_TELEMETRY_DRAIN_MS).max(1));
        let task = spawn(async move {
            let mut ticks = interval_at(Instant::now() + period, period);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                ticks.tick().await;
                run();
            }
        });
        Interval(task.abort_handle())
    }
}

impl Drop for Interval {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Build the stored records for what an agent reported itself (#1182): hook runs and applied file
/// diffs, and the Claude Agent SDK route's audit trail (#1145). As with tool calls, where a record
/// belongs comes from Orrery, and it is marked `agent-reported`. Every text the agent supplied, its
/// turn id included, is redacted of the run's secret values and then cut to its bound, so the stored
/// text never exceeds the bound.
///
/// With `keep_outputs` (`diagnostics.toolOutputs: keep`, #1145) a tool's output is kept as text beside
/// its fingerprint.
pub fn agent_report_records(
    reports: &[AgentReportInput],
    scope: &TelemetryRecordScope,
    options: &TelemetryRecordOptions<'_>,
    keep_outputs: bool,
) -> Vec<AgentReportTelemetry> {
    let form = StoredForm {
        redact: options.redact,
        keep_outputs,
    };
    let record = |(seq, input): (i64, &AgentReportInput)| AgentReportTelemetry {
        id: format!("{}:report:{seq}", scope.session_id),
        run_id: scope.run_id.clone(),
        session_id: scope.session_id.clone(),
        step_run_id: scope.step_run_id.clone(),
        agent_id: scope.agent_id.clone(),
        seq,
        received_at: options.received_at(),
        expires_at: options.expires_at(scope),
        report: form.report(input),
    };
    (options.first_seq..).zip(reports).map(record).collect()
}

/// Makes the stored form of what an agent reported.
///
/// For what the Claude Agent SDK route's observe-only hooks reported (#1145), ingress is checked again
/// here before any work, whoever made the report: a text past `AGENT_REPORT_INGRESS` is replaced by a
/// note of its length unread, and an output past it is left out whole. A structured output is redacted
/// value by value, keys included, and serialized only after that, so serializing cannot change how a
/// secret value is written before the redactor looks for it. Prompts and summaries are only ever
/// fingerprinted; an output is kept as text only with `keep_outputs`.
struct StoredForm<'a> {
    redact: &'a HookEnvelopeRedaction,
    keep_outputs: bool,
}

impl StoredForm<'_> {
    /// Redacted whole, then cut: every occurrence of a secret value is replaced before the cut, so the
    /// cut cannot leave one behind, and nothing after it can grow the text past its bound.
    fn text(&self, value: &str, max: i64) -> TelemetryText {
        telemetry_text(self.redact.text(value), max)
    }

    /// `text`, unless the value is past the ingress bound.
    fn short(&self, value: &str, max: i64) -> TelemetryText {
        match bounded_report_text(value) {
            Ok(value) => self.text(value, max),
            Err(_) => {
                let length = string::len(value) as i64;
                TelemetryText {
                    text: format!("[left out: {length} characters]"),
                    length,
                }
            }
        }
    }

    /// A redacted text's fingerprint, or why it was left out.
    fn fingerprint<T>(&self, value: &reported::ReportText) -> T
    where
        T: From<AgentReportPromptSubmittedPromptSha256> + From<TelemetryOmitted>,
    {
        let bounded = match value {
            reported::ReportText::Text(text) => bounded_report_text(text),
            reported::ReportText::Omitted(omitted) => Err(omitted.clone()),
        };
        match bounded {
            Ok(text) => {
                let TelemetryDigest { sha256, length, .. } = digest(self.redact.text(text), false);
                AgentReportPromptSubmittedPromptSha256 { sha256, length }.into()
            }
            Err(omitted) => omitted.into(),
        }
    }

    fn output(&self, value: &Json) -> AgentReportToolResultOutput {
        match bounded_report_value(value) {
            Ok(value) => {
                let text = match self.redact.value(value) {
                    Json::String(text) => text,
                    value => js::stringify(&value),
                };
                digest(text, self.keep_outputs).into()
            }
            Err(omitted) => omitted.into(),
        }
    }

    fn report(&self, input: &AgentReportInput) -> AgentReport {
        use reported::AgentReport as Reported;
        let limits = AGENT_REPORT_LIMITS;
        let turn_id = input.turn_id.as_deref().map(|id| self.text(id, limits.turn_id));
        match &input.report {
            Reported::HookRun {
                event,
                status,
                status_message,
                handler,
                duration_ms,
                possible_fail_open,
            } => AgentReport::HookRun(AgentReportHookRun {
                turn_id,
                event: self.text(event, limits.event),
                status: stored_hook_run_status(*status),
                status_message: status_message
                    .as_deref()
                    .map(|message| self.text(message, limits.status_message)),
                handler: handler.as_deref().map(|handler| self.text(handler, limits.handler)),
                duration_ms: *duration_ms,
                possible_fail_open: *possible_fail_open,
            }),
            Reported::FileDiff {
                item_id,
                path,
                change,
                diff,
            } => AgentReport::FileDiff(AgentReportFileDiff {
                turn_id,
                item_id: self.text(item_id, limits.item_id),
                path: self.text(path, limits.path),
                change: stored_file_diff_change(*change),
                diff: self.text(diff, limits.diff),
            }),
            Reported::ToolResult {
                tool_use_id,
                tool,
                outcome,
                duration_ms,
                output,
                output_omitted,
            } => AgentReport::ToolResult(AgentReportToolResult {
                turn_id,
                tool_use_id: self.short(tool_use_id, limits.tool_use_id),
                tool: self.short(tool, limits.tool),
                outcome: stored_tool_result_outcome(*outcome),
                duration_ms: *duration_ms,
                output: match output_omitted {
                    Some(omitted) => Some(TelemetryOmitted { omitted: *omitted }.into()),
                    None => output.as_ref().map(|output| self.output(output)),
                },
            }),
            Reported::PermissionDenied {
                tool_use_id,
                tool,
                reason,
            } => AgentReport::PermissionDenied(AgentReportPermissionDenied {
                turn_id,
                tool_use_id: self.short(tool_use_id, limits.tool_use_id),
                tool: self.short(tool, limits.tool),
                reason: self.short(reason, limits.reason),
            }),
            Reported::ConfigChange { source, path } => AgentReport::ConfigChange(AgentReportConfigChange {
                turn_id,
                source: self.short(source, limits.source),
                path: path.as_deref().map(|path| self.short(path, limits.path)),
            }),
            Reported::FileChanged { path, change } => AgentReport::FileChanged(AgentReportFileChanged {
                turn_id,
                path: self.short(path, limits.path),
                change: stored_file_changed_change(*change),
            }),
            Reported::Subagent {
                phase,
                agent_id,
                agent_type,
            } => AgentReport::Subagent(AgentReportSubagent {
                turn_id,
                phase: stored_subagent_phase(*phase),
                agent_id: self.short(agent_id, limits.agent_type),
                agent_type: self.short(agent_type, limits.agent_type),
            }),
            Reported::PromptSubmitted { source, prompt } => AgentReport::PromptSubmitted(AgentReportPromptSubmitted {
                turn_id,
                source: source.as_deref().map(|source| self.short(source, limits.source)),
                prompt: self.fingerprint(prompt),
            }),
            Reported::Compaction {
                phase,
                trigger,
                summary,
            } => AgentReport::Compaction(AgentReportCompaction {
                turn_id,
                phase: stored_compaction_phase(*phase),
                trigger: stored_compaction_trigger(*trigger),
                summary: summary.as_ref().map(|summary| self.fingerprint(summary)),
            }),
        }
    }
}

/// The words of a report as the session gives them, and as the store's schema names them.
macro_rules! stored_words {
    ($($stored:ident: $From:ident => $To:ident { $($Word:ident)* })*) => {$(
        fn $stored(word: reported::$From) -> $To {
            match word { $(reported::$From::$Word => $To::$Word),* }
        }
    )*};
}

stored_words! {
    stored_hook_run_status: HookRunStatus => AgentReportHookRunStatus { Completed Failed Blocked Stopped }
    stored_file_diff_change: FileDiffChange => AgentReportFileDiffChange { Add Delete Update }
    stored_tool_result_outcome: ToolResultOutcome => AgentReportToolResultOutcome { Succeeded Failed Interrupted }
    stored_file_changed_change: FileChangedChange => AgentReportFileChangedChange { Change Add Unlink }
    stored_subagent_phase: SubagentPhase => AgentReportSubagentPhase { Start Stop }
    stored_compaction_phase: CompactionPhase => AgentReportCompactionPhase { Pre Post }
    stored_compaction_trigger: CompactionTrigger => AgentReportCompactionTrigger { Manual Auto }
}

/// A fingerprint of already redacted text (#1145): its SHA-256 and length, and, when `keep`, the text
/// itself cut to `AGENT_REPORT_LIMITS.output`. The hash is of the redacted text, so it says nothing
/// about a secret value that was in it.
fn digest(redacted: String, keep: bool) -> TelemetryDigest {
    TelemetryDigest {
        sha256: crypto::sha256_hex(string::to_utf8(&redacted).as_bytes()),
        length: string::len(&redacted) as i64,
        text: keep.then(|| telemetry_text(redacted, AGENT_REPORT_LIMITS.output)),
    }
}

/// The characters of text a record keeps: what its place in the buffer is counted by.
fn report_chars(record: &AgentReportTelemetry) -> i64 {
    let Json::Object(report) = js::to_value(&record.report) else {
        return 0;
    };
    let chars = report.values().map(|field| match &field["text"] {
        Json::String(text) => string::len(text),
        // A fingerprint's kept text (#1145).
        kept => kept["text"].as_str().map_or(0, string::len),
    });
    chars.sum::<usize>() as i64
}

pub struct AttachAgentReportsOptions {
    pub store: Rc<dyn ToolTelemetryStore>,
    pub scope: HookTelemetryScope,
    pub redact: HookEnvelopeRedaction,
    pub clock: Rc<dyn Clock>,
    pub logger: Rc<dyn Logger>,
    /// [`HOOK_TELEMETRY_DRAIN_MS`] when absent.
    pub interval_ms: Option<u64>,
    /// `diagnostics.toolOutputs: keep` (#1145): tool outputs are kept as text, not only fingerprinted.
    pub keep_outputs: bool,
    /// Test seam: the buffer's bounds (default `AGENT_REPORT_BUFFER`).
    pub buffer: Option<AgentReportBuffer>,
}

/// Keep what the session's agent reports itself (#1182); `None` when the session announces no reports.
/// Each report is bounded and redacted as it arrives, so nothing raw is held. Records wait in a bounded
/// buffer and go to the store in batches every few seconds, one write at a time: while a write is
/// pending no other starts, and a report that would take the buffer past its bounds is dropped and
/// counted. Diagnostics never hold up the run. A write that fails drops its batch.
pub fn attach_agent_reports(
    session: &dyn AgentSession,
    options: AttachAgentReportsOptions,
) -> Option<AttachedAgentReports> {
    let interval_ms = options.interval_ms;
    let reports = Rc::new(Reports {
        bounds: options.buffer.unwrap_or(AGENT_REPORT_BUFFER),
        options,
        next_seq: Cell::new(0),
        buffered: RefCell::default(),
        buffered_chars: Cell::new(0),
        dropped: Cell::new(0),
        pending: RefCell::default(),
    });
    let listener = {
        let reports = reports.clone();
        session.on_report(Box::new(move |report| reports.take(report)))?
    };
    let timer = Interval::new(interval_ms, {
        let reports = reports.clone();
        move || drop(reports.flush())
    });
    Some(AttachedAgentReports {
        reports,
        listener,
        timer,
    })
}

/// A session whose reports are being kept, until [`stop`](Self::stop).
#[must_use = "dropping it stops keeping reports, and loses those still buffered"]
pub struct AttachedAgentReports {
    reports: Rc<Reports>,
    listener: Subscription,
    timer: Interval,
}

impl AttachedAgentReports {
    /// Take no more reports, wait for the pending write, then store what is still buffered. It goes on
    /// to its end whether or not anybody waits for it.
    pub fn stop(self) -> Promise<()> {
        let AttachedAgentReports {
            reports,
            listener,
            timer,
        } = self;
        drop(timer);
        listener.end();
        let pending = reports.pending.borrow().clone();
        Promise::spawn(async move {
            if let Some(pending) = pending {
                pending.await;
            }
            reports.flush().await;
        })
    }
}

struct Reports {
    options: AttachAgentReportsOptions,
    bounds: AgentReportBuffer,
    next_seq: Cell<i64>,
    buffered: RefCell<Vec<AgentReportTelemetry>>,
    buffered_chars: Cell<i64>,
    dropped: Cell<i64>,
    /// The write in progress.
    pending: RefCell<Option<Promise<()>>>,
}

impl Reports {
    fn full(&self) -> bool {
        self.buffered.borrow().len() as i64 >= self.bounds.records
    }

    fn drop_one(&self) {
        self.dropped.set(self.dropped.get() + 1);
    }

    fn take(&self, report: &AgentReportInput) {
        // A full buffer refuses the report before any work is done on it (#1145).
        if self.full() {
            return self.drop_one();
        }
        let AttachAgentReportsOptions {
            scope,
            redact,
            clock,
            keep_outputs,
            ..
        } = &self.options;
        let options = TelemetryRecordOptions {
            first_seq: self.next_seq.get(),
            now: clock.now(),
            redact,
        };
        for record in agent_report_records(std::slice::from_ref(report), &scope.now(), &options, *keep_outputs) {
            let chars = self.buffered_chars.get() + report_chars(&record);
            if self.full() || chars > self.bounds.chars {
                return self.drop_one();
            }
            self.next_seq.set(self.next_seq.get() + 1);
            self.buffered.borrow_mut().push(record);
            self.buffered_chars.set(chars);
        }
    }

    /// Write what is buffered, unless a write is still pending: that one is returned.
    fn flush(self: &Rc<Self>) -> Promise<()> {
        if let Some(pending) = &*self.pending.borrow() {
            return pending.clone();
        }
        let AttachAgentReportsOptions { scope, logger, .. } = &self.options;
        let dropped = self.dropped.take();
        if dropped > 0 {
            logger.warn(
                "agent-reported diagnostics came faster than they could be stored; some were dropped",
                json!({ "sessionId": scope.session_id, "dropped": dropped }),
            );
        }
        let records = self.buffered.take();
        if records.is_empty() {
            return Promise::resolved(());
        }
        self.buffered_chars.set(0);
        let write = Promise::spawn(self.clone().write(records));
        self.pending.replace(Some(write.clone()));
        write
    }

    async fn write(self: Rc<Self>, records: Vec<AgentReportTelemetry>) {
        let AttachAgentReportsOptions {
            store, scope, logger, ..
        } = &self.options;
        let count = records.len();
        let records = records.into_iter().map(DiagnosticsRecord::from).collect();
        if let Err(error) = store.append(records).await {
            logger.warn(
                "agent-reported diagnostics could not be stored; the records are dropped",
                json!({ "sessionId": scope.session_id, "records": count, "error": error.message() }),
            );
        }
        self.pending.take();
    }
}

// The functions of packages/core/src/model/tool-telemetry.ts.

/// `value` cut to `max` characters, with the length it had.
pub fn telemetry_text(value: String, max: i64) -> TelemetryText {
    let length = string::len(&value) as i64;
    let text = if length > max {
        string::slice(&value, 0, Some(max as isize))
    } else {
        value
    };
    TelemetryText { text, length }
}

/// A string within `AGENT_REPORT_INGRESS`, or its omission: checked by length only.
pub fn bounded_report_text(value: &str) -> Result<&str, TelemetryOmitted> {
    if string::len(value) as i64 > AGENT_REPORT_INGRESS.chars {
        return Err(too_large());
    }
    Ok(value)
}

/// `value` as plain JSON data within `AGENT_REPORT_INGRESS`, or why it was left out (#1145). The walk
/// stops as soon as a bound is passed, so its cost is bounded by the bounds, never by the value.
/// Anything that is not plain data (a class instance, a non-finite number) is replaced by a short
/// marker, so that serializing the result yields exactly what redaction saw.
pub fn bounded_report_value(value: &Json) -> Result<Json, TelemetryOmitted> {
    let mut budget = Budget(AGENT_REPORT_INGRESS.chars);
    budget.visit(value, 0)
}

fn too_large() -> TelemetryOmitted {
    TelemetryOmitted {
        omitted: ReportOmission::TooLarge,
    }
}

/// The characters a reported value may still take.
struct Budget(i64);

impl Budget {
    fn spend(&mut self, chars: usize) -> Result<(), TelemetryOmitted> {
        self.0 -= chars as i64;
        if self.0 < 0 { Err(too_large()) } else { Ok(()) }
    }

    fn visit(&mut self, value: &Json, depth: i64) -> Result<Json, TelemetryOmitted> {
        if depth > AGENT_REPORT_INGRESS.depth {
            return Err(TelemetryOmitted {
                omitted: ReportOmission::TooDeep,
            });
        }
        if let Some(exotic) = Exotic::of(value) {
            return Ok(match exotic {
                Exotic::Undefined => Json::Null,
                Exotic::NaN | Exotic::Infinity | Exotic::NegativeInfinity => "[non-finite number]".into(),
                Exotic::Instance(_) => "[not plain data]".into(),
            });
        }
        match value {
            Json::Null | Json::Bool(_) | Json::Number(_) => {}
            Json::String(text) => self.spend(string::len(text))?,
            Json::Array(items) => {
                self.spend(items.len())?;
                let items = items.iter().map(|item| self.visit(item, depth + 1));
                return items.collect::<Result<_, _>>().map(Json::Array);
            }
            Json::Object(fields) => {
                let mut copy = Map::new();
                // Key by key, charged before each is visited, so a wide object stops at the bound.
                for (key, field) in fields {
                    self.spend(string::len(key) + 1)?;
                    copy.insert(key.clone(), self.visit(field, depth + 1)?);
                }
                return Ok(Json::Object(copy));
            }
        }
        Ok(value.clone())
    }
}
