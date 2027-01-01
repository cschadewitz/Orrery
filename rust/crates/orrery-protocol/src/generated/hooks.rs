//! Generated from packages/protocol/src/hooks.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::events_hook_ran::HookAssurance;
use orrery_model::generated::hooks_config::HookSource;
use orrery_model::generated::hooks_envelope::{HookEnvelopeRun, HookEnvelopeStep};
use orrery_model::generated::hooks_events::HookEventName;
use orrery_model::generated::hooks_lifecycle_event::LifecycleEvent;

pub const HOOKS_LIST_METHOD: &str = "hooks.list";

pub const HOOKS_GET_METHOD: &str = "hooks.get";

pub const HOOK_READ_METHODS: &[&str] = &["hooks.list", "hooks.get"];

/// Why a hook may not run (the trust store's `HookUntrustedReason`): never trusted or revoked; its
/// definition, program location or bytes changed since; its program cannot be read; or its pinned
/// copy is damaged.
pub const HOOK_UNTRUSTED_REASONS: &[&str] = &[
    "untrusted",
    "definition-changed",
    "program-moved",
    "program-changed",
    "program-unreadable",
    "pinned-copy-damaged",
];

pub const HOOKS_CHANGED: &str = "hooks.changed";

/// Hooks over the daemon, the owner's acts (#1944, protocol 2.132-2.134; experimental flag `hooks`,
/// docs/hooks.md "Permissions and protocol"). All behind the flag, as the reads are: with it off
/// they are `PROTOCOL_METHOD` and not in `hello.methods`.
///
/// - 2.132 `hooks.trust`, `hooks.revoke` (`hooks.trust`, owner preset only): trust is two steps, as
/// `orrery hooks trust` is. Without `reviewed`, `hooks.trust` trusts nothing and answers the
/// review (definition digest, program path and digest, interpreter path); with it, the store
/// trusts exactly that or refuses `REVISION_STALE` if the definition or program changed since.
/// Applying a configuration never trusts anything. Each act is audited by reference and digests
/// only. The error codes `HOOK_UNTRUSTED`, `HOOK_REFUSED` and `HOOK_BLOCKED` are this minor's.
/// - 2.133 `hooks.test` (`hooks.trust`): one run of a trusted hook against a fixture event or a
/// recorded one, through the delivery's own launch checks, runner and containment. Its decision
/// is reported, never applied; nothing is recorded. Fixed codes and ids only. It runs the real
/// program, which may have external effects: no journal or gate change is not "no effects". Only
/// after the daemon's authoritative writable-roots check: a daemon without one does not offer it,
/// and a missing or failing check is `HOOK_REFUSED` (`writable-roots-unavailable`).
/// - 2.134 `hooks.deliveries.list` (`config.read`; a delivery in a run only to a caller that may
/// read that run, as `hooks.list`'s last outcome) and `hooks.deliveries.retry` (`hooks.trust`):
/// a `failed` delivery with an attempt left goes back to `pending` under the same `deliveryId`.
///
/// The acts (`hooks.trust`, `hooks.revoke`, `hooks.test`, `hooks.deliveries.retry`) are absent from
/// a `--read-only` daemon; `hooks.deliveries.list` is a read and is not.
pub const HOOKS_TRUST_METHOD: &str = "hooks.trust";

pub const HOOKS_REVOKE_METHOD: &str = "hooks.revoke";

pub const HOOKS_TEST_METHOD: &str = "hooks.test";

pub const HOOKS_DELIVERIES_LIST_METHOD: &str = "hooks.deliveries.list";

pub const HOOKS_DELIVERIES_RETRY_METHOD: &str = "hooks.deliveries.retry";

/// The acts: owner-only (`hooks.trust`), and absent from a `--read-only` daemon.
pub const HOOK_ACT_METHODS: &[&str] = &["hooks.trust", "hooks.revoke", "hooks.test", "hooks.deliveries.retry"];

/// The hook error codes (2.132). `details.hookRef` names the hook; `details.reason` is a fixed code.
pub const HOOK_ERROR_CODES: &[&str] = &["HOOK_UNTRUSTED", "HOOK_REFUSED", "HOOK_BLOCKED"];

/// Why `hooks.test` (or `hooks.trust`, `hooks.deliveries.retry`) refused, `HOOK_REFUSED`'s `details.reason`.
pub const HOOK_REFUSAL_REASONS: &[&str] = &[
    "not-declared",
    "disabled",
    "handler-unavailable",
    "event-not-handled",
    "event-invalid",
    "event-unavailable",
    "context-unavailable",
    "envelope-too-large",
    "program-in-writable-root",
    "trust-check-failed",
    "writable-roots-unavailable",
    "no-containment",
    "delivery-unknown",
];

/// What `hello.hookFields` lists: the optional parameters above that this daemon takes (#2073).
pub const HOOK_FIELDS: &[&str] = &["assurance"];

pub const HOOK_DELIVERIES_LIMIT: i64 = 500;

/// Whether the trust store would let the hook run now. `unknown`: the check itself could not be
/// made (the store could not be read); a hook in that state does not run either.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookTrustView {
    Trusted(HookTrustViewTrusted),
    Untrusted(HookTrustViewUntrusted),
    Unknown(HookTrustViewUnknown),
}

impl<'de> Deserialize<'de> for HookTrustView {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("trusted") => types::read(value).map(Self::Trusted),
            Some("untrusted") => types::read(value).map(Self::Untrusted),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("HookTrustView", "state", &value)),
        }
    }
}

impl HookTrustView {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Trusted(_) => "trusted",
            Self::Untrusted(_) => "untrusted",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<HookTrustViewTrusted> for HookTrustView {
    fn from(value: HookTrustViewTrusted) -> Self {
        Self::Trusted(value)
    }
}

impl From<HookTrustViewUntrusted> for HookTrustView {
    fn from(value: HookTrustViewUntrusted) -> Self {
        Self::Untrusted(value)
    }
}

impl From<HookTrustViewUnknown> for HookTrustView {
    fn from(value: HookTrustViewUnknown) -> Self {
        Self::Unknown(value)
    }
}

/// A hook's most recent delivery, from the hook journal: codes and ids only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookLastOutcome {
    pub delivery_id: String,
    pub event: HookEventName,
    /// `pending` and `running` are not final; the others are.
    pub state: HookLastOutcomeState,
    /// Why the last attempt failed or why it was skipped, by fixed code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    pub attempts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    /// When it last changed, by the daemon's clock.
    pub at: String,
}

impl HookLastOutcome {
    /// The fields without a default. The others have theirs.
    pub fn new(
        delivery_id: String,
        event: HookEventName,
        state: HookLastOutcomeState,
        attempts: i64,
        at: String,
    ) -> Self {
        Self {
            delivery_id,
            event,
            state,
            reason_code: None,
            attempts,
            run_id: None,
            step_run_id: None,
            at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookView {
    /// The reference that names it uniquely: `daemon/\<id>`, `workflow/\<wf>/\<id>`, `node/\<wf>/\<node>/\<id>`.
    pub hook_ref: String,
    /// Its id as declared, unique within its scope's list.
    pub hook_id: String,
    pub scope: HookSource,
    /// Where it is declared: `daemon`, `workflow/\<workflowId>` or `node/\<workflowId>/\<nodeId>`.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub events: Vec<HookEventName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#match: Option<IndexMap<String, HookMatchViewValue>>,
    /// The handler's kind only; its program, address and environment are not in a view.
    pub handler: HookViewHandler,
    /// `enabled: false` in its definition: declared, never run.
    pub enabled: bool,
    /// Whether its scope is one `hooks.sources` counts: a hook outside one never runs.
    pub counted: bool,
    pub trust: HookTrustView,
    /// Absent when the journal holds no delivery of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<HookLastOutcome>,
}

impl HookView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hook_ref: String,
        hook_id: String,
        scope: HookSource,
        source: String,
        events: Vec<HookEventName>,
        handler: HookViewHandler,
        enabled: bool,
        counted: bool,
        trust: HookTrustView,
    ) -> Self {
        Self {
            hook_ref,
            hook_id,
            scope,
            source,
            workflow_id: None,
            node_id: None,
            events,
            r#match: None,
            handler,
            enabled,
            counted,
            trust,
            last_outcome: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksListParams {
    /// Only hooks declared in this scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<HookSource>,
    /// Only hooks that name this event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<HookEventName>,
    /// Only hooks of this workflow and its nodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksListResult {
    /// In scope order (daemon, workflow, node), then declaration order.
    pub hooks: Vec<HookView>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksGetParams {
    pub hook_ref: String,
}

/// `hook: null` when the active generation declares no hook by that reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksGetResult {
    pub hook: Option<HookView>,
    pub as_of: String,
}

impl HooksGetResult {
    /// The fields without a default. The others have theirs.
    pub fn new(as_of: String) -> Self {
        Self { hook: None, as_of }
    }
}

/// `hooks.changed`: re-read `hooks.list`. Names no hook; not a cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksChangedParams {
    pub subscription_id: String,
    /// When the change was seen, by the daemon's clock. Not a cursor.
    pub at: String,
}

/// The hooks behind a permission ask (2.131), on its `context.hook` (`inputs.list`, `inputs.open`):
/// each hook whose `tool.pre` answer turned a call Orrery would have allowed into this ask. Ids and
/// the decision only: a reason or note a hook wrote is not carried. A note this build does not know
/// is not shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookAskNote {
    pub hooks: Vec<HookAskNoteHooks>,
}

/// The notes `permission.request` hooks answered an ask with (2.163, #2251), on its own
/// `context.hookNotes` (`inputs.list`, `inputs.open`, the run log's `human.requested`): each hook by
/// reference and id, and the text it answered `continue` with, for the person to read on the ask's
/// card. A hook's own words, never Orrery's: redacted of the run's secrets, at most
/// `HOOK_LIMITS.noteChars` characters, at most 8, and never an answer to the ask (a hook never
/// answers one). Its own key, not part of `context.hook`, so a client before 2.163 that parses
/// `context.hook` strictly still reads it and ignores this. A note this build does not know is not shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookAskNotes {
    pub notes: Vec<HookAskNotesNotes>,
}

/// What trusting a hook would record (`HookTrustStore.inspect`): what the owner reviews.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookTrustReviewView {
    pub hook_ref: String,
    pub definition_digest: String,
    /// The program's real path on the daemon's host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_digest: Option<String>,
    /// The interpreter's or shell's absolute path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interpreter_path: Option<String>,
}

impl HookTrustReviewView {
    /// The fields without a default. The others have theirs.
    pub fn new(hook_ref: String, definition_digest: String) -> Self {
        Self {
            hook_ref,
            definition_digest,
            program_path: None,
            program_digest: None,
            interpreter_path: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksTrustParams {
    pub hook_ref: String,
    /// Exactly what was reviewed, from a `hooks.trust` answer without it. Absent: nothing is
    /// trusted, and the answer is the review.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewed: Option<HooksTrustParamsReviewed>,
}

impl HooksTrustParams {
    /// The fields without a default. The others have theirs.
    pub fn new(hook_ref: String) -> Self {
        Self {
            hook_ref,
            reviewed: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HooksTrustResult {
    NotTrusted(HooksTrustResultNotTrusted),
    Trusted(HooksTrustResultTrusted),
}

impl<'de> Deserialize<'de> for HooksTrustResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("trusted").and_then(Value::as_bool) {
            Some(false) => types::read(value).map(Self::NotTrusted),
            Some(true) => types::read(value).map(Self::Trusted),
            _ => Err(types::unknown_tag("HooksTrustResult", "trusted", &value)),
        }
    }
}

impl HooksTrustResult {
    pub fn as_of(&self) -> &str {
        match self {
            Self::NotTrusted(inner) => &inner.as_of,
            Self::Trusted(inner) => &inner.as_of,
        }
    }
}

impl From<HooksTrustResultNotTrusted> for HooksTrustResult {
    fn from(value: HooksTrustResultNotTrusted) -> Self {
        Self::NotTrusted(value)
    }
}

impl From<HooksTrustResultTrusted> for HooksTrustResult {
    fn from(value: HooksTrustResultTrusted) -> Self {
        Self::Trusted(value)
    }
}

/// `revoked: false` when the hook was not trusted. Applies at every run's next hook call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksRevokeResult {
    pub hook_ref: String,
    pub revoked: bool,
    pub as_of: String,
}

/// The event `hooks.test` runs a hook against: a fixture (a version 1 lifecycle event, with the run
/// and step context its envelope needs when it names them), or a recorded event of a run the caller
/// may read, by its log's `seq` (and `index` among the lifecycle events that record maps to).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookTestFixture {
    pub event: LifecycleEvent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<HookEnvelopeRun>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<HookEnvelopeStep>,
}

impl HookTestFixture {
    /// The fields without a default. The others have theirs.
    pub fn new(event: LifecycleEvent) -> Self {
        Self {
            event,
            run: None,
            step: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookTestRecorded {
    pub run_id: String,
    pub seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
}

impl HookTestRecorded {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, seq: i64) -> Self {
        Self {
            run_id,
            seq,
            index: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksTestParams {
    pub hook_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixture: Option<HookTestFixture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorded: Option<HookTestRecorded>,
    /// Protocol 2.201: this client reads `assurance` and the `job-object` route. The answer's schema
    /// is strict, so both are left out for one that does not say so (`hooksTestForReader`). A daemon
    /// without the parameter refuses it, so it is sent only to one that lists it in
    /// `hello.hookFields`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assurance: bool,
}

impl HooksTestParams {
    /// The fields without a default. The others have theirs.
    pub fn new(hook_ref: String) -> Self {
        Self {
            hook_ref,
            fixture: None,
            recorded: None,
            assurance: false,
        }
    }
}

/// One test run. `decision` only from an end a delivery would accept (`verified` in the
/// pid-namespace route on Linux, `observed` with `assurance: job` in the job-object route on
/// Windows); elsewhere `outcome` is `failed` with `completion-unverified`, as a delivery would not take the answer either. Never
/// stdout, stderr, a reason, context or note the hook wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksTestResult {
    pub hook_ref: String,
    /// The test's own delivery id; never a recorded delivery's.
    pub delivery_id: String,
    pub event: HookEventName,
    /// Whether its matcher and scope take the event; it runs either way.
    pub matched: bool,
    pub outcome: HooksTestResultOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HooksTestResultDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    pub completion: HooksTestResultCompletion,
    /// What an `observed` end still assures. Only to a client that asks with `assurance` (`hooksTestForReader`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assurance: Option<HookAssurance>,
    /// The route it ran in. `job-object` only to a client that asks with `assurance` (`hooksTestForReader`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub containment: Option<HooksTestResultContainment>,
    pub exit_code: Option<i64>,
    pub duration_ms: i64,
    pub as_of: String,
}

impl HooksTestResult {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hook_ref: String,
        delivery_id: String,
        event: HookEventName,
        matched: bool,
        outcome: HooksTestResultOutcome,
        completion: HooksTestResultCompletion,
        duration_ms: i64,
        as_of: String,
    ) -> Self {
        Self {
            hook_ref,
            delivery_id,
            event,
            matched,
            outcome,
            decision: None,
            reason_code: None,
            completion,
            assurance: None,
            containment: None,
            exit_code: None,
            duration_ms,
            as_of,
        }
    }
}

/// One delivery from the hook journal: ids, states, attempt numbers and fixed codes only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDeliveryView {
    pub delivery_id: String,
    pub hook_ref: String,
    pub hook_id: String,
    pub event: HookEventName,
    /// Which log its event is in.
    pub source: HookDeliveryViewSource,
    pub state: HookDeliveryViewState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    pub attempts: i64,
    /// How many times it was retried after failing (`hooks.deliveries.retry`); absent when never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reopened: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    pub opened_at: String,
    pub updated_at: String,
    /// A pending delivery waiting out its backoff: not before this time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion: Option<HookDeliveryViewCompletion>,
    /// What an `observed` end still assures. Only to a client that asks with `assurance` (`hookDeliveryForReader`).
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
}

impl HookDeliveryView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        delivery_id: String,
        hook_ref: String,
        hook_id: String,
        event: HookEventName,
        source: HookDeliveryViewSource,
        state: HookDeliveryViewState,
        attempts: i64,
        opened_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            delivery_id,
            hook_ref,
            hook_id,
            event,
            source,
            state,
            reason_code: None,
            attempts,
            reopened: None,
            run_id: None,
            step_run_id: None,
            opened_at,
            updated_at,
            not_before: None,
            completion: None,
            assurance: None,
            exit_code: None,
            duration_ms: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksDeliveriesListParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<HooksDeliveriesListParamsState>,
    /// At most this many, most recently changed first; 100 by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    /// Protocol 2.201: this client reads `assurance`, as `hooks.test`'s.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assurance: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksDeliveriesListResult {
    /// Most recently changed first.
    pub deliveries: Vec<HookDeliveryView>,
    /// More matched than `limit`.
    pub truncated: bool,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksDeliveriesRetryParams {
    pub delivery_id: String,
}

/// The delivery, `pending` again under the same id. Never with `assurance`: the method names no reader.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksDeliveriesRetryResult {
    pub delivery: HookDeliveryView,
    pub as_of: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct HookTrustViewTrusted {}

impl Serialize for HookTrustViewTrusted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "trusted")?;
        map.end()
    }
}

impl HookTrustViewTrusted {
    pub const STATE: &'static str = "trusted";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HookTrustViewUntrusted {
    pub reason: HookTrustViewUntrustedReason,
}

impl Serialize for HookTrustViewUntrusted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "untrusted")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl HookTrustViewUntrusted {
    pub const STATE: &'static str = "untrusted";
}

orrery_schema::string_enum! {
    pub enum HookTrustViewUntrustedReason {
        Untrusted = "untrusted",
        DefinitionChanged = "definition-changed",
        ProgramMoved = "program-moved",
        ProgramChanged = "program-changed",
        ProgramUnreadable = "program-unreadable",
        PinnedCopyDamaged = "pinned-copy-damaged",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct HookTrustViewUnknown {}

impl Serialize for HookTrustViewUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.end()
    }
}

impl HookTrustViewUnknown {
    pub const STATE: &'static str = "unknown";
}

orrery_schema::string_enum! {
    /// `pending` and `running` are not final; the others are.
    pub enum HookLastOutcomeState {
        Pending = "pending",
        Running = "running",
        Succeeded = "succeeded",
        Failed = "failed",
        Skipped = "skipped",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchViewValue {
    String(String),
    List(Vec<String>),
}

impl<'de> Deserialize<'de> for HookMatchViewValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchViewValue"))
    }
}

/// A matcher as declared: each field one pattern or a list of them.
pub type HookMatchView = IndexMap<String, HookMatchViewValue>;

orrery_schema::string_enum! {
    /// The handler's kind only; its program, address and environment are not in a view.
    pub enum HookViewHandler {
        Command = "command",
        Http = "http",
        Mcp = "mcp",
        Orrery = "orrery",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookAskNoteHooks {
    pub hook_ref: String,
    pub hook_id: String,
}

impl Serialize for HookAskNoteHooks {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("hookRef", &self.hook_ref)?;
        map.serialize_entry("hookId", &self.hook_id)?;
        map.serialize_entry("decision", "ask")?;
        map.end()
    }
}

impl HookAskNoteHooks {
    pub const DECISION: &'static str = "ask";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookAskNotesNotes {
    pub hook_ref: String,
    pub hook_id: String,
    pub note: String,
}

/// Exactly what was reviewed, from a `hooks.trust` answer without it. Absent: nothing is
/// trusted, and the answer is the review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksTrustParamsReviewed {
    pub definition_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interpreter_path: Option<String>,
}

impl HooksTrustParamsReviewed {
    /// The fields without a default. The others have theirs.
    pub fn new(definition_digest: String) -> Self {
        Self {
            definition_digest,
            program_digest: None,
            interpreter_path: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksTrustResultNotTrusted {
    pub review: HookTrustReviewView,
    pub as_of: String,
}

impl Serialize for HooksTrustResultNotTrusted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("trusted", &false)?;
        map.serialize_entry("review", &self.review)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl HooksTrustResultNotTrusted {
    pub const TRUSTED: bool = false;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksTrustResultTrusted {
    pub hook_ref: String,
    pub trust_hash: String,
    pub program_digest: Option<String>,
    pub trusted_at: String,
    pub as_of: String,
}

impl Serialize for HooksTrustResultTrusted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("trusted", &true)?;
        map.serialize_entry("hookRef", &self.hook_ref)?;
        map.serialize_entry("trustHash", &self.trust_hash)?;
        if let Some(value) = &self.program_digest {
            map.serialize_entry("programDigest", value)?;
        }
        map.serialize_entry("trustedAt", &self.trusted_at)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl HooksTrustResultTrusted {
    pub const TRUSTED: bool = true;
}

impl HooksTrustResultTrusted {
    /// The fields without a default. The others have theirs.
    pub fn new(hook_ref: String, trust_hash: String, trusted_at: String, as_of: String) -> Self {
        Self {
            hook_ref,
            trust_hash,
            program_digest: None,
            trusted_at,
            as_of,
        }
    }
}

pub type HooksRevokeParams = HooksGetParams;

orrery_schema::string_enum! {
    pub enum HooksTestResultOutcome {
        Ok = "ok",
        Failed = "failed",
    }
}

orrery_schema::string_enum! {
    pub enum HooksTestResultDecision {
        Continue = "continue",
        Ask = "ask",
        Deny = "deny",
        Block = "block",
        Retry = "retry",
        Fail = "fail",
        Hold = "hold",
    }
}

orrery_schema::string_enum! {
    pub enum HooksTestResultCompletion {
        Verified = "verified",
        Observed = "observed",
        Unknown = "unknown",
        NotStarted = "not-started",
    }
}

orrery_schema::string_enum! {
    /// The route it ran in. `job-object` only to a client that asks with `assurance` (`hooksTestForReader`).
    pub enum HooksTestResultContainment {
        PidNamespace = "pid-namespace",
        Cgroup = "cgroup",
        JobObject = "job-object",
    }
}

orrery_schema::string_enum! {
    /// Which log its event is in.
    pub enum HookDeliveryViewSource {
        Run = "run",
        Plan = "plan",
        Memory = "memory",
        Daemon = "daemon",
    }
}

orrery_schema::string_enum! {
    pub enum HookDeliveryViewState {
        Pending = "pending",
        Running = "running",
        Succeeded = "succeeded",
        Failed = "failed",
        Skipped = "skipped",
    }
}

orrery_schema::string_enum! {
    pub enum HookDeliveryViewCompletion {
        Verified = "verified",
        Observed = "observed",
        Unknown = "unknown",
        NotStarted = "not-started",
    }
}

orrery_schema::string_enum! {
    pub enum HooksDeliveriesListParamsState {
        Pending = "pending",
        Running = "running",
        Succeeded = "succeeded",
        Failed = "failed",
        Skipped = "skipped",
    }
}

/// `HookTrustViewSchema`
pub static HOOK_TRUST_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1227);
/// `HookLastOutcomeSchema`
pub static HOOK_LAST_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1230);
/// `HookMatchViewSchema`
pub static HOOK_MATCH_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1232);
/// `HookViewSchema`
pub static HOOK_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1238);
/// `HooksListParamsSchema`
pub static HOOKS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1241);
/// `HooksListResultSchema`
pub static HOOKS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1243);
/// `HooksGetParamsSchema`
pub static HOOKS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1244);
/// `HooksGetResultSchema`
pub static HOOKS_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1246);
/// `HooksChangedParamsSchema`
pub static HOOKS_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1247);
/// `HookAskNoteSchema`
pub static HOOK_ASK_NOTE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1251);
/// `HookAskNotesSchema`
pub static HOOK_ASK_NOTES_SCHEMA: Schema = Schema::at(&super::GRAPH, 1255);
/// `Digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1256);
/// `HookTrustReviewViewSchema`
pub static HOOK_TRUST_REVIEW_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1258);
/// `HooksTrustParamsSchema`
pub static HOOKS_TRUST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1261);
/// `HooksTrustResultSchema`
pub static HOOKS_TRUST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1264);
/// `HooksRevokeParamsSchema`
pub static HOOKS_REVOKE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1265);
/// `HooksRevokeResultSchema`
pub static HOOKS_REVOKE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1266);
/// `HookTestFixtureSchema`
pub static HOOK_TEST_FIXTURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1269);
/// `HookTestRecordedSchema`
pub static HOOK_TEST_RECORDED_SCHEMA: Schema = Schema::at(&super::GRAPH, 1270);
/// `HooksTestParamsSchema`
pub static HOOKS_TEST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1273);
/// `HooksTestResultSchema`
pub static HOOKS_TEST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1282);
/// `HookDeliveryViewSchema`
pub static HOOK_DELIVERY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1286);
/// `HooksDeliveriesListParamsSchema`
pub static HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1290);
/// `HooksDeliveriesListResultSchema`
pub static HOOKS_DELIVERIES_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1292);
/// `HooksDeliveriesRetryParamsSchema`
pub static HOOKS_DELIVERIES_RETRY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1293);
/// `HooksDeliveriesRetryResultSchema`
pub static HOOKS_DELIVERIES_RETRY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1294);
orrery_schema::parsed!(HookTrustView, HOOK_TRUST_VIEW_SCHEMA);
orrery_schema::parsed!(HookLastOutcome, HOOK_LAST_OUTCOME_SCHEMA);
orrery_schema::parsed!(HookView, HOOK_VIEW_SCHEMA);
orrery_schema::parsed!(HooksListParams, HOOKS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(HooksListResult, HOOKS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(HooksGetParams, HOOKS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(HooksGetResult, HOOKS_GET_RESULT_SCHEMA);
orrery_schema::parsed!(HooksChangedParams, HOOKS_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(HookAskNote, HOOK_ASK_NOTE_SCHEMA);
orrery_schema::parsed!(HookAskNotes, HOOK_ASK_NOTES_SCHEMA);
orrery_schema::parsed!(HookTrustReviewView, HOOK_TRUST_REVIEW_VIEW_SCHEMA);
orrery_schema::parsed!(HooksTrustParams, HOOKS_TRUST_PARAMS_SCHEMA);
orrery_schema::parsed!(HooksTrustResult, HOOKS_TRUST_RESULT_SCHEMA);
orrery_schema::parsed!(HooksRevokeResult, HOOKS_REVOKE_RESULT_SCHEMA);
orrery_schema::parsed!(HookTestFixture, HOOK_TEST_FIXTURE_SCHEMA);
orrery_schema::parsed!(HookTestRecorded, HOOK_TEST_RECORDED_SCHEMA);
orrery_schema::parsed!(HooksTestParams, HOOKS_TEST_PARAMS_SCHEMA);
orrery_schema::parsed!(HooksTestResult, HOOKS_TEST_RESULT_SCHEMA);
orrery_schema::parsed!(HookDeliveryView, HOOK_DELIVERY_VIEW_SCHEMA);
orrery_schema::parsed!(HooksDeliveriesListParams, HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(HooksDeliveriesListResult, HOOKS_DELIVERIES_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(HooksDeliveriesRetryParams, HOOKS_DELIVERIES_RETRY_PARAMS_SCHEMA);
orrery_schema::parsed!(HooksDeliveriesRetryResult, HOOKS_DELIVERIES_RETRY_RESULT_SCHEMA);
