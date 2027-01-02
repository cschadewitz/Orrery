//! One session with one agent process, from Orrery's point of view. The engine talks to
//! [`AgentSession`] only; the ACP details live in `orrery-acp`, so other transports (the Claude
//! Agent SDK, the Codex app-server, T3 Code threads) implement the same contract.
//!
//! From packages/agents/src/session.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, JsonObject, OrreryError, Promise, Result, Subscription};
use orrery_js::{json, number};
use orrery_model::AgentMediaOmitted;
use orrery_schema::Parse as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use super::config_options::describe_config_options;
use super::hook_telemetry::HookTelemetrySource;
use super::live_controls::LiveSessionControls;
use super::model::{
    AgentOwnMemoryRecord, AgentTokens, AgentUpdateSummary, AgentUpdateSummaryCost, AgentUpdateSummaryPlanEntries,
    ReportOmission, SessionConfigOption, TOOL_BODY_MAX_CHARS, TelemetryOmitted, ToolCallBody, tool_call_body,
};
use super::update_media::{UpdateMedia, take_update_media};
use crate::acp::{ContentBlock, SessionUpdate, StopReason, ToolCallUpdate, UsageUpdate};

/// What became of the commands a cancelled turn was running (`TurnResult.cancel`, #1299).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnCancel {
    /// No command was in flight, or each one the agent reported ended without completing
    /// (`failed` or `declined`).
    Confirmed,
    /// A command's end was not reported within the cancel grace; it may still run.
    Unconfirmed,
    /// The agent reported a command in flight at the cancel as completed.
    NotCarriedOut,
}

impl TurnCancel {
    pub fn as_str(self) -> &'static str {
        match self {
            TurnCancel::Confirmed => "confirmed",
            TurnCancel::Unconfirmed => "unconfirmed",
            TurnCancel::NotCarriedOut => "not-carried-out",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnResult {
    pub stop_reason: StopReason,
    /// The turn was over `PromptOptions::timeout_ms` when it ended (#2671). `stop_reason` is then
    /// `Cancelled`, whatever the agent answered: Orrery had already told it to stop.
    pub timed_out: bool,
    pub duration_ms: i64,
    /// For a cancelled turn on a driver that can tell (the Codex app-server driver, #1299),
    /// whether the commands the turn was running are known to have ended. An agent's
    /// acknowledgement of the cancel says the turn stopped, not that its child work did.
    pub cancel: Option<TurnCancel>,
    /// The last entry of the session's transcript once the turn ended, which a fork that keeps
    /// this turn names (#1140, #1175). Only a session that can be forked reports it (the Claude
    /// Agent SDK route; the Codex app-server driver, where it is the turn's id).
    pub fork_point: Option<String>,
    /// The agent's final answer for a turn that asked for a shape (`PromptOptions::output_schema`,
    /// #1172): the text of its last message, unparsed. For a review (`PromptOptions::review`,
    /// #1176), the review's findings as the agent wrote them up. Absent when the turn gave none.
    pub final_answer: Option<String>,
}

impl TurnResult {
    pub fn new(stop_reason: StopReason, duration_ms: i64) -> Self {
        TurnResult {
            stop_reason,
            timed_out: false,
            duration_ms,
            cancel: None,
            fork_point: None,
            final_answer: None,
        }
    }
}

/// What the model is told when a person sends guidance into its turn (#1174): the same words on every
/// route, and at the next prompt for what no turn took.
pub fn person_guidance(text: &str) -> String {
    format!("A person sent you this guidance while you work: {text}")
}

/// Where a person's guidance sent into a running turn went (#1174).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SteerOutcome {
    /// The agent took it into the turn that is running.
    Steered,
    /// No turn could take it (none is running, it ended first, or the agent will not steer this
    /// kind of turn), so it goes ahead of the session's next prompt.
    NextPrompt,
    /// The agent gave no usable answer, so it may have reached the turn. It is not sent again.
    Unknown,
    /// Only with `hold_for_next: false` (#1854): no turn could take it, and nothing was held; the
    /// caller keeps it (a peer message goes back to its mailbox for a checkpoint).
    NotSteered,
}

impl SteerOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            SteerOutcome::Steered => "steered",
            SteerOutcome::NextPrompt => "next-prompt",
            SteerOutcome::Unknown => "unknown",
            SteerOutcome::NotSteered => "not-steered",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteerResult {
    pub outcome: SteerOutcome,
    /// Why it was not steered, for `NextPrompt` and `Unknown`.
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SteerFrom {
    /// Framed as a person's guidance.
    #[default]
    Person,
    /// The text is already framed by Orrery as messages from other agents and goes as it is (#1854).
    Peer,
}

/// How [`Steering::steer`] frames and keeps what it is given.
#[derive(Clone, Debug)]
pub struct SteerOptions {
    pub signal: Option<AbortSignal>,
    pub from: SteerFrom,
    /// True: what no running turn can take goes ahead of the next prompt (`NextPrompt`). False:
    /// nothing is held (`NotSteered`), so the caller can deliver it another way.
    pub hold_for_next: bool,
}

impl Default for SteerOptions {
    fn default() -> Self {
        SteerOptions {
            signal: None,
            from: SteerFrom::Person,
            hold_for_next: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionUpdateEvent {
    pub session_id: String,
    pub raw: SessionUpdate,
    /// What the log may hold: a note where `raw` holds an encoded picture or recording.
    pub summary: AgentUpdateSummary,
    /// The pictures and recordings taken out of the update (#2536), unchecked, for a listener that keeps
    /// them; `summary` does not name them.
    pub media: Rc<[UpdateMedia]>,
    /// What another daemon had already left out of the update when it came from there (#2543).
    pub media_omitted: Rc<[AgentMediaOmitted]>,
    pub at: i64,
}

impl SessionUpdateEvent {
    /// An agent's update as every route hands it to its session's listeners.
    pub fn new(session_id: impl Into<String>, raw: SessionUpdate, at: i64) -> Self {
        let (update, media) = take_update_media(&raw);
        let summary = summarize(&update);
        SessionUpdateEvent {
            session_id: session_id.into(),
            raw,
            summary,
            media: media.into_iter().map(UpdateMedia::Sent).collect(),
            media_omitted: Rc::default(),
            at,
        }
    }
}

/// What a prompt sends: a string, or ACP content blocks.
#[derive(Clone, Debug, PartialEq)]
pub enum PromptInput {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

impl PromptInput {
    /// `typeof input === "string" ? [{ type: "text", text: input }] : input`.
    pub fn into_blocks(self) -> Vec<ContentBlock> {
        match self {
            PromptInput::Text(text) => vec![ContentBlock::text(text)],
            PromptInput::Blocks(blocks) => blocks,
        }
    }
}

impl From<&str> for PromptInput {
    fn from(text: &str) -> Self {
        PromptInput::Text(text.to_owned())
    }
}
impl From<String> for PromptInput {
    fn from(text: String) -> Self {
        PromptInput::Text(text)
    }
}
impl From<Vec<ContentBlock>> for PromptInput {
    fn from(blocks: Vec<ContentBlock>) -> Self {
        PromptInput::Blocks(blocks)
    }
}

#[derive(Clone, Debug, Default)]
pub struct PromptOptions {
    pub signal: Option<AbortSignal>,
    pub timeout_ms: Option<i64>,
    /// The workflow step this turn is for. An ACP session ignores it. A session that delegates the
    /// turn to another daemon (#883) keys its remote admission on it, so a retried call for the
    /// same turn never starts a second remote run, and records it as the remote run's origin.
    pub turn: Option<Rc<TurnContext>>,
    /// The id of the message this turn sends, as Claude Code's file checkpoint names it (#1139): a
    /// UUID the caller chose and recorded before the prompt. Only a session with
    /// `file_checkpoints` takes it; any other session ignores it.
    pub file_checkpoint: Option<String>,
    /// A JSON Schema the turn's final answer must match (#1172). Only a session with
    /// `structured_output` takes it; the caller still checks the answer.
    pub output_schema: Option<JsonObject>,
    /// Run the agent's own code review of `review` instead of a prompt (#1176): the prompt text is
    /// not sent, and the review's findings come back as `TurnResult::final_answer`. Only a session
    /// with `code_review` takes it.
    pub review: Option<CodeReviewTarget>,
}

/// Which files winding back to a checkpoint would put back, as Claude Code said (#1139).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileRewindPreview {
    /// False when Claude Code could not wind back to that checkpoint; `error` says why.
    pub can_rewind: bool,
    pub error: Option<String>,
    /// The files Claude Code's edit tools changed since the checkpoint, which it would put back.
    pub files: Vec<String>,
    pub insertions: Option<i64>,
    pub deletions: Option<i64>,
}

/// What Claude Code said of a rewind it was asked to make (#1139); it names no files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileRewindApplied {
    pub can_rewind: bool,
    pub error: Option<String>,
    /// Files Claude Code left alone because a link or other non-regular file stood at the path.
    pub skipped_links: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileEditPhase {
    /// Once the call is let go to run.
    Before,
    /// Before Claude sees the result.
    After,
}

impl FileEditPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            FileEditPhase::Before => "before",
            FileEditPhase::After => "after",
        }
    }
}

/// One file Claude's edit tools were about to change (`Before`) or had changed (`After`), with its
/// content as Orrery read it then (#1139). `tool_use_id` pairs the two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEditObservation {
    pub tool_use_id: String,
    pub phase: FileEditPhase,
    /// Absolute path on the session's host.
    pub path: String,
    /// `sha256:<hex>`, `absent`, `other` (not a regular file) or `unreadable`.
    pub digest: String,
}

pub type FileEditListener = Rc<dyn Fn(FileEditObservation) -> Promise<()>>;

/// Claude Code's file checkpoints in this session (#1139): a copy of each file before its edit
/// tools change it, kept by the message a turn started with (`PromptOptions::file_checkpoint`).
/// Files changed any other way, a shell command among them, are not copied.
#[async_trait(?Send)]
pub trait FileCheckpoints {
    /// Claude Code's own id for this session, which a later session resumes to wind back.
    fn session_id(&self) -> &str;
    /// Hears each file before and after an edit tool changes it. The edit, and Claude's sight of
    /// its result, wait until every listener's promise settles, so a listener can record it first.
    fn observe(&self, listener: FileEditListener) -> Subscription;
    /// Which files winding back to `checkpoint` would put back. Changes nothing.
    async fn preview(&self, checkpoint: &str) -> Result<FileRewindPreview>;
    /// Put back every file the edit tools changed since `checkpoint`.
    async fn rewind(&self, checkpoint: &str) -> Result<FileRewindApplied>;
}

/// How a sandboxed command runs ([`CommandRunner::run_command`], #1180).
#[derive(Clone, Default)]
pub struct CommandOptions {
    pub signal: Option<AbortSignal>,
    /// The command is stopped once this has passed; the session's own default otherwise.
    pub timeout_ms: Option<i64>,
    /// The step the command runs for, as a turn would be told (see `PromptOptions::turn`).
    pub turn: Option<Rc<TurnContext>>,
    /// A grant for exactly this command in exactly this run, from trusted engine code that took
    /// the command from its own record rather than from a workflow or an agent (a feedback
    /// trigger's `prepare` and `verify` steps, #1852). It stands in for a config allow rule, for
    /// this call only: nothing is written to the agent's policy and no person is asked. Absent,
    /// the policy alone decides, as for any command step.
    pub trusted_step: Option<Rc<dyn TrustedCommandGrant>>,
}

/// See `CommandOptions::trusted_step`.
#[async_trait(?Send)]
pub trait TrustedCommandGrant {
    /// The run the command may run in: the turn's `run_id` must be this.
    fn run_id(&self) -> &str;
    /// The exact argv it may run, element for element.
    fn argv(&self) -> &[String];
    /// Who granted it, for the permission record (`feedback-trigger:<bindingId>@<revision>`).
    fn source(&self) -> &str;
    /// Re-checks, immediately before the command runs, that the grant still holds (for a trigger:
    /// the binding still exists at the revision the run was admitted under and still names this
    /// argv). Anything but `true`, or an error, refuses the command.
    async fn confirm(&self) -> Result<bool>;
    /// See [`TrustedCommandExecutor`].
    fn executor(&self) -> Option<&dyn TrustedCommandExecutor> {
        None
    }
}

/// Trusted engine code only (#2150): once the command is allowed, run it with this in place of the
/// session's own executor (Codex's `command/exec`), so it runs where that code bound its inputs.
/// The decision is the same: the policy, a deny rule and `confirm` come first, and a command that is
/// not allowed is not run. It resolves once the command and everything it started have ended; a
/// stop fails with `CANCELLED` and `cancel` in its details.
#[async_trait(?Send)]
pub trait TrustedCommandExecutor {
    async fn run(&self, signal: Option<AbortSignal>, timeout_ms: Option<i64>) -> Result<TrustedCommandOutput>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedCommandOutput {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
}

/// What a sandboxed command did (#1180).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandResult {
    /// It ran, with its exit code and output, each stream as captured, up to the session's cap.
    Ran {
        exit_code: i64,
        stdout: String,
        stderr: String,
        duration_ms: i64,
    },
    /// It did not run because Orrery's policy or a person did not allow it: `decision` as recorded
    /// for a permission.
    Denied { decision: String, duration_ms: i64 },
}

/// What an agent's own code review looks at (#1176).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CodeReviewTarget {
    UncommittedChanges,
    BaseBranch {
        branch: String,
    },
    Commit {
        sha: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
}

/// What a step tells its session about the turn (see `PromptOptions::turn`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnContext {
    pub run_id: String,
    pub step_run_id: String,
    /// The step run of this visit's first attempt: the same for every retry of the step, so a
    /// delegating session (#883) can tell a retry from new work.
    pub delegation_id: String,
    pub node_id: String,
    pub attempt: i64,
    /// 0 for the step's first turn; a follow-up asks again for deliverables that were missing.
    pub follow_up: i64,
    /// The step's task as its prompt template rendered it, without Orrery's deliverable instructions.
    pub task: String,
    /// The task or prompt holds a value the run keeps protected: a sensitive launch input or a
    /// secret value read for the run (#363). A session that hands the task to another daemon must
    /// have it protected there too, or not send it.
    pub sensitive: bool,
    /// The protected values that occur in `task`, exactly as the run's redaction matches them
    /// (#363). Present only with `sensitive`. A delegating session hands them to the worker on its
    /// authenticated admission so the worker redacts each value on its own, not only the whole
    /// task. Held in memory for the turn: never logged, stored or shown.
    pub protected_values: Option<Vec<String>>,
    /// Where the step collects its outputs once the turn ends: absolute paths on the agent's host.
    pub deliverables: Vec<TurnDeliverable>,
    /// The collaboration group of a step whose agent runs on another daemon (#376; experimental
    /// flag `peer-collaboration`): a delegating session bridges the delegated run's participants
    /// into this scope, under this step's binding. Absent for every other step, and for a step
    /// outside a group.
    pub collaboration: Option<TurnCollaboration>,
}

/// A delegated step's collaboration group, as its delegating session bridges it (#376).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnCollaboration {
    /// The parent run tree's scope: the root run's.
    pub scope: TurnCollaborationScope,
    /// The one group the step is in.
    pub group: String,
    /// Whose `peers.use` the mirrors of the delegated run's participants act under here: the root
    /// run's starter.
    pub owner_principal_id: String,
    /// The bridge's batch bounds: the node's effective limits.
    pub limits: TurnCollaborationLimits,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnCollaborationScope {
    pub scope_id: String,
    pub root_run_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnCollaborationLimits {
    pub max_batch_messages: i64,
    pub max_batch_bytes: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnDeliverable {
    pub kind: String,
    pub name: Option<String>,
    pub path: String,
    pub required: bool,
    /// The media type a deliverable that is kept as bytes is declared with (#2534). `None` for text.
    pub media_type: Option<String>,
}

/// Something the agent itself reported beside its tool calls (#1182), as the session saw it:
/// unbounded and unredacted. The engine bounds, redacts and stores it as diagnostics.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentReportInput {
    pub turn_id: Option<String>,
    pub report: AgentReport,
}

/// What an [`AgentReportInput`] says.
///
/// From `ToolResult` on they come from the Claude Agent SDK route's observe-only in-process hooks
/// (#1145). Every text there is within `AGENT_REPORT_INGRESS` (a longer one is replaced by a note
/// of its length), and `output` is plain JSON data within it, or left out: what the engine redacts,
/// serializes and fingerprints is bounded. `prompt` and `summary` are only ever fingerprinted;
/// `output` is kept as text only with `diagnostics.toolOutputs: keep`.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentReport {
    HookRun {
        event: String,
        /// `completed`, `failed`, `blocked` or `stopped`.
        status: HookRunStatus,
        status_message: Option<String>,
        handler: Option<String>,
        duration_ms: Option<f64>,
        /// A deciding hook Codex reports failed or stopped: it supplied no decision. Whether the
        /// call then ran is not shown here.
        possible_fail_open: bool,
    },
    FileDiff {
        item_id: String,
        path: String,
        change: FileDiffChange,
        diff: String,
    },
    ToolResult {
        tool_use_id: String,
        tool: String,
        outcome: ToolResultOutcome,
        duration_ms: Option<f64>,
        /// The tool's response as plain data, or its error text.
        output: Option<Value>,
        /// Why the output was left out at ingress, unprocessed.
        output_omitted: Option<ReportOmission>,
    },
    PermissionDenied {
        tool_use_id: String,
        tool: String,
        reason: String,
    },
    ConfigChange {
        source: String,
        path: Option<String>,
    },
    FileChanged {
        path: String,
        change: FileChangedChange,
    },
    Subagent {
        phase: SubagentPhase,
        agent_id: String,
        agent_type: String,
    },
    PromptSubmitted {
        source: Option<String>,
        prompt: ReportText,
    },
    Compaction {
        phase: CompactionPhase,
        trigger: CompactionTrigger,
        summary: Option<ReportText>,
    },
}

impl AgentReport {
    /// The report's `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            AgentReport::HookRun { .. } => "hook-run",
            AgentReport::FileDiff { .. } => "file-diff",
            AgentReport::ToolResult { .. } => "tool-result",
            AgentReport::PermissionDenied { .. } => "permission-denied",
            AgentReport::ConfigChange { .. } => "config-change",
            AgentReport::FileChanged { .. } => "file-changed",
            AgentReport::Subagent { .. } => "subagent",
            AgentReport::PromptSubmitted { .. } => "prompt-submitted",
            AgentReport::Compaction { .. } => "compaction",
        }
    }
}

/// `string | TelemetryOmitted`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReportText {
    Text(String),
    Omitted(TelemetryOmitted),
}

macro_rules! words {
    ($($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),* $(,)? })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),* }
        impl $name {
            pub fn as_str(self) -> &'static str { match self { $($name::$variant => $text),* } }
        }
    )*};
}

words! {
    HookRunStatus { Completed = "completed", Failed = "failed", Blocked = "blocked", Stopped = "stopped" }
    FileDiffChange { Add = "add", Delete = "delete", Update = "update" }
    ToolResultOutcome { Succeeded = "succeeded", Failed = "failed", Interrupted = "interrupted" }
    FileChangedChange { Change = "change", Add = "add", Unlink = "unlink" }
    SubagentPhase { Start = "start", Stop = "stop" }
    CompactionPhase { Pre = "pre", Post = "post" }
    CompactionTrigger { Manual = "manual", Auto = "auto" }
    /// How a role subagent stands (#1141).
    SubagentTaskStatus { Running = "running", Completed = "completed", Failed = "failed", Stopped = "stopped" }
}

/// The session this one branched (#1140, #1175), and the point it branched at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkedFrom {
    pub session_id: String,
    pub at: Option<String>,
}

/// A role subagent the agent started in a session (#1141).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentTask {
    pub task_id: String,
    pub role: String,
    pub tool_use_id: Option<String>,
    pub background: bool,
    pub status: SubagentTaskStatus,
}

/// The value of a config option: a choice by its id, or a switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigOptionValue {
    Choice(String),
    Switch(bool),
}

impl ConfigOptionValue {
    /// `String(value)`.
    pub fn to_js_string(&self) -> String {
        match self {
            ConfigOptionValue::Choice(value) => value.clone(),
            ConfigOptionValue::Switch(on) => on.to_string(),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            ConfigOptionValue::Choice(value) => Value::String(value.clone()),
            ConfigOptionValue::Switch(on) => Value::Bool(*on),
        }
    }
}

impl From<&str> for ConfigOptionValue {
    fn from(value: &str) -> Self {
        ConfigOptionValue::Choice(value.to_owned())
    }
}
impl From<String> for ConfigOptionValue {
    fn from(value: String) -> Self {
        ConfigOptionValue::Choice(value)
    }
}
impl From<bool> for ConfigOptionValue {
    fn from(on: bool) -> Self {
        ConfigOptionValue::Switch(on)
    }
}

/// What the agent said at `initialize` it accepts in a prompt beyond text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionPromptCapabilities {
    /// ACP's `promptCapabilities.embeddedContext`: whether a prompt may carry `resource` blocks
    /// with their content inline, which is how skills reach a session (#337).
    pub embedded_context: bool,
}

pub type UpdateListener = Box<dyn Fn(&SessionUpdateEvent)>;
pub type ReportListener = Box<dyn Fn(&AgentReportInput)>;

/// One session with one agent process.
///
/// As in TypeScript, a turn does not stop because its caller stopped waiting: dropping the future
/// of a `prompt`, a `cancel` or a `close` leaves the work running to its end.
#[async_trait(?Send)]
pub trait AgentSession {
    fn id(&self) -> &str;
    fn agent_id(&self) -> &str;
    fn host_id(&self) -> &str;
    fn cwd(&self) -> &str;
    fn acp_session_id(&self) -> &str;

    /// Where a fork of this session taken now would branch (#1140, #1175): the last entry of its
    /// transcript so far. Read before a step's first turn, it is the context the step began with.
    /// Only a session that can be forked has it (the Claude Agent SDK route; the Codex app-server
    /// driver, where it is the thread's last turn that is not running), and it is absent until the
    /// transcript has an entry the session saw.
    fn fork_point(&self) -> Option<String> {
        None
    }

    /// `"forkPoint" in session`: this session can be forked and says where it stands. Each turn is
    /// then recorded with its fork point, `null` while there is none.
    fn forkable(&self) -> bool {
        false
    }

    /// Every root the session's agent can write as part of its workspace, its cwd first, as the
    /// agent reported and Orrery checked it at the open (#1175); without the machine's shared
    /// temporary directories. A fork of this session must stay out of all of them. Only the Codex
    /// app-server driver reports it.
    fn workspace_roots(&self) -> Option<&[String]> {
        None
    }

    /// The session this one branched, and the point it branched at; absent for any other.
    fn forked_from(&self) -> Option<&ForkedFrom> {
        None
    }

    /// See [`ConversationRewind`]. Only a session whose agent can do it has it (the Codex
    /// app-server driver).
    fn conversation_rewind(&self) -> Option<&dyn ConversationRewind> {
        None
    }

    /// See [`SessionSubagents`]. Only a session that defines Orrery roles as subagents (the Claude
    /// Agent SDK route) has them.
    fn subagents(&self) -> Option<&dyn SessionSubagents> {
        None
    }

    fn closed(&self) -> Promise<()>;

    /// Settles once the agent process this session owns is confirmed gone, which can be later than
    /// `closed` (the connection) and later than a `close()` whose cleanup could not observe the
    /// exit. Session caps (#873) return a slot on this, so a queued open never starts beside a
    /// process that is still alive. Fails when the exit cannot be observed at all, which is not
    /// evidence it is gone. A transport without an owned process omits it, and then `close()`
    /// settling stands in for it.
    fn terminated(&self) -> Option<Promise<Result<()>>> {
        None
    }

    /// Absent for a transport that does not report it, which is treated as not accepted.
    fn prompt_capabilities(&self) -> Option<SessionPromptCapabilities> {
        None
    }

    /// The session can ask the agent for a final answer of a given shape and returns it as
    /// `TurnResult::final_answer` (#1172). False: a prompt with `output_schema` is refused.
    fn structured_output(&self) -> bool {
        false
    }

    /// The session can run the agent's own code review (`PromptOptions::review`, #1176), and only
    /// does so read-only. False: a prompt with `review` is refused.
    fn code_review(&self) -> bool {
        false
    }

    /// The spool this session's native pre-tool hook writes tool-call telemetry to (#1000), when
    /// the agent keeps it (`diagnostics.toolCalls: keep`) and the hook is installed, or the
    /// in-process hook's lines on the Claude Agent SDK route (#1123). The session calls its
    /// `finish()` when it ends; the engine attaches a consumer and drains it.
    fn hook_telemetry(&self) -> Option<Rc<dyn HookTelemetrySource>> {
        None
    }

    /// What the session factory did about the agent's own memory (#1399), set only when project
    /// memory is on; the engine records it on `agent.session.opened`.
    fn own_memory(&self) -> Option<&AgentOwnMemoryRecord> {
        None
    }

    /// Subscribes to what the agent reports beside its tool calls (#1182): hook runs and applied
    /// file diffs (the Codex app-server driver); tool results, denials, config changes, subagents,
    /// prompts and compactions (the Claude Agent SDK driver, #1145). `None` from a session whose
    /// agent announces none.
    fn on_report(&self, listener: ReportListener) -> Option<Subscription> {
        drop(listener);
        None
    }

    /// Claude Code's file checkpoints (#1139), on a Claude Agent SDK session that keeps them.
    fn file_checkpoints(&self) -> Option<Rc<dyn FileCheckpoints>> {
        None
    }

    /// Orrery's own local MCP servers (`local_mcp_servers`) this session actually serves its agent,
    /// by name (#376): an agent without MCP over ACP, or one the route does not relay to, gets
    /// none. The engine reads it to tell a peer participant's delivery mode (`tools` or
    /// `checkpoint`). `None` on a route that does not report it.
    fn served_local_mcp_servers(&self) -> Option<Vec<String>> {
        None
    }

    /// `ownTools: "none"`: the route took every tool of the agent's own away at the agent itself,
    /// so the only tools its model has are the ones Orrery serves it (#1881,
    /// `OpenSessionOptions::own_tools`). False: the agent has its own tools, whatever policy
    /// decides their calls.
    fn own_tools_none(&self) -> bool {
        false
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult>;

    /// See [`CommandRunner`]. Only the Codex app-server driver has it.
    fn command_runner(&self) -> Option<&dyn CommandRunner> {
        None
    }

    /// See [`Steering`]. Only a session whose agent can add input to a running turn has it: the
    /// Codex app-server driver (`turn/steer`), and the Claude Agent SDK driver opened with
    /// `live_steer` (at the turn's next main-thread tool boundary, through Orrery's PostToolUse
    /// hook).
    fn steering(&self) -> Option<&dyn Steering> {
        None
    }

    /// The id of the turn running now, or `None` between turns (#1855): the same id the session
    /// gives the tool calls it relays for that turn, cleared the moment the turn ends. What
    /// Orrery's own routes into the session (the stdio peer shim) take as the live turn. `None`
    /// too on a session that does not say: such routes then find no turn.
    fn active_turn_id(&self) -> Option<String> {
        None
    }

    /// Hear each update, in the order they came. Dropping the subscription ends it.
    fn on_update(&self, listener: UpdateListener) -> Subscription;

    /// The config options the agent advertises (model, mode, …), as last reported: from
    /// `session/new`, a `set_config_option` reply, or an unsolicited `config_option_update`. Empty
    /// for an agent that advertises none.
    fn config_options(&self) -> Vec<SessionConfigOption>;

    /// Controls and diagnostics a person can use while the session runs (#1144, #1181). The Claude
    /// Agent SDK and Codex app-server routes offer them; absent elsewhere.
    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        None
    }

    /// Send `session/set_config_option`; the cache is replaced by the full list the agent returns.
    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>>;

    async fn cancel(&self) -> Result<()>;
    async fn close(&self) -> Result<()>;

    /// The session this one is a view of, if it is a [`SessionLayer`] over another.
    fn layered_on(&self) -> Option<&Rc<dyn AgentSession>> {
        None
    }
}

#[async_trait(?Send)]
pub trait ConversationRewind {
    /// Take the conversation back to `at`, a `fork_point` this session reported, dropping every
    /// turn after it; absent, back to before the first turn (#1175, Codex `thread/revert`). Only
    /// the conversation: files the dropped turns changed stay as they are. Refused while a turn
    /// runs. Returns how many turns were removed.
    async fn rewind_conversation(&self, at: Option<&str>) -> Result<i64>;
}

#[async_trait(?Send)]
pub trait SessionSubagents {
    /// The role subagents the agent started in this session (#1141), running and recently ended.
    fn tasks(&self) -> Vec<SubagentTask>;
    /// Stops one running role subagent, leaving the turn that started it running. A task that is
    /// not one of its running role subagents is refused with `RUN_STATE`.
    async fn stop(&self, task_id: &str) -> Result<()>;
}

#[async_trait(?Send)]
pub trait CommandRunner {
    /// Runs `command` (an argv vector) in the agent's own sandbox, without a model turn (#1180),
    /// once Orrery's policy allows it as it would an agent's command: a person is asked when the
    /// policy says ask, and a command that is not allowed does not run (`CommandResult::Denied`).
    /// Not while a turn runs.
    async fn run_command(&self, command: &[String], options: CommandOptions) -> Result<CommandResult>;
}

#[async_trait(?Send)]
pub trait Steering {
    /// Hand a person's guidance to the turn that is running (#1174), marked as coming from a
    /// person, or Orrery's framed peer messages (#1854, `SteerFrom::Peer`). Never a second prompt.
    /// Refuses a closed or stopped session and empty text.
    async fn steer(&self, text: &str, options: SteerOptions) -> Result<SteerResult>;
}

/// Whether `view` is `session`, or a view made from it, however many layers deep.
pub fn is_view_of(view: &Rc<dyn AgentSession>, session: &Rc<dyn AgentSession>) -> bool {
    let mut at = view;
    loop {
        if Rc::ptr_eq(at, session) {
            return true;
        }
        match at.layered_on() {
            Some(inner) => at = inner,
            None => return false,
        }
    }
}

/// A session that is another with some of it changed (`Object.create(session)`): implement what
/// differs, and the rest is the inner session's. Every `SessionLayer` is an [`AgentSession`].
#[async_trait(?Send)]
pub trait SessionLayer {
    fn inner(&self) -> &Rc<dyn AgentSession>;

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        self.inner().prompt(input, options).await
    }
    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        self.inner().set_config_option(config_id, value).await
    }
    async fn cancel(&self) -> Result<()> {
        self.inner().cancel().await
    }
    async fn close(&self) -> Result<()> {
        self.inner().close().await
    }
    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.inner().on_update(listener)
    }
    fn own_memory(&self) -> Option<&AgentOwnMemoryRecord> {
        self.inner().own_memory()
    }
    fn hook_telemetry(&self) -> Option<Rc<dyn HookTelemetrySource>> {
        self.inner().hook_telemetry()
    }
    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        self.inner().live_controls()
    }
    fn file_checkpoints(&self) -> Option<Rc<dyn FileCheckpoints>> {
        self.inner().file_checkpoints()
    }
    fn fork_point(&self) -> Option<String> {
        self.inner().fork_point()
    }
    fn acp_session_id(&self) -> &str {
        self.inner().acp_session_id()
    }
    fn closed(&self) -> Promise<()> {
        self.inner().closed()
    }
    fn terminated(&self) -> Option<Promise<Result<()>>> {
        self.inner().terminated()
    }
    fn active_turn_id(&self) -> Option<String> {
        self.inner().active_turn_id()
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.inner().config_options()
    }
}

#[async_trait(?Send)]
impl<T: SessionLayer> AgentSession for T {
    fn id(&self) -> &str {
        self.inner().id()
    }
    fn agent_id(&self) -> &str {
        self.inner().agent_id()
    }
    fn host_id(&self) -> &str {
        self.inner().host_id()
    }
    fn cwd(&self) -> &str {
        self.inner().cwd()
    }
    fn acp_session_id(&self) -> &str {
        SessionLayer::acp_session_id(self)
    }
    fn fork_point(&self) -> Option<String> {
        SessionLayer::fork_point(self)
    }
    fn forkable(&self) -> bool {
        self.inner().forkable()
    }
    fn workspace_roots(&self) -> Option<&[String]> {
        self.inner().workspace_roots()
    }
    fn forked_from(&self) -> Option<&ForkedFrom> {
        self.inner().forked_from()
    }
    fn conversation_rewind(&self) -> Option<&dyn ConversationRewind> {
        self.inner().conversation_rewind()
    }
    fn subagents(&self) -> Option<&dyn SessionSubagents> {
        self.inner().subagents()
    }
    fn closed(&self) -> Promise<()> {
        SessionLayer::closed(self)
    }
    fn terminated(&self) -> Option<Promise<Result<()>>> {
        SessionLayer::terminated(self)
    }
    fn prompt_capabilities(&self) -> Option<SessionPromptCapabilities> {
        self.inner().prompt_capabilities()
    }
    fn structured_output(&self) -> bool {
        self.inner().structured_output()
    }
    fn code_review(&self) -> bool {
        self.inner().code_review()
    }
    fn hook_telemetry(&self) -> Option<Rc<dyn HookTelemetrySource>> {
        SessionLayer::hook_telemetry(self)
    }
    fn own_memory(&self) -> Option<&AgentOwnMemoryRecord> {
        SessionLayer::own_memory(self)
    }
    fn on_report(&self, listener: ReportListener) -> Option<Subscription> {
        self.inner().on_report(listener)
    }
    fn file_checkpoints(&self) -> Option<Rc<dyn FileCheckpoints>> {
        SessionLayer::file_checkpoints(self)
    }
    fn served_local_mcp_servers(&self) -> Option<Vec<String>> {
        self.inner().served_local_mcp_servers()
    }
    fn own_tools_none(&self) -> bool {
        self.inner().own_tools_none()
    }
    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        SessionLayer::prompt(self, input, options).await
    }
    fn command_runner(&self) -> Option<&dyn CommandRunner> {
        self.inner().command_runner()
    }
    fn steering(&self) -> Option<&dyn Steering> {
        self.inner().steering()
    }
    fn active_turn_id(&self) -> Option<String> {
        SessionLayer::active_turn_id(self)
    }
    fn on_update(&self, listener: UpdateListener) -> Subscription {
        SessionLayer::on_update(self, listener)
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        SessionLayer::config_options(self)
    }
    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        SessionLayer::live_controls(self)
    }
    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        SessionLayer::set_config_option(self, config_id, value).await
    }
    async fn cancel(&self) -> Result<()> {
        SessionLayer::cancel(self).await
    }
    async fn close(&self) -> Result<()> {
        SessionLayer::close(self).await
    }
    fn layered_on(&self) -> Option<&Rc<dyn AgentSession>> {
        Some(self.inner())
    }
}

/// The exit [`with_startup_termination`] attached to an error. It is a channel, not the promise,
/// because an error may go to another thread.
struct StartupTermination(watch::Receiver<Option<Result<()>>>);

/// Attach the owned process's exit to a session-open failure. A failed open has no session to
/// carry `terminated`, and its bounded cleanup may have given up before the exit was observed
/// (`details.cleanup.details.cleanupIncomplete`), so a caller that counts live processes -
/// session caps (#873) - needs the exit itself. It never reaches a log or the wire, and the
/// error's shape is unchanged.
///
/// A failure (the exit cannot be observed) stays a failure: it is not evidence the process is gone.
pub fn with_startup_termination<T: Clone + 'static>(error: OrreryError, terminated: Promise<Result<T>>) -> OrreryError {
    let known = terminated.peek().map(|exit| exit.map(|_| ()));
    let pending = known.is_none();
    let (settle, exited) = watch::channel(known);
    if pending {
        orrery_base::spawn(async move {
            let exit = terminated.await.map(|_| ());
            settle.send_replace(Some(exit));
        });
    }
    error.attach(StartupTermination(exited))
}

/// The exit attached by [`with_startup_termination`], or `None` when the failure spawned nothing.
pub fn startup_termination(error: &OrreryError) -> Option<Promise<Result<()>>> {
    let mut exited = error.attached::<StartupTermination>()?.0.clone();
    let known = exited.borrow().clone();
    if let Some(exit) = known {
        return Some(Promise::resolved(exit));
    }
    let (promise, resolver) = Promise::with_resolver();
    orrery_base::spawn(async move {
        let exit = match exited.wait_for(Option::is_some).await {
            Ok(exit) => exit.clone(),
            // The task that watches the process was dropped with its runtime: nothing is known.
            Err(_) => None,
        };
        if let Some(exit) = exit {
            resolver.resolve(exit);
        }
    });
    Some(promise)
}

/// `u.kind ? { toolKind: u.kind } : {}`.
fn said(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.is_empty()).map(str::to_owned)
}

/// Reduce an ACP update to the compact form stored in the event log.
pub fn summarize_update(update: &SessionUpdate) -> AgentUpdateSummary {
    summarize(&take_update_media(update).0)
}

fn summarize(update: &SessionUpdate) -> AgentUpdateSummary {
    let base = AgentUpdateSummary::new(update.kind().to_owned());
    match update {
        SessionUpdate::AgentMessageChunk(chunk)
        | SessionUpdate::AgentThoughtChunk(chunk)
        | SessionUpdate::UserMessageChunk(chunk) => AgentUpdateSummary {
            text: Some(match &chunk.content {
                ContentBlock::Text(text) => text.text.clone(),
                other => format!("[{}]", other.kind()),
            }),
            ..base
        },
        SessionUpdate::ToolCall(call) => AgentUpdateSummary {
            // A tool call has a title, an empty one included; an update has one only to change it.
            title: call.title().map(str::to_owned),
            ..tool_summary(call, base)
        },
        SessionUpdate::ToolCallUpdate(call) => AgentUpdateSummary {
            title: said(call.title()),
            ..tool_summary(call, base)
        },
        SessionUpdate::Plan(plan) => AgentUpdateSummary {
            plan_entries: Some(
                plan.entries
                    .iter()
                    .map(|entry| AgentUpdateSummaryPlanEntries {
                        content: entry.content.clone(),
                        status: entry.status.as_str().to_owned(),
                        priority: entry.priority.as_str().to_owned(),
                    })
                    .collect(),
            ),
            ..base
        },
        SessionUpdate::ConfigOptionUpdate(update) => AgentUpdateSummary {
            text: Some(describe_config_options(&update.config_options)),
            ..base
        },
        SessionUpdate::UsageUpdate(usage) => AgentUpdateSummary {
            text: Some(describe_usage(usage)),
            // Kept as a number too (#1402): memory consolidation's spend cap counts it.
            cost: usage
                .cost
                .as_ref()
                .filter(|cost| cost.amount.is_finite() && cost.amount >= 0.0)
                .map(|cost| AgentUpdateSummaryCost {
                    amount: cost.amount,
                    currency: cost.currency.clone(),
                }),
            tokens: usage_tokens(usage),
            ..base
        },
        SessionUpdate::Notice(notice) => AgentUpdateSummary {
            text: Some(match said(notice.description.as_deref()) {
                Some(description) => format!("{}. {description}", notice.title),
                None => notice.title.clone(),
            }),
            ..base
        },
        SessionUpdate::AvailableCommandsUpdate(_)
        | SessionUpdate::CurrentModeUpdate(_)
        | SessionUpdate::SessionInfoUpdate(_)
        | SessionUpdate::CompactionUpdate(_)
        | SessionUpdate::CompactionSummaryChunk(_) => base,
    }
}

fn tool_summary(call: &ToolCallUpdate, base: AgentUpdateSummary) -> AgentUpdateSummary {
    let (args, result) = tool_bodies(call);
    AgentUpdateSummary {
        tool_call_id: Some(call.tool_call_id().to_owned()),
        tool_kind: said(call.kind()),
        status: said(call.status()),
        locations: call
            .locations()
            .map(|_| call.location_paths().into_iter().map(str::to_owned).collect()),
        args,
        result,
        ..base
    }
}

/// The session's token totals, from the `_meta.orrery.tokens` Orrery's own Claude and Codex routes set:
/// there `input` is what no cache served, here it is all of it. Left out when a count makes no sense.
fn usage_tokens(usage: &UsageUpdate) -> Option<AgentTokens> {
    let said = usage.meta.as_ref()?.get("orrery")?.get("tokens")?;
    let cache_write = said.get("cacheCreation");
    let input = js_number(said.get("input"))
        + js_number(said.get("cacheRead"))
        + cache_write.map_or(0.0, |count| js_number(Some(count)));
    let mut tokens = JsonObject::new();
    tokens.insert("input".to_owned(), json::number(input));
    let copied = [
        ("cachedInput", said.get("cacheRead")),
        ("cacheWrite", cache_write),
        ("output", said.get("output")),
    ];
    for (name, count) in copied {
        if let Some(count) = count {
            tokens.insert(name.to_owned(), count.clone());
        }
    }
    if said.get("partial") == Some(&Value::Bool(true)) {
        tokens.insert("partial".to_owned(), Value::Bool(true));
    }
    AgentTokens::parse(&Value::Object(tokens)).ok()
}

/// `Number(value)` of a count. A list or an object is not one.
fn js_number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(count)) => count.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => number::from_string(text),
        Some(Value::Bool(yes)) => f64::from(u8::from(*yes)),
        Some(Value::Null) => 0.0,
        Some(Value::Array(_) | Value::Object(_)) | None => f64::NAN,
    }
}

/// `12,345 of 200,000 context tokens used · ~$0.42 so far (estimate)`.
fn describe_usage(usage: &UsageUpdate) -> String {
    let count = |value: f64| {
        if value.is_finite() {
            grouped(number::round(value).max(0.0))
        } else {
            "?".to_owned()
        }
    };
    // No size: the agent did not say how large its context window is.
    let size = if usage.size > 0.0 {
        format!(" of {}", count(usage.size))
    } else {
        String::new()
    };
    let context = format!("{}{size} context tokens used", count(usage.used));
    let Some(cost) = usage.cost.as_ref().filter(|cost| cost.amount.is_finite()) else {
        return context;
    };
    let amount = number::to_fixed(cost.amount, 2);
    let amount = if cost.currency == "USD" {
        format!("${amount}")
    } else {
        format!("{amount} {}", cost.currency)
    };
    format!("{context} · ~{amount} so far (estimate)")
}

/// `value.toLocaleString("en-US")` of a whole number that is not negative: the shortest digits that name it,
/// then zeros.
fn grouped(value: f64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The tool call's args and result, capped here - at write time - so what lands in the event log
/// is what every later reader sees. ACP's own fields come first: `rawInput` is the arguments,
/// `rawOutput` the structured result. An agent that sends no `rawOutput` still sends `content` (the
/// text, diff or terminal output a host would render), so that stands in for the result rather than
/// leaving a finished call with nothing to expand.
fn tool_bodies(call: &ToolCallUpdate) -> (Option<ToolCallBody>, Option<ToolCallBody>) {
    let result = match call.raw_output().filter(|output| !output.is_null()) {
        Some(output) => tool_call_body(Some(output), TOOL_BODY_MAX_CHARS),
        None => call
            .content()
            .filter(|content| !content.is_empty())
            .and_then(|content| tool_call_body(Some(&Value::Array(content.clone())), TOOL_BODY_MAX_CHARS)),
    };
    (tool_call_body(call.raw_input(), TOOL_BODY_MAX_CHARS), result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_base::ErrorCode;
    use serde_json::json;

    fn summary(update: Value) -> Value {
        serde_json::to_value(summarize_update(&serde_json::from_value(update).unwrap())).unwrap()
    }

    /// Each expected value is what the TypeScript `summarizeUpdate` gives.
    #[test]
    fn reduces_each_update_as_the_typescript_does() {
        for (update, expected) in [
            (
                json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}),
                json!({"kind": "agent_message_chunk", "text": "hi"}),
            ),
            (
                json!({"sessionUpdate": "user_message_chunk", "content": {"type": "image", "data": "", "mimeType": "image/png"}}),
                json!({"kind": "user_message_chunk", "text": "[image]"}),
            ),
            (
                json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "", "kind": "read", "locations": [{"path": "/a"}],
                    "rawInput": {"b": 1, "a": 2}, "content": [{"type": "content", "content": {"type": "text", "text": "x"}}]}),
                json!({"kind": "tool_call", "toolCallId": "t", "title": "", "toolKind": "read", "locations": ["/a"],
                    "args": {"text": r#"{"b":1,"a":2}"#, "length": 13},
                    "result": {"text": r#"[{"type":"content","content":{"type":"text","text":"x"}}]"#, "length": 57}}),
            ),
            (
                json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "Read src/index.ts", "kind": "read",
                    "status": "completed", "rawInput": {"path": "src/index.ts"}, "rawOutput": {"lines": 12}}),
                json!({"kind": "tool_call", "toolCallId": "t", "title": "Read src/index.ts", "toolKind": "read",
                    "status": "completed", "args": {"text": r#"{"path":"src/index.ts"}"#, "length": 23},
                    "result": {"text": r#"{"lines":12}"#, "length": 12}}),
            ),
            // Neither arguments nor a result: nothing to expand.
            (
                json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "Read"}),
                json!({"kind": "tool_call", "toolCallId": "t", "title": "Read"}),
            ),
            (
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "title": "", "status": "completed", "rawOutput": "done",
                    "content": [{"type": "content", "content": {"type": "text", "text": "x"}}]}),
                json!({"kind": "tool_call_update", "toolCallId": "t", "status": "completed", "result": {"text": "done", "length": 4}}),
            ),
            (
                json!({"sessionUpdate": "usage_update", "used": 12345.4, "size": 1_200_000, "cost": {"amount": 1.005, "currency": "USD"}}),
                json!({"kind": "usage_update", "text": "12,345 of 1,200,000 context tokens used · ~$1.00 so far (estimate)",
                    "cost": {"amount": 1.005, "currency": "USD"}}),
            ),
            (
                json!({"sessionUpdate": "usage_update", "used": -3, "size": 999, "cost": {"amount": -0.5, "currency": "EUR"}}),
                json!({"kind": "usage_update", "text": "0 of 999 context tokens used · ~-0.50 EUR so far (estimate)"}),
            ),
            (
                json!({"sessionUpdate": "current_mode_update", "currentModeId": "plan"}),
                json!({"kind": "current_mode_update"}),
            ),
        ] {
            assert_eq!(summary(update), expected);
        }
    }

    /// Each expected value is what the TypeScript `summarizeUpdate` gives.
    #[test]
    fn keeps_the_token_totals_whose_counts_make_sense() {
        let kept = |input: i64| Some(json!({"input": input, "cachedInput": 100, "output": 7}));
        for (said, expected) in [
            (
                json!({"input": 5, "cacheRead": 100, "cacheCreation": 20, "output": 7}),
                Some(json!({"input": 125, "cachedInput": 100, "cacheWrite": 20, "output": 7})),
            ),
            (json!({"input": 5, "cacheRead": 100, "output": 7}), kept(105)),
            (
                json!({"input": 5, "cacheRead": 100, "output": 7, "partial": true}),
                Some(json!({"input": 105, "cachedInput": 100, "output": 7, "partial": true})),
            ),
            (
                json!({"input": 5, "cacheRead": 100, "output": 7, "partial": "true"}),
                kept(105),
            ),
            (json!({"input": 5.0, "cacheRead": 1e2, "output": 7}), kept(105)),
            (json!({"input": -5, "cacheRead": 100, "output": 7}), kept(95)),
            (json!({"input": "5", "cacheRead": 100, "output": 7}), kept(105)),
            (json!({"input": null, "cacheRead": 100, "output": 7}), kept(100)),
            (json!({"input": -105, "cacheRead": 100, "output": 7}), None),
            (json!({"input": 1.5, "cacheRead": 100, "output": 7}), None),
            (
                json!({"input": 9_007_199_254_740_991_i64, "cacheRead": 1, "output": 7}),
                None,
            ),
            (json!({"input": 5, "cacheRead": "100", "output": 7}), None),
            (
                json!({"input": 5, "cacheRead": 100, "cacheCreation": null, "output": 7}),
                None,
            ),
            (json!({"cacheRead": 100, "output": 7}), None),
            (json!({"input": 5, "output": 7}), None),
            (json!({"input": 5, "cacheRead": 100}), None),
            (json!({}), None),
            (json!([]), None),
            (json!("x"), None),
            (json!(null), None),
        ] {
            let update = json!({"sessionUpdate": "usage_update", "used": 10, "size": 100, "_meta": {"orrery": {"tokens": said}}});
            let mut wanted = json!({"kind": "usage_update", "text": "10 of 100 context tokens used"});
            if let Some(tokens) = expected {
                wanted["tokens"] = tokens;
            }
            assert_eq!(summary(update), wanted, "{said}");
        }
    }

    /// Each expected text is what the TypeScript `summarizeUpdate` gives.
    #[test]
    fn writes_numbers_of_any_size_as_a_browser_does() {
        for (update, expected) in [
            (
                r#"{"sessionUpdate":"usage_update","used":0,"size":18446744073709551615}"#,
                "0 of 18,446,744,073,709,552,000 context tokens used",
            ),
            (
                r#"{"sessionUpdate":"usage_update","used":1234567890123456789,"size":9223372036854775807}"#,
                "1,234,567,890,123,456,800 of 9,223,372,036,854,776,000 context tokens used",
            ),
            (
                r#"{"sessionUpdate":"usage_update","used":9007199254740993,"size":200000}"#,
                "9,007,199,254,740,992 of 200,000 context tokens used",
            ),
            (
                r#"{"sessionUpdate":"usage_update","used":1e21,"size":1e23}"#,
                "1,000,000,000,000,000,000,000 of 100,000,000,000,000,000,000,000 context tokens used",
            ),
            (
                r#"{"sessionUpdate":"usage_update","used":12345678901234567890,"size":200000,"cost":{"amount":0.005,"currency":""}}"#,
                "12,345,678,901,234,567,000 of 200,000 context tokens used · ~0.01  so far (estimate)",
            ),
            (
                r#"{"sessionUpdate":"usage_update","used":-0,"size":200000,"cost":{"amount":-0.001,"currency":"USD"}}"#,
                "0 of 200,000 context tokens used · ~$-0.00 so far (estimate)",
            ),
            // An agent that did not say how large its context window is.
            (
                r#"{"sessionUpdate":"usage_update","used":5,"size":0}"#,
                "5 context tokens used",
            ),
            (
                r#"{"sessionUpdate":"usage_update","used":1050,"size":-3,"cost":{"amount":1,"currency":"USD"}}"#,
                "1,050 context tokens used · ~$1.00 so far (estimate)",
            ),
        ] {
            assert_eq!(
                summary(orrery_js::json::parse(update).unwrap())["text"],
                expected,
                "{update}"
            );
        }
    }

    #[test]
    fn a_long_result_is_cut_and_keeps_its_length() {
        let update = SessionUpdate::ToolCallUpdate(ToolCallUpdate::new("t").with_raw_output("é".repeat(2_001)));
        let result = summarize_update(&update).result.unwrap();
        assert_eq!((result.text.chars().count(), result.length), (2_000, 2_001));
    }

    #[test]
    fn a_failed_open_carries_the_exit_of_its_process() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, async {
            let error = || OrreryError::new(ErrorCode::AgentTransport, "no handshake");
            assert!(startup_termination(&error()).is_none());

            let (exited, exit) = Promise::<Result<i32>>::with_resolver();
            let marked = with_startup_termination(error(), exited);
            assert_eq!(marked.message(), "no handshake");
            assert!(marked.details().is_none());
            let seen = startup_termination(&marked.clone()).unwrap();
            assert!(!seen.is_settled());
            exit.resolve(Ok(0));
            seen.await.unwrap();

            let unobserved = with_startup_termination::<()>(error(), Promise::resolved(Err(error())));
            assert!(startup_termination(&unobserved).unwrap().await.is_err());
        });
    }
}
