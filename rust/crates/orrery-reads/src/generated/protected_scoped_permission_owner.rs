//! Generated from packages/daemon/src/protected-scoped-permission-owner.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_auth::generated::auth_principal::{Permission, ResourceScope};
use orrery_protocol::generated::scoped_permissions::ScopedPermissionScope;
use orrery_store::generated::lease_store::Lease;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub kind: ReferenceKind,
    pub private_ref: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Actor {
    pub principal_id: String,
    pub credential_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialFacts {
    pub principal_id: String,
    pub credential_id: String,
    pub permissions: Vec<Permission>,
    pub scope: ResourceScope,
    pub expires_at: Option<String>,
    pub created_at: String,
}

impl CredentialFacts {
    /// The fields without a default. The others have theirs.
    pub fn new(
        principal_id: String,
        credential_id: String,
        permissions: Vec<Permission>,
        scope: ResourceScope,
        created_at: String,
    ) -> Self {
        Self {
            principal_id,
            credential_id,
            permissions,
            scope,
            expires_at: None,
            created_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub workspace_ref: String,
    pub root_binding_ref: String,
    pub enrollment_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub instance_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub invocation_id: String,
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyApproval {
    pub required_review: LegacyApprovalRequiredReview,
    pub persistence_review: Option<LegacyApprovalPersistenceReview>,
    pub accepted_at: String,
    pub credential: CredentialFacts,
    pub lease: Lease,
    pub binding: Binding,
    pub actor: Actor,
    pub target: Target,
    pub command: LegacyApprovalCommand,
    pub action: Value,
    pub resource_workspace_ref: String,
    pub scope_evidence_ref: String,
    pub authority_revision: String,
    pub scope: ScopedPermissionScope,
    pub projection: IndexMap<String, Value>,
    pub references: Vec<Reference>,
    pub review_source_refs: Vec<String>,
}

impl Serialize for LegacyApproval {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("choice", "save")?;
        map.serialize_entry("requiredReview", &self.required_review)?;
        if let Some(value) = &self.persistence_review {
            map.serialize_entry("persistenceReview", value)?;
        }
        map.serialize_entry("acceptedAt", &self.accepted_at)?;
        map.serialize_entry("credential", &self.credential)?;
        map.serialize_entry("lease", &self.lease)?;
        map.serialize_entry("binding", &self.binding)?;
        map.serialize_entry("actor", &self.actor)?;
        map.serialize_entry("target", &self.target)?;
        map.serialize_entry("command", &self.command)?;
        map.serialize_entry("action", &self.action)?;
        map.serialize_entry("resourceWorkspaceRef", &self.resource_workspace_ref)?;
        map.serialize_entry("scopeEvidenceRef", &self.scope_evidence_ref)?;
        map.serialize_entry("authorityRevision", &self.authority_revision)?;
        map.serialize_entry("scope", &self.scope)?;
        map.serialize_entry("projection", &self.projection)?;
        map.serialize_entry("references", &self.references)?;
        map.serialize_entry("reviewSourceRefs", &self.review_source_refs)?;
        map.end()
    }
}

impl LegacyApproval {
    pub const VERSION: i64 = 1;
    pub const CHOICE: &'static str = "save";
}

impl LegacyApproval {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        required_review: LegacyApprovalRequiredReview,
        accepted_at: String,
        credential: CredentialFacts,
        lease: Lease,
        binding: Binding,
        actor: Actor,
        target: Target,
        command: LegacyApprovalCommand,
        action: Value,
        resource_workspace_ref: String,
        scope_evidence_ref: String,
        authority_revision: String,
        scope: ScopedPermissionScope,
        projection: IndexMap<String, Value>,
        references: Vec<Reference>,
        review_source_refs: Vec<String>,
    ) -> Self {
        Self {
            required_review,
            persistence_review: None,
            accepted_at,
            credential,
            lease,
            binding,
            actor,
            target,
            command,
            action,
            resource_workspace_ref,
            scope_evidence_ref,
            authority_revision,
            scope,
            projection,
            references,
            review_source_refs,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandingReview {
    pub source_refs: Vec<String>,
}

impl Serialize for StandingReview {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &2)?;
        map.serialize_entry("result", "passed")?;
        map.serialize_entry("sourceRefs", &self.source_refs)?;
        map.end()
    }
}

impl StandingReview {
    pub const VERSION: i64 = 2;
    pub const RESULT: &'static str = "passed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandingApproval {
    pub required_review: LegacyApprovalRequiredReview,
    pub persistence_review: Option<LegacyApprovalPersistenceReview>,
    pub accepted_at: String,
    pub credential: CredentialFacts,
    pub lease: Lease,
    pub binding: Binding,
    pub actor: Actor,
    pub target: Target,
    pub command: LegacyApprovalCommand,
    pub action: Value,
    pub resource_workspace_ref: String,
    pub scope_evidence_ref: String,
    pub authority_revision: String,
    pub scope: ScopedPermissionScope,
    pub projection: IndexMap<String, Value>,
    pub references: Vec<Reference>,
    pub review_source_refs: Vec<String>,
    pub review_until: i64,
    pub standing_review: StandingReview,
}

impl Serialize for StandingApproval {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &2)?;
        map.serialize_entry("choice", "save")?;
        map.serialize_entry("requiredReview", &self.required_review)?;
        if let Some(value) = &self.persistence_review {
            map.serialize_entry("persistenceReview", value)?;
        }
        map.serialize_entry("acceptedAt", &self.accepted_at)?;
        map.serialize_entry("credential", &self.credential)?;
        map.serialize_entry("lease", &self.lease)?;
        map.serialize_entry("binding", &self.binding)?;
        map.serialize_entry("actor", &self.actor)?;
        map.serialize_entry("target", &self.target)?;
        map.serialize_entry("command", &self.command)?;
        map.serialize_entry("action", &self.action)?;
        map.serialize_entry("resourceWorkspaceRef", &self.resource_workspace_ref)?;
        map.serialize_entry("scopeEvidenceRef", &self.scope_evidence_ref)?;
        map.serialize_entry("authorityRevision", &self.authority_revision)?;
        map.serialize_entry("scope", &self.scope)?;
        map.serialize_entry("projection", &self.projection)?;
        map.serialize_entry("references", &self.references)?;
        map.serialize_entry("reviewSourceRefs", &self.review_source_refs)?;
        map.serialize_entry("grantMode", "until-revoked")?;
        map.serialize_entry("reviewUntil", &self.review_until)?;
        map.serialize_entry("standingReview", &self.standing_review)?;
        map.end()
    }
}

impl StandingApproval {
    pub const VERSION: i64 = 2;
    pub const CHOICE: &'static str = "save";
    pub const GRANT_MODE: &'static str = "until-revoked";
}

impl StandingApproval {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        required_review: LegacyApprovalRequiredReview,
        accepted_at: String,
        credential: CredentialFacts,
        lease: Lease,
        binding: Binding,
        actor: Actor,
        target: Target,
        command: LegacyApprovalCommand,
        action: Value,
        resource_workspace_ref: String,
        scope_evidence_ref: String,
        authority_revision: String,
        scope: ScopedPermissionScope,
        projection: IndexMap<String, Value>,
        references: Vec<Reference>,
        review_source_refs: Vec<String>,
        review_until: i64,
        standing_review: StandingReview,
    ) -> Self {
        Self {
            required_review,
            persistence_review: None,
            accepted_at,
            credential,
            lease,
            binding,
            actor,
            target,
            command,
            action,
            resource_workspace_ref,
            scope_evidence_ref,
            authority_revision,
            scope,
            projection,
            references,
            review_source_refs,
            review_until,
            standing_review,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Intent {
    pub intent_id: String,
    pub captured_at: i64,
    pub action: Value,
    pub command: LegacyApprovalCommand,
    pub actor: Actor,
    pub target: Target,
    pub binding: Binding,
}

impl Serialize for Intent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("intentId", &self.intent_id)?;
        map.serialize_entry("capturedAt", &self.captured_at)?;
        map.serialize_entry("action", &self.action)?;
        map.serialize_entry("command", &self.command)?;
        map.serialize_entry("actor", &self.actor)?;
        map.serialize_entry("target", &self.target)?;
        map.serialize_entry("binding", &self.binding)?;
        map.end()
    }
}

impl Intent {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAuthority {
    pub authorization_id: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub facts: SaveAuthorityFacts,
}

impl Serialize for SaveAuthority {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("authorizationId", &self.authorization_id)?;
        map.serialize_entry("issuedAt", &self.issued_at)?;
        map.serialize_entry("expiresAt", &self.expires_at)?;
        map.serialize_entry("facts", &self.facts)?;
        map.end()
    }
}

impl SaveAuthority {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentReview {
    pub source_refs: Vec<String>,
}

impl Serialize for IntentReview {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &3)?;
        map.serialize_entry("result", "passed")?;
        map.serialize_entry("sourceRefs", &self.source_refs)?;
        map.end()
    }
}

impl IntentReview {
    pub const VERSION: i64 = 3;
    pub const RESULT: &'static str = "passed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentApproval {
    pub required_review: LegacyApprovalRequiredReview,
    pub persistence_review: Option<LegacyApprovalPersistenceReview>,
    pub accepted_at: String,
    pub credential: CredentialFacts,
    pub lease: Lease,
    pub binding: Binding,
    pub actor: Actor,
    pub target: Target,
    pub command: LegacyApprovalCommand,
    pub action: Value,
    pub resource_workspace_ref: String,
    pub scope_evidence_ref: String,
    pub authority_revision: String,
    pub scope: ScopedPermissionScope,
    pub projection: IndexMap<String, Value>,
    pub references: Vec<Reference>,
    pub review_source_refs: Vec<String>,
    pub review_until: i64,
    pub standing_review: IntentReview,
    pub intent: Intent,
    pub save_authority: SaveAuthority,
}

impl Serialize for IntentApproval {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &3)?;
        map.serialize_entry("choice", "save")?;
        map.serialize_entry("requiredReview", &self.required_review)?;
        if let Some(value) = &self.persistence_review {
            map.serialize_entry("persistenceReview", value)?;
        }
        map.serialize_entry("acceptedAt", &self.accepted_at)?;
        map.serialize_entry("credential", &self.credential)?;
        map.serialize_entry("lease", &self.lease)?;
        map.serialize_entry("binding", &self.binding)?;
        map.serialize_entry("actor", &self.actor)?;
        map.serialize_entry("target", &self.target)?;
        map.serialize_entry("command", &self.command)?;
        map.serialize_entry("action", &self.action)?;
        map.serialize_entry("resourceWorkspaceRef", &self.resource_workspace_ref)?;
        map.serialize_entry("scopeEvidenceRef", &self.scope_evidence_ref)?;
        map.serialize_entry("authorityRevision", &self.authority_revision)?;
        map.serialize_entry("scope", &self.scope)?;
        map.serialize_entry("projection", &self.projection)?;
        map.serialize_entry("references", &self.references)?;
        map.serialize_entry("reviewSourceRefs", &self.review_source_refs)?;
        map.serialize_entry("grantMode", "until-revoked")?;
        map.serialize_entry("reviewUntil", &self.review_until)?;
        map.serialize_entry("standingReview", &self.standing_review)?;
        map.serialize_entry("intent", &self.intent)?;
        map.serialize_entry("saveAuthority", &self.save_authority)?;
        map.end()
    }
}

impl IntentApproval {
    pub const VERSION: i64 = 3;
    pub const CHOICE: &'static str = "save";
    pub const GRANT_MODE: &'static str = "until-revoked";
}

impl IntentApproval {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        required_review: LegacyApprovalRequiredReview,
        accepted_at: String,
        credential: CredentialFacts,
        lease: Lease,
        binding: Binding,
        actor: Actor,
        target: Target,
        command: LegacyApprovalCommand,
        action: Value,
        resource_workspace_ref: String,
        scope_evidence_ref: String,
        authority_revision: String,
        scope: ScopedPermissionScope,
        projection: IndexMap<String, Value>,
        references: Vec<Reference>,
        review_source_refs: Vec<String>,
        review_until: i64,
        standing_review: IntentReview,
        intent: Intent,
        save_authority: SaveAuthority,
    ) -> Self {
        Self {
            required_review,
            persistence_review: None,
            accepted_at,
            credential,
            lease,
            binding,
            actor,
            target,
            command,
            action,
            resource_workspace_ref,
            scope_evidence_ref,
            authority_revision,
            scope,
            projection,
            references,
            review_source_refs,
            review_until,
            standing_review,
            intent,
            save_authority,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Approval {
    V1(LegacyApproval),
    V2(StandingApproval),
    V3(IntentApproval),
}

impl<'de> Deserialize<'de> for Approval {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("version").and_then(Value::as_i64) {
            Some(1) => types::read(value).map(Self::V1),
            Some(2) => types::read(value).map(Self::V2),
            Some(3) => types::read(value).map(Self::V3),
            _ => Err(types::unknown_tag("Approval", "version", &value)),
        }
    }
}

impl Approval {
    pub fn required_review(&self) -> LegacyApprovalRequiredReview {
        match self {
            Self::V1(inner) => inner.required_review,
            Self::V2(inner) => inner.required_review,
            Self::V3(inner) => inner.required_review,
        }
    }

    pub fn persistence_review(&self) -> Option<&LegacyApprovalPersistenceReview> {
        match self {
            Self::V1(inner) => inner.persistence_review.as_ref(),
            Self::V2(inner) => inner.persistence_review.as_ref(),
            Self::V3(inner) => inner.persistence_review.as_ref(),
        }
    }

    pub fn accepted_at(&self) -> &str {
        match self {
            Self::V1(inner) => &inner.accepted_at,
            Self::V2(inner) => &inner.accepted_at,
            Self::V3(inner) => &inner.accepted_at,
        }
    }

    pub fn credential(&self) -> &CredentialFacts {
        match self {
            Self::V1(inner) => &inner.credential,
            Self::V2(inner) => &inner.credential,
            Self::V3(inner) => &inner.credential,
        }
    }

    pub fn lease(&self) -> &Lease {
        match self {
            Self::V1(inner) => &inner.lease,
            Self::V2(inner) => &inner.lease,
            Self::V3(inner) => &inner.lease,
        }
    }

    pub fn binding(&self) -> &Binding {
        match self {
            Self::V1(inner) => &inner.binding,
            Self::V2(inner) => &inner.binding,
            Self::V3(inner) => &inner.binding,
        }
    }

    pub fn actor(&self) -> &Actor {
        match self {
            Self::V1(inner) => &inner.actor,
            Self::V2(inner) => &inner.actor,
            Self::V3(inner) => &inner.actor,
        }
    }

    pub fn target(&self) -> &Target {
        match self {
            Self::V1(inner) => &inner.target,
            Self::V2(inner) => &inner.target,
            Self::V3(inner) => &inner.target,
        }
    }

    pub fn command(&self) -> &LegacyApprovalCommand {
        match self {
            Self::V1(inner) => &inner.command,
            Self::V2(inner) => &inner.command,
            Self::V3(inner) => &inner.command,
        }
    }

    pub fn action(&self) -> &Value {
        match self {
            Self::V1(inner) => &inner.action,
            Self::V2(inner) => &inner.action,
            Self::V3(inner) => &inner.action,
        }
    }

    pub fn resource_workspace_ref(&self) -> &str {
        match self {
            Self::V1(inner) => &inner.resource_workspace_ref,
            Self::V2(inner) => &inner.resource_workspace_ref,
            Self::V3(inner) => &inner.resource_workspace_ref,
        }
    }

    pub fn scope_evidence_ref(&self) -> &str {
        match self {
            Self::V1(inner) => &inner.scope_evidence_ref,
            Self::V2(inner) => &inner.scope_evidence_ref,
            Self::V3(inner) => &inner.scope_evidence_ref,
        }
    }

    pub fn authority_revision(&self) -> &str {
        match self {
            Self::V1(inner) => &inner.authority_revision,
            Self::V2(inner) => &inner.authority_revision,
            Self::V3(inner) => &inner.authority_revision,
        }
    }

    pub fn scope(&self) -> &ScopedPermissionScope {
        match self {
            Self::V1(inner) => &inner.scope,
            Self::V2(inner) => &inner.scope,
            Self::V3(inner) => &inner.scope,
        }
    }

    pub fn projection(&self) -> &IndexMap<String, Value> {
        match self {
            Self::V1(inner) => &inner.projection,
            Self::V2(inner) => &inner.projection,
            Self::V3(inner) => &inner.projection,
        }
    }

    pub fn references(&self) -> &Vec<Reference> {
        match self {
            Self::V1(inner) => &inner.references,
            Self::V2(inner) => &inner.references,
            Self::V3(inner) => &inner.references,
        }
    }

    pub fn review_source_refs(&self) -> &Vec<String> {
        match self {
            Self::V1(inner) => &inner.review_source_refs,
            Self::V2(inner) => &inner.review_source_refs,
            Self::V3(inner) => &inner.review_source_refs,
        }
    }
}

impl From<LegacyApproval> for Approval {
    fn from(value: LegacyApproval) -> Self {
        Self::V1(value)
    }
}

impl From<StandingApproval> for Approval {
    fn from(value: StandingApproval) -> Self {
        Self::V2(value)
    }
}

impl From<IntentApproval> for Approval {
    fn from(value: IntentApproval) -> Self {
        Self::V3(value)
    }
}

orrery_schema::string_enum! {
    pub enum ReferenceKind {
        Coverage = "coverage",
        Rule = "rule",
        Revision = "revision",
        Authorizer = "authorizer",
        Review = "review",
        Receipt = "receipt",
        Observation = "observation",
    }
}

orrery_schema::string_enum! {
    pub enum LegacyApprovalRequiredReview {
        Passed = "passed",
        Failed = "failed",
        Unavailable = "unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyApprovalPersistenceReview {
    pub source_refs: Vec<String>,
}

impl Serialize for LegacyApprovalPersistenceReview {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("result", "passed")?;
        map.serialize_entry("sourceRefs", &self.source_refs)?;
        map.end()
    }
}

impl LegacyApprovalPersistenceReview {
    pub const RESULT: &'static str = "passed";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyApprovalCommand {
    pub rule: Value,
    pub expected_revision: String,
    pub approval_record_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAuthorityFacts {
    pub policy_revision: String,
    pub authority_revision: String,
    pub revocation_epoch: String,
    pub lease_epoch: String,
}

/// `referenceSchema`
pub static REFERENCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 31);
/// `actorSchema`
pub static ACTOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 32);
/// `credentialFactsSchema`
pub static CREDENTIAL_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 42);
/// `bindingSchema`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 43);
/// `targetSchema`
pub static TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 44);
/// `actionSchema`
pub static ACTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 45);
/// `ruleSchema`
pub static RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 46);
/// `legacyApprovalSchema`
pub static LEGACY_APPROVAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 63);
/// `standingReviewSchema`
pub static STANDING_REVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 65);
/// `standingApprovalSchema`
pub static STANDING_APPROVAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 67);
/// `intentSchema`
pub static INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 68);
/// `saveAuthoritySchema`
pub static SAVE_AUTHORITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 70);
/// `intentReviewSchema`
pub static INTENT_REVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 72);
/// `intentApprovalSchema`
pub static INTENT_APPROVAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 73);
/// `recordSchema`
pub static RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 74);
orrery_schema::parsed!(Reference, REFERENCE_SCHEMA);
orrery_schema::parsed!(Actor, ACTOR_SCHEMA);
orrery_schema::parsed!(CredentialFacts, CREDENTIAL_FACTS_SCHEMA);
orrery_schema::parsed!(Binding, BINDING_SCHEMA);
orrery_schema::parsed!(Target, TARGET_SCHEMA);
orrery_schema::parsed!(LegacyApproval, LEGACY_APPROVAL_SCHEMA);
orrery_schema::parsed!(StandingReview, STANDING_REVIEW_SCHEMA);
orrery_schema::parsed!(StandingApproval, STANDING_APPROVAL_SCHEMA);
orrery_schema::parsed!(Intent, INTENT_SCHEMA);
orrery_schema::parsed!(SaveAuthority, SAVE_AUTHORITY_SCHEMA);
orrery_schema::parsed!(IntentReview, INTENT_REVIEW_SCHEMA);
orrery_schema::parsed!(IntentApproval, INTENT_APPROVAL_SCHEMA);
orrery_schema::parsed!(Approval, RECORD_SCHEMA);
