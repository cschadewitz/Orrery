//! Generated from packages/core/src/model/tool-telemetry.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The spool line format the hook writes. A line with any other `v` is dropped.
pub const HOOK_TELEMETRY_LINE_VERSION: i64 = 1;

/// The most bytes one spool line may take, newline included. Longer lines are dropped.
pub const HOOK_TELEMETRY_LINE_LIMIT: i64 = 8_192;

/// The type of [`TOOL_TELEMETRY_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolTelemetryLimits {
    pub tool: i64,
    pub tool_use_id: i64,
    pub kind: i64,
    pub title: i64,
    pub rule: i64,
    pub hook_error: i64,
    pub input: i64,
}

/// Bounds on what a stored record keeps from a line. Longer text is cut, and says so.
pub const TOOL_TELEMETRY_LIMITS: ToolTelemetryLimits = ToolTelemetryLimits {
    tool: 200,
    tool_use_id: 200,
    kind: 64,
    title: 500,
    rule: 200,
    hook_error: 500,
    input: 2_000,
};

/// The type of [`AGENT_REPORT_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentReportLimits {
    pub turn_id: i64,
    pub event: i64,
    pub handler: i64,
    pub status_message: i64,
    pub item_id: i64,
    pub path: i64,
    pub diff: i64,
    pub tool_use_id: i64,
    pub tool: i64,
    pub reason: i64,
    pub source: i64,
    pub agent_type: i64,
    pub output: i64,
}

/// Bounds on what an agent-reported record keeps (#1182). Longer text is cut, and says so.
pub const AGENT_REPORT_LIMITS: AgentReportLimits = AgentReportLimits {
    turn_id: 200,
    event: 64,
    handler: 500,
    status_message: 500,
    item_id: 200,
    path: 1_000,
    diff: 8_000,
    tool_use_id: 200,
    tool: 200,
    reason: 1_000,
    source: 64,
    agent_type: 200,
    output: 8_000,
};

/// The type of [`AGENT_REPORT_INGRESS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentReportIngress {
    pub chars: i64,
    pub depth: i64,
}

/// The most an agent report may hand Orrery before any redaction, serialization or hashing is done
/// on it (#1145), checked where the report is made and again where the engine takes it. Past
/// either bound the content is left out whole, unprocessed, and the record says so: the work done
/// on one report is bounded however much the agent reported.
pub const AGENT_REPORT_INGRESS: AgentReportIngress = AgentReportIngress {
    chars: 262_144,
    depth: 32,
};

/// The type of [`AGENT_REPORT_BUFFER`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentReportBuffer {
    pub records: i64,
    pub chars: i64,
}

/// How much a session's agent-reported diagnostics may hold in memory waiting for the store
/// (#1182): reports past either bound are dropped, and counted, never queued.
pub const AGENT_REPORT_BUFFER: AgentReportBuffer = AgentReportBuffer {
    records: 500,
    chars: 1_000_000,
};

orrery_schema::string_enum! {
    /// The answers a hook can give: `block` is the hook's own failure (exit 2), never a rule.
    pub enum HookTelemetryDecision {
        Allow = "allow",
        Ask = "ask",
        Deny = "deny",
        Block = "block",
    }
}

/// One line of a hook's spool, as the hook writes it. Untrusted: see the module comment.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookTelemetryLine {
    /// When the hook saw the call, by the hook's clock. Kept as reported.
    pub at: String,
    /// The agent's tool name (`Bash`, `Edit`, `mcp__server__tool`).
    pub tool: String,
    /// The agent's id for the call, when its hook frame carries one.
    pub tool_use_id: Option<String>,
    /// ACP-style kind (`read`, `edit`, `execute`, ...) the hook derived for the call.
    pub kind: Option<String>,
    /// The title the hook matched rules against.
    pub title: Option<String>,
    /// What the call was made with, as the hook saw it. Redacted and cut by Orrery.
    #[serde(default, deserialize_with = "orrery_schema::types::present")]
    pub input: Option<Value>,
    pub decision: HookTelemetryDecision,
    /// Which rule decided, as the hook names it.
    pub rule: Option<String>,
    pub latency_ms: f64,
    /// The hook's own failure, when `decision` is `block` because something went wrong.
    pub hook_error: Option<String>,
}

impl Serialize for HookTelemetryLine {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("tool", &self.tool)?;
        if let Some(value) = &self.tool_use_id {
            map.serialize_entry("toolUseId", value)?;
        }
        if let Some(value) = &self.kind {
            map.serialize_entry("kind", value)?;
        }
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        if let Some(value) = &self.input {
            map.serialize_entry("input", value)?;
        }
        map.serialize_entry("decision", &self.decision)?;
        if let Some(value) = &self.rule {
            map.serialize_entry("rule", value)?;
        }
        map.serialize_entry("latencyMs", &self.latency_ms)?;
        if let Some(value) = &self.hook_error {
            map.serialize_entry("hookError", value)?;
        }
        map.end()
    }
}

impl HookTelemetryLine {
    pub const V: i64 = 1;
}

impl HookTelemetryLine {
    /// The fields without a default. The others have theirs.
    pub fn new(at: String, tool: String, decision: HookTelemetryDecision, latency_ms: f64) -> Self {
        Self {
            at,
            tool,
            tool_use_id: None,
            kind: None,
            title: None,
            input: None,
            decision,
            rule: None,
            latency_ms,
            hook_error: None,
        }
    }
}

/// A text field as stored: cut to its bound, with the length it had before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryText {
    pub text: String,
    pub length: i64,
}

/// One stored tool-call record.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallTelemetry {
    /// `\<sessionId>:\<seq>`: unique within the store.
    pub id: String,
    pub run_id: String,
    pub session_id: String,
    /// The step the session was serving when Orrery ingested the line.
    pub step_run_id: Option<String>,
    pub agent_id: String,
    /// Orrery's per-session ingestion order.
    pub seq: i64,
    /// When Orrery ingested the line, by Orrery's clock.
    pub received_at: String,
    /// When retention removes the record (`agents\[].diagnostics.retainDays` after receipt).
    pub expires_at: String,
    /// The hook's `at`, as reported.
    pub reported_at: String,
    pub tool: TelemetryText,
    pub tool_use_id: Option<TelemetryText>,
    pub kind: Option<TelemetryText>,
    pub title: Option<TelemetryText>,
    /// JSON-encoded, redacted, cut to `TOOL_TELEMETRY_LIMITS.input`.
    pub input: Option<TelemetryText>,
    pub decision: HookTelemetryDecision,
    pub rule: Option<TelemetryText>,
    pub latency_ms: f64,
    pub hook_error: Option<TelemetryText>,
}

impl Serialize for ToolCallTelemetry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("sessionId", &self.session_id)?;
        if let Some(value) = &self.step_run_id {
            map.serialize_entry("stepRunId", value)?;
        }
        map.serialize_entry("agentId", &self.agent_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("source", "hook-reported")?;
        map.serialize_entry("receivedAt", &self.received_at)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.serialize_entry("reportedAt", &self.reported_at)?;
        map.serialize_entry("tool", &self.tool)?;
        if let Some(value) = &self.tool_use_id {
            map.serialize_entry("toolUseId", value)?;
        }
        if let Some(value) = &self.kind {
            map.serialize_entry("kind", value)?;
        }
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        if let Some(value) = &self.input {
            map.serialize_entry("input", value)?;
        }
        map.serialize_entry("decision", &self.decision)?;
        if let Some(value) = &self.rule {
            map.serialize_entry("rule", value)?;
        }
        map.serialize_entry("latencyMs", &self.latency_ms)?;
        if let Some(value) = &self.hook_error {
            map.serialize_entry("hookError", value)?;
        }
        map.end()
    }
}

impl ToolCallTelemetry {
    pub const V: i64 = 1;
    pub const SOURCE: &'static str = "hook-reported";
}

impl ToolCallTelemetry {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        run_id: String,
        session_id: String,
        agent_id: String,
        seq: i64,
        received_at: String,
        expires_at: String,
        reported_at: String,
        tool: TelemetryText,
        decision: HookTelemetryDecision,
        latency_ms: f64,
    ) -> Self {
        Self {
            id,
            run_id,
            session_id,
            step_run_id: None,
            agent_id,
            seq,
            received_at,
            expires_at,
            reported_at,
            tool,
            tool_use_id: None,
            kind: None,
            title: None,
            input: None,
            decision,
            rule: None,
            latency_ms,
            hook_error: None,
        }
    }
}

/// Text an agent reported that Orrery keeps only as a fingerprint by default (#1145): the SHA-256
/// of the text after the run's secret values are taken out, and its length. `text` is there only
/// when the agent's `diagnostics.toolOutputs` is `keep`, redacted and cut to its bound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryDigest {
    pub sha256: String,
    pub length: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TelemetryText>,
}

impl TelemetryDigest {
    /// The fields without a default. The others have theirs.
    pub fn new(sha256: String, length: i64) -> Self {
        Self {
            sha256,
            length,
            text: None,
        }
    }
}

orrery_schema::string_enum! {
    /// Why reported content was left out at ingress, unprocessed (#1145): past a bound of
    /// {@link AGENT_REPORT_INGRESS} (`too-large`, `too-deep`), or because too many outputs were
    /// already waiting to be prepared (`busy`).
    pub enum ReportOmission {
        TooLarge = "too-large",
        TooDeep = "too-deep",
        Busy = "busy",
    }
}

/// Content left out at ingress: neither redacted, hashed nor kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryOmitted {
    pub omitted: ReportOmission,
}

/// What the agent itself reported, beside a tool call (#1182): a hook run Codex announced
/// (`hook/completed`), or one file's diff from a change Codex applied (a completed `fileChange`
/// item). Diagnostic only, like every record here: it is what the agent says, never evidence a
/// guard held.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum AgentReport {
    HookRun(AgentReportHookRun),
    FileDiff(AgentReportFileDiff),
    ToolResult(AgentReportToolResult),
    PermissionDenied(AgentReportPermissionDenied),
    ConfigChange(AgentReportConfigChange),
    FileChanged(AgentReportFileChanged),
    Subagent(AgentReportSubagent),
    PromptSubmitted(AgentReportPromptSubmitted),
    Compaction(AgentReportCompaction),
}

impl<'de> Deserialize<'de> for AgentReport {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("hook-run") => types::read(value).map(Self::HookRun),
            Some("file-diff") => types::read(value).map(Self::FileDiff),
            Some("tool-result") => types::read(value).map(Self::ToolResult),
            Some("permission-denied") => types::read(value).map(Self::PermissionDenied),
            Some("config-change") => types::read(value).map(Self::ConfigChange),
            Some("file-changed") => types::read(value).map(Self::FileChanged),
            Some("subagent") => types::read(value).map(Self::Subagent),
            Some("prompt-submitted") => types::read(value).map(Self::PromptSubmitted),
            Some("compaction") => types::read(value).map(Self::Compaction),
            _ => Err(types::unknown_tag("AgentReport", "kind", &value)),
        }
    }
}

impl AgentReport {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::HookRun(_) => "hook-run",
            Self::FileDiff(_) => "file-diff",
            Self::ToolResult(_) => "tool-result",
            Self::PermissionDenied(_) => "permission-denied",
            Self::ConfigChange(_) => "config-change",
            Self::FileChanged(_) => "file-changed",
            Self::Subagent(_) => "subagent",
            Self::PromptSubmitted(_) => "prompt-submitted",
            Self::Compaction(_) => "compaction",
        }
    }

    pub fn turn_id(&self) -> Option<&TelemetryText> {
        match self {
            Self::HookRun(inner) => inner.turn_id.as_ref(),
            Self::FileDiff(inner) => inner.turn_id.as_ref(),
            Self::ToolResult(inner) => inner.turn_id.as_ref(),
            Self::PermissionDenied(inner) => inner.turn_id.as_ref(),
            Self::ConfigChange(inner) => inner.turn_id.as_ref(),
            Self::FileChanged(inner) => inner.turn_id.as_ref(),
            Self::Subagent(inner) => inner.turn_id.as_ref(),
            Self::PromptSubmitted(inner) => inner.turn_id.as_ref(),
            Self::Compaction(inner) => inner.turn_id.as_ref(),
        }
    }
}

impl From<AgentReportHookRun> for AgentReport {
    fn from(value: AgentReportHookRun) -> Self {
        Self::HookRun(value)
    }
}

impl From<AgentReportFileDiff> for AgentReport {
    fn from(value: AgentReportFileDiff) -> Self {
        Self::FileDiff(value)
    }
}

impl From<AgentReportToolResult> for AgentReport {
    fn from(value: AgentReportToolResult) -> Self {
        Self::ToolResult(value)
    }
}

impl From<AgentReportPermissionDenied> for AgentReport {
    fn from(value: AgentReportPermissionDenied) -> Self {
        Self::PermissionDenied(value)
    }
}

impl From<AgentReportConfigChange> for AgentReport {
    fn from(value: AgentReportConfigChange) -> Self {
        Self::ConfigChange(value)
    }
}

impl From<AgentReportFileChanged> for AgentReport {
    fn from(value: AgentReportFileChanged) -> Self {
        Self::FileChanged(value)
    }
}

impl From<AgentReportSubagent> for AgentReport {
    fn from(value: AgentReportSubagent) -> Self {
        Self::Subagent(value)
    }
}

impl From<AgentReportPromptSubmitted> for AgentReport {
    fn from(value: AgentReportPromptSubmitted) -> Self {
        Self::PromptSubmitted(value)
    }
}

impl From<AgentReportCompaction> for AgentReport {
    fn from(value: AgentReportCompaction) -> Self {
        Self::Compaction(value)
    }
}

/// One stored agent-reported record (#1182), kept beside a session's tool-call records.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportTelemetry {
    /// `\<sessionId>:report:\<seq>`: apart from the session's tool-call ids.
    pub id: String,
    pub run_id: String,
    pub session_id: String,
    pub step_run_id: Option<String>,
    pub agent_id: String,
    /// Orrery's per-session order of the agent's reports.
    pub seq: i64,
    pub received_at: String,
    pub expires_at: String,
    pub report: AgentReport,
}

impl Serialize for AgentReportTelemetry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("sessionId", &self.session_id)?;
        if let Some(value) = &self.step_run_id {
            map.serialize_entry("stepRunId", value)?;
        }
        map.serialize_entry("agentId", &self.agent_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("source", "agent-reported")?;
        map.serialize_entry("receivedAt", &self.received_at)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.serialize_entry("report", &self.report)?;
        map.end()
    }
}

impl AgentReportTelemetry {
    pub const V: i64 = 1;
    pub const SOURCE: &'static str = "agent-reported";
}

impl AgentReportTelemetry {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        run_id: String,
        session_id: String,
        agent_id: String,
        seq: i64,
        received_at: String,
        expires_at: String,
        report: AgentReport,
    ) -> Self {
        Self {
            id,
            run_id,
            session_id,
            step_run_id: None,
            agent_id,
            seq,
            received_at,
            expires_at,
            report,
        }
    }
}

/// Any stored diagnostics record: a hook's tool-call record, or an agent's own report.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum DiagnosticsRecord {
    HookReported(ToolCallTelemetry),
    AgentReported(AgentReportTelemetry),
}

impl<'de> Deserialize<'de> for DiagnosticsRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("source").and_then(Value::as_str) {
            Some("hook-reported") => types::read(value).map(Self::HookReported),
            Some("agent-reported") => types::read(value).map(Self::AgentReported),
            _ => Err(types::unknown_tag("DiagnosticsRecord", "source", &value)),
        }
    }
}

impl DiagnosticsRecord {
    pub fn source(&self) -> &'static str {
        match self {
            Self::HookReported(_) => "hook-reported",
            Self::AgentReported(_) => "agent-reported",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::HookReported(inner) => &inner.id,
            Self::AgentReported(inner) => &inner.id,
        }
    }

    pub fn run_id(&self) -> &str {
        match self {
            Self::HookReported(inner) => &inner.run_id,
            Self::AgentReported(inner) => &inner.run_id,
        }
    }

    pub fn session_id(&self) -> &str {
        match self {
            Self::HookReported(inner) => &inner.session_id,
            Self::AgentReported(inner) => &inner.session_id,
        }
    }

    pub fn step_run_id(&self) -> Option<&str> {
        match self {
            Self::HookReported(inner) => inner.step_run_id.as_deref(),
            Self::AgentReported(inner) => inner.step_run_id.as_deref(),
        }
    }

    pub fn agent_id(&self) -> &str {
        match self {
            Self::HookReported(inner) => &inner.agent_id,
            Self::AgentReported(inner) => &inner.agent_id,
        }
    }

    pub fn seq(&self) -> i64 {
        match self {
            Self::HookReported(inner) => inner.seq,
            Self::AgentReported(inner) => inner.seq,
        }
    }

    pub fn received_at(&self) -> &str {
        match self {
            Self::HookReported(inner) => &inner.received_at,
            Self::AgentReported(inner) => &inner.received_at,
        }
    }

    pub fn expires_at(&self) -> &str {
        match self {
            Self::HookReported(inner) => &inner.expires_at,
            Self::AgentReported(inner) => &inner.expires_at,
        }
    }
}

impl From<ToolCallTelemetry> for DiagnosticsRecord {
    fn from(value: ToolCallTelemetry) -> Self {
        Self::HookReported(value)
    }
}

impl From<AgentReportTelemetry> for DiagnosticsRecord {
    fn from(value: AgentReportTelemetry) -> Self {
        Self::AgentReported(value)
    }
}

/// Per-agent diagnostics options (`agents\[].diagnostics`). Everything is off unless turned on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDiagnostics {
    /// `keep` stores a record of every tool call the agent's native pre-tool hook decides
    /// (#1000). Only calls the hook covers are recorded; it needs `nativeToolHook: experimental`.
    /// Default `off`: nothing is recorded.
    pub tool_calls: AgentDiagnosticsToolCalls,
    /// What a kept tool-result record holds of the tool's output (#1145, Claude Agent SDK route):
    /// `digest` (the default when absent) its SHA-256 and length only; `keep` also the output,
    /// redacted of the run's secret values and cut to `AGENT_REPORT_LIMITS.output`. No default
    /// is filled in, so a configuration that does not name it parses as it did before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_outputs: Option<AgentDiagnosticsToolOutputs>,
    /// Days a record is kept after Orrery receives it.
    pub retain_days: i64,
}

impl Default for AgentDiagnostics {
    fn default() -> Self {
        Self {
            tool_calls: AgentDiagnosticsToolCalls::Off,
            tool_outputs: None,
            retain_days: 30,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportHookRun {
    pub turn_id: Option<TelemetryText>,
    /// Codex's hook event (`preToolUse`, `permissionRequest`, ...).
    pub event: TelemetryText,
    pub status: AgentReportHookRunStatus,
    pub status_message: Option<TelemetryText>,
    /// The hook's command or file, as Codex names it.
    pub handler: Option<TelemetryText>,
    pub duration_ms: Option<f64>,
    /// A deciding hook (pre-tool or permission) that Codex reports failed or stopped, so it
    /// supplied no decision: a possible fail-open. This record does not show whether the call it
    /// was about then ran; that is the tool call's own outcome, kept apart.
    pub possible_fail_open: bool,
}

impl Serialize for AgentReportHookRun {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "hook-run")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("event", &self.event)?;
        map.serialize_entry("status", &self.status)?;
        if let Some(value) = &self.status_message {
            map.serialize_entry("statusMessage", value)?;
        }
        if let Some(value) = &self.handler {
            map.serialize_entry("handler", value)?;
        }
        if let Some(value) = &self.duration_ms {
            map.serialize_entry("durationMs", value)?;
        }
        map.serialize_entry("possibleFailOpen", &self.possible_fail_open)?;
        map.end()
    }
}

impl AgentReportHookRun {
    pub const KIND: &'static str = "hook-run";
}

impl AgentReportHookRun {
    /// The fields without a default. The others have theirs.
    pub fn new(event: TelemetryText, status: AgentReportHookRunStatus, possible_fail_open: bool) -> Self {
        Self {
            turn_id: None,
            event,
            status,
            status_message: None,
            handler: None,
            duration_ms: None,
            possible_fail_open,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentReportHookRunStatus {
        Completed = "completed",
        Failed = "failed",
        Blocked = "blocked",
        Stopped = "stopped",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportFileDiff {
    pub turn_id: Option<TelemetryText>,
    pub item_id: TelemetryText,
    pub path: TelemetryText,
    pub change: AgentReportFileDiffChange,
    /// Redacted, cut to `AGENT_REPORT_LIMITS.diff`.
    pub diff: TelemetryText,
}

impl Serialize for AgentReportFileDiff {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "file-diff")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("itemId", &self.item_id)?;
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("change", &self.change)?;
        map.serialize_entry("diff", &self.diff)?;
        map.end()
    }
}

impl AgentReportFileDiff {
    pub const KIND: &'static str = "file-diff";
}

impl AgentReportFileDiff {
    /// The fields without a default. The others have theirs.
    pub fn new(
        item_id: TelemetryText,
        path: TelemetryText,
        change: AgentReportFileDiffChange,
        diff: TelemetryText,
    ) -> Self {
        Self {
            turn_id: None,
            item_id,
            path,
            change,
            diff,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentReportFileDiffChange {
        Add = "add",
        Delete = "delete",
        Update = "update",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportToolResult {
    pub turn_id: Option<TelemetryText>,
    pub tool_use_id: TelemetryText,
    pub tool: TelemetryText,
    pub outcome: AgentReportToolResultOutcome,
    pub duration_ms: Option<f64>,
    /// The tool's response (JSON-encoded after redaction) or its error: a fingerprint unless
    /// outputs are kept, or left out when it was past {@link AGENT_REPORT_INGRESS}.
    pub output: Option<AgentReportToolResultOutput>,
}

impl Serialize for AgentReportToolResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "tool-result")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("toolUseId", &self.tool_use_id)?;
        map.serialize_entry("tool", &self.tool)?;
        map.serialize_entry("outcome", &self.outcome)?;
        if let Some(value) = &self.duration_ms {
            map.serialize_entry("durationMs", value)?;
        }
        if let Some(value) = &self.output {
            map.serialize_entry("output", value)?;
        }
        map.end()
    }
}

impl AgentReportToolResult {
    pub const KIND: &'static str = "tool-result";
}

impl AgentReportToolResult {
    /// The fields without a default. The others have theirs.
    pub fn new(tool_use_id: TelemetryText, tool: TelemetryText, outcome: AgentReportToolResultOutcome) -> Self {
        Self {
            turn_id: None,
            tool_use_id,
            tool,
            outcome,
            duration_ms: None,
            output: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentReportToolResultOutcome {
        Succeeded = "succeeded",
        Failed = "failed",
        Interrupted = "interrupted",
    }
}

/// The tool's response (JSON-encoded after redaction) or its error: a fingerprint unless
/// outputs are kept, or left out when it was past {@link AGENT_REPORT_INGRESS}.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AgentReportToolResultOutput {
    TelemetryDigest(TelemetryDigest),
    TelemetryOmitted(TelemetryOmitted),
}

impl<'de> Deserialize<'de> for AgentReportToolResultOutput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["sha256", "length", "text"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::TelemetryDigest(inner));
        }
        if types::only(&value, &["omitted"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::TelemetryOmitted(inner));
        }
        Err(types::no_variant("AgentReportToolResultOutput"))
    }
}

impl From<TelemetryDigest> for AgentReportToolResultOutput {
    fn from(value: TelemetryDigest) -> Self {
        Self::TelemetryDigest(value)
    }
}

impl From<TelemetryOmitted> for AgentReportToolResultOutput {
    fn from(value: TelemetryOmitted) -> Self {
        Self::TelemetryOmitted(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportPermissionDenied {
    pub turn_id: Option<TelemetryText>,
    pub tool_use_id: TelemetryText,
    pub tool: TelemetryText,
    pub reason: TelemetryText,
}

impl Serialize for AgentReportPermissionDenied {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "permission-denied")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("toolUseId", &self.tool_use_id)?;
        map.serialize_entry("tool", &self.tool)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl AgentReportPermissionDenied {
    pub const KIND: &'static str = "permission-denied";
}

impl AgentReportPermissionDenied {
    /// The fields without a default. The others have theirs.
    pub fn new(tool_use_id: TelemetryText, tool: TelemetryText, reason: TelemetryText) -> Self {
        Self {
            turn_id: None,
            tool_use_id,
            tool,
            reason,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportConfigChange {
    pub turn_id: Option<TelemetryText>,
    pub source: TelemetryText,
    pub path: Option<TelemetryText>,
}

impl Serialize for AgentReportConfigChange {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "config-change")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("source", &self.source)?;
        if let Some(value) = &self.path {
            map.serialize_entry("path", value)?;
        }
        map.end()
    }
}

impl AgentReportConfigChange {
    pub const KIND: &'static str = "config-change";
}

impl AgentReportConfigChange {
    /// The fields without a default. The others have theirs.
    pub fn new(source: TelemetryText) -> Self {
        Self {
            turn_id: None,
            source,
            path: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportFileChanged {
    pub turn_id: Option<TelemetryText>,
    pub path: TelemetryText,
    pub change: AgentReportFileChangedChange,
}

impl Serialize for AgentReportFileChanged {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "file-changed")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("change", &self.change)?;
        map.end()
    }
}

impl AgentReportFileChanged {
    pub const KIND: &'static str = "file-changed";
}

impl AgentReportFileChanged {
    /// The fields without a default. The others have theirs.
    pub fn new(path: TelemetryText, change: AgentReportFileChangedChange) -> Self {
        Self {
            turn_id: None,
            path,
            change,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentReportFileChangedChange {
        Change = "change",
        Add = "add",
        Unlink = "unlink",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportSubagent {
    pub turn_id: Option<TelemetryText>,
    pub phase: AgentReportSubagentPhase,
    pub agent_id: TelemetryText,
    pub agent_type: TelemetryText,
}

impl Serialize for AgentReportSubagent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "subagent")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("phase", &self.phase)?;
        map.serialize_entry("agentId", &self.agent_id)?;
        map.serialize_entry("agentType", &self.agent_type)?;
        map.end()
    }
}

impl AgentReportSubagent {
    pub const KIND: &'static str = "subagent";
}

impl AgentReportSubagent {
    /// The fields without a default. The others have theirs.
    pub fn new(phase: AgentReportSubagentPhase, agent_id: TelemetryText, agent_type: TelemetryText) -> Self {
        Self {
            turn_id: None,
            phase,
            agent_id,
            agent_type,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentReportSubagentPhase {
        Start = "start",
        Stop = "stop",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportPromptSubmitted {
    pub turn_id: Option<TelemetryText>,
    pub source: Option<TelemetryText>,
    pub prompt: AgentReportPromptSubmittedPrompt,
}

impl Serialize for AgentReportPromptSubmitted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "prompt-submitted")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        if let Some(value) = &self.source {
            map.serialize_entry("source", value)?;
        }
        map.serialize_entry("prompt", &self.prompt)?;
        map.end()
    }
}

impl AgentReportPromptSubmitted {
    pub const KIND: &'static str = "prompt-submitted";
}

impl AgentReportPromptSubmitted {
    /// The fields without a default. The others have theirs.
    pub fn new(prompt: AgentReportPromptSubmittedPrompt) -> Self {
        Self {
            turn_id: None,
            source: None,
            prompt,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AgentReportPromptSubmittedPrompt {
    Sha256(AgentReportPromptSubmittedPromptSha256),
    TelemetryOmitted(TelemetryOmitted),
}

impl<'de> Deserialize<'de> for AgentReportPromptSubmittedPrompt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["sha256", "length"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Sha256(inner));
        }
        if types::only(&value, &["omitted"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::TelemetryOmitted(inner));
        }
        Err(types::no_variant("AgentReportPromptSubmittedPrompt"))
    }
}

impl From<AgentReportPromptSubmittedPromptSha256> for AgentReportPromptSubmittedPrompt {
    fn from(value: AgentReportPromptSubmittedPromptSha256) -> Self {
        Self::Sha256(value)
    }
}

impl From<TelemetryOmitted> for AgentReportPromptSubmittedPrompt {
    fn from(value: TelemetryOmitted) -> Self {
        Self::TelemetryOmitted(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReportPromptSubmittedPromptSha256 {
    pub sha256: String,
    pub length: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReportCompaction {
    pub turn_id: Option<TelemetryText>,
    pub phase: AgentReportCompactionPhase,
    pub trigger: AgentReportCompactionTrigger,
    pub summary: Option<AgentReportCompactionSummary>,
}

impl Serialize for AgentReportCompaction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "compaction")?;
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("phase", &self.phase)?;
        map.serialize_entry("trigger", &self.trigger)?;
        if let Some(value) = &self.summary {
            map.serialize_entry("summary", value)?;
        }
        map.end()
    }
}

impl AgentReportCompaction {
    pub const KIND: &'static str = "compaction";
}

impl AgentReportCompaction {
    /// The fields without a default. The others have theirs.
    pub fn new(phase: AgentReportCompactionPhase, trigger: AgentReportCompactionTrigger) -> Self {
        Self {
            turn_id: None,
            phase,
            trigger,
            summary: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentReportCompactionPhase {
        Pre = "pre",
        Post = "post",
    }
}

orrery_schema::string_enum! {
    pub enum AgentReportCompactionTrigger {
        Manual = "manual",
        Auto = "auto",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AgentReportCompactionSummary {
    Sha256(AgentReportPromptSubmittedPromptSha256),
    TelemetryOmitted(TelemetryOmitted),
}

impl<'de> Deserialize<'de> for AgentReportCompactionSummary {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["sha256", "length"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Sha256(inner));
        }
        if types::only(&value, &["omitted"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::TelemetryOmitted(inner));
        }
        Err(types::no_variant("AgentReportCompactionSummary"))
    }
}

impl From<AgentReportPromptSubmittedPromptSha256> for AgentReportCompactionSummary {
    fn from(value: AgentReportPromptSubmittedPromptSha256) -> Self {
        Self::Sha256(value)
    }
}

impl From<TelemetryOmitted> for AgentReportCompactionSummary {
    fn from(value: TelemetryOmitted) -> Self {
        Self::TelemetryOmitted(value)
    }
}

orrery_schema::string_enum! {
    /// `keep` stores a record of every tool call the agent's native pre-tool hook decides
    /// (#1000). Only calls the hook covers are recorded; it needs `nativeToolHook: experimental`.
    /// Default `off`: nothing is recorded.
    pub enum AgentDiagnosticsToolCalls {
        Off = "off",
        Keep = "keep",
    }
}

orrery_schema::string_enum! {
    /// What a kept tool-result record holds of the tool's output (#1145, Claude Agent SDK route):
    /// `digest` (the default when absent) its SHA-256 and length only; `keep` also the output,
    /// redacted of the run's secret values and cut to `AGENT_REPORT_LIMITS.output`. No default
    /// is filled in, so a configuration that does not name it parses as it did before.
    pub enum AgentDiagnosticsToolOutputs {
        Digest = "digest",
        Keep = "keep",
    }
}

/// `HookTelemetryDecisionSchema`
pub static HOOK_TELEMETRY_DECISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 49);
/// `text`
pub static TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 50);
/// `HookTelemetryLineSchema`
pub static HOOK_TELEMETRY_LINE_SCHEMA: Schema = Schema::at(&super::GRAPH, 58);
/// `TelemetryTextSchema`
pub static TELEMETRY_TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 60);
/// `ToolCallTelemetrySchema`
pub static TOOL_CALL_TELEMETRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 64);
/// `TelemetryDigestSchema`
pub static TELEMETRY_DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 66);
/// `ReportOmissionSchema`
pub static REPORT_OMISSION_SCHEMA: Schema = Schema::at(&super::GRAPH, 67);
/// `TelemetryOmittedSchema`
pub static TELEMETRY_OMITTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 68);
/// `AgentReportSchema`
pub static AGENT_REPORT_SCHEMA: Schema = Schema::at(&super::GRAPH, 101);
/// `AgentReportTelemetrySchema`
pub static AGENT_REPORT_TELEMETRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 103);
/// `DiagnosticsRecordSchema`
pub static DIAGNOSTICS_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 104);
/// `AgentDiagnosticsSchema`
pub static AGENT_DIAGNOSTICS_SCHEMA: Schema = Schema::at(&super::GRAPH, 111);
orrery_schema::parsed!(HookTelemetryLine, HOOK_TELEMETRY_LINE_SCHEMA);
orrery_schema::parsed!(TelemetryText, TELEMETRY_TEXT_SCHEMA);
orrery_schema::parsed!(ToolCallTelemetry, TOOL_CALL_TELEMETRY_SCHEMA);
orrery_schema::parsed!(TelemetryDigest, TELEMETRY_DIGEST_SCHEMA);
orrery_schema::parsed!(TelemetryOmitted, TELEMETRY_OMITTED_SCHEMA);
orrery_schema::parsed!(AgentReport, AGENT_REPORT_SCHEMA);
orrery_schema::parsed!(AgentReportTelemetry, AGENT_REPORT_TELEMETRY_SCHEMA);
orrery_schema::parsed!(DiagnosticsRecord, DIAGNOSTICS_RECORD_SCHEMA);
orrery_schema::parsed!(AgentDiagnostics, AGENT_DIAGNOSTICS_SCHEMA);
