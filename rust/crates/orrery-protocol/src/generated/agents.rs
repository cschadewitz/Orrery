//! Generated from packages/protocol/src/agents.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::claims::ClaimView;
use super::views::ViewError;

pub const AGENTS_LIST_METHOD: &str = "agents.list";

pub const AGENTS_PING_METHOD: &str = "agents.ping";

/// How an agent answered the last time Orrery tried to talk to it. `degraded` means the
/// handshake worked, but only after one failed; there is deliberately no latency rule, so
/// nothing here goes amber for being slow (`AgentHealthTracker` says why).
pub const AGENT_HEALTH_STATES: &[&str] = &["unknown", "ok", "degraded", "down"];

/// How Orrery reaches a host: the two `HostSpec` kinds, restated on the wire so a client can
/// tell "this agent runs here" from "this agent runs over ssh" without reading the config
/// it is not allowed to read (ADR 0008). Every host id groups a card, but only the transport
/// says what a slow handshake or a dead one is likely to mean.
pub const AGENT_HOST_TYPES: &[&str] = &["local", "ssh"];

/// What kind of agent a card is (#1369): the product its command starts, read from the
/// command's file name, or `orrery-daemon` for an agent that delegates to another daemon, or
/// `custom` for a command Orrery does not recognise. The daemon derives it (`agentKindOf`) so a
/// client never needs the command's arguments to tell. A plain string on the wire, so a newer
/// daemon's kind still parses; a client that does not know one shows it as `custom`.
pub const AGENT_KINDS: &[&str] = &[
    "claude",
    "codex",
    "gemini",
    "copilot",
    "cline",
    "opencode",
    "pi",
    "orrery-daemon",
    "custom",
];

/// `agents.detect` (2.36, #1370): whether an agent's command resolves on the daemon's own machine.
///
/// The Connect an agent sheet asks the daemon rather than the app's own computer, so the answer
/// describes the machine the agent would run on, which for a remote daemon is not the app's. The
/// caller names agents, never paths: a preset id, whose default command the daemon knows, or the
/// id of a configured agent, whose command `agents.list` already shows to the same caller. Any id
/// the daemon does not know refuses the whole call before anything on disk is looked at. It is a
/// look, never a run: the daemon resolves the command through its `PATH` (or the agent's own
/// literal `env.PATH`), stats the file and reads at most its first eight bytes for a Mach-O
/// architecture check. It starts no process, reads no credential and returns no path, so it fits
/// under `agents.read`.
pub const AGENTS_DETECT_METHOD: &str = "agents.detect";

/// The type of [`AGENT_DETECT_PRESETS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentDetectPresets {
    pub claude: &'static str,
    pub codex: &'static str,
    pub gemini: &'static str,
    pub pi: &'static str,
    pub copilot: &'static str,
    pub cline: &'static str,
    pub opencode: &'static str,
}

/// The presets the daemon can look for, and the default command each one runs.
pub const AGENT_DETECT_PRESETS: AgentDetectPresets = AgentDetectPresets {
    claude: "claude-agent-acp",
    codex: "codex-acp",
    gemini: "gemini",
    pi: "pi-acp",
    copilot: "copilot",
    cline: "cline",
    opencode: "opencode",
};

pub const AGENT_DETECT_PRESET_IDS: &[&str] = &["claude", "codex", "gemini", "pi", "copilot", "cline", "opencode"];

/// `found`: an executable file is there (its contents are not verified). `missing`: nothing by
/// that name. `architecture`: a Mach-O build for another CPU. `unavailable`: something is there
/// but could not be read, or a relative path, which only a run's workspace could resolve.
/// `remote`: a configured agent that runs on another host, which this machine cannot answer for.
pub const AGENT_COMMAND_STATES: &[&str] = &["found", "missing", "architecture", "unavailable", "remote"];

orrery_schema::string_enum! {
    pub enum AgentHealthState {
        Unknown = "unknown",
        Ok = "ok",
        Degraded = "degraded",
        Down = "down",
    }
}

orrery_schema::string_enum! {
    pub enum AgentHostType {
        Local = "local",
        Ssh = "ssh",
    }
}

/// One configured agent as a card renders it: who it is, where it runs, how it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentView {
    pub id: String,
    /// The display name `agents\[].name` sets, when it sets one (#1369). Absent from a daemon
    /// before 2.34 and for an agent with no name: the card shows the id alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What it is (`agentKindOf`), for a card's kind line (#1369). Absent from a daemon before 2.34.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The executable `agents\[].command` names, exactly as configured and without its arguments
    /// or environment, which are never on this view (#1369). Absent for an `orrery-daemon` agent,
    /// which has no process of its own, and from a daemon before 2.34.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `agents\[].defaultModel`: the model a run gets when it chooses none (#1369).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// The host it is spawned on - `local`, or an ssh host's id.
    pub host_id: String,
    /// That host's transport. Absent only when the host is not configured any more - a config
    /// edit between a handshake and this read leaves the agent with its health and no host, and
    /// an invented `local` there would be a worse answer than none (RULES.md rule 12).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_type: Option<AgentHostType>,
    /// The roles it fills, in config order; a workflow selects an agent by one of these.
    pub roles: Vec<String>,
    pub state: AgentHealthState,
    /// The last handshake attempt, successful or not. Absent while `unknown`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_handshake_at: Option<String>,
    /// The last time this agent said anything at all - a handshake, or a line of output from a
    /// session opened long before. Absent until first contact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    /// Round trip of the last *successful* handshake, in ms. It survives a later failure, so a
    /// `down` agent still reports what it cost when it last worked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_trip_ms: Option<i64>,
    /// Failed handshakes since the last successful one. Non-zero exactly while `down`.
    pub consecutive_failures: i64,
    /// Why the last handshake failed. Kept only while `down`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ViewError>,
    /// Present, and `true`, when the agent runs on this daemon's own host and its command names
    /// nothing there: an absolute path with no file, or a bare name on no directory of `PATH`
    /// (#1200). Health stays `unknown` until a handshake, so without this an agent that cannot
    /// start read the same as one nobody had asked yet. Absent for a remote host, where only a
    /// handshake can tell, and from a daemon that predates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub command_missing: bool,
    /// The usage limits of the login the agent runs on, as its last session reported them (#1179,
    /// protocol 2.73): each window's used share and reset time. Absent until a session reports some
    /// (only the Codex app-server driver does, for a ChatGPT login), and once what was reported no
    /// longer holds. A snapshot, not a live meter: `observedAt` says when.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_limits: Option<AgentViewUsageLimits>,
}

impl AgentView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        host_id: String,
        roles: Vec<String>,
        state: AgentHealthState,
        consecutive_failures: i64,
    ) -> Self {
        Self {
            id,
            name: None,
            kind: None,
            command: None,
            default_model: None,
            host_id,
            host_type: None,
            roles,
            state,
            last_handshake_at: None,
            last_seen_at: None,
            round_trip_ms: None,
            consecutive_failures,
            last_error: None,
            command_missing: false,
            usage_limits: None,
        }
    }
}

/// Agent session slots (#873): the optional caps this daemon is configured with, how many
/// sessions are open against them, and how many steps are queued for one. A cap that is not
/// configured is absent - unlimited is the default - so an empty `agents`/`hosts` record and no
/// `maxAgentSessions` mean "no caps", and the counts are still real. Optional, so an older
/// client ignores it and an older daemon simply never sends it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSlotsView {
    pub limits: SessionSlotsViewLimits,
    pub in_use: SessionSlotsViewInUse,
    /// Steps waiting for a slot right now (`step.waiting` on `agent-slot`).
    pub queued: i64,
    /// Slots still held because their agent process's exit could not be confirmed: processes
    /// that may still be running. Optional so a daemon that predates it parses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teardown_unconfirmed: Option<i64>,
}

impl SessionSlotsView {
    /// The fields without a default. The others have theirs.
    pub fn new(limits: SessionSlotsViewLimits, in_use: SessionSlotsViewInUse, queued: i64) -> Self {
        Self {
            limits,
            in_use,
            queued,
            teardown_unconfirmed: None,
        }
    }
}

/// One member of a remote pool (#1237): a `remotes\[].id`, whether it is draining, and the
/// session cap this daemon queues against for it. The cap is the remote's own
/// `limits.maxAgentSessions`, learned from its `hello` at a delegated session open. Until the
/// remote has answered once since this daemon started, `capKnown` is false and no `cap` is
/// sent: the daemon gives it one session at a time until then, which is not the remote's cap
/// and is not reported as one. With `capKnown` true, no `cap` means the remote set none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePoolMemberView {
    pub id: String,
    /// `remotes\[].name`, when the config gives one. Never a destination or a credential.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Listed under the pool's `draining`: given no new step, while work bound to it finishes.
    pub draining: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap: Option<i64>,
    pub cap_known: bool,
}

impl RemotePoolMemberView {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, draining: bool, cap_known: bool) -> Self {
        Self {
            id,
            name: None,
            draining,
            cap: None,
            cap_known,
        }
    }
}

/// A configured pool (`pools\[]`, #1237): its members in the order they are tried.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePoolView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub members: Vec<RemotePoolMemberView>,
}

impl RemotePoolView {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, members: Vec<RemotePoolMemberView>) -> Self {
        Self {
            id,
            name: None,
            members,
        }
    }
}

/// The daemon-wide part of `SessionSlotsView`, for `hello`: the one cap, the open total and the
/// queue depth. Per-agent and per-host detail names configured agents and hosts, so it stays on
/// `agents.list`, behind the same read authority as the rest of that surface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSlotsSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_agent_sessions: Option<i64>,
    pub in_use: i64,
    pub queued: i64,
}

impl SessionSlotsSummary {
    /// The fields without a default. The others have theirs.
    pub fn new(in_use: i64, queued: i64) -> Self {
        Self {
            max_agent_sessions: None,
            in_use,
            queued,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsListParams {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsListResult {
    /// Every *configured* agent, in config order - never only the ones that have been contacted.
    pub agents: Vec<AgentView>,
    /// What is being worked right now, exactly as `claims.list` projects it. It travels with
    /// the agent list because the Agents surface's second question, after "is it up", is "and
    /// what is it on" - and a claim is the only record of that which outlives a step.
    pub claims: Vec<ClaimView>,
    /// Session caps, use and queue depth (#873). Optional; absent from an older daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_slots: Option<SessionSlotsView>,
    /// The active configuration's remote pools (#1237, protocol 2.19), in config order. Sent only
    /// with the experimental flag `tailnet-hosts` on (empty when none is configured); absent from
    /// an older daemon, with the flag off, or for a caller without `config.read` (they are
    /// configuration). Each member's use is `sessionSlots.inUse.remotes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pools: Option<Vec<RemotePoolView>>,
    pub as_of: String,
}

impl AgentsListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(agents: Vec<AgentView>, claims: Vec<ClaimView>, as_of: String) -> Self {
        Self {
            agents,
            claims,
            session_slots: None,
            pools: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsPingParams {
    pub agent_id: String,
    /// Where to spawn it. Defaults to the host's `workspaceRoot`, else the daemon's own working
    /// directory on a local host - a handshake does no work, so the directory only has to exist.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Also answer with the models the agent's session offers (#2260, protocol 2.161). Only an
    /// explicit `true` asks: the handshake is the same one, read before it closes. A daemon before
    /// 2.161 strips the key and answers without `models`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_models: Option<bool>,
}

impl AgentsPingParams {
    /// The fields without a default. The others have theirs.
    pub fn new(agent_id: String) -> Self {
        Self {
            agent_id,
            cwd: None,
            include_models: None,
        }
    }
}

/// One model an agent's session offers: the id a config's `models\[].id` takes, and its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentModelView {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsPingResult {
    /// The agent as it now reads - the same shape `agents.list` returns, post-handshake.
    pub agent: AgentView,
    /// Whether the handshake completed. A failed ping is a recorded result, not an error.
    pub ok: bool,
    /// This handshake's round trip, when it succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_trip_ms: Option<i64>,
    /// Why it failed, when it did. The same error is on `agent.lastError`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ViewError>,
    /// The models the session's `category: "model"` select offered, groups flattened, in the
    /// agent's order (#2260, protocol 2.161). Present only when `includeModels` was `true` and the
    /// handshake completed: empty when the agent offers no model option or an empty one. Absent
    /// otherwise, on a failed ping, and from a daemon before 2.161, so absence never means "none".
    /// Ids and names only: no other session option and no current value is sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<AgentModelView>>,
    pub as_of: String,
}

impl AgentsPingResult {
    /// The fields without a default. The others have theirs.
    pub fn new(agent: AgentView, ok: bool, as_of: String) -> Self {
        Self {
            agent,
            ok,
            round_trip_ms: None,
            error: None,
            models: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsDetectParams {
    /// Presets whose default command to look for. With neither field, every preset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presets: Option<Vec<AgentsDetectParamsPresets>>,
    /// Configured agents (`agents\[].id`) whose command to look for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommandDetection {
    /// Exactly one of `preset` and `agentId`: what was asked about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<AgentsDetectParamsPresets>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub state: AgentCommandDetectionState,
}

impl AgentCommandDetection {
    /// The fields without a default. The others have theirs.
    pub fn new(state: AgentCommandDetectionState) -> Self {
        Self {
            preset: None,
            agent_id: None,
            state,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsDetectResult {
    /// The machine that answered: the daemon's `process.platform` and `process.arch`.
    pub host: AgentsDetectResultHost,
    pub commands: Vec<AgentCommandDetection>,
    pub as_of: String,
}

/// The usage limits of the login the agent runs on, as its last session reported them (#1179,
/// protocol 2.73): each window's used share and reset time. Absent until a session reports some
/// (only the Codex app-server driver does, for a ChatGPT login), and once what was reported no
/// longer holds. A snapshot, not a live meter: `observedAt` says when.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentViewUsageLimits {
    pub observed_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub windows: Vec<AgentViewUsageLimitsWindows>,
}

impl AgentViewUsageLimits {
    /// The fields without a default. The others have theirs.
    pub fn new(observed_at: String, windows: Vec<AgentViewUsageLimitsWindows>) -> Self {
        Self {
            observed_at,
            plan: None,
            windows,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentViewUsageLimitsWindows {
    pub name: String,
    pub used_percent: f64,
    pub window_duration_mins: Option<f64>,
    pub resets_at: Option<String>,
}

impl AgentViewUsageLimitsWindows {
    /// The fields without a default. The others have theirs.
    pub fn new(name: String, used_percent: f64) -> Self {
        Self {
            name,
            used_percent,
            window_duration_mins: None,
            resets_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSlotsViewLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_agent_sessions: Option<i64>,
    /// `limits.agentSlotWaitMs`: how long a step may wait for a slot; absent is no deadline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_slot_wait_ms: Option<i64>,
    /// Agent id -> `agents\[].maxSessions`, for agents that set one.
    pub agents: IndexMap<String, i64>,
    /// Host id -> `hosts\[].maxSessions`, for hosts that set one.
    pub hosts: IndexMap<String, i64>,
}

impl SessionSlotsViewLimits {
    /// The fields without a default. The others have theirs.
    pub fn new(agents: IndexMap<String, i64>, hosts: IndexMap<String, i64>) -> Self {
        Self {
            max_agent_sessions: None,
            agent_slot_wait_ms: None,
            agents,
            hosts,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSlotsViewInUse {
    pub total: i64,
    /// Agent id -> open sessions; agents with none are left out.
    pub agents: IndexMap<String, i64>,
    /// Host id -> open sessions; hosts with none are left out.
    pub hosts: IndexMap<String, i64>,
    /// Remote id (`remotes\[].id`) -> slots this daemon holds for sessions delegated there;
    /// remotes with none are left out (#1237, protocol 2.19). Sent only with the experimental flag
    /// `tailnet-hosts` on, and only to a caller that also holds `config.read`; absent otherwise and
    /// from an older daemon, which says nothing rather than zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remotes: Option<IndexMap<String, i64>>,
}

impl SessionSlotsViewInUse {
    /// The fields without a default. The others have theirs.
    pub fn new(total: i64, agents: IndexMap<String, i64>, hosts: IndexMap<String, i64>) -> Self {
        Self {
            total,
            agents,
            hosts,
            remotes: None,
        }
    }
}

orrery_schema::string_enum! {
    /// Presets whose default command to look for. With neither field, every preset.
    pub enum AgentsDetectParamsPresets {
        Claude = "claude",
        Codex = "codex",
        Gemini = "gemini",
        Pi = "pi",
        Copilot = "copilot",
        Cline = "cline",
        Opencode = "opencode",
    }
}

orrery_schema::string_enum! {
    pub enum AgentCommandDetectionState {
        Found = "found",
        Missing = "missing",
        Architecture = "architecture",
        Unavailable = "unavailable",
        Remote = "remote",
    }
}

/// The machine that answered: the daemon's `process.platform` and `process.arch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsDetectResultHost {
    pub platform: String,
    pub arch: String,
}

/// `AgentHealthStateSchema`
pub static AGENT_HEALTH_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 194);
/// `AgentHostTypeSchema`
pub static AGENT_HOST_TYPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 195);
/// `AgentViewSchema`
pub static AGENT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 204);
/// `SessionSlotsViewSchema`
pub static SESSION_SLOTS_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 211);
/// `RemotePoolMemberViewSchema`
pub static REMOTE_POOL_MEMBER_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 212);
/// `RemotePoolViewSchema`
pub static REMOTE_POOL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 214);
/// `SessionSlotsSummarySchema`
pub static SESSION_SLOTS_SUMMARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 215);
/// `AgentsListParamsSchema`
pub static AGENTS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 216);
/// `AgentsListResultSchema`
pub static AGENTS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 221);
/// `AgentsPingParamsSchema`
pub static AGENTS_PING_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 222);
/// `AgentModelViewSchema`
pub static AGENT_MODEL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 223);
/// `AgentsPingResultSchema`
pub static AGENTS_PING_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 226);
/// `AgentsDetectParamsSchema`
pub static AGENTS_DETECT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 233);
/// `AgentCommandDetectionSchema`
pub static AGENT_COMMAND_DETECTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 236);
/// `AgentsDetectResultSchema`
pub static AGENTS_DETECT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 239);
orrery_schema::parsed!(AgentView, AGENT_VIEW_SCHEMA);
orrery_schema::parsed!(SessionSlotsView, SESSION_SLOTS_VIEW_SCHEMA);
orrery_schema::parsed!(RemotePoolMemberView, REMOTE_POOL_MEMBER_VIEW_SCHEMA);
orrery_schema::parsed!(RemotePoolView, REMOTE_POOL_VIEW_SCHEMA);
orrery_schema::parsed!(SessionSlotsSummary, SESSION_SLOTS_SUMMARY_SCHEMA);
orrery_schema::parsed!(AgentsListParams, AGENTS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(AgentsListResult, AGENTS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(AgentsPingParams, AGENTS_PING_PARAMS_SCHEMA);
orrery_schema::parsed!(AgentModelView, AGENT_MODEL_VIEW_SCHEMA);
orrery_schema::parsed!(AgentsPingResult, AGENTS_PING_RESULT_SCHEMA);
orrery_schema::parsed!(AgentsDetectParams, AGENTS_DETECT_PARAMS_SCHEMA);
orrery_schema::parsed!(AgentCommandDetection, AGENT_COMMAND_DETECTION_SCHEMA);
orrery_schema::parsed!(AgentsDetectResult, AGENTS_DETECT_RESULT_SCHEMA);
