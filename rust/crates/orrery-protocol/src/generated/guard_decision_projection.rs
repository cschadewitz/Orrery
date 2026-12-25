//! Generated from packages/protocol/src/guard-decision-projection.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardSafeReference {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorityStamp {
    pub captured_generation: String,
    pub current_policy_revision: String,
    pub authority_revision: String,
    pub revocation_epoch: String,
    pub lease_epoch: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub action_binding_ref: String,
    pub coverage_id: String,
    pub authority: AuthorityStamp,
}

impl Serialize for Binding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("actionBindingRef", &self.action_binding_ref)?;
        map.serialize_entry("coverageId", &self.coverage_id)?;
        map.serialize_entry("authority", &self.authority)?;
        map.end()
    }
}

impl Binding {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Verdict {
    Allow(VerdictAllow),
    Other(VerdictOther),
}

impl<'de> Deserialize<'de> for Verdict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("outcome").and_then(Value::as_str) {
            Some("allow") => types::read(value).map(Self::Allow),
            Some("deny") | Some("require-human") | Some("indeterminate") => types::read(value).map(Self::Other),
            _ => Err(types::unknown_tag("Verdict", "outcome", &value)),
        }
    }
}

impl Verdict {
    pub fn outcome(&self) -> &'static str {
        match self {
            Self::Allow(_) => "allow",
            Self::Other(inner) => inner.outcome.as_str(),
        }
    }

    pub fn action_binding_ref(&self) -> &str {
        match self {
            Self::Allow(inner) => &inner.action_binding_ref,
            Self::Other(inner) => &inner.action_binding_ref,
        }
    }

    pub fn coverage_id(&self) -> &str {
        match self {
            Self::Allow(inner) => &inner.coverage_id,
            Self::Other(inner) => &inner.coverage_id,
        }
    }

    pub fn authority(&self) -> &AuthorityStamp {
        match self {
            Self::Allow(inner) => &inner.authority,
            Self::Other(inner) => &inner.authority,
        }
    }
}

impl From<VerdictAllow> for Verdict {
    fn from(value: VerdictAllow) -> Self {
        Self::Allow(value)
    }
}

impl From<VerdictOther> for Verdict {
    fn from(value: VerdictOther) -> Self {
        Self::Other(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub action_binding_ref: String,
    pub coverage_id: String,
    pub authority: AuthorityStamp,
    pub review_id: String,
    pub judge_version: String,
    pub projection_binding_ref: String,
    pub reason_code: String,
    pub execution: ReviewExecution,
    pub result: ReviewResult,
}

impl Serialize for Review {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("actionBindingRef", &self.action_binding_ref)?;
        map.serialize_entry("coverageId", &self.coverage_id)?;
        map.serialize_entry("authority", &self.authority)?;
        map.serialize_entry("reviewId", &self.review_id)?;
        map.serialize_entry("judgeVersion", &self.judge_version)?;
        map.serialize_entry("projectionBindingRef", &self.projection_binding_ref)?;
        map.serialize_entry("reasonCode", &self.reason_code)?;
        map.serialize_entry("execution", &self.execution)?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl Review {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub coverage_id: String,
    pub boundary_id: String,
    pub provider: String,
    pub provider_version: String,
    pub adapter_version: String,
    pub tool: String,
    pub tool_schema_version: String,
    pub host_id: String,
    pub platform: String,
    pub level: CoverageLevel,
    pub evidence: CoverageEvidence,
    pub negotiated_hook: CoverageNegotiatedHook,
    pub protected_configuration: CoverageProtectedConfiguration,
    pub guaranteed_effects: Vec<String>,
    pub unsupported_paths: Vec<String>,
}

impl Serialize for Coverage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("coverageId", &self.coverage_id)?;
        map.serialize_entry("boundaryId", &self.boundary_id)?;
        map.serialize_entry("provider", &self.provider)?;
        map.serialize_entry("providerVersion", &self.provider_version)?;
        map.serialize_entry("adapterVersion", &self.adapter_version)?;
        map.serialize_entry("tool", &self.tool)?;
        map.serialize_entry("toolSchemaVersion", &self.tool_schema_version)?;
        map.serialize_entry("hostId", &self.host_id)?;
        map.serialize_entry("platform", &self.platform)?;
        map.serialize_entry("level", &self.level)?;
        map.serialize_entry("evidence", &self.evidence)?;
        map.serialize_entry("negotiatedHook", &self.negotiated_hook)?;
        map.serialize_entry("protectedConfiguration", &self.protected_configuration)?;
        map.serialize_entry("guaranteedEffects", &self.guaranteed_effects)?;
        map.serialize_entry("unsupportedPaths", &self.unsupported_paths)?;
        map.end()
    }
}

impl Coverage {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ObservedFact {
    Complete(ObservedFactComplete),
    Absent(ObservedFactAbsent),
    Unknown(ObservedFactUnknown),
}

impl<'de> Deserialize<'de> for ObservedFact {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("ObservedFact", "state", &value)),
        }
    }
}

impl ObservedFact {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<ObservedFactComplete> for ObservedFact {
    fn from(value: ObservedFactComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<ObservedFactAbsent> for ObservedFact {
    fn from(value: ObservedFactAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<ObservedFactUnknown> for ObservedFact {
    fn from(value: ObservedFactUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<InputUnsupported>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<InputReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_authority: Option<InputCurrentAuthority>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authority_kind: Option<InputAuthorityKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<InputExpiresAt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation: Option<InputRevocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation_latency_ms: Option<InputRevocationLatencyMs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observations: Option<InputObservations>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerdictAllow {
    pub action_binding_ref: String,
    pub coverage_id: String,
    pub authority: AuthorityStamp,
    pub authorized_by: VerdictAllowAuthorizedBy,
    pub judge_result_ref: Option<String>,
}

impl Serialize for VerdictAllow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("actionBindingRef", &self.action_binding_ref)?;
        map.serialize_entry("coverageId", &self.coverage_id)?;
        map.serialize_entry("authority", &self.authority)?;
        map.serialize_entry("outcome", "allow")?;
        map.serialize_entry("authorizedBy", &self.authorized_by)?;
        if let Some(value) = &self.judge_result_ref {
            map.serialize_entry("judgeResultRef", value)?;
        }
        map.end()
    }
}

impl VerdictAllow {
    pub const VERSION: i64 = 1;
    pub const OUTCOME: &'static str = "allow";
}

impl VerdictAllow {
    /// The fields without a default. The others have theirs.
    pub fn new(
        action_binding_ref: String,
        coverage_id: String,
        authority: AuthorityStamp,
        authorized_by: VerdictAllowAuthorizedBy,
    ) -> Self {
        Self {
            action_binding_ref,
            coverage_id,
            authority,
            authorized_by,
            judge_result_ref: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum VerdictAllowAuthorizedBy {
    Rule(VerdictAllowAuthorizedByRule),
    Human(VerdictAllowAuthorizedByHuman),
}

impl<'de> Deserialize<'de> for VerdictAllowAuthorizedBy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("rule") => types::read(value).map(Self::Rule),
            Some("human") => types::read(value).map(Self::Human),
            _ => Err(types::unknown_tag("VerdictAllowAuthorizedBy", "kind", &value)),
        }
    }
}

impl VerdictAllowAuthorizedBy {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Rule(_) => "rule",
            Self::Human(_) => "human",
        }
    }
}

impl From<VerdictAllowAuthorizedByRule> for VerdictAllowAuthorizedBy {
    fn from(value: VerdictAllowAuthorizedByRule) -> Self {
        Self::Rule(value)
    }
}

impl From<VerdictAllowAuthorizedByHuman> for VerdictAllowAuthorizedBy {
    fn from(value: VerdictAllowAuthorizedByHuman) -> Self {
        Self::Human(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerdictAllowAuthorizedByRule {
    pub rule_id: String,
    pub rule_revision: String,
}

impl Serialize for VerdictAllowAuthorizedByRule {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "rule")?;
        map.serialize_entry("ruleId", &self.rule_id)?;
        map.serialize_entry("ruleRevision", &self.rule_revision)?;
        map.end()
    }
}

impl VerdictAllowAuthorizedByRule {
    pub const KIND: &'static str = "rule";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerdictAllowAuthorizedByHuman {
    pub accepted_answer_ref: String,
}

impl Serialize for VerdictAllowAuthorizedByHuman {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "human")?;
        map.serialize_entry("acceptedAnswerRef", &self.accepted_answer_ref)?;
        map.end()
    }
}

impl VerdictAllowAuthorizedByHuman {
    pub const KIND: &'static str = "human";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerdictOther {
    pub action_binding_ref: String,
    pub coverage_id: String,
    pub authority: AuthorityStamp,
    pub outcome: VerdictOtherOutcome,
    pub reason: String,
}

impl Serialize for VerdictOther {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("actionBindingRef", &self.action_binding_ref)?;
        map.serialize_entry("coverageId", &self.coverage_id)?;
        map.serialize_entry("authority", &self.authority)?;
        map.serialize_entry("outcome", &self.outcome)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl VerdictOther {
    pub const VERSION: i64 = 1;
}

orrery_schema::string_enum! {
    pub enum VerdictOtherOutcome {
        Deny = "deny",
        RequireHuman = "require-human",
        Indeterminate = "indeterminate",
    }
}

orrery_schema::string_enum! {
    pub enum ReviewExecution {
        Evaluated = "evaluated",
        Unavailable = "unavailable",
    }
}

orrery_schema::string_enum! {
    pub enum ReviewResult {
        Fit = "fit",
        NotFit = "not-fit",
        Indeterminate = "indeterminate",
    }
}

orrery_schema::string_enum! {
    pub enum CoverageLevel {
        Unknown = "unknown",
        Observation = "observation",
        PolicyPerAsk = "policy-per-ask",
        VerifiedPerExecution = "verified-per-execution",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageEvidence {
    pub source_refs: Vec<String>,
    pub installed_refs: Vec<String>,
    pub independently_observed_effects: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoverageNegotiatedHook {
    Complete(CoverageNegotiatedHookComplete),
    Absent(CoverageNegotiatedHookAbsent),
    Unknown(CoverageNegotiatedHookUnknown),
}

impl<'de> Deserialize<'de> for CoverageNegotiatedHook {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("CoverageNegotiatedHook", "state", &value)),
        }
    }
}

impl CoverageNegotiatedHook {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<CoverageNegotiatedHookComplete> for CoverageNegotiatedHook {
    fn from(value: CoverageNegotiatedHookComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<CoverageNegotiatedHookAbsent> for CoverageNegotiatedHook {
    fn from(value: CoverageNegotiatedHookAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<CoverageNegotiatedHookUnknown> for CoverageNegotiatedHook {
    fn from(value: CoverageNegotiatedHookUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoverageNegotiatedHookComplete {
    pub value: String,
}

impl Serialize for CoverageNegotiatedHookComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl CoverageNegotiatedHookComplete {
    pub const STATE: &'static str = "complete";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoverageNegotiatedHookAbsent {
    pub reason: String,
}

impl Serialize for CoverageNegotiatedHookAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl CoverageNegotiatedHookAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoverageNegotiatedHookUnknown {
    pub reason: String,
}

impl Serialize for CoverageNegotiatedHookUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl CoverageNegotiatedHookUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoverageProtectedConfiguration {
    Complete(CoverageProtectedConfigurationComplete),
    Absent(CoverageProtectedConfigurationAbsent),
    Unknown(CoverageProtectedConfigurationUnknown),
}

impl<'de> Deserialize<'de> for CoverageProtectedConfiguration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("CoverageProtectedConfiguration", "state", &value)),
        }
    }
}

impl CoverageProtectedConfiguration {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<CoverageProtectedConfigurationComplete> for CoverageProtectedConfiguration {
    fn from(value: CoverageProtectedConfigurationComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<CoverageProtectedConfigurationAbsent> for CoverageProtectedConfiguration {
    fn from(value: CoverageProtectedConfigurationAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<CoverageProtectedConfigurationUnknown> for CoverageProtectedConfiguration {
    fn from(value: CoverageProtectedConfigurationUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoverageProtectedConfigurationComplete {
    pub value: String,
}

impl Serialize for CoverageProtectedConfigurationComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl CoverageProtectedConfigurationComplete {
    pub const STATE: &'static str = "complete";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoverageProtectedConfigurationAbsent {
    pub reason: String,
}

impl Serialize for CoverageProtectedConfigurationAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl CoverageProtectedConfigurationAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoverageProtectedConfigurationUnknown {
    pub reason: String,
}

impl Serialize for CoverageProtectedConfigurationUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl CoverageProtectedConfigurationUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ObservedFactComplete {
    pub value: ObservedFactCompleteValue,
}

impl Serialize for ObservedFactComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl ObservedFactComplete {
    pub const STATE: &'static str = "complete";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedFactCompleteValue {
    pub status: ObservedFactCompleteValueStatus,
    pub source_ref: String,
    pub observed_at: String,
}

orrery_schema::string_enum! {
    pub enum ObservedFactCompleteValueStatus {
        Observed = "observed",
        NotObserved = "not-observed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ObservedFactAbsent {
    pub reason: String,
}

impl Serialize for ObservedFactAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl ObservedFactAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ObservedFactUnknown {
    pub reason: String,
}

impl Serialize for ObservedFactUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl ObservedFactUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum InputUnsupported {
    Complete(InputUnsupportedComplete),
    Absent(InputUnsupportedAbsent),
    Unknown(InputUnsupportedUnknown),
}

impl<'de> Deserialize<'de> for InputUnsupported {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("InputUnsupported", "state", &value)),
        }
    }
}

impl InputUnsupported {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<InputUnsupportedComplete> for InputUnsupported {
    fn from(value: InputUnsupportedComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<InputUnsupportedAbsent> for InputUnsupported {
    fn from(value: InputUnsupportedAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<InputUnsupportedUnknown> for InputUnsupported {
    fn from(value: InputUnsupportedUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputUnsupportedComplete {
    pub value: bool,
}

impl Serialize for InputUnsupportedComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl InputUnsupportedComplete {
    pub const STATE: &'static str = "complete";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputUnsupportedAbsent {
    pub reason: String,
}

impl Serialize for InputUnsupportedAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputUnsupportedAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputUnsupportedUnknown {
    pub reason: String,
}

impl Serialize for InputUnsupportedUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputUnsupportedUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputReceipt {
    pub action_id: String,
    pub state: InputReceiptState,
    pub protected_evidence_ref: String,
}

impl Serialize for InputReceipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("actionId", &self.action_id)?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("protectedEvidenceRef", &self.protected_evidence_ref)?;
        map.end()
    }
}

impl InputReceipt {
    pub const VERSION: i64 = 1;
}

orrery_schema::string_enum! {
    pub enum InputReceiptState {
        NotDispatched = "not-dispatched",
        Completed = "completed",
        Failed = "failed",
        ExecutionUnknown = "execution-unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum InputCurrentAuthority {
    Complete(InputCurrentAuthorityComplete),
    Absent(InputCurrentAuthorityAbsent),
    Unknown(InputCurrentAuthorityUnknown),
}

impl<'de> Deserialize<'de> for InputCurrentAuthority {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("InputCurrentAuthority", "state", &value)),
        }
    }
}

impl InputCurrentAuthority {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<InputCurrentAuthorityComplete> for InputCurrentAuthority {
    fn from(value: InputCurrentAuthorityComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<InputCurrentAuthorityAbsent> for InputCurrentAuthority {
    fn from(value: InputCurrentAuthorityAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<InputCurrentAuthorityUnknown> for InputCurrentAuthority {
    fn from(value: InputCurrentAuthorityUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputCurrentAuthorityComplete {
    pub value: bool,
}

impl Serialize for InputCurrentAuthorityComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl InputCurrentAuthorityComplete {
    pub const STATE: &'static str = "complete";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputCurrentAuthorityAbsent {
    pub reason: String,
}

impl Serialize for InputCurrentAuthorityAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputCurrentAuthorityAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputCurrentAuthorityUnknown {
    pub reason: String,
}

impl Serialize for InputCurrentAuthorityUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputCurrentAuthorityUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum InputAuthorityKind {
    Complete(InputAuthorityKindComplete),
    Absent(InputAuthorityKindAbsent),
    Unknown(InputAuthorityKindUnknown),
}

impl<'de> Deserialize<'de> for InputAuthorityKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("InputAuthorityKind", "state", &value)),
        }
    }
}

impl InputAuthorityKind {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<InputAuthorityKindComplete> for InputAuthorityKind {
    fn from(value: InputAuthorityKindComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<InputAuthorityKindAbsent> for InputAuthorityKind {
    fn from(value: InputAuthorityKindAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<InputAuthorityKindUnknown> for InputAuthorityKind {
    fn from(value: InputAuthorityKindUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputAuthorityKindComplete {
    pub value: InputAuthorityKindCompleteValue,
}

impl Serialize for InputAuthorityKindComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl InputAuthorityKindComplete {
    pub const STATE: &'static str = "complete";
}

orrery_schema::string_enum! {
    pub enum InputAuthorityKindCompleteValue {
        OneShot = "one-shot",
        StoredRule = "stored-rule",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputAuthorityKindAbsent {
    pub reason: String,
}

impl Serialize for InputAuthorityKindAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputAuthorityKindAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputAuthorityKindUnknown {
    pub reason: String,
}

impl Serialize for InputAuthorityKindUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputAuthorityKindUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum InputExpiresAt {
    Complete(InputExpiresAtComplete),
    Absent(InputExpiresAtAbsent),
    Unknown(InputExpiresAtUnknown),
}

impl<'de> Deserialize<'de> for InputExpiresAt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("InputExpiresAt", "state", &value)),
        }
    }
}

impl InputExpiresAt {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<InputExpiresAtComplete> for InputExpiresAt {
    fn from(value: InputExpiresAtComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<InputExpiresAtAbsent> for InputExpiresAt {
    fn from(value: InputExpiresAtAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<InputExpiresAtUnknown> for InputExpiresAt {
    fn from(value: InputExpiresAtUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct InputExpiresAtComplete {
    pub value: Option<String>,
}

impl Serialize for InputExpiresAtComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl InputExpiresAtComplete {
    pub const STATE: &'static str = "complete";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputExpiresAtAbsent {
    pub reason: String,
}

impl Serialize for InputExpiresAtAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputExpiresAtAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputExpiresAtUnknown {
    pub reason: String,
}

impl Serialize for InputExpiresAtUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputExpiresAtUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum InputRevocation {
    Complete(InputRevocationComplete),
    Absent(InputRevocationAbsent),
    Unknown(InputRevocationUnknown),
}

impl<'de> Deserialize<'de> for InputRevocation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("InputRevocation", "state", &value)),
        }
    }
}

impl InputRevocation {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<InputRevocationComplete> for InputRevocation {
    fn from(value: InputRevocationComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<InputRevocationAbsent> for InputRevocation {
    fn from(value: InputRevocationAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<InputRevocationUnknown> for InputRevocation {
    fn from(value: InputRevocationUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputRevocationComplete {
    pub value: InputRevocationCompleteValue,
}

impl Serialize for InputRevocationComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl InputRevocationComplete {
    pub const STATE: &'static str = "complete";
}

orrery_schema::string_enum! {
    pub enum InputRevocationCompleteValue {
        Active = "active",
        Revoked = "revoked",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputRevocationAbsent {
    pub reason: String,
}

impl Serialize for InputRevocationAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputRevocationAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputRevocationUnknown {
    pub reason: String,
}

impl Serialize for InputRevocationUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputRevocationUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum InputRevocationLatencyMs {
    Complete(InputRevocationLatencyMsComplete),
    Absent(InputRevocationLatencyMsAbsent),
    Unknown(InputRevocationLatencyMsUnknown),
}

impl<'de> Deserialize<'de> for InputRevocationLatencyMs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("complete") => types::read(value).map(Self::Complete),
            Some("absent") => types::read(value).map(Self::Absent),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("InputRevocationLatencyMs", "state", &value)),
        }
    }
}

impl InputRevocationLatencyMs {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Absent(_) => "absent",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<InputRevocationLatencyMsComplete> for InputRevocationLatencyMs {
    fn from(value: InputRevocationLatencyMsComplete) -> Self {
        Self::Complete(value)
    }
}

impl From<InputRevocationLatencyMsAbsent> for InputRevocationLatencyMs {
    fn from(value: InputRevocationLatencyMsAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<InputRevocationLatencyMsUnknown> for InputRevocationLatencyMs {
    fn from(value: InputRevocationLatencyMsUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct InputRevocationLatencyMsComplete {
    pub value: f64,
}

impl Serialize for InputRevocationLatencyMsComplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "complete")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl InputRevocationLatencyMsComplete {
    pub const STATE: &'static str = "complete";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputRevocationLatencyMsAbsent {
    pub reason: String,
}

impl Serialize for InputRevocationLatencyMsAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputRevocationLatencyMsAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InputRevocationLatencyMsUnknown {
    pub reason: String,
}

impl Serialize for InputRevocationLatencyMsUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl InputRevocationLatencyMsUnknown {
    pub const STATE: &'static str = "unknown";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputObservations {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording: Option<ObservedFact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<ObservedFact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<ObservedFact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<ObservedFact>,
}

/// `safeReference`
pub static SAFE_REFERENCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1677);
/// `privateRef`
pub static PRIVATE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1678);
/// `timestamp`
pub static TIMESTAMP_SCHEMA: Schema = Schema::at(&super::GRAPH, 1679);
/// `authorityStamp`
pub static AUTHORITY_STAMP_SCHEMA: Schema = Schema::at(&super::GRAPH, 1680);
/// `binding`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 1681);
/// `verdict`
pub static VERDICT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1692);
/// `review`
pub static REVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1695);
/// `coverage`
pub static COVERAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1704);
/// `observedFact`
pub static OBSERVED_FACT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1709);
/// `inputSchema`
pub static INPUT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1736);
orrery_schema::parsed!(GuardSafeReference, SAFE_REFERENCE_SCHEMA);
orrery_schema::parsed!(AuthorityStamp, AUTHORITY_STAMP_SCHEMA);
orrery_schema::parsed!(Binding, BINDING_SCHEMA);
orrery_schema::parsed!(Verdict, VERDICT_SCHEMA);
orrery_schema::parsed!(Review, REVIEW_SCHEMA);
orrery_schema::parsed!(Coverage, COVERAGE_SCHEMA);
orrery_schema::parsed!(Input, INPUT_SCHEMA);
