//! Generated from packages/daemon/src/auth/principal.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

orrery_schema::string_enum! {
    pub enum Permission {
        HostTelemetryRead = "host.telemetry.read",
        RunsRead = "runs.read",
        ArtifactsRead = "artifacts.read",
        WorkflowsRead = "workflows.read",
        RunsStart = "runs.start",
        RunsControl = "runs.control",
        InputsAnswer = "inputs.answer",
        PermissionsGrant = "permissions.grant",
        ClaimsRelease = "claims.release",
        PlanRead = "plan.read",
        PlanWrite = "plan.write",
        AgentsRead = "agents.read",
        AgentsPing = "agents.ping",
        ConfigRead = "config.read",
        ConfigWrite = "config.write",
        DaemonMaintenance = "daemon.maintenance",
        SecretsRead = "secrets.read",
        SecretsUse = "secrets.use",
        CapabilitiesUse = "capabilities.use",
        MemoryRead = "memory.read",
        MemoryWrite = "memory.write",
        DevicesManage = "devices.manage",
        CoordinatorUse = "coordinator.use",
        TriggersRead = "triggers.read",
        TriggersManage = "triggers.manage",
        UiRead = "ui.read",
        UiPropose = "ui.propose",
        UiManage = "ui.manage",
        UiDataRead = "ui.data.read",
        HooksTrust = "hooks.trust",
        PeersUse = "peers.use",
        PeersParticipate = "peers.participate",
        FilesRead = "files.read",
    }
}

orrery_schema::string_enum! {
    pub enum MobilePermission {
        MobileRead = "mobile.read",
        MobileCommand = "mobile.command",
        MobilePair = "mobile.pair",
    }
}

/// The enrollment a device credential is bound to. `audience` is what fences it (guard.ts).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceBinding {
    pub enrollment_id: String,
}

impl Serialize for DeviceBinding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("enrollmentId", &self.enrollment_id)?;
        map.serialize_entry("audience", "mobile")?;
        map.end()
    }
}

impl DeviceBinding {
    pub const AUDIENCE: &'static str = "mobile";
}

/// Which resources a principal's grants apply to.
///
/// `workflows` limits everything by the *root* workflow id: the workflows it may list, read
/// and launch, and the runs it may see (a run's access is its root run's, so a child running a
/// sub-workflow is reachable exactly when its parent is). `runs` says whether it sees every run
/// of those workflows (`all`) or only the runs it started itself, and their descendants
/// (`owned`). Runs that predate authentication have no owner, so only an `all` principal sees
/// them.
///
/// `plans` (#366) limits the plan methods to the plans it names, each by id or key. Absent is
/// `"*"`, which is what every record issued before it meant. A list makes the scope restricted
/// (workspace grants are refused) and is the only way a restricted scope holds a plan grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceScope {
    pub workflows: ResourceScopeWorkflows,
    pub runs: ResourceScopeRuns,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plans: Option<ResourceScopePlans>,
}

impl ResourceScope {
    /// The fields without a default. The others have theirs.
    pub fn new(workflows: ResourceScopeWorkflows, runs: ResourceScopeRuns) -> Self {
        Self {
            workflows,
            runs,
            plans: None,
        }
    }
}

/// The secret references a principal may use (#336): every one (`*`), or each id together
/// with its provider, the host it is bound to and that host's endpoint binding. A grant does
/// not follow an id the config rebinds to another host or provider, nor a host id pointed at
/// another endpoint. See docs/secret-use-authority.md.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretGrant {
    /// "*"
    All,
    List(Vec<SecretGrantList>),
}

impl Serialize for SecretGrant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => "*".serialize(serializer),
            Self::List(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for SecretGrant {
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
        Err(types::no_variant("SecretGrant"))
    }
}

/// The catalog capabilities a principal's runs may be given (#337). A list of entries, each of
/// one kind: an MCP server id together with the host it runs on, that host's endpoint binding
/// and the server's definition digest when granted; a skill id with its content digest; or
/// every entry of one kind (`{ kind, any: true }`). A grant does not follow an id the config
/// points at another command, nor a host id pointed at another endpoint, nor an edited skill.
///
/// The bare `"*"` keeps the meaning `--mcp-server '*'` first gave it: every catalog **MCP
/// server**, and no skill. A wildcard never crosses kinds by itself: a credential is given
/// every skill only by an explicit `{ kind: "skill", any: true }` entry. See
/// docs/secret-use-authority.md.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityGrant {
    /// "*"
    All,
    List(Vec<CapabilityGrantList>),
}

impl Serialize for CapabilityGrant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => "*".serialize(serializer),
            Self::List(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for CapabilityGrant {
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
        Err(types::no_variant("CapabilityGrant"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceScopeWorkflows {
    /// "*"
    All,
    List(Vec<String>),
}

impl Serialize for ResourceScopeWorkflows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => "*".serialize(serializer),
            Self::List(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ResourceScopeWorkflows {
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
        Err(types::no_variant("ResourceScopeWorkflows"))
    }
}

orrery_schema::string_enum! {
    pub enum ResourceScopeRuns {
        All = "all",
        Owned = "owned",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceScopePlans {
    /// "*"
    All,
    List(Vec<String>),
}

impl Serialize for ResourceScopePlans {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => "*".serialize(serializer),
            Self::List(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ResourceScopePlans {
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
        Err(types::no_variant("ResourceScopePlans"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretGrantList {
    pub secret: String,
    pub provider: SecretGrantListProvider,
    pub host: String,
    /// The host's endpoint binding when granted (`secretHostBinding`).
    pub binding: String,
    /// #701: a grant for a secret pinned to a destination is a review-judge grant for that
    /// one destination. It never covers delivery to an agent, and an entry without these
    /// (an agent grant) never covers a judge's use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<SecretGrantListPurpose>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// A review-judge grant's source binding (`secretSourceBinding`): the variable the value
    /// is read from. Rotating the value there is covered; pointing the id elsewhere is not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl SecretGrantList {
    /// The fields without a default. The others have theirs.
    pub fn new(secret: String, provider: SecretGrantListProvider, host: String, binding: String) -> Self {
        Self {
            secret,
            provider,
            host,
            binding,
            purpose: None,
            destination: None,
            source: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum SecretGrantListProvider {
        Env = "env",
        File = "file",
    }
}

orrery_schema::string_enum! {
    /// #701: a grant for a secret pinned to a destination is a review-judge grant for that
    /// one destination. It never covers delivery to an agent, and an entry without these
    /// (an agent grant) never covers a judge's use.
    pub enum SecretGrantListPurpose {
        ReviewJudge = "review-judge",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct FeedbackSecretGrantItem {
    pub secret: String,
    pub host: String,
    pub binding: String,
    pub purpose: FeedbackSecretGrantItemPurpose,
    pub destination: String,
    pub source: String,
}

impl Serialize for FeedbackSecretGrantItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("secret", &self.secret)?;
        map.serialize_entry("provider", "env")?;
        map.serialize_entry("host", &self.host)?;
        map.serialize_entry("binding", &self.binding)?;
        map.serialize_entry("purpose", &self.purpose)?;
        map.serialize_entry("destination", &self.destination)?;
        map.serialize_entry("source", &self.source)?;
        map.end()
    }
}

impl FeedbackSecretGrantItem {
    pub const PROVIDER: &'static str = "env";
}

orrery_schema::string_enum! {
    pub enum FeedbackSecretGrantItemPurpose {
        FeedbackSource = "feedback-source",
        FeedbackPublisher = "feedback-publisher",
    }
}

/// The feedback-trigger tokens (#1852, experimental) a principal may have Orrery read for it: each
/// entry one secret, pinned to one destination for one purpose (`feedback-source` to read the
/// provider, `feedback-publisher` to publish), on one host with its endpoint binding, read from one
/// source (`secretSourceBinding`). There is no wildcard, and `secrets: "*"` does not cover these
/// uses. Kept apart from `secrets` so a release from before it drops the field and reads the record
/// as granting none, instead of refusing the whole credentials file over a purpose it does not know.
pub type FeedbackSecretGrant = Vec<FeedbackSecretGrantItem>;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisclosureGrantItem {
    pub destination: String,
    pub provider_version: String,
    pub request_schema: DisclosureGrantItemRequestSchema,
}

impl Serialize for DisclosureGrantItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("purpose", "review-judge")?;
        map.serialize_entry("destination", &self.destination)?;
        map.serialize_entry("providerVersion", &self.provider_version)?;
        map.serialize_entry("requestSchema", &self.request_schema)?;
        map.end()
    }
}

impl DisclosureGrantItem {
    pub const PURPOSE: &'static str = "review-judge";
}

orrery_schema::string_enum! {
    pub enum DisclosureGrantItemRequestSchema {
        OrcaPlainRuleRequestV1 = "orca-plain-rule-request/v1",
        OrcaPlainRuleRequestEditV1 = "orca-plain-rule-request/edit/v1",
        OrcaPlainRuleRequestMcpV1 = "orca-plain-rule-request/mcp/v1",
        OrcaPlainRuleRequestCommandV1 = "orca-plain-rule-request/command/v1",
        OrcaPlainRuleRequestNetworkV1 = "orca-plain-rule-request/network/v1",
        OrcaPlainRuleRequestOutsidePathV1 = "orca-plain-rule-request/outside-path/v1",
        OrcaPlainRuleRequestPlanV1 = "orca-plain-rule-request/plan/v1",
        OrcaPlainRuleRequestElicitationV1 = "orca-plain-rule-request/elicitation/v1",
        OrcaPlainRuleRequestPromptV1 = "orca-plain-rule-request/prompt/v1",
    }
}

pub type DisclosureGrant = Vec<DisclosureGrantItem>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CapabilityGrantList {
    Kind(CapabilityGrantListKind),
    Union(CapabilityGrantListUnion),
}

impl<'de> Deserialize<'de> for CapabilityGrantList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["kind", "any"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Kind(inner));
        }
        if value.is_object()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Union(inner));
        }
        Err(types::no_variant("CapabilityGrantList"))
    }
}

impl From<CapabilityGrantListKind> for CapabilityGrantList {
    fn from(value: CapabilityGrantListKind) -> Self {
        Self::Kind(value)
    }
}

impl From<CapabilityGrantListUnion> for CapabilityGrantList {
    fn from(value: CapabilityGrantListUnion) -> Self {
        Self::Union(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CapabilityGrantListKind {
    pub kind: CapabilityGrantListKindKind,
}

impl Serialize for CapabilityGrantListKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("any", &true)?;
        map.end()
    }
}

impl CapabilityGrantListKind {
    pub const ANY: bool = true;
}

orrery_schema::string_enum! {
    pub enum CapabilityGrantListKindKind {
        McpServer = "mcpServer",
        Skill = "skill",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CapabilityGrantListUnion {
    McpServer(CapabilityGrantListUnionMcpServer),
    Skill(CapabilityGrantListUnionSkill),
}

impl<'de> Deserialize<'de> for CapabilityGrantListUnion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("mcpServer") => types::read(value).map(Self::McpServer),
            Some("skill") => types::read(value).map(Self::Skill),
            _ => Err(types::unknown_tag("CapabilityGrantListUnion", "kind", &value)),
        }
    }
}

impl CapabilityGrantListUnion {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::McpServer(_) => "mcpServer",
            Self::Skill(_) => "skill",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::McpServer(inner) => &inner.id,
            Self::Skill(inner) => &inner.id,
        }
    }
}

impl From<CapabilityGrantListUnionMcpServer> for CapabilityGrantListUnion {
    fn from(value: CapabilityGrantListUnionMcpServer) -> Self {
        Self::McpServer(value)
    }
}

impl From<CapabilityGrantListUnionSkill> for CapabilityGrantListUnion {
    fn from(value: CapabilityGrantListUnionSkill) -> Self {
        Self::Skill(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CapabilityGrantListUnionMcpServer {
    pub id: String,
    pub host: String,
    pub binding: String,
    /// `mcpServerDefinitionDigest` of the definition when granted.
    pub definition: String,
}

impl Serialize for CapabilityGrantListUnionMcpServer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "mcpServer")?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("host", &self.host)?;
        map.serialize_entry("binding", &self.binding)?;
        map.serialize_entry("definition", &self.definition)?;
        map.end()
    }
}

impl CapabilityGrantListUnionMcpServer {
    pub const KIND: &'static str = "mcpServer";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CapabilityGrantListUnionSkill {
    pub id: String,
    /// The skill's content digest when granted: an edited skill is not covered.
    pub digest: String,
}

impl Serialize for CapabilityGrantListUnionSkill {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "skill")?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("digest", &self.digest)?;
        map.end()
    }
}

impl CapabilityGrantListUnionSkill {
    pub const KIND: &'static str = "skill";
}

/// `PermissionSchema`
pub static PERMISSION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1);
/// `MobilePermissionSchema`
pub static MOBILE_PERMISSION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2);
/// `DeviceBindingSchema`
pub static DEVICE_BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 5);
/// `ResourceScopeSchema`
pub static RESOURCE_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 12);
/// `SecretGrantSchema`
pub static SECRET_GRANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 23);
/// `FeedbackSecretGrantSchema`
pub static FEEDBACK_SECRET_GRANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 27);
/// `DisclosureGrantSchema`
pub static DISCLOSURE_GRANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 32);
/// `CapabilityGrantSchema`
pub static CAPABILITY_GRANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 45);
orrery_schema::parsed!(DeviceBinding, DEVICE_BINDING_SCHEMA);
orrery_schema::parsed!(ResourceScope, RESOURCE_SCOPE_SCHEMA);
orrery_schema::parsed!(SecretGrant, SECRET_GRANT_SCHEMA);
orrery_schema::parsed!(CapabilityGrant, CAPABILITY_GRANT_SCHEMA);
