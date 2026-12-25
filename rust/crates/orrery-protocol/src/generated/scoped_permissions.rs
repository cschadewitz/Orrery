//! Generated from packages/protocol/src/scoped-permissions.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::live_input::LiveDecisionTarget;
use super::operator_reads::OperatorTarget;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ref {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Observation {
    pub status: ObservationStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Ref>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
}

impl Observation {
    /// The fields without a default. The others have theirs.
    pub fn new(status: ObservationStatus) -> Self {
        Self {
            status,
            source: None,
            observed_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardDecisionView {
    pub disclosure: GuardDecisionViewDisclosure,
    pub diagnostic: GuardDecisionViewDiagnostic,
    pub coverage: GuardDecisionViewCoverage,
    pub support: GuardDecisionViewSupport,
    pub decision: GuardDecisionViewDecision,
    pub authorizer: GuardDecisionViewAuthorizer,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authorizer_reference: Option<Ref>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<GuardDecisionViewMatchedRule>,
    pub authority_kind: GuardDecisionViewAuthorityKind,
    pub authority: GuardDecisionViewAuthority,
    pub expiry: GuardDecisionViewExpiry,
    pub revocation: GuardDecisionViewRevocation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation_latency_ms: Option<f64>,
    pub review: GuardDecisionViewReview,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_reference: Option<Ref>,
    pub execution: GuardDecisionViewExecution,
    pub observations: GuardDecisionViewObservations,
}

impl GuardDecisionView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        disclosure: GuardDecisionViewDisclosure,
        diagnostic: GuardDecisionViewDiagnostic,
        coverage: GuardDecisionViewCoverage,
        support: GuardDecisionViewSupport,
        decision: GuardDecisionViewDecision,
        authorizer: GuardDecisionViewAuthorizer,
        authority_kind: GuardDecisionViewAuthorityKind,
        authority: GuardDecisionViewAuthority,
        expiry: GuardDecisionViewExpiry,
        revocation: GuardDecisionViewRevocation,
        review: GuardDecisionViewReview,
        execution: GuardDecisionViewExecution,
        observations: GuardDecisionViewObservations,
    ) -> Self {
        Self {
            disclosure,
            diagnostic,
            coverage,
            support,
            decision,
            authorizer,
            authorizer_reference: None,
            matched_rule: None,
            authority_kind,
            authority,
            expiry,
            revocation,
            revocation_latency_ms: None,
            review,
            review_reference: None,
            execution,
            observations,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedPermissionScope {
    pub principal: String,
    pub operation: String,
    pub resources: String,
    pub environment: String,
    pub lifetime: String,
    pub limits: String,
    pub authorizer: String,
    pub coverage: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handle {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub handle: String,
}

orrery_schema::string_enum! {
    pub enum Outcome {
        Ready = "ready",
        Pending = "pending",
        Saved = "saved",
        Refused = "refused",
        Uncertain = "uncertain",
        Answered = "answered",
        Cancelled = "cancelled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedPermissionScopedPermissionsReviewParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub input: LiveDecisionTarget,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedPermissionScopedPermissionsReviewResult {
    pub handle: String,
    pub review_until: f64,
    pub scope: ScopedPermissionScope,
    pub required_review: ScopedPermissionScopedPermissionsReviewResultRequiredReview,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standing_review: Option<ScopedPermissionScopedPermissionsReviewResultStandingReview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save_eligibility: Option<ScopedPermissionScopedPermissionsReviewResultSaveEligibility>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_execution_intent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_window_ms: Option<i64>,
    pub decision: GuardDecisionView,
}

impl ScopedPermissionScopedPermissionsReviewResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        handle: String,
        review_until: f64,
        scope: ScopedPermissionScope,
        required_review: ScopedPermissionScopedPermissionsReviewResultRequiredReview,
        decision: GuardDecisionView,
    ) -> Self {
        Self {
            handle,
            review_until,
            scope,
            required_review,
            standing_review: None,
            save_eligibility: None,
            pending_execution_intent: false,
            execution_window_ms: None,
            decision,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedPermissionScopedPermissionsChooseParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub handle: String,
    pub choice: ScopedPermissionScopedPermissionsChooseParamsChoice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedPermissionScopedPermissionsChooseResult {
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedPermissionScopedPermissionsInspectResult {
    pub outcome: Outcome,
    pub retained_rule: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ScopedPermissionScopedPermissionsCancelResult {}

impl Serialize for ScopedPermissionScopedPermissionsCancelResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("outcome", "cancelled")?;
        map.end()
    }
}

impl ScopedPermissionScopedPermissionsCancelResult {
    pub const OUTCOME: &'static str = "cancelled";
}

orrery_schema::string_enum! {
    pub enum ObservationStatus {
        Observed = "observed",
        NotObserved = "not-observed",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewDisclosure {
        Complete = "complete",
        Unavailable = "unavailable",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewDiagnostic {
        None = "none",
        InvalidInput = "invalid-input",
        ProjectionUnavailable = "projection-unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardDecisionViewCoverage {
    pub tier: GuardDecisionViewCoverageTier,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<Ref>,
}

impl GuardDecisionViewCoverage {
    /// The fields without a default. The others have theirs.
    pub fn new(tier: GuardDecisionViewCoverageTier) -> Self {
        Self { tier, reference: None }
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewCoverageTier {
        Unknown = "unknown",
        Observation = "observation",
        PolicyPerAsk = "policy-per-ask",
        VerifiedPerExecution = "verified-per-execution",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewSupport {
        Unsupported = "unsupported",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewDecision {
        Allow = "allow",
        Deny = "deny",
        RequireHuman = "require-human",
        Indeterminate = "indeterminate",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewAuthorizer {
        Rule = "rule",
        Human = "human",
        Unknown = "unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardDecisionViewMatchedRule {
    pub rule: Ref,
    pub revision: Ref,
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewAuthorityKind {
        OneShot = "one-shot",
        StoredRule = "stored-rule",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewAuthority {
        Current = "current",
        Expired = "expired",
        Revoked = "revoked",
        Unknown = "unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum GuardDecisionViewExpiry {
    Bounded(GuardDecisionViewExpiryBounded),
    UnboundedUnknown(GuardDecisionViewExpiryUnboundedUnknown),
}

impl<'de> Deserialize<'de> for GuardDecisionViewExpiry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("bounded") => types::read(value).map(Self::Bounded),
            Some("unbounded") | Some("unknown") => types::read(value).map(Self::UnboundedUnknown),
            _ => Err(types::unknown_tag("GuardDecisionViewExpiry", "state", &value)),
        }
    }
}

impl GuardDecisionViewExpiry {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Bounded(_) => "bounded",
            Self::UnboundedUnknown(inner) => inner.state.as_str(),
        }
    }
}

impl From<GuardDecisionViewExpiryBounded> for GuardDecisionViewExpiry {
    fn from(value: GuardDecisionViewExpiryBounded) -> Self {
        Self::Bounded(value)
    }
}

impl From<GuardDecisionViewExpiryUnboundedUnknown> for GuardDecisionViewExpiry {
    fn from(value: GuardDecisionViewExpiryUnboundedUnknown) -> Self {
        Self::UnboundedUnknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct GuardDecisionViewExpiryBounded {
    pub at: String,
}

impl Serialize for GuardDecisionViewExpiryBounded {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "bounded")?;
        map.serialize_entry("at", &self.at)?;
        map.end()
    }
}

impl GuardDecisionViewExpiryBounded {
    pub const STATE: &'static str = "bounded";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardDecisionViewExpiryUnboundedUnknown {
    pub state: GuardDecisionViewExpiryUnboundedUnknownState,
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewExpiryUnboundedUnknownState {
        Unbounded = "unbounded",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewRevocation {
        Active = "active",
        Revoked = "revoked",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewReview {
        Fit = "fit",
        NotFit = "not-fit",
        Indeterminate = "indeterminate",
        Unavailable = "unavailable",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum GuardDecisionViewExecution {
        NotDispatched = "not-dispatched",
        Completed = "completed",
        Failed = "failed",
        ExecutionUnknown = "execution-unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardDecisionViewObservations {
    pub recording: Observation,
    pub delivery: Observation,
    pub dispatch: Observation,
    pub effect: Observation,
}

orrery_schema::string_enum! {
    pub enum ScopedPermissionScopedPermissionsReviewResultRequiredReview {
        Passed = "passed",
        Failed = "failed",
        Unavailable = "unavailable",
    }
}

orrery_schema::string_enum! {
    pub enum ScopedPermissionScopedPermissionsReviewResultStandingReview {
        Available = "available",
        Unavailable = "unavailable",
    }
}

orrery_schema::string_enum! {
    pub enum ScopedPermissionScopedPermissionsReviewResultSaveEligibility {
        Eligible = "eligible",
        Unavailable = "unavailable",
    }
}

orrery_schema::string_enum! {
    pub enum ScopedPermissionScopedPermissionsChooseParamsChoice {
        Save = "save",
        AllowOnce = "allow-once",
        Deny = "deny",
    }
}

/// `ref`
pub static REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 2479);
/// `observation`
pub static OBSERVATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2482);
/// `GuardDecisionViewSchema`
pub static GUARD_DECISION_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2502);
/// `ScopedPermissionScopeSchema`
pub static SCOPED_PERMISSION_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2503);
/// `handle`
pub static HANDLE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2504);
/// `outcome`
pub static OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 2505);
/// `SCOPED_PERMISSION_CONTRACTS`
pub static SCOPED_PERMISSION_CONTRACTS: SchemaTable = SchemaTable::new(&[
    ("scopedPermissions.review/params", &super::GRAPH, 2506),
    ("scopedPermissions.review/result", &super::GRAPH, 2512),
    ("scopedPermissions.choose/params", &super::GRAPH, 2514),
    ("scopedPermissions.choose/result", &super::GRAPH, 2515),
    ("scopedPermissions.inspect/params", &super::GRAPH, 2504),
    ("scopedPermissions.inspect/result", &super::GRAPH, 2516),
    ("scopedPermissions.cancel/params", &super::GRAPH, 2504),
    ("scopedPermissions.cancel/result", &super::GRAPH, 2518),
]);
orrery_schema::parsed!(Ref, REF_SCHEMA);
orrery_schema::parsed!(Observation, OBSERVATION_SCHEMA);
orrery_schema::parsed!(GuardDecisionView, GUARD_DECISION_VIEW_SCHEMA);
orrery_schema::parsed!(ScopedPermissionScope, SCOPED_PERMISSION_SCOPE_SCHEMA);
orrery_schema::parsed!(Handle, HANDLE_SCHEMA);
