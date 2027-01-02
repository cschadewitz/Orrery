//! Generated from packages/store/src/hook-journal.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::events_hook_ran::HookAssurance;
use orrery_model::generated::hooks_events::HookEventName;
use orrery_model::generated::hooks_lifecycle_event::LifecycleEvent;

orrery_schema::string_enum! {
    pub enum HookDeliveryState {
        Pending = "pending",
        Running = "running",
        Succeeded = "succeeded",
        Failed = "failed",
        Skipped = "skipped",
    }
}

orrery_schema::string_enum! {
    /// Why a delivery was skipped: nothing was run for it.
    pub enum HookSkipReason {
        Disabled = "disabled",
        Backlog = "backlog",
        Untrusted = "untrusted",
        DefinitionChanged = "definition-changed",
        ProgramMoved = "program-moved",
        ProgramChanged = "program-changed",
        ProgramUnreadable = "program-unreadable",
        PinnedCopyDamaged = "pinned-copy-damaged",
        ProgramInWritableRoot = "program-in-writable-root",
        HookRemoved = "hook-removed",
        HandlerUnavailable = "handler-unavailable",
    }
}

orrery_schema::string_enum! {
    /// Why an attempt failed. Fixed codes only: never an error's message.
    pub enum HookFailureReason {
        CompletionUnverified = "completion-unverified",
        EnvelopeTooLarge = "envelope-too-large",
        ContextUnavailable = "context-unavailable",
        EventUnavailable = "event-unavailable",
        TrustCheckFailed = "trust-check-failed",
        HandlerError = "handler-error",
        Interrupted = "interrupted",
        Refused = "refused",
        Secret = "secret",
        Spawn = "spawn",
        Timeout = "timeout",
        Cancelled = "cancelled",
        LeftRunning = "left-running",
        StdoutOverBound = "stdout-over-bound",
        StdoutInvalid = "stdout-invalid",
        DecisionInvalid = "decision-invalid",
        ExitCode = "exit-code",
        Signal = "signal",
        UrlNotAllowed = "url-not-allowed",
        IntentUnrecorded = "intent-unrecorded",
        Untrusted = "untrusted",
        Connect = "connect",
        Tls = "tls",
        ConnectionLost = "connection-lost",
        Redirect = "redirect",
        HttpStatus = "http-status",
        ResponseOverBound = "response-over-bound",
        ResponseInvalid = "response-invalid",
        TemplateFieldMissing = "template-field-missing",
        ServerNotGranted = "server-not-granted",
        ToolNotAllowed = "tool-not-allowed",
        RunNotAllowed = "run-not-allowed",
        Forbidden = "forbidden",
        ToolError = "tool-error",
    }
}

/// Where a delivery's event sits in its log: a lifecycle cursor (`LifecycleCursor`, #1932).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookJournalCursor {
    pub source: HookJournalCursorSource,
    /// For `daemon`, the daemon process's boot id: daemon records are numbered per process.
    pub key: String,
    pub seq: i64,
    pub index: i64,
}

/// What an attempt left that Orrery may keep: its own values, never the hook's output.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookAttemptOutcome {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion: Option<HookAttemptOutcomeCompletion>,
    /// What an `observed` end still assures: `job`, a Windows Job Object shown empty (#2073).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assurance: Option<HookAssurance>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub exit_code: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// An `http` hook's answer status, when a whole answer came (#1942).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub seq: i64,
    pub at: String,
    pub delivery_id: String,
    pub hook: OpenedHook,
    pub event: HookEventName,
    pub cursor: HookJournalCursor,
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
    /// A daemon-level event, kept whole because it has no log to be read back from.
    pub lifecycle: Option<LifecycleEvent>,
    /// Opened already final: skipped for this reason.
    pub skipped: Option<HookSkipReason>,
}

impl Serialize for Opened {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "hook.delivery.opened")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("hook", &self.hook)?;
        map.serialize_entry("event", &self.event)?;
        map.serialize_entry("cursor", &self.cursor)?;
        if let Some(value) = &self.run_id {
            map.serialize_entry("runId", value)?;
        }
        if let Some(value) = &self.step_run_id {
            map.serialize_entry("stepRunId", value)?;
        }
        if let Some(value) = &self.lifecycle {
            map.serialize_entry("lifecycle", value)?;
        }
        if let Some(value) = &self.skipped {
            map.serialize_entry("skipped", value)?;
        }
        map.end()
    }
}

impl Opened {
    pub const TYPE: &'static str = "hook.delivery.opened";
    pub const V: i64 = 1;
}

impl Opened {
    /// The fields without a default. The others have theirs.
    pub fn new(
        seq: i64,
        at: String,
        delivery_id: String,
        hook: OpenedHook,
        event: HookEventName,
        cursor: HookJournalCursor,
    ) -> Self {
        Self {
            seq,
            at,
            delivery_id,
            hook,
            event,
            cursor,
            run_id: None,
            step_run_id: None,
            lifecycle: None,
            skipped: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    pub seq: i64,
    pub at: String,
    pub delivery_id: String,
    pub attempt: i64,
    /// Whether the hook may have seen this delivery before: every attempt after the first.
    pub redelivery: bool,
}

impl Serialize for Started {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "hook.delivery.started")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("redelivery", &self.redelivery)?;
        map.end()
    }
}

impl Started {
    pub const TYPE: &'static str = "hook.delivery.started";
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retried {
    pub seq: i64,
    pub at: String,
    pub delivery_id: String,
    pub attempt: i64,
    pub reason: HookFailureReason,
    /// Not to be attempted again before this time.
    pub not_before: Option<String>,
    pub outcome: Option<HookAttemptOutcome>,
}

impl Serialize for Retried {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "hook.delivery.retried")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("reason", &self.reason)?;
        if let Some(value) = &self.not_before {
            map.serialize_entry("notBefore", value)?;
        }
        if let Some(value) = &self.outcome {
            map.serialize_entry("outcome", value)?;
        }
        map.end()
    }
}

impl Retried {
    pub const TYPE: &'static str = "hook.delivery.retried";
    pub const V: i64 = 1;
}

impl Retried {
    /// The fields without a default. The others have theirs.
    pub fn new(seq: i64, at: String, delivery_id: String, attempt: i64, reason: HookFailureReason) -> Self {
        Self {
            seq,
            at,
            delivery_id,
            attempt,
            reason,
            not_before: None,
            outcome: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settled {
    pub seq: i64,
    pub at: String,
    pub delivery_id: String,
    /// The attempt it ended on; 0 when none was started.
    pub attempt: i64,
    pub state: SettledState,
    pub reason: Option<SettledReason>,
    pub outcome: Option<HookAttemptOutcome>,
    /// The round it ends after a reopen (#1944); absent for the first. Filled in by the journal.
    pub round: Option<i64>,
}

impl Serialize for Settled {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "hook.delivery.settled")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("state", &self.state)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        if let Some(value) = &self.outcome {
            map.serialize_entry("outcome", value)?;
        }
        if let Some(value) = &self.round {
            map.serialize_entry("round", value)?;
        }
        map.end()
    }
}

impl Settled {
    pub const TYPE: &'static str = "hook.delivery.settled";
    pub const V: i64 = 1;
}

impl Settled {
    /// The fields without a default. The others have theirs.
    pub fn new(seq: i64, at: String, delivery_id: String, attempt: i64, state: SettledState) -> Self {
        Self {
            seq,
            at,
            delivery_id,
            attempt,
            state,
            reason: None,
            outcome: None,
            round: None,
        }
    }
}

/// `failed` -> `pending` again, by an explicit retry (#1944): round `round` of the same delivery,
/// which goes on from the attempt it failed on. Only a delivery with an attempt left.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reopened {
    pub seq: i64,
    pub at: String,
    pub delivery_id: String,
    pub round: i64,
    /// The attempts it had when it was reopened: its next attempt is the one after.
    pub attempt: i64,
}

impl Serialize for Reopened {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "hook.delivery.reopened")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("round", &self.round)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.end()
    }
}

impl Reopened {
    pub const TYPE: &'static str = "hook.delivery.reopened";
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookJournalRecord {
    HookDeliveryOpened(Opened),
    HookDeliveryStarted(Started),
    HookDeliveryRetried(Retried),
    HookDeliverySettled(Settled),
    HookDeliveryReopened(Reopened),
}

impl<'de> Deserialize<'de> for HookJournalRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("hook.delivery.opened") => types::read(value).map(Self::HookDeliveryOpened),
            Some("hook.delivery.started") => types::read(value).map(Self::HookDeliveryStarted),
            Some("hook.delivery.retried") => types::read(value).map(Self::HookDeliveryRetried),
            Some("hook.delivery.settled") => types::read(value).map(Self::HookDeliverySettled),
            Some("hook.delivery.reopened") => types::read(value).map(Self::HookDeliveryReopened),
            _ => Err(types::unknown_tag("HookJournalRecord", "type", &value)),
        }
    }
}

impl HookJournalRecord {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::HookDeliveryOpened(_) => "hook.delivery.opened",
            Self::HookDeliveryStarted(_) => "hook.delivery.started",
            Self::HookDeliveryRetried(_) => "hook.delivery.retried",
            Self::HookDeliverySettled(_) => "hook.delivery.settled",
            Self::HookDeliveryReopened(_) => "hook.delivery.reopened",
        }
    }

    pub fn seq(&self) -> i64 {
        match self {
            Self::HookDeliveryOpened(inner) => inner.seq,
            Self::HookDeliveryStarted(inner) => inner.seq,
            Self::HookDeliveryRetried(inner) => inner.seq,
            Self::HookDeliverySettled(inner) => inner.seq,
            Self::HookDeliveryReopened(inner) => inner.seq,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::HookDeliveryOpened(inner) => &inner.at,
            Self::HookDeliveryStarted(inner) => &inner.at,
            Self::HookDeliveryRetried(inner) => &inner.at,
            Self::HookDeliverySettled(inner) => &inner.at,
            Self::HookDeliveryReopened(inner) => &inner.at,
        }
    }

    pub fn delivery_id(&self) -> &str {
        match self {
            Self::HookDeliveryOpened(inner) => &inner.delivery_id,
            Self::HookDeliveryStarted(inner) => &inner.delivery_id,
            Self::HookDeliveryRetried(inner) => &inner.delivery_id,
            Self::HookDeliverySettled(inner) => &inner.delivery_id,
            Self::HookDeliveryReopened(inner) => &inner.delivery_id,
        }
    }
}

impl From<Opened> for HookJournalRecord {
    fn from(value: Opened) -> Self {
        Self::HookDeliveryOpened(value)
    }
}

impl From<Started> for HookJournalRecord {
    fn from(value: Started) -> Self {
        Self::HookDeliveryStarted(value)
    }
}

impl From<Retried> for HookJournalRecord {
    fn from(value: Retried) -> Self {
        Self::HookDeliveryRetried(value)
    }
}

impl From<Settled> for HookJournalRecord {
    fn from(value: Settled) -> Self {
        Self::HookDeliverySettled(value)
    }
}

impl From<Reopened> for HookJournalRecord {
    fn from(value: Reopened) -> Self {
        Self::HookDeliveryReopened(value)
    }
}

orrery_schema::string_enum! {
    pub enum HookJournalCursorSource {
        Run = "run",
        Plan = "plan",
        Memory = "memory",
        Daemon = "daemon",
    }
}

orrery_schema::string_enum! {
    pub enum HookAttemptOutcomeCompletion {
        Verified = "verified",
        Observed = "observed",
        Unknown = "unknown",
        NotStarted = "not-started",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenedHook {
    pub r#ref: String,
    pub id: String,
}

orrery_schema::string_enum! {
    pub enum SettledState {
        Succeeded = "succeeded",
        Failed = "failed",
        Skipped = "skipped",
    }
}

orrery_schema::string_enum! {
    pub enum SettledReason {
        CompletionUnverified = "completion-unverified",
        EnvelopeTooLarge = "envelope-too-large",
        ContextUnavailable = "context-unavailable",
        EventUnavailable = "event-unavailable",
        TrustCheckFailed = "trust-check-failed",
        HandlerError = "handler-error",
        Interrupted = "interrupted",
        Refused = "refused",
        Secret = "secret",
        Spawn = "spawn",
        Timeout = "timeout",
        Cancelled = "cancelled",
        LeftRunning = "left-running",
        StdoutOverBound = "stdout-over-bound",
        StdoutInvalid = "stdout-invalid",
        DecisionInvalid = "decision-invalid",
        ExitCode = "exit-code",
        Signal = "signal",
        UrlNotAllowed = "url-not-allowed",
        IntentUnrecorded = "intent-unrecorded",
        Untrusted = "untrusted",
        Connect = "connect",
        Tls = "tls",
        ConnectionLost = "connection-lost",
        Redirect = "redirect",
        HttpStatus = "http-status",
        ResponseOverBound = "response-over-bound",
        ResponseInvalid = "response-invalid",
        TemplateFieldMissing = "template-field-missing",
        ServerNotGranted = "server-not-granted",
        ToolNotAllowed = "tool-not-allowed",
        RunNotAllowed = "run-not-allowed",
        Forbidden = "forbidden",
        ToolError = "tool-error",
        Disabled = "disabled",
        Backlog = "backlog",
        DefinitionChanged = "definition-changed",
        ProgramMoved = "program-moved",
        ProgramChanged = "program-changed",
        ProgramUnreadable = "program-unreadable",
        PinnedCopyDamaged = "pinned-copy-damaged",
        ProgramInWritableRoot = "program-in-writable-root",
        HookRemoved = "hook-removed",
        HandlerUnavailable = "handler-unavailable",
    }
}

impl From<HookFailureReason> for SettledReason {
    fn from(value: HookFailureReason) -> Self {
        match value {
            HookFailureReason::CompletionUnverified => Self::CompletionUnverified,
            HookFailureReason::EnvelopeTooLarge => Self::EnvelopeTooLarge,
            HookFailureReason::ContextUnavailable => Self::ContextUnavailable,
            HookFailureReason::EventUnavailable => Self::EventUnavailable,
            HookFailureReason::TrustCheckFailed => Self::TrustCheckFailed,
            HookFailureReason::HandlerError => Self::HandlerError,
            HookFailureReason::Interrupted => Self::Interrupted,
            HookFailureReason::Refused => Self::Refused,
            HookFailureReason::Secret => Self::Secret,
            HookFailureReason::Spawn => Self::Spawn,
            HookFailureReason::Timeout => Self::Timeout,
            HookFailureReason::Cancelled => Self::Cancelled,
            HookFailureReason::LeftRunning => Self::LeftRunning,
            HookFailureReason::StdoutOverBound => Self::StdoutOverBound,
            HookFailureReason::StdoutInvalid => Self::StdoutInvalid,
            HookFailureReason::DecisionInvalid => Self::DecisionInvalid,
            HookFailureReason::ExitCode => Self::ExitCode,
            HookFailureReason::Signal => Self::Signal,
            HookFailureReason::UrlNotAllowed => Self::UrlNotAllowed,
            HookFailureReason::IntentUnrecorded => Self::IntentUnrecorded,
            HookFailureReason::Untrusted => Self::Untrusted,
            HookFailureReason::Connect => Self::Connect,
            HookFailureReason::Tls => Self::Tls,
            HookFailureReason::ConnectionLost => Self::ConnectionLost,
            HookFailureReason::Redirect => Self::Redirect,
            HookFailureReason::HttpStatus => Self::HttpStatus,
            HookFailureReason::ResponseOverBound => Self::ResponseOverBound,
            HookFailureReason::ResponseInvalid => Self::ResponseInvalid,
            HookFailureReason::TemplateFieldMissing => Self::TemplateFieldMissing,
            HookFailureReason::ServerNotGranted => Self::ServerNotGranted,
            HookFailureReason::ToolNotAllowed => Self::ToolNotAllowed,
            HookFailureReason::RunNotAllowed => Self::RunNotAllowed,
            HookFailureReason::Forbidden => Self::Forbidden,
            HookFailureReason::ToolError => Self::ToolError,
        }
    }
}

impl From<HookSkipReason> for SettledReason {
    fn from(value: HookSkipReason) -> Self {
        match value {
            HookSkipReason::Disabled => Self::Disabled,
            HookSkipReason::Backlog => Self::Backlog,
            HookSkipReason::Untrusted => Self::Untrusted,
            HookSkipReason::DefinitionChanged => Self::DefinitionChanged,
            HookSkipReason::ProgramMoved => Self::ProgramMoved,
            HookSkipReason::ProgramChanged => Self::ProgramChanged,
            HookSkipReason::ProgramUnreadable => Self::ProgramUnreadable,
            HookSkipReason::PinnedCopyDamaged => Self::PinnedCopyDamaged,
            HookSkipReason::ProgramInWritableRoot => Self::ProgramInWritableRoot,
            HookSkipReason::HookRemoved => Self::HookRemoved,
            HookSkipReason::HandlerUnavailable => Self::HandlerUnavailable,
        }
    }
}

/// `HookDeliveryStateSchema`
pub static HOOK_DELIVERY_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 89);
/// `HookSkipReasonSchema`
pub static HOOK_SKIP_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 90);
/// `HookFailureReasonSchema`
pub static HOOK_FAILURE_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 91);
/// `Iso`
pub static ISO_SCHEMA: Schema = Schema::at(&super::GRAPH, 92);
/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 93);
/// `HookJournalCursorSchema`
pub static HOOK_JOURNAL_CURSOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 95);
/// `HookAttemptOutcomeSchema`
pub static HOOK_ATTEMPT_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 104);
/// `ObserveEventSchema`
pub static OBSERVE_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 105);
/// `deliveryId`
pub static DELIVERY_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 106);
/// `attempt`
pub static ATTEMPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 107);
/// `OpenedSchema`
pub static OPENED_SCHEMA: Schema = Schema::at(&super::GRAPH, 113);
/// `StartedSchema`
pub static STARTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 116);
/// `RetriedSchema`
pub static RETRIED_SCHEMA: Schema = Schema::at(&super::GRAPH, 120);
/// `SettledSchema`
pub static SETTLED_SCHEMA: Schema = Schema::at(&super::GRAPH, 126);
/// `ReopenedSchema`
pub static REOPENED_SCHEMA: Schema = Schema::at(&super::GRAPH, 129);
/// `HookJournalRecordSchema`
pub static HOOK_JOURNAL_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 130);
orrery_schema::parsed!(HookJournalCursor, HOOK_JOURNAL_CURSOR_SCHEMA);
orrery_schema::parsed!(HookAttemptOutcome, HOOK_ATTEMPT_OUTCOME_SCHEMA);
orrery_schema::parsed!(Opened, OPENED_SCHEMA);
orrery_schema::parsed!(Started, STARTED_SCHEMA);
orrery_schema::parsed!(Retried, RETRIED_SCHEMA);
orrery_schema::parsed!(Settled, SETTLED_SCHEMA);
orrery_schema::parsed!(Reopened, REOPENED_SCHEMA);
orrery_schema::parsed!(HookJournalRecord, HOOK_JOURNAL_RECORD_SCHEMA);
