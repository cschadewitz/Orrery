//! Generated from packages/protocol/src/mobile.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::status::DisplayStatus;

/// The workstream's experimental flag (packages/core/src/features.ts).
pub const MOBILE_COMPANION_FLAG: &str = "mobile-companion";

/// The packet schema major this build reads and writes. A change of mandatory meaning bumps it.
pub const MOBILE_SCHEMA_MAJOR: i64 = 1;

/// The packet schema minor this build writes. Minor 1 (protocol 2.124) adds the session's optional
/// `policy` and the `commands` capability; a minor 0 reader drops the one and ignores the other,
/// so it stays a correct read-only client of a daemon that serves commands.
pub const MOBILE_SCHEMA_MINOR: i64 = 1;

/// The daemon protocol major a session must report.
pub const MOBILE_PROTOCOL_MAJOR: i64 = 2;

/// Rows in a page when the caller names no `limit`.
pub const MOBILE_PAGE_SIZE: i64 = 50;

/// Rows in any one list: a page, a run's steps, a run's artifact references.
pub const MOBILE_MAX_PAGE_SIZE: i64 = 100;

/// UTF-8 bytes of artifact text in one packet.
pub const MOBILE_TEXT_BYTES: i64 = 16_384;

/// Bytes of one decoded reply or frame, capped before parsing.
pub const MOBILE_PACKET_BYTES: i64 = 262_144;

/// Nesting of one body: the outermost value is depth 0, and nothing may sit deeper than this.
pub const MOBILE_MAX_DEPTH: i64 = 16;

/// Unicode code points (not UTF-16 units, not graphemes) in an id or an opaque revision.
pub const MOBILE_ID_LENGTH: i64 = 512;

/// Unicode code points in a run title or an attention summary.
pub const MOBILE_SUMMARY_LENGTH: i64 = 500;

/// Unicode code points in an opaque page cursor.
pub const MOBILE_CURSOR_LENGTH: i64 = 2_048;

/// Unicode code points in a capability, an attention source or an invalidation reason.
pub const MOBILE_NAME_LENGTH: i64 = 80;

/// Capabilities one session may list.
pub const MOBILE_MAX_CAPABILITIES: i64 = 32;

/// The notification a watching phone receives. It names what to reread and carries no content.
pub const MOBILE_INVALIDATED: &str = "mobile.invalidated";

pub const MOBILE_SESSION_METHOD: &str = "mobile.session";

pub const MOBILE_RUNS_METHOD: &str = "mobile.runs";

pub const MOBILE_RUN_METHOD: &str = "mobile.run";

pub const MOBILE_ATTENTION_METHOD: &str = "mobile.attention";

pub const MOBILE_ARTIFACT_METHOD: &str = "mobile.artifact";

/// The read methods (protocol 2.121). Each needs a device credential holding `mobile.read`.
pub const MOBILE_READ_METHODS: &[&str] = &[
    "mobile.session",
    "mobile.runs",
    "mobile.run",
    "mobile.attention",
    "mobile.artifact",
];

/// Start this connection's `mobile.invalidated` feed (protocol 2.122). Only over `/socket`: the
/// feed's lifetime is the connection's.
pub const MOBILE_WATCH_METHOD: &str = "mobile.watch";

/// Renew the device credential against a signature by the enrolled device key (protocol 2.122).
pub const MOBILE_RENEW_METHOD: &str = "mobile.renew";

/// Every `mobile.*` method a device holding `mobile.read` may call: the reads, the feed, renewal
/// and, as of protocol 2.124, the command methods ({@link MOBILE_COMMAND_METHODS}), which further
/// need the enrollment's `commands` policy.
pub const MOBILE_METHODS: &[&str] = &[
    "mobile.session",
    "mobile.runs",
    "mobile.run",
    "mobile.attention",
    "mobile.artifact",
    "mobile.watch",
    "mobile.renew",
    "mobile.catalog",
    "mobile.commandPrepare",
    "mobile.commandSubmit",
    "mobile.commandGet",
];

/// What one enrollment may ask of the daemon (protocol 2.122). Each is a token bucket of that
/// size that refills evenly over a minute, kept in memory, so a restart forgets them. Past one,
/// a call answers `MOBILE_RATE_LIMITED`. An artifact read is also a read and spends one of each.
/// `mobile.watch` is a read; `mobile.renew` has its own, smaller allowance.
pub const MOBILE_READS_PER_MINUTE: i64 = 120;

pub const MOBILE_ARTIFACT_READS_PER_MINUTE: i64 = 20;

pub const MOBILE_RENEWALS_PER_MINUTE: i64 = 6;

/// At most one `mobile.invalidated` for one collection and run in this many milliseconds.
pub const MOBILE_INVALIDATION_INTERVAL_MS: i64 = 1_000;

/// How long a renewal challenge can be answered. One answer each.
pub const MOBILE_RENEW_NONCE_TTL_SECONDS: i64 = 60;

/// The type of [`MOBILE_CLOSE_CODES`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MobileCloseCodes {
    pub auth_invalid: i64,
    pub forbidden: i64,
    pub superseded: i64,
}

/// Why the daemon closed a device's socket, as the WebSocket close code. `4401` is the one every
/// credential gets when it is revoked or expires (pair again, or use the renewed credential);
/// `4403` says this device may no longer read; `4409` says a newer socket of the same enrollment
/// replaced this one, which holds one socket at a time.
pub const MOBILE_CLOSE_CODES: MobileCloseCodes = MobileCloseCodes {
    auth_invalid: 4_401,
    forbidden: 4_403,
    superseded: 4_409,
};

/// How much of a bounded collection a packet holds. Never inferred from a row count.
pub const MOBILE_COMPLETENESS: &[&str] = &["complete", "truncated", "omitted"];

/// The attention sources this build renders in full. Any other value renders generically.
pub const MOBILE_ATTENTION_SOURCES: &[&str] = &["gate", "permission", "failure"];

/// Phone gates (protocol 2.172, #476): the shapes a phone may answer. Open: a `shape` this build
/// does not know decodes, and the phone treats the gate as answered on the desktop.
pub const MOBILE_PHONE_GATE_SHAPES: &[&str] = &["continue-or-stop"];

/// Unicode code points in a phone gate's step name: its gate node's id, as its author wrote it.
pub const MOBILE_PHONE_GATE_STEP_NAME_LENGTH: i64 = 80;

/// The type of [`MOBILE_PHONE_GATE_WORDS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MobilePhoneGateWords {
    pub question: &'static str,
    pub r#continue: &'static str,
    pub stop: &'static str,
}

/// The words a phone shows for a `continue-or-stop` gate, and nothing else: Orrery's, never the
/// workflow author's. `{workflowId}` and `{stepName}` are filled from {@link MobilePhoneGate}; how
/// long it has waited comes from the item's `openedAt`.
pub const MOBILE_PHONE_GATE_WORDS: MobilePhoneGateWords = MobilePhoneGateWords {
    question: "Let {workflowId} continue past {stepName}?",
    r#continue: "Continue",
    stop: "Stop the run",
};

pub const MOBILE_PACKET_KINDS: &[&str] = &["session", "runs", "attention", "artifact"];

/// The capability a session lists when its enrollment may send commands (schema minor 1, protocol
/// 2.124): the owner set the `commands` policy and this daemon serves the command methods. It is
/// kept apart from {@link MOBILE_CAPABILITIES}, the read capabilities, because a read-only session
/// never lists it.
pub const MOBILE_COMMANDS_CAPABILITY: &str = "commands";

pub const MOBILE_CATALOG_METHOD: &str = "mobile.catalog";

pub const MOBILE_COMMAND_PREPARE_METHOD: &str = "mobile.commandPrepare";

pub const MOBILE_COMMAND_SUBMIT_METHOD: &str = "mobile.commandSubmit";

pub const MOBILE_COMMAND_GET_METHOD: &str = "mobile.commandGet";

/// What the `commands` capability enables. Each needs a device whose policy is `commands`.
pub const MOBILE_COMMAND_METHODS: &[&str] = &[
    "mobile.catalog",
    "mobile.commandPrepare",
    "mobile.commandSubmit",
    "mobile.commandGet",
];

/// The command kinds this build knows. `answer` answers a durable workflow gate (never a live ask,
/// which an agent's turn holds open); `cancel` cancels a run. `launch` (start a workflow the
/// owner pinned) keeps its name and shape, but no daemon serves it: it is never in a catalog, and
/// a preparation or submission of it is refused `not-available`, until a launch has an explicit
/// least-privilege runtime authority bound to its enrollment and workflow. A device credential
/// holds none, and a run must not execute under a credential borrowed from its person. A catalog
/// names kinds as open names, and a client ignores one it does not know.
pub const MOBILE_COMMAND_KINDS: &[&str] = &["answer", "cancel", "launch"];

/// Kinds named for later and refused now. `coordinator.ask` is free text from a phone to a
/// coordinator agent: a new input channel that needs its own review before anything serves it.
pub const MOBILE_RESERVED_COMMAND_KINDS: &[&str] = &["coordinator.ask"];

/// One enrollment's allowance per minute: preparations, and submissions (protocol 2.124).
pub const MOBILE_COMMAND_PREPARES_PER_MINUTE: i64 = 30;

pub const MOBILE_COMMANDS_PER_MINUTE: i64 = 10;

/// How long a prepared presentation's nonce can be signed and submitted. One submission each.
pub const MOBILE_COMMAND_NONCE_TTL_SECONDS: i64 = 120;

/// Why a command was refused, as `details.reason` of `MOBILE_COMMAND_REFUSED` (whose `details` is
/// exactly `{ retryable: false, reason }`), or as a presentation's `blocked`. Fixed words: safe to
/// log and to show, and never the text that was refused.
///
/// - `kind-unknown`: not a kind this daemon serves. `kind-reserved`: a kind named for later.
/// - `not-in-catalog`: the enrollment's catalog does not list it (reserved for a pinned launch).
/// - `not-available`: the target cannot take this command now (answered, ended, a live ask, an
/// option the gate does not offer, a decision that needs the desktop), or the kind is known and
/// not served by this daemon (`launch`).
/// - `evidence-incomplete`: what the decision rests on is omitted or truncated, so it cannot be
/// confirmed from the phone.
/// - `stale`: the target changed since it was presented. Prepare again and confirm again.
/// - `nonce`: no live presentation for this revision: never prepared, expired or already used.
/// - `signature`: the confirmation key did not sign these exact command bytes.
/// - `conflict`: this `commandId` was used for a different command.
pub const MOBILE_COMMAND_REFUSALS: &[&str] = &[
    "kind-unknown",
    "kind-reserved",
    "not-in-catalog",
    "not-available",
    "evidence-incomplete",
    "stale",
    "nonce",
    "signature",
    "conflict",
];

/// The one message `MOBILE_COMMAND_REFUSED` carries.
pub const MOBILE_COMMAND_REFUSED_MESSAGE: &str = "the command was refused";

/// What a command came to. `recorded` (an answer), `cancelled` (the run's `run.cancelled` is this
/// command's), `requested` (a cancel the run has not confirmed yet), `ended` (it had ended by
/// itself) and `unknown` (a retried cancel whose interrupted first attempt the run's log cannot
/// account for: the run ended without this command's marker, and nothing was cancelled again) are
/// #474's. `admitted` and `not-admitted` are reserved for `launch`.
pub const MOBILE_COMMAND_OUTCOMES: &[&str] = &[
    "recorded",
    "cancelled",
    "requested",
    "ended",
    "unknown",
    "admitted",
    "not-admitted",
];

/// Why a body, a packet or a notification was refused. Fixed words: safe to log and to show.
pub const MOBILE_REJECT_REASONS: &[&str] = &[
    "too-large",
    "invalid-utf8",
    "invalid-json",
    "duplicate-key",
    "nonfinite-number",
    "too-deep",
    "schema-major",
    "unknown-kind",
    "unexpected-kind",
    "protocol-major",
    "text-too-large",
    "invalid",
];

/// The statuses a run or step in a packet may carry: the eight in `status.ts`, never a ninth.
pub const MOBILE_RUN_STATUSES: &[&str] = &[
    "running",
    "waiting",
    "succeeded",
    "failed",
    "cancelled",
    "blocked",
    "held",
    "stale",
];

/// Who a packet was produced for. The phone compares it with its enrollment before rendering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileContext {
    pub workspace_id: String,
    /// The daemon boot. A change resets cursors and live asks.
    pub instance_id: String,
    pub principal_id: String,
    pub enrollment_id: String,
    pub policy_revision: String,
}

orrery_schema::string_enum! {
    pub enum MobileCompleteness {
        Complete = "complete",
        Truncated = "truncated",
        Omitted = "omitted",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSessionData {
    pub protocol: MobileSessionDataProtocol,
    /// The enrollment's policy as the owner set it (schema minor 1, protocol 2.124). `mode` is an
    /// open name: `read-only` or `commands` today, and one this build does not know enables nothing.
    /// Commands are callable only when the session also lists the `commands` capability.
    pub policy: Option<MobileSessionDataPolicy>,
    pub visibility: MobileSessionDataVisibility,
    /// Open names. One this build does not know enables nothing.
    pub capabilities: Vec<String>,
    pub credential_expires_at: String,
    pub limits: MobileSessionDataLimits,
}

impl Serialize for MobileSessionData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("protocol", &self.protocol)?;
        map.serialize_entry("mode", "read-only")?;
        if let Some(value) = &self.policy {
            map.serialize_entry("policy", value)?;
        }
        map.serialize_entry("visibility", &self.visibility)?;
        map.serialize_entry("capabilities", &self.capabilities)?;
        map.serialize_entry("credentialExpiresAt", &self.credential_expires_at)?;
        map.serialize_entry("limits", &self.limits)?;
        map.end()
    }
}

impl MobileSessionData {
    pub const MODE: &'static str = "read-only";
}

impl MobileSessionData {
    /// The fields without a default. The others have theirs.
    pub fn new(
        protocol: MobileSessionDataProtocol,
        visibility: MobileSessionDataVisibility,
        capabilities: Vec<String>,
        credential_expires_at: String,
        limits: MobileSessionDataLimits,
    ) -> Self {
        Self {
            protocol,
            policy: None,
            visibility,
            capabilities,
            credential_expires_at,
            limits,
        }
    }
}

/// What a phone names a file by (protocol 2.198): these two kinds of `FileRef` and no other. Listed
/// here on purpose, not taken from `FileRefSchema`, so that a kind added there does not reach phones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobileFileRef {
    Artifact(MobileFileRefArtifact),
    Media(MobileFileRefMedia),
}

impl<'de> Deserialize<'de> for MobileFileRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("artifact") => types::read(value).map(Self::Artifact),
            Some("media") => types::read(value).map(Self::Media),
            _ => Err(types::unknown_tag("MobileFileRef", "kind", &value)),
        }
    }
}

impl MobileFileRef {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Artifact(_) => "artifact",
            Self::Media(_) => "media",
        }
    }
}

impl From<MobileFileRefArtifact> for MobileFileRef {
    fn from(value: MobileFileRefArtifact) -> Self {
        Self::Artifact(value)
    }
}

impl From<MobileFileRefMedia> for MobileFileRef {
    fn from(value: MobileFileRefMedia) -> Self {
        Self::Media(value)
    }
}

/// One file in a list: a name, never bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFileItem {
    pub r#ref: MobileFileRef,
    /// The step that made it.
    pub step_run_id: String,
    /// A file name without folders, protected values replaced. Untrusted text.
    pub name: String,
    /// What the producer said. `mobile.fileStat` answers the one the daemon checked.
    pub media_type: String,
    pub size: i64,
}

/// The files that belong to a run or to an attention item (protocol 2.198). Absent when the daemon
/// does not list files there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileFiles {
    pub completeness: MobileCompleteness,
    pub items: Vec<MobileFileItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRun {
    pub run_id: String,
    pub workflow_id: String,
    pub status: DisplayStatus,
    /// The public projection of the run's title, never a launch variable or a prompt.
    pub title: String,
    pub updated_at: String,
    /// This run's own event position. Never compared with another run's.
    pub observed_seq: i64,
    pub steps: Vec<MobileRunSteps>,
    pub artifacts: Vec<MobileRunArtifacts>,
    pub detail_completeness: MobileRunDetailCompleteness,
    /// In `mobile.run`: what its steps made, oldest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<MobileFiles>,
}

impl MobileRun {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        run_id: String,
        workflow_id: String,
        status: DisplayStatus,
        title: String,
        updated_at: String,
        observed_seq: i64,
        steps: Vec<MobileRunSteps>,
        artifacts: Vec<MobileRunArtifacts>,
        detail_completeness: MobileRunDetailCompleteness,
    ) -> Self {
        Self {
            run_id,
            workflow_id,
            status,
            title,
            updated_at,
            observed_seq,
            steps,
            artifacts,
            detail_completeness,
            files: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRunsData {
    pub items: Vec<MobileRun>,
    pub next_cursor: Option<String>,
    /// About the page of runs only; each run says how complete its own detail is.
    pub truncated: bool,
    /// The page no longer continues the one before it: drop the cursors and read page one.
    pub restart_required: bool,
}

impl MobileRunsData {
    /// The fields without a default. The others have theirs.
    pub fn new(items: Vec<MobileRun>, truncated: bool, restart_required: bool) -> Self {
        Self {
            items,
            next_cursor: None,
            truncated,
            restart_required,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AttentionLifetime {
        Durable = "durable",
        Live = "live",
    }
}

orrery_schema::string_enum! {
    pub enum AttentionState {
        Pending = "pending",
        Answered = "answered",
        Expired = "expired",
    }
}

/// A gate a phone may answer (protocol 2.172): its workflow marked it `phone: continue-or-stop`,
/// the daemon verified from the graph the run pinned that `continueOptionId` routes past the gate
/// and `stopOptionId` to an `end` that stops the run, and this device may answer it (its policy is
/// `commands`, it holds the command grant and a confirmation key, and the run is in its scope).
/// Absent on every other gate, and on every gate for any other device: the phone then says to
/// answer on the desktop. No question, label or prompt text is ever in it. A phone detects the
/// feature by this member alone, never by the protocol minor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePhoneGate {
    /// An open name: one this build does not know ({@link MOBILE_PHONE_GATE_SHAPES}) enables nothing.
    pub shape: String,
    /// The run's root workflow id.
    pub workflow_id: String,
    pub step_name: String,
    pub continue_option_id: String,
    pub stop_option_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileAttentionItem {
    pub source: MobileAttentionItemSource,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    /// A human-input id, not a Request id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub lifetime: AttentionLifetime,
    pub state: AttentionState,
    pub summary: String,
    pub opened_at: String,
    pub owner: MobileAttentionItemOwner,
    pub evidence: MobileAttentionItemEvidence,
    /// For a gate, its evidence as files. For a live permission ask, what the asking step made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<MobileFiles>,
    /// A `gate` this device may answer from the phone (protocol 2.172). Absent: answer on the desktop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_gate: Option<MobilePhoneGate>,
}

impl MobileAttentionItem {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: MobileAttentionItemSource,
        run_id: String,
        lifetime: AttentionLifetime,
        state: AttentionState,
        summary: String,
        opened_at: String,
        owner: MobileAttentionItemOwner,
        evidence: MobileAttentionItemEvidence,
    ) -> Self {
        Self {
            source,
            run_id,
            step_run_id: None,
            request_id: None,
            lifetime,
            state,
            summary,
            opened_at,
            owner,
            evidence,
            files: None,
            phone_gate: None,
        }
    }
}

/// What is kept of an item whose `source` this build does not know: enough to place a row that
/// says whether something is waiting on the desktop (or was answered, or expired), and nothing
/// whose meaning that source defines. `state` and `lifetime` are common to every source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileGenericAttentionItem {
    pub source: String,
    pub run_id: String,
    pub lifetime: AttentionLifetime,
    pub state: AttentionState,
    pub opened_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileAttentionData {
    pub items: Vec<MobileAttentionDataItems>,
    /// The daemon's one count of what waits on a person. Never tallied from `items`.
    pub waiting: i64,
    pub next_cursor: Option<String>,
    pub truncated: bool,
}

impl MobileAttentionData {
    /// The fields without a default. The others have theirs.
    pub fn new(items: Vec<MobileAttentionDataItems>, waiting: i64, truncated: bool) -> Self {
        Self {
            items,
            waiting,
            next_cursor: None,
            truncated,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileArtifactData {
    pub run_id: String,
    pub step_run_id: String,
    pub artifact_id: String,
    pub revision: String,
    pub media_type: String,
    pub state: MobileArtifactDataState,
    /// Inert text. Markup and links in it are shown as written, never rendered or followed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub truncated: bool,
}

impl MobileArtifactData {
    /// The fields without a default. The others have theirs.
    pub fn new(
        run_id: String,
        step_run_id: String,
        artifact_id: String,
        revision: String,
        media_type: String,
        state: MobileArtifactDataState,
        truncated: bool,
    ) -> Self {
        Self {
            run_id,
            step_run_id,
            artifact_id,
            revision,
            media_type,
            state,
            text: None,
            truncated,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSessionPacket {
    pub schema: MobileSessionPacketSchema,
    pub context: MobileContext,
    pub as_of: String,
    pub revision: String,
    pub data: MobileSessionData,
}

impl Serialize for MobileSessionPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "session")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl MobileSessionPacket {
    pub const KIND: &'static str = "session";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRunsPacket {
    pub schema: MobileRunsPacketSchema,
    pub context: MobileContext,
    pub as_of: String,
    pub revision: String,
    pub data: MobileRunsData,
}

impl Serialize for MobileRunsPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "runs")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl MobileRunsPacket {
    pub const KIND: &'static str = "runs";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileAttentionPacket {
    pub schema: MobileAttentionPacketSchema,
    pub context: MobileContext,
    pub as_of: String,
    pub revision: String,
    pub data: MobileAttentionData,
}

impl Serialize for MobileAttentionPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "attention")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl MobileAttentionPacket {
    pub const KIND: &'static str = "attention";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileArtifactPacket {
    pub schema: MobileArtifactPacketSchema,
    pub context: MobileContext,
    pub as_of: String,
    pub revision: String,
    pub data: MobileArtifactData,
}

impl Serialize for MobileArtifactPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "artifact")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl MobileArtifactPacket {
    pub const KIND: &'static str = "artifact";
}

/// The parameters of the read methods. Strict: a member the method does not name is refused.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileSessionParams {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileRunsParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<DisplayStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRunParams {
    pub run_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileAttentionParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileArtifactParams {
    pub run_id: String,
    pub artifact_id: String,
}

/// `mobile.invalidated`: reread `collection`, or one run of it. `seq` is that run's source event
/// position, not a projection revision and not a cursor across runs, so it comes only with a
/// `runId`. A `runId` narrows `runs` or `attention` only; `session` is reread whole. An absent
/// member is left out; `null` is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileInvalidatedParams {
    pub collection: MobileInvalidatedParamsCollection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    /// A sanitized word for logs and tests (`changed`, `live-expired`, `policy`). Never shown. A
    /// 2.122 daemon sends no `overflow`: what overflows its intake was never checked for the
    /// device, so it is dropped without a frame.
    pub reason: String,
}

impl MobileInvalidatedParams {
    /// The fields without a default. The others have theirs.
    pub fn new(collection: MobileInvalidatedParamsCollection, reason: String) -> Self {
        Self {
            collection,
            run_id: None,
            seq: None,
            reason,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileWatchParams {}

/// `mobile.watch` answers once the feed is attached: a change made after this answer is followed
/// by a `mobile.invalidated`, so a client watches first and reads its snapshot second. `instanceId`
/// is this boot of the daemon, the same one every packet's `context` names. A second call on the
/// same connection answers the same and starts nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileWatchResult {
    pub instance_id: String,
}

/// Without `proof`: ask for a challenge. With it: answer the challenge last given.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileRenewParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
}

/// `mobile.renew`. First a challenge, then, against the device key's signature over
/// {@link mobileRenewProofMessage}, a new credential good for another
/// `DEVICE_CREDENTIAL_TTL_DAYS` days. The credential that asked is revoked by the same step, and
/// its sockets close: the device reconnects with the new token. The bearer token alone, without
/// the key, renews nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobileRenewResult {
    Challenge(MobileRenewResultChallenge),
    Renewed(MobileRenewResultRenewed),
}

impl<'de> Deserialize<'de> for MobileRenewResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("challenge") => types::read(value).map(Self::Challenge),
            Some("renewed") => types::read(value).map(Self::Renewed),
            _ => Err(types::unknown_tag("MobileRenewResult", "state", &value)),
        }
    }
}

impl MobileRenewResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Challenge(_) => "challenge",
            Self::Renewed(_) => "renewed",
        }
    }
}

impl From<MobileRenewResultChallenge> for MobileRenewResult {
    fn from(value: MobileRenewResultChallenge) -> Self {
        Self::Challenge(value)
    }
}

impl From<MobileRenewResultRenewed> for MobileRenewResult {
    fn from(value: MobileRenewResultRenewed) -> Self {
        Self::Renewed(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileCatalogParams {}

/// `mobile.catalog`: what this enrollment may send now. `commands` lists the kinds (open names);
/// `answer` covers durable gates only. `launch` is reserved for the owner's pinned workflow list
/// and is empty while no daemon serves the `launch` kind. Changes with `policyRevision`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCatalogResult {
    pub policy_revision: String,
    pub commands: Vec<MobileCatalogResultCommands>,
    pub launch: Vec<MobileCatalogResultLaunch>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileCommandPrepareParams {
    pub kind: String,
    pub target: IndexMap<String, String>,
    pub payload: IndexMap<String, String>,
}

/// `mobile.commandPrepare`: what this command would do, as the daemon sees it now. Read-only: it
/// changes no run. `presentationRevision` names exactly this presentation; `nonce` is what the
/// confirmation key signs with it, once, before `expiresAt`. Both are present exactly when the
/// command is `actionable`; otherwise `blocked` says why and nothing can be submitted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandPresentation {
    pub kind: String,
    pub target: IndexMap<String, String>,
    pub payload: IndexMap<String, String>,
    pub consequence: MobileCommandPresentationConsequence,
    pub evidence: MobileCommandPresentationEvidence,
    /// The option ids an `answer`'s gate offers. Ids only: an option's label stays on the desktop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    /// The phone gate this `answer` confirms (protocol 2.172), with an actionable presentation
    /// only. The confirmation repeats {@link mobilePhoneGateQuestion} for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_gate: Option<MobilePhoneGate>,
    pub actionable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<MobileCommandPresentationBlocked>,
    pub presentation_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub policy_revision: String,
    pub as_of: String,
}

impl MobileCommandPresentation {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        kind: String,
        target: IndexMap<String, String>,
        payload: IndexMap<String, String>,
        consequence: MobileCommandPresentationConsequence,
        evidence: MobileCommandPresentationEvidence,
        actionable: bool,
        presentation_revision: String,
        policy_revision: String,
        as_of: String,
    ) -> Self {
        Self {
            kind,
            target,
            payload,
            consequence,
            evidence,
            options: None,
            phone_gate: None,
            actionable,
            blocked: None,
            presentation_revision,
            nonce: None,
            expires_at: None,
            policy_revision,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandSubmitParams {
    pub command_id: String,
    pub kind: String,
    pub target: IndexMap<String, String>,
    pub presentation_revision: String,
    pub payload: IndexMap<String, String>,
    /// The confirmation key's ECDSA P-256 SHA-256 signature (DER, base64) over {@link mobileCommandSigningMessage}.
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandGetParams {
    pub command_id: String,
}

/// Who a command was recorded for: the human principal, through which enrollment, from a phone.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandAttribution {
    pub principal_id: String,
    pub enrollment_id: String,
}

impl Serialize for MobileCommandAttribution {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.serialize_entry("enrollmentId", &self.enrollment_id)?;
        map.serialize_entry("via", "mobile")?;
        map.end()
    }
}

impl MobileCommandAttribution {
    pub const VIA: &'static str = "mobile";
}

/// A command's receipt: the answer to `mobile.commandSubmit` (never `absent`) and to
/// `mobile.commandGet`. `in-progress` is "outcome unknown": ask `mobile.commandGet` again, and
/// never send the intent again under another `commandId`. `absent` is a fact about now only: the
/// daemon has no command with that id from this enrollment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobileCommandReceipt {
    Absent(MobileCommandReceiptAbsent),
    InProgress(MobileCommandReceiptInProgress),
    Resolved(MobileCommandReceiptResolved),
}

impl<'de> Deserialize<'de> for MobileCommandReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("absent") => types::read(value).map(Self::Absent),
            Some("in-progress") => types::read(value).map(Self::InProgress),
            Some("resolved") => types::read(value).map(Self::Resolved),
            _ => Err(types::unknown_tag("MobileCommandReceipt", "state", &value)),
        }
    }
}

impl MobileCommandReceipt {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Absent(_) => "absent",
            Self::InProgress(_) => "in-progress",
            Self::Resolved(_) => "resolved",
        }
    }

    pub fn command_id(&self) -> &str {
        match self {
            Self::Absent(inner) => &inner.command_id,
            Self::InProgress(inner) => &inner.command_id,
            Self::Resolved(inner) => &inner.command_id,
        }
    }

    pub fn as_of(&self) -> &str {
        match self {
            Self::Absent(inner) => &inner.as_of,
            Self::InProgress(inner) => &inner.as_of,
            Self::Resolved(inner) => &inner.as_of,
        }
    }
}

impl From<MobileCommandReceiptAbsent> for MobileCommandReceipt {
    fn from(value: MobileCommandReceiptAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<MobileCommandReceiptInProgress> for MobileCommandReceipt {
    fn from(value: MobileCommandReceiptInProgress) -> Self {
        Self::InProgress(value)
    }
}

impl From<MobileCommandReceiptResolved> for MobileCommandReceipt {
    fn from(value: MobileCommandReceiptResolved) -> Self {
        Self::Resolved(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandShapesAnswerTarget {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandShapesAnswerPayload {
    pub option_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandShapesCancelTarget {
    pub run_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileCommandShapesCancelPayload {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandShapesLaunchTarget {
    pub workflow_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileCommandShapesLaunchPayload {}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobileSessionDataProtocol {
    pub minor: i64,
}

impl Serialize for MobileSessionDataProtocol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &2)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl MobileSessionDataProtocol {
    pub const MAJOR: i64 = 2;
}

/// The enrollment's policy as the owner set it (schema minor 1, protocol 2.124). `mode` is an
/// open name: `read-only` or `commands` today, and one this build does not know enables nothing.
/// Commands are callable only when the session also lists the `commands` capability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileSessionDataPolicy {
    pub mode: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileSessionDataVisibility {
    pub runs: MobileSessionDataVisibilityRuns,
    pub workflows: MobileSessionDataVisibilityWorkflows,
}

orrery_schema::string_enum! {
    pub enum MobileSessionDataVisibilityRuns {
        Owned = "owned",
        All = "all",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MobileSessionDataVisibilityWorkflows {
    /// "*"
    All,
    List(Vec<String>),
}

impl Serialize for MobileSessionDataVisibilityWorkflows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => "*".serialize(serializer),
            Self::List(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for MobileSessionDataVisibilityWorkflows {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value == "*" {
            return Ok(Self::All);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("MobileSessionDataVisibilityWorkflows"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct MobileSessionDataLimits {}

impl Serialize for MobileSessionDataLimits {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("pageSize", &50)?;
        map.serialize_entry("maxPageSize", &100)?;
        map.serialize_entry("textBytes", &16384)?;
        map.serialize_entry("packetBytes", &262144)?;
        map.end()
    }
}

impl MobileSessionDataLimits {
    pub const PAGE_SIZE: i64 = 50;
    pub const MAX_PAGE_SIZE: i64 = 100;
    pub const TEXT_BYTES: i64 = 16384;
    pub const PACKET_BYTES: i64 = 262144;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFileRefArtifact {
    pub artifact_id: String,
}

impl Serialize for MobileFileRefArtifact {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "artifact")?;
        map.serialize_entry("artifactId", &self.artifact_id)?;
        map.end()
    }
}

impl MobileFileRefArtifact {
    pub const KIND: &'static str = "artifact";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFileRefMedia {
    pub run_id: String,
    pub media_id: String,
}

impl Serialize for MobileFileRefMedia {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "media")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("mediaId", &self.media_id)?;
        map.end()
    }
}

impl MobileFileRefMedia {
    pub const KIND: &'static str = "media";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRunSteps {
    pub step_run_id: String,
    pub node_id: String,
    pub status: DisplayStatus,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRunArtifacts {
    pub artifact_id: String,
    pub step_run_id: String,
    pub media_type: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileRunDetailCompleteness {
    pub steps: MobileCompleteness,
    pub artifacts: MobileCompleteness,
}

orrery_schema::string_enum! {
    pub enum MobileAttentionItemSource {
        Gate = "gate",
        Permission = "permission",
        Failure = "failure",
    }
}

orrery_schema::string_enum! {
    pub enum MobileAttentionItemOwner {
        Available = "available",
        Unavailable = "unavailable",
        Unknown = "unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileAttentionItemEvidence {
    pub completeness: MobileCompleteness,
    pub artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobileAttentionDataItems {
    MobileAttentionItem(MobileAttentionItem),
    MobileGenericAttentionItem(MobileGenericAttentionItem),
}

impl<'de> Deserialize<'de> for MobileAttentionDataItems {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(
            &value,
            &[
                "source",
                "runId",
                "stepRunId",
                "requestId",
                "lifetime",
                "state",
                "summary",
                "openedAt",
                "owner",
                "evidence",
                "files",
                "phoneGate",
            ],
        ) && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::MobileAttentionItem(inner));
        }
        if types::only(&value, &["source", "runId", "lifetime", "state", "openedAt"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::MobileGenericAttentionItem(inner));
        }
        Err(types::no_variant("MobileAttentionDataItems"))
    }
}

impl From<MobileAttentionItem> for MobileAttentionDataItems {
    fn from(value: MobileAttentionItem) -> Self {
        Self::MobileAttentionItem(value)
    }
}

impl From<MobileGenericAttentionItem> for MobileAttentionDataItems {
    fn from(value: MobileGenericAttentionItem) -> Self {
        Self::MobileGenericAttentionItem(value)
    }
}

orrery_schema::string_enum! {
    pub enum MobileArtifactDataState {
        Available = "available",
        Redacted = "redacted",
        Missing = "missing",
        Binary = "binary",
        TooLarge = "tooLarge",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobileSessionPacketSchema {
    pub minor: i64,
}

impl Serialize for MobileSessionPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl MobileSessionPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobileRunsPacketSchema {
    pub minor: i64,
}

impl Serialize for MobileRunsPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl MobileRunsPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobileAttentionPacketSchema {
    pub minor: i64,
}

impl Serialize for MobileAttentionPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl MobileAttentionPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobileArtifactPacketSchema {
    pub minor: i64,
}

impl Serialize for MobileArtifactPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl MobileArtifactPacketSchema {
    pub const MAJOR: i64 = 1;
}

orrery_schema::string_enum! {
    pub enum MobileInvalidatedParamsCollection {
        Runs = "runs",
        Attention = "attention",
        Session = "session",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRenewResultChallenge {
    pub enrollment_id: String,
    pub credential_id: String,
    pub challenge: MobileRenewResultChallengeChallenge,
}

impl Serialize for MobileRenewResultChallenge {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "challenge")?;
        map.serialize_entry("enrollmentId", &self.enrollment_id)?;
        map.serialize_entry("credentialId", &self.credential_id)?;
        map.serialize_entry("challenge", &self.challenge)?;
        map.end()
    }
}

impl MobileRenewResultChallenge {
    pub const STATE: &'static str = "challenge";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRenewResultChallengeChallenge {
    pub nonce: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobileRenewResultRenewed {
    pub credential: MobileRenewResultRenewedCredential,
}

impl Serialize for MobileRenewResultRenewed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "renewed")?;
        map.serialize_entry("credential", &self.credential)?;
        map.end()
    }
}

impl MobileRenewResultRenewed {
    pub const STATE: &'static str = "renewed";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileRenewResultRenewedCredential {
    pub token: String,
    pub credential_id: String,
    pub enrollment_id: String,
    pub workspace_id: String,
    pub principal_id: String,
    pub policy_revision: String,
    pub expires_at: String,
}

/// A client's id for one command: made once per intent, kept with it, and never reused for another.
pub type MobileCommandId = String;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileCatalogResultCommands {
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCatalogResultLaunch {
    pub workflow_id: String,
    pub workflow_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
}

impl MobileCatalogResultLaunch {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String, workflow_revision: String) -> Self {
        Self {
            workflow_id,
            workflow_revision,
            workflow_version: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileCommandPresentationConsequence {
    pub key: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandPresentationEvidence {
    pub completeness: MobileCompleteness,
    pub artifact_ids: Vec<String>,
}

orrery_schema::string_enum! {
    pub enum MobileCommandPresentationBlocked {
        KindUnknown = "kind-unknown",
        KindReserved = "kind-reserved",
        NotInCatalog = "not-in-catalog",
        NotAvailable = "not-available",
        EvidenceIncomplete = "evidence-incomplete",
        Stale = "stale",
        Nonce = "nonce",
        Signature = "signature",
        Conflict = "conflict",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandReceiptAbsent {
    pub command_id: String,
    pub as_of: String,
}

impl Serialize for MobileCommandReceiptAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("commandId", &self.command_id)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl MobileCommandReceiptAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandReceiptInProgress {
    pub command_id: String,
    pub kind: String,
    pub attribution: MobileCommandAttribution,
    pub as_of: String,
}

impl Serialize for MobileCommandReceiptInProgress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "in-progress")?;
        map.serialize_entry("commandId", &self.command_id)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("attribution", &self.attribution)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl MobileCommandReceiptInProgress {
    pub const STATE: &'static str = "in-progress";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCommandReceiptResolved {
    pub command_id: String,
    pub kind: String,
    /// True when this answer repeats a receipt an earlier submission of the same command earned.
    pub replayed: bool,
    pub outcome: MobileCommandReceiptResolvedOutcome,
    pub run_id: Option<String>,
    pub status: Option<String>,
    pub attribution: MobileCommandAttribution,
    pub as_of: String,
}

impl Serialize for MobileCommandReceiptResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "resolved")?;
        map.serialize_entry("commandId", &self.command_id)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("replayed", &self.replayed)?;
        map.serialize_entry("outcome", &self.outcome)?;
        if let Some(value) = &self.run_id {
            map.serialize_entry("runId", value)?;
        }
        if let Some(value) = &self.status {
            map.serialize_entry("status", value)?;
        }
        map.serialize_entry("attribution", &self.attribution)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl MobileCommandReceiptResolved {
    pub const STATE: &'static str = "resolved";
}

impl MobileCommandReceiptResolved {
    /// The fields without a default. The others have theirs.
    pub fn new(
        command_id: String,
        kind: String,
        replayed: bool,
        outcome: MobileCommandReceiptResolvedOutcome,
        attribution: MobileCommandAttribution,
        as_of: String,
    ) -> Self {
        Self {
            command_id,
            kind,
            replayed,
            outcome,
            run_id: None,
            status: None,
            attribution,
            as_of,
        }
    }
}

orrery_schema::string_enum! {
    pub enum MobileCommandReceiptResolvedOutcome {
        Recorded = "recorded",
        Cancelled = "cancelled",
        Requested = "requested",
        Ended = "ended",
        Unknown = "unknown",
        Admitted = "admitted",
        NotAdmitted = "not-admitted",
    }
}

/// `id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2212);
/// `name`
pub static NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 2213);
/// `count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2214);
/// `instant`
pub static INSTANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2215);
/// `cursor`
pub static CURSOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 2216);
/// `MobileContextSchema`
pub static MOBILE_CONTEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2217);
/// `MobileCompletenessSchema`
pub static MOBILE_COMPLETENESS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2218);
/// `MobileSessionDataSchema`
pub static MOBILE_SESSION_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 2227);
/// `MobileFileRefSchema`
pub static MOBILE_FILE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 2230);
/// `MobileFileItemSchema`
pub static MOBILE_FILE_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2231);
/// `MobileFilesSchema`
pub static MOBILE_FILES_SCHEMA: Schema = Schema::at(&super::GRAPH, 2233);
/// `MobileRunSchema`
pub static MOBILE_RUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 2240);
/// `MobileRunsDataSchema`
pub static MOBILE_RUNS_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 2243);
/// `attentionLifetime`
pub static ATTENTION_LIFETIME_SCHEMA: Schema = Schema::at(&super::GRAPH, 2244);
/// `attentionState`
pub static ATTENTION_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2245);
/// `MobilePhoneGateSchema`
pub static MOBILE_PHONE_GATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2247);
/// `MobileAttentionItemSchema`
pub static MOBILE_ATTENTION_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2251);
/// `MobileGenericAttentionItemSchema`
pub static MOBILE_GENERIC_ATTENTION_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2253);
/// `MobileAttentionDataSchema`
pub static MOBILE_ATTENTION_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 2256);
/// `MobileArtifactDataSchema`
pub static MOBILE_ARTIFACT_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 2258);
/// `MobileSessionPacketSchema`
pub static MOBILE_SESSION_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 2260);
/// `MobileRunsPacketSchema`
pub static MOBILE_RUNS_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 2261);
/// `MobileAttentionPacketSchema`
pub static MOBILE_ATTENTION_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 2262);
/// `MobileArtifactPacketSchema`
pub static MOBILE_ARTIFACT_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 2263);
/// `MobileSessionParamsSchema`
pub static MOBILE_SESSION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2264);
/// `MobileRunsParamsSchema`
pub static MOBILE_RUNS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2267);
/// `MobileRunParamsSchema`
pub static MOBILE_RUN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2268);
/// `MobileAttentionParamsSchema`
pub static MOBILE_ATTENTION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2269);
/// `MobileArtifactParamsSchema`
pub static MOBILE_ARTIFACT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2270);
/// `MobileInvalidatedParamsSchema`
pub static MOBILE_INVALIDATED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2273);
/// `MobileWatchParamsSchema`
pub static MOBILE_WATCH_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2274);
/// `MobileWatchResultSchema`
pub static MOBILE_WATCH_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2275);
/// `signature`
pub static SIGNATURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2276);
/// `MobileRenewParamsSchema`
pub static MOBILE_RENEW_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2278);
/// `MobileRenewResultSchema`
pub static MOBILE_RENEW_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2285);
/// `commandField`
pub static COMMAND_FIELD_SCHEMA: Schema = Schema::at(&super::GRAPH, 2286);
/// `commandValue`
pub static COMMAND_VALUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2287);
/// `commandFields`
pub static COMMAND_FIELDS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2288);
/// `MobileCommandIdSchema`
pub static MOBILE_COMMAND_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2289);
/// `commandSignature`
pub static COMMAND_SIGNATURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2290);
/// `MobileCatalogParamsSchema`
pub static MOBILE_CATALOG_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2297);
/// `MobileCatalogResultSchema`
pub static MOBILE_CATALOG_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2302);
/// `MobileCommandPrepareParamsSchema`
pub static MOBILE_COMMAND_PREPARE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2303);
/// `MobileCommandPresentationSchema`
pub static MOBILE_COMMAND_PRESENTATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2311);
/// `MobileCommandSubmitParamsSchema`
pub static MOBILE_COMMAND_SUBMIT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2312);
/// `MobileCommandGetParamsSchema`
pub static MOBILE_COMMAND_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2313);
/// `MobileCommandAttributionSchema`
pub static MOBILE_COMMAND_ATTRIBUTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2315);
/// `MobileCommandReceiptSchema`
pub static MOBILE_COMMAND_RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2321);
/// `MOBILE_COMMAND_SHAPES`
pub static MOBILE_COMMAND_SHAPES: SchemaTable = SchemaTable::new(&[
    ("answer/target", &super::GRAPH, 2291),
    ("answer/payload", &super::GRAPH, 2292),
    ("cancel/target", &super::GRAPH, 2293),
    ("cancel/payload", &super::GRAPH, 2294),
    ("launch/target", &super::GRAPH, 2295),
    ("launch/payload", &super::GRAPH, 2296),
]);
orrery_schema::parsed!(MobileContext, MOBILE_CONTEXT_SCHEMA);
orrery_schema::parsed!(MobileSessionData, MOBILE_SESSION_DATA_SCHEMA);
orrery_schema::parsed!(MobileFileRef, MOBILE_FILE_REF_SCHEMA);
orrery_schema::parsed!(MobileFileItem, MOBILE_FILE_ITEM_SCHEMA);
orrery_schema::parsed!(MobileFiles, MOBILE_FILES_SCHEMA);
orrery_schema::parsed!(MobileRun, MOBILE_RUN_SCHEMA);
orrery_schema::parsed!(MobileRunsData, MOBILE_RUNS_DATA_SCHEMA);
orrery_schema::parsed!(MobilePhoneGate, MOBILE_PHONE_GATE_SCHEMA);
orrery_schema::parsed!(MobileAttentionItem, MOBILE_ATTENTION_ITEM_SCHEMA);
orrery_schema::parsed!(MobileGenericAttentionItem, MOBILE_GENERIC_ATTENTION_ITEM_SCHEMA);
orrery_schema::parsed!(MobileAttentionData, MOBILE_ATTENTION_DATA_SCHEMA);
orrery_schema::parsed!(MobileArtifactData, MOBILE_ARTIFACT_DATA_SCHEMA);
orrery_schema::parsed!(MobileSessionPacket, MOBILE_SESSION_PACKET_SCHEMA);
orrery_schema::parsed!(MobileRunsPacket, MOBILE_RUNS_PACKET_SCHEMA);
orrery_schema::parsed!(MobileAttentionPacket, MOBILE_ATTENTION_PACKET_SCHEMA);
orrery_schema::parsed!(MobileArtifactPacket, MOBILE_ARTIFACT_PACKET_SCHEMA);
orrery_schema::parsed!(MobileSessionParams, MOBILE_SESSION_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileRunsParams, MOBILE_RUNS_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileRunParams, MOBILE_RUN_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileAttentionParams, MOBILE_ATTENTION_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileArtifactParams, MOBILE_ARTIFACT_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileInvalidatedParams, MOBILE_INVALIDATED_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileWatchParams, MOBILE_WATCH_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileWatchResult, MOBILE_WATCH_RESULT_SCHEMA);
orrery_schema::parsed!(MobileRenewParams, MOBILE_RENEW_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileRenewResult, MOBILE_RENEW_RESULT_SCHEMA);
orrery_schema::parsed!(MobileCatalogParams, MOBILE_CATALOG_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileCatalogResult, MOBILE_CATALOG_RESULT_SCHEMA);
orrery_schema::parsed!(MobileCommandPrepareParams, MOBILE_COMMAND_PREPARE_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileCommandPresentation, MOBILE_COMMAND_PRESENTATION_SCHEMA);
orrery_schema::parsed!(MobileCommandSubmitParams, MOBILE_COMMAND_SUBMIT_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileCommandGetParams, MOBILE_COMMAND_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileCommandAttribution, MOBILE_COMMAND_ATTRIBUTION_SCHEMA);
orrery_schema::parsed!(MobileCommandReceipt, MOBILE_COMMAND_RECEIPT_SCHEMA);
