//! Generated from packages/protocol/src/judge.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::version::ProtocolVersion;

pub const JUDGE_STATUS_METHOD: &str = "judge.status";

/// The kinds of call a judge may be shown, each its own disclosure grant. `reads` is reads and searches.
pub const JUDGE_KINDS: &[&str] = &[
    "reads",
    "edits",
    "mcpCalls",
    "commands",
    "networkHosts",
    "outsidePaths",
    "plans",
    "elicitations",
    "incomingPrompts",
];

pub const JUDGE_KEY_STATES: &[&str] = &[
    "present",
    "missing",
    "not-found",
    "destination-mismatch",
    "unusable",
    "withheld",
];

/// The type of [`JUDGE_PLATFORM_SINCE`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JudgePlatformSince {
    pub major: i64,
    pub minor: i64,
}

/// The protocol that first carries `platformUnsupported`, and the `protocol` parameter that asks for it (#701).
pub const JUDGE_PLATFORM_SINCE: JudgePlatformSince = JudgePlatformSince { major: 2, minor: 170 };

/// What the judge said about a call before a person was asked (#701), on a permission ask's
/// `context.judge` (`inputs.list`, `inputs.open`). It answers nothing: it is shown with the ask.
/// The verdicts are `PlainRuleVerdict` in `@orrery/agents` plus the lanes' own `changed-since`, the
/// reason codes its fixed `PLAIN_RULE_REASONS`, kept only within their verdict's family
/// (`askJudgeNote`): never model prose. A note this build does not know is not shown.
pub const JUDGE_ASK_VERDICTS: &[&str] = &[
    "covered",
    "not-covered",
    "unsure",
    "unavailable",
    "malformed",
    "timeout",
    "over-budget",
    "injection-suspected",
    "hard-boundary",
    "outside-envelope",
    "changed-since",
];

pub const JUDGE_ASK_REASONS: &[&str] = &[
    "matches-criterion",
    "outside-criterion",
    "excluded-by-criterion",
    "action-ambiguous",
    "criterion-ambiguous",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeStatusParams {
    /// Protocol 2.170: the protocol this client reads the answer in. The answer's schemas are strict, so a field
    /// added later is left out for a client that does not say, or says an earlier one (`judgeStatusForReader`).
    /// A daemon before 2.170 refuses the parameter, so a client sends it only to one from then on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProtocolVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum JudgeConfigStatus {
    None(JudgeConfigStatusNone),
    Invalid(JudgeConfigStatusInvalid),
    Configured(JudgeConfigStatusConfigured),
    Agent(JudgeConfigStatusAgent),
}

impl<'de> Deserialize<'de> for JudgeConfigStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("none") => types::read(value).map(Self::None),
            Some("invalid") => types::read(value).map(Self::Invalid),
            Some("configured") => types::read(value).map(Self::Configured),
            Some("agent") => types::read(value).map(Self::Agent),
            _ => Err(types::unknown_tag("JudgeConfigStatus", "state", &value)),
        }
    }
}

impl JudgeConfigStatus {
    pub fn state(&self) -> &'static str {
        match self {
            Self::None(_) => "none",
            Self::Invalid(_) => "invalid",
            Self::Configured(_) => "configured",
            Self::Agent(_) => "agent",
        }
    }
}

impl From<JudgeConfigStatusNone> for JudgeConfigStatus {
    fn from(value: JudgeConfigStatusNone) -> Self {
        Self::None(value)
    }
}

impl From<JudgeConfigStatusInvalid> for JudgeConfigStatus {
    fn from(value: JudgeConfigStatusInvalid) -> Self {
        Self::Invalid(value)
    }
}

impl From<JudgeConfigStatusConfigured> for JudgeConfigStatus {
    fn from(value: JudgeConfigStatusConfigured) -> Self {
        Self::Configured(value)
    }
}

impl From<JudgeConfigStatusAgent> for JudgeConfigStatus {
    fn from(value: JudgeConfigStatusAgent) -> Self {
        Self::Agent(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeGrantStatus {
    pub kind: JudgeGrantStatusKind,
    /// Whether the configuration turns this kind on (`reads` always is, once a judge is configured).
    pub enabled: bool,
    /// Whether one of the caller's current credentials holds the grant for this kind, as configured now.
    pub granted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum JudgeBudgetStatus {
    Unsupported(JudgeBudgetStatusUnsupported),
    Uninitialized(JudgeBudgetStatusUninitialized),
    Ready(JudgeBudgetStatusReady),
    Refused(JudgeBudgetStatusRefused),
}

impl<'de> Deserialize<'de> for JudgeBudgetStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("unsupported") => types::read(value).map(Self::Unsupported),
            Some("uninitialized") => types::read(value).map(Self::Uninitialized),
            Some("ready") => types::read(value).map(Self::Ready),
            Some("refused") => types::read(value).map(Self::Refused),
            _ => Err(types::unknown_tag("JudgeBudgetStatus", "state", &value)),
        }
    }
}

impl JudgeBudgetStatus {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Unsupported(_) => "unsupported",
            Self::Uninitialized(_) => "uninitialized",
            Self::Ready(_) => "ready",
            Self::Refused(_) => "refused",
        }
    }
}

impl From<JudgeBudgetStatusUnsupported> for JudgeBudgetStatus {
    fn from(value: JudgeBudgetStatusUnsupported) -> Self {
        Self::Unsupported(value)
    }
}

impl From<JudgeBudgetStatusUninitialized> for JudgeBudgetStatus {
    fn from(value: JudgeBudgetStatusUninitialized) -> Self {
        Self::Uninitialized(value)
    }
}

impl From<JudgeBudgetStatusReady> for JudgeBudgetStatus {
    fn from(value: JudgeBudgetStatusReady) -> Self {
        Self::Ready(value)
    }
}

impl From<JudgeBudgetStatusRefused> for JudgeBudgetStatus {
    fn from(value: JudgeBudgetStatusRefused) -> Self {
        Self::Refused(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeStatusResult {
    /// Whether this build hands sessions a judge at all. While false, nothing below is used.
    pub active: bool,
    /// The owner's opt-in, `review.plainRules.enabled: true` in the active configuration. Absent or false, no
    /// session gets a judge whatever else is set up: nothing is sent, and every call goes to a person.
    pub enabled: bool,
    pub config: JudgeConfigStatus,
    /// `token` when the caller's grants were read; `loopback` keeps no grants, so the judge is
    /// unavailable there whatever the rest says.
    pub auth: JudgeStatusResultAuth,
    /// Token mode: the caller's own principal, the one a run it starts is owned by. A grant is
    /// issued to it (`orrery auth issue \<principal> --judge-disclosure ...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    /// One row per kind, `reads` first; empty unless `config.state` is `configured` or `agent`.
    pub grants: Vec<JudgeGrantStatus>,
    pub budget: JudgeBudgetStatus,
}

impl JudgeStatusResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        active: bool,
        enabled: bool,
        config: JudgeConfigStatus,
        auth: JudgeStatusResultAuth,
        grants: Vec<JudgeGrantStatus>,
        budget: JudgeBudgetStatus,
    ) -> Self {
        Self {
            active,
            enabled,
            config,
            auth,
            principal: None,
            grants,
            budget,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgeAskNote {
    pub verdict: JudgeAskNoteVerdict,
    /// The experimental class asked about; absent for a read or search.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<JudgeAskNoteKind>,
    /// A recommendation (edits, commands): the person decides either way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub advisory: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<JudgeAskNoteReasonCode>,
    /// The rule the verdict is about, by its id (`config:N`, `sidecar:N`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
}

impl JudgeAskNote {
    /// The fields without a default. The others have theirs.
    pub fn new(verdict: JudgeAskNoteVerdict) -> Self {
        Self {
            verdict,
            kind: None,
            advisory: false,
            reason_code: None,
            rule_id: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct JudgeConfigStatusNone {}

impl Serialize for JudgeConfigStatusNone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "none")?;
        map.end()
    }
}

impl JudgeConfigStatusNone {
    pub const STATE: &'static str = "none";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct JudgeConfigStatusInvalid {}

impl Serialize for JudgeConfigStatusInvalid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "invalid")?;
        map.end()
    }
}

impl JudgeConfigStatusInvalid {
    pub const STATE: &'static str = "invalid";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JudgeConfigStatusConfigured {
    /// The provider kind, such as `anthropic` or `openai-compatible`.
    pub provider: String,
    /// The exact https destination the judge sends to.
    pub destination: String,
    /// The secret reference that holds the judge's key.
    pub credential: String,
    /// The judge's key, checked on the daemon's own machine from metadata, never read or shown:
    /// - `present`: usable by the judge and set now;
    /// - `missing`: usable, but unset or empty;
    /// - `not-found`: no such reference;
    /// - `destination-mismatch`: the reference is not pinned to this judge's destination;
    /// - `unusable`: the judge cannot use it (a file, another host, or a source another pinned
    /// reference shares);
    /// - `withheld`: the caller may not see this reference (`secrets.read` and a grant naming it).
    pub key: JudgeConfigStatusConfiguredKey,
}

impl Serialize for JudgeConfigStatusConfigured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "configured")?;
        map.serialize_entry("provider", &self.provider)?;
        map.serialize_entry("destination", &self.destination)?;
        map.serialize_entry("credential", &self.credential)?;
        map.serialize_entry("key", &self.key)?;
        map.end()
    }
}

impl JudgeConfigStatusConfigured {
    pub const STATE: &'static str = "configured";
}

orrery_schema::string_enum! {
    /// The judge's key, checked on the daemon's own machine from metadata, never read or shown:
    /// - `present`: usable by the judge and set now;
    /// - `missing`: usable, but unset or empty;
    /// - `not-found`: no such reference;
    /// - `destination-mismatch`: the reference is not pinned to this judge's destination;
    /// - `unusable`: the judge cannot use it (a file, another host, or a source another pinned
    /// reference shares);
    /// - `withheld`: the caller may not see this reference (`secrets.read` and a grant naming it).
    pub enum JudgeConfigStatusConfiguredKey {
        Present = "present",
        Missing = "missing",
        NotFound = "not-found",
        DestinationMismatch = "destination-mismatch",
        Unusable = "unusable",
        Withheld = "withheld",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgeConfigStatusAgent {
    pub route: JudgeConfigStatusAgentRoute,
    /// The agent's id.
    pub agent: String,
    /// Absent when the agent chooses it.
    pub model: Option<String>,
    /// Whether the route's experimental feature is on in this daemon; always true for `acp`, which has none.
    pub route_on: bool,
    /// Present when Orrery does not start this route's agents on the daemon's machine (protocol 2.170, `judgeStatusForReader`).
    #[serde(default)]
    pub platform_unsupported: bool,
    /// Whether its yes may allow a read or search. Otherwise it only advises, on every kind of call.
    pub may_allow_reads: bool,
}

impl Serialize for JudgeConfigStatusAgent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "agent")?;
        map.serialize_entry("route", &self.route)?;
        map.serialize_entry("agent", &self.agent)?;
        if let Some(value) = &self.model {
            map.serialize_entry("model", value)?;
        }
        map.serialize_entry("routeOn", &self.route_on)?;
        if self.platform_unsupported {
            map.serialize_entry("platformUnsupported", &true)?;
        }
        map.serialize_entry("mayAllowReads", &self.may_allow_reads)?;
        map.end()
    }
}

impl JudgeConfigStatusAgent {
    pub const STATE: &'static str = "agent";
}

impl JudgeConfigStatusAgent {
    /// The fields without a default. The others have theirs.
    pub fn new(route: JudgeConfigStatusAgentRoute, agent: String, route_on: bool, may_allow_reads: bool) -> Self {
        Self {
            route,
            agent,
            model: None,
            route_on,
            platform_unsupported: false,
            may_allow_reads,
        }
    }
}

orrery_schema::string_enum! {
    pub enum JudgeConfigStatusAgentRoute {
        ClaudeAgentSdk = "claude-agent-sdk",
        CodexAppServer = "codex-app-server",
        Acp = "acp",
    }
}

orrery_schema::string_enum! {
    pub enum JudgeGrantStatusKind {
        Reads = "reads",
        Edits = "edits",
        McpCalls = "mcpCalls",
        Commands = "commands",
        NetworkHosts = "networkHosts",
        OutsidePaths = "outsidePaths",
        Plans = "plans",
        Elicitations = "elicitations",
        IncomingPrompts = "incomingPrompts",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JudgeBudgetStatusUnsupported {
    pub reason: JudgeBudgetStatusUnsupportedReason,
}

impl Serialize for JudgeBudgetStatusUnsupported {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unsupported")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl JudgeBudgetStatusUnsupported {
    pub const STATE: &'static str = "unsupported";
}

orrery_schema::string_enum! {
    pub enum JudgeBudgetStatusUnsupportedReason {
        Platform = "platform",
        Workspace = "workspace",
        Store = "store",
        Anchor = "anchor",
        NotSeparate = "not-separate",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct JudgeBudgetStatusUninitialized {}

impl Serialize for JudgeBudgetStatusUninitialized {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "uninitialized")?;
        map.end()
    }
}

impl JudgeBudgetStatusUninitialized {
    pub const STATE: &'static str = "uninitialized";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgeBudgetStatusReady {
    pub first_day_spent: bool,
}

impl Serialize for JudgeBudgetStatusReady {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ready")?;
        map.serialize_entry("firstDaySpent", &self.first_day_spent)?;
        map.end()
    }
}

impl JudgeBudgetStatusReady {
    pub const STATE: &'static str = "ready";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct JudgeBudgetStatusRefused {}

impl Serialize for JudgeBudgetStatusRefused {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "refused")?;
        map.end()
    }
}

impl JudgeBudgetStatusRefused {
    pub const STATE: &'static str = "refused";
}

orrery_schema::string_enum! {
    /// `token` when the caller's grants were read; `loopback` keeps no grants, so the judge is
    /// unavailable there whatever the rest says.
    pub enum JudgeStatusResultAuth {
        Token = "token",
        Loopback = "loopback",
    }
}

orrery_schema::string_enum! {
    pub enum JudgeAskNoteVerdict {
        Covered = "covered",
        NotCovered = "not-covered",
        Unsure = "unsure",
        Unavailable = "unavailable",
        Malformed = "malformed",
        Timeout = "timeout",
        OverBudget = "over-budget",
        InjectionSuspected = "injection-suspected",
        HardBoundary = "hard-boundary",
        OutsideEnvelope = "outside-envelope",
        ChangedSince = "changed-since",
    }
}

orrery_schema::string_enum! {
    /// The experimental class asked about; absent for a read or search.
    pub enum JudgeAskNoteKind {
        Edit = "edit",
        Mcp = "mcp",
        Command = "command",
        Network = "network",
        OutsidePath = "outsidePath",
        Plan = "plan",
        Elicitation = "elicitation",
        Prompt = "prompt",
    }
}

orrery_schema::string_enum! {
    pub enum JudgeAskNoteReasonCode {
        MatchesCriterion = "matches-criterion",
        OutsideCriterion = "outside-criterion",
        ExcludedByCriterion = "excluded-by-criterion",
        ActionAmbiguous = "action-ambiguous",
        CriterionAmbiguous = "criterion-ambiguous",
    }
}

/// `JudgeStatusParamsSchema`
pub static JUDGE_STATUS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1901);
/// `JudgeConfigStatusSchema`
pub static JUDGE_CONFIG_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1911);
/// `JudgeGrantStatusSchema`
pub static JUDGE_GRANT_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1913);
/// `JudgeBudgetStatusSchema`
pub static JUDGE_BUDGET_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1922);
/// `JudgeStatusResultSchema`
pub static JUDGE_STATUS_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1925);
/// `JudgeAskNoteSchema`
pub static JUDGE_ASK_NOTE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1931);
orrery_schema::parsed!(JudgeStatusParams, JUDGE_STATUS_PARAMS_SCHEMA);
orrery_schema::parsed!(JudgeConfigStatus, JUDGE_CONFIG_STATUS_SCHEMA);
orrery_schema::parsed!(JudgeGrantStatus, JUDGE_GRANT_STATUS_SCHEMA);
orrery_schema::parsed!(JudgeBudgetStatus, JUDGE_BUDGET_STATUS_SCHEMA);
orrery_schema::parsed!(JudgeStatusResult, JUDGE_STATUS_RESULT_SCHEMA);
orrery_schema::parsed!(JudgeAskNote, JUDGE_ASK_NOTE_SCHEMA);
