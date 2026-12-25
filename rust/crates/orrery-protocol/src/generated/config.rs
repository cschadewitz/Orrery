//! Generated from packages/protocol/src/config.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_agent::{PermissionDecision, PermissionRuleMatch};

pub const CONFIG_GET_METHOD: &str = "config.get";

pub const CONFIG_SET_METHOD: &str = "config.set";

/// The ten ACP tool kinds and the three decisions, as arrays rather than as a type.
///
/// A form that edits a permission rule has to *draw* the choices, and a renderer may not
/// import `@orrery/core` to get at `ToolKindSchema` (ADR 0008: the app imports `@orrery/protocol`
/// and `@orrery/design` and nothing else). These are the schemas' own option lists, so a kind
/// added to the vocabulary appears in the control without this line being edited — and a
/// client that hard-coded ten strings could not say the same.
pub const TOOL_KINDS: &[&str] = &[
    "read",
    "edit",
    "delete",
    "move",
    "search",
    "execute",
    "think",
    "fetch",
    "switch_mode",
    "other",
];

pub const PERMISSION_DECISIONS: &[&str] = &["allow", "deny", "ask"];

/// Which of the workspace's two configuration documents. `config` is `orrery.config.yaml` (or
/// `.yml`/`.json`, whichever discovery found); `permissions` is the ADR 0009 sidecar.
pub const CONFIG_DOCUMENTS: &[&str] = &["config", "permissions"];

/// The kinds a form can draw. `unknown` is honest: a schema node this walker cannot describe.
pub const CONFIG_FIELD_TYPES: &[&str] = &[
    "string", "number", "boolean", "enum", "object", "array", "record", "unknown",
];

/// How a client presents one key (#1367, protocol 2.35): a person's label, its tier, the group
/// an advanced or hidden key is collected in, and a line of help. Sent on a key with an entry of
/// its own in `CONFIG_PRESENTATION`; absent from an older daemon, whose clients fall back to
/// that table. `group` is an open set of names, so a client draws a group it does not know by
/// its label alone.
pub const CONFIG_PRESENTATION_TIERS: &[&str] = &["default", "advanced", "hidden"];

/// Where an effective rule came from. The two documents, plus `default` — the built-in rules
/// `@orrery/agents` appends last (#140). `default` is *not* a `ConfigDocument`: there is no file
/// behind it and `config.set` cannot address it, which is exactly why it needs its own name.
/// Adding it was the fix for the Config surface reporting rules nobody wrote as `config`.
pub const EFFECTIVE_RULE_SOURCES: &[&str] = &["config", "permissions", "default"];

pub const CONFIG_APPLY_METHOD: &str = "config.apply";

/// `permissions.saveJudgedRule` (protocol 2.12, #701): the app's save method for a
/// plain-language rule a person wrote or accepted.
///
/// The daemon appends the rule to the ADR 0009 sidecar for `agentId`, after every hand-written
/// rule, and the file becomes version 4, which earlier releases refuse rather than read the rule
/// as a plain allow. A judged rule allows nothing by itself: a judge is asked about it only in a
/// session given one, only after the typed rules answered `ask`, only inside the judged lane's
/// hard boundaries, and its `covered` is an allow for one call, never a standing grant
/// (`plain-language-rules.md` in `docs/preparation/review-judge-701`).
///
/// The match must name a kind, `read` or `search` for now: the kinds the judged lane can open
/// for, so a saved rule can never be a match-everything rule nor one that could never apply.
/// A `command` match is refused, and `path` and `pathPrefix` are relative to the workspace.
/// A saved rule always comes after the configuration's rules (decided 2026-11-23).
///
/// It needs `permissions.grant` and `config.write`, because it writes standing permission policy
/// to the workspace's configuration, and `config.read`, because its answer describes the file:
/// whether an equal rule was already there, its place and its end. That holds on every path,
/// the duplicate that writes nothing included.
pub const PERMISSIONS_SAVE_JUDGED_RULE_METHOD: &str = "permissions.saveJudgedRule";

/// The kinds a saved judged rule may name; `SAVED_JUDGED_KINDS` in `@orrery/core`.
pub const SAVED_JUDGED_RULE_KINDS: &[&str] = &["read", "search"];

/// The longest criterion a judged rule may carry; `JUDGED_CRITERION_MAX` in `@orrery/core`.
pub const JUDGED_RULE_CRITERION_MAX: i64 = 2_048;

orrery_schema::string_enum! {
    pub enum ConfigDocument {
        Config = "config",
        Permissions = "permissions",
    }
}

/// One document as it is on disk right now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDocumentView {
    /// Which document moved.
    pub document: ConfigDocument,
    /// Absolute path, so a client can name the file a person would open in an editor.
    pub path: String,
    /// False when there is no file yet. That is an ordinary state, not an error: a workspace
    /// where nobody has answered "always" has no sidecar, and `config.set` creates either one.
    pub exists: bool,
    /// `sha256` of the bytes, hex. `""` when the file does not exist, which is the revision a
    /// client sends as `expectedRevision` to say "create this, and refuse if somebody beat me".
    pub revision: String,
    /// The bytes, verbatim - comments and formatting included.
    ///
    /// Unredacted editor bytes. Requires current config.read authority; ordinary run readers
    /// cannot access this method. Saving a redacted document would destroy hidden values.
    pub text: String,
    /// The document as YAML/JSON parsed it, before schema defaults. Absent when the file does
    /// not exist or does not parse; a form binds to this and to `schema` beside it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub parsed: Option<Value>,
}

impl ConfigDocumentView {
    /// The fields without a default. The others have theirs.
    pub fn new(document: ConfigDocument, path: String, exists: bool, revision: String, text: String) -> Self {
        Self {
            document,
            path,
            exists,
            revision,
            text,
            parsed: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ConfigFieldType {
        String = "string",
        Number = "number",
        Boolean = "boolean",
        Enum = "enum",
        Object = "object",
        Array = "array",
        Record = "record",
        Unknown = "unknown",
    }
}

/// One field of the config schema, as the form renders it.
///
/// `path` is dotted, with an array's element type written once as `hosts\[]` rather than per
/// index: the description is of the *schema*, not of the document, so it says what a host
/// looks like and the form repeats it for each one the document holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigFieldDescription {
    pub path: String,
    pub r#type: ConfigFieldType,
    /// The allowed values, when `type` is `enum`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#enum: Option<Vec<String>>,
    /// False when the schema supplies a default or the field is optional.
    pub required: bool,
    /// The schema's default, when it has one. Absent is not the same as `null`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub default: Option<Value>,
    /// The doc comment the schema carries, when it carries one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

impl ConfigFieldDescription {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String, r#type: ConfigFieldType, required: bool) -> Self {
        Self {
            path,
            r#type,
            r#enum: None,
            required,
            default: None,
            help: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigFieldWirePresentation {
    pub label: String,
    pub tier: ConfigFieldWirePresentationTier,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

impl ConfigFieldWirePresentation {
    /// The fields without a default. The others have theirs.
    pub fn new(label: String, tier: ConfigFieldWirePresentationTier) -> Self {
        Self {
            label,
            tier,
            group: None,
            help: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ConfigFieldShape {
    Scalar(ConfigFieldShapeScalar),
    Object(ConfigFieldShapeObject),
    Array(Box<ConfigFieldShapeArray>),
    Record(Box<ConfigFieldShapeRecord>),
    Union(ConfigFieldShapeUnion),
    Unsupported(ConfigFieldShapeUnsupported),
}

impl<'de> Deserialize<'de> for ConfigFieldShape {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("scalar") => types::read(value).map(Self::Scalar),
            Some("object") => types::read(value).map(Self::Object),
            Some("array") => types::read(value).map(Self::Array),
            Some("record") => types::read(value).map(Self::Record),
            Some("union") => types::read(value).map(Self::Union),
            Some("unsupported") => types::read(value).map(Self::Unsupported),
            _ => Err(types::unknown_tag("ConfigFieldShape", "kind", &value)),
        }
    }
}

impl ConfigFieldShape {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Scalar(_) => "scalar",
            Self::Object(_) => "object",
            Self::Array(_) => "array",
            Self::Record(_) => "record",
            Self::Union(_) => "union",
            Self::Unsupported(_) => "unsupported",
        }
    }

    pub fn accepts_absent(&self) -> &ConfigFieldShapeScalarAcceptsAbsent {
        match self {
            Self::Scalar(inner) => &inner.accepts_absent,
            Self::Object(inner) => &inner.accepts_absent,
            Self::Array(inner) => &inner.accepts_absent,
            Self::Record(inner) => &inner.accepts_absent,
            Self::Union(inner) => &inner.accepts_absent,
            Self::Unsupported(inner) => &inner.accepts_absent,
        }
    }

    pub fn accepts_null(&self) -> &ConfigFieldShapeScalarAcceptsNull {
        match self {
            Self::Scalar(inner) => &inner.accepts_null,
            Self::Object(inner) => &inner.accepts_null,
            Self::Array(inner) => &inner.accepts_null,
            Self::Record(inner) => &inner.accepts_null,
            Self::Union(inner) => &inner.accepts_null,
            Self::Unsupported(inner) => &inner.accepts_null,
        }
    }

    pub fn visibility(&self) -> ConfigFieldShapeScalarVisibility {
        match self {
            Self::Scalar(inner) => inner.visibility,
            Self::Object(inner) => inner.visibility,
            Self::Array(inner) => inner.visibility,
            Self::Record(inner) => inner.visibility,
            Self::Union(inner) => inner.visibility,
            Self::Unsupported(inner) => inner.visibility,
        }
    }

    pub fn default(&self) -> &ConfigFieldShapeScalarDefault {
        match self {
            Self::Scalar(inner) => &inner.default,
            Self::Object(inner) => &inner.default,
            Self::Array(inner) => &inner.default,
            Self::Record(inner) => &inner.default,
            Self::Union(inner) => &inner.default,
            Self::Unsupported(inner) => &inner.default,
        }
    }

    pub fn presentation(&self) -> Option<&ConfigFieldWirePresentation> {
        match self {
            Self::Scalar(inner) => inner.presentation.as_ref(),
            Self::Object(inner) => inner.presentation.as_ref(),
            Self::Array(inner) => inner.presentation.as_ref(),
            Self::Record(inner) => inner.presentation.as_ref(),
            Self::Union(inner) => inner.presentation.as_ref(),
            Self::Unsupported(inner) => inner.presentation.as_ref(),
        }
    }
}

impl From<ConfigFieldShapeScalar> for ConfigFieldShape {
    fn from(value: ConfigFieldShapeScalar) -> Self {
        Self::Scalar(value)
    }
}

impl From<ConfigFieldShapeObject> for ConfigFieldShape {
    fn from(value: ConfigFieldShapeObject) -> Self {
        Self::Object(value)
    }
}

impl From<ConfigFieldShapeArray> for ConfigFieldShape {
    fn from(value: ConfigFieldShapeArray) -> Self {
        Self::Array(Box::new(value))
    }
}

impl From<ConfigFieldShapeRecord> for ConfigFieldShape {
    fn from(value: ConfigFieldShapeRecord) -> Self {
        Self::Record(Box::new(value))
    }
}

impl From<ConfigFieldShapeUnion> for ConfigFieldShape {
    fn from(value: ConfigFieldShapeUnion) -> Self {
        Self::Union(value)
    }
}

impl From<ConfigFieldShapeUnsupported> for ConfigFieldShape {
    fn from(value: ConfigFieldShapeUnsupported) -> Self {
        Self::Unsupported(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConfigFormSchema {
    pub root: ConfigFieldShape,
}

impl Serialize for ConfigFormSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("root", &self.root)?;
        map.end()
    }
}

impl ConfigFormSchema {
    pub const VERSION: i64 = 1;
}

orrery_schema::string_enum! {
    pub enum EffectiveRuleSource {
        Config = "config",
        Permissions = "permissions",
        Default = "default",
    }
}

/// One rule of an agent's effective policy, with where it came from. The order of the array
/// is the order `decidePermission` matches in, so a form that lists them top to bottom is
/// showing the real precedence: configured rules first, then the sidecar's, then the
/// defaults' (ADR 0009, as corrected by #140).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectivePermissionRule {
    pub r#match: PermissionRuleMatch,
    pub decision: PermissionDecision,
    pub source: EffectiveRuleSource,
    /// Sidecar provenance, per ADR 0009. Absent on a configured or default rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_for: Option<String>,
    /// When a sidecar rule stops deciding (protocol 2.8, #702). Absent: until removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl EffectivePermissionRule {
    /// The fields without a default. The others have theirs.
    pub fn new(r#match: PermissionRuleMatch, decision: PermissionDecision, source: EffectiveRuleSource) -> Self {
        Self {
            r#match,
            decision,
            source,
            added_at: None,
            granted_for: None,
            expires_at: None,
        }
    }
}

/// One plain-language rule an agent's policy holds (protocol 2.12, #701), apart from `rules`:
/// a judged rule decides nothing in the first-match order, so listing it among the typed rules
/// would draw a precedence it does not have. It is asked about only after the typed rules
/// answered `ask`, only by a session given a judge, and its `covered` allows one call once.
///
/// `ruleId` is the name the judged lane and the decision record give it, `config:N` or
/// `sidecar:N`: its index in its list as written, typed rules counted. A saved rule whose
/// lifetime has run out is left out, as the lane leaves it out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveJudgedRule {
    pub rule_id: String,
    pub source: EffectiveJudgedRuleSource,
    pub r#match: PermissionRuleMatch,
    pub criterion: String,
    /// A rule about one relayed MCP tool (#701 experimental `mcpCalls` class): its server and tool,
    /// and the argument names the judge may see. Configured rules only; its `match` is then empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<EffectiveJudgedRuleMcp>,
    /// A rule about network access (#1184, experimental `networkHosts` class): the host names it is
    /// limited to, when it lists any. Configured rules only; its `match` is then empty or `{ kind: fetch }`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<EffectiveJudgedRuleNetwork>,
    /// An advice-only rule (#1151, #1152): the kind of ask it is about. Configured rules only; its `match` is empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice: Option<EffectiveJudgedRuleAdvice>,
    /// Sidecar provenance. Absent on a configured rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl EffectiveJudgedRule {
    /// The fields without a default. The others have theirs.
    pub fn new(
        rule_id: String,
        source: EffectiveJudgedRuleSource,
        r#match: PermissionRuleMatch,
        criterion: String,
    ) -> Self {
        Self {
            rule_id,
            source,
            r#match,
            criterion,
            mcp: None,
            network: None,
            advice: None,
            added_at: None,
            expires_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveAgentPolicy {
    pub default: PermissionDecision,
    pub rules: Vec<EffectivePermissionRule>,
    /// The plain-language rules (protocol 2.12, #701). Absent from an older daemon: none listed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judged: Option<Vec<EffectiveJudgedRule>>,
}

impl EffectiveAgentPolicy {
    /// The fields without a default. The others have theirs.
    pub fn new(default: PermissionDecision, rules: Vec<EffectivePermissionRule>) -> Self {
        Self {
            default,
            rules,
            judged: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigEffectivePolicy {
    /// Keyed by agent id, for every agent the config declares.
    pub agents: IndexMap<String, EffectiveAgentPolicy>,
}

/// One agent's capability set at its own scope (#335): the workspace scope, then its inline MCP
/// servers, then `agents\[].capabilities`, which is what a step gets when its workflow and node
/// select nothing. Identities and the scope that decided each entry, never a definition: no
/// command, argument, environment value or skill path. `catalog` is false for an agent's own
/// inline server. Skills carry a digest only when the catalog pins one; content is not read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityIssue {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigAgentCapabilities {
    pub mcp_servers: Vec<ConfigAgentCapabilitiesMcpServers>,
    pub skills: Vec<ConfigAgentCapabilitiesSkills>,
    pub errors: Vec<CapabilityIssue>,
    pub warnings: Vec<CapabilityIssue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigEffectiveCapabilities {
    /// Keyed by agent id, for every agent the config declares.
    pub agents: IndexMap<String, ConfigAgentCapabilities>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigGetParams {
    /// `false` (protocol 2.35, #1367): leave out the flat `schema`, which only a client older than
    /// the form schema reads. A daemon older than 2.35 ignores the key and sends it anyway, and a
    /// client that does not send it gets it as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flat_schema: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigGenerationStatus {
    pub saved_revision: String,
    pub active_generation: String,
    pub active_revision: String,
    pub state: ConfigGenerationStatusState,
    pub restart_required: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigApplyParams {
    pub expected_revision: String,
    pub expected_generation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_only: Option<bool>,
}

impl ConfigApplyParams {
    /// The fields without a default. The others have theirs.
    pub fn new(expected_revision: String, expected_generation: String) -> Self {
        Self {
            expected_revision,
            expected_generation,
            validate_only: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigApplyResult {
    pub outcome: ConfigApplyResultOutcome,
    pub status: ConfigGenerationStatus,
    pub validation: ConfigApplyResultValidation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigGetResult {
    pub config: ConfigDocumentView,
    pub permissions: ConfigDocumentView,
    /// The flat description, for a client older than `formSchema`. Left out when the caller asks
    /// with `flatSchema: false` (2.35, #1367); every 2.x daemon sends it to a caller that does not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema: Option<Vec<ConfigFieldDescription>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form_schema: Option<ConfigFormSchema>,
    pub effective: ConfigEffectivePolicy,
    /// The active configuration's capability sets (#335). Absent from an older daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ConfigEffectiveCapabilities>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<ConfigGenerationStatus>,
    pub as_of: String,
}

impl ConfigGetResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        config: ConfigDocumentView,
        permissions: ConfigDocumentView,
        effective: ConfigEffectivePolicy,
        as_of: String,
    ) -> Self {
        Self {
            config,
            permissions,
            schema: None,
            form_schema: None,
            effective,
            capabilities: None,
            generation: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ConfigEditIntent {
    Set(ConfigEditIntentSet),
    Remove(ConfigEditIntentRemove),
    Insert(ConfigEditIntentInsert),
    Move(ConfigEditIntentMove),
}

impl<'de> Deserialize<'de> for ConfigEditIntent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("set") => types::read(value).map(Self::Set),
            Some("remove") => types::read(value).map(Self::Remove),
            Some("insert") => types::read(value).map(Self::Insert),
            Some("move") => types::read(value).map(Self::Move),
            _ => Err(types::unknown_tag("ConfigEditIntent", "kind", &value)),
        }
    }
}

impl ConfigEditIntent {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Set(_) => "set",
            Self::Remove(_) => "remove",
            Self::Insert(_) => "insert",
            Self::Move(_) => "move",
        }
    }

    pub fn path(&self) -> &Vec<ConfigEditPathItem> {
        match self {
            Self::Set(inner) => &inner.path,
            Self::Remove(inner) => &inner.path,
            Self::Insert(inner) => &inner.path,
            Self::Move(inner) => &inner.path,
        }
    }
}

impl From<ConfigEditIntentSet> for ConfigEditIntent {
    fn from(value: ConfigEditIntentSet) -> Self {
        Self::Set(value)
    }
}

impl From<ConfigEditIntentRemove> for ConfigEditIntent {
    fn from(value: ConfigEditIntentRemove) -> Self {
        Self::Remove(value)
    }
}

impl From<ConfigEditIntentInsert> for ConfigEditIntent {
    fn from(value: ConfigEditIntentInsert) -> Self {
        Self::Insert(value)
    }
}

impl From<ConfigEditIntentMove> for ConfigEditIntent {
    fn from(value: ConfigEditIntentMove) -> Self {
        Self::Move(value)
    }
}

/// One field-level edit. `path` is dotted with numeric array indices (`hosts.1.transport`)
/// or bracketed (`hosts\[1].transport`) - both are accepted, because the schema description
/// writes `hosts\[]` and a form that substitutes an index will write either.
///
/// Omitting `value` **deletes** the key rather than setting it to null. A form that clears an
/// optional field wants the key gone, so the default comes back; writing `null` would be a
/// value the schema has to reject.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigPatchEntry {
    pub path: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub value: Option<Value>,
}

impl ConfigPatchEntry {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String) -> Self {
        Self { path, value: None }
    }
}

/// `config.set` - write one document.
///
/// **Exactly one of `text` and `patch`.** They are different promises. `text` replaces the
/// bytes with the bytes given, which is what an editor pane sends; `patch` edits the parsed
/// YAML *document* in place, preserving every comment and every piece of formatting the file
/// already had, which is what a form sends. What the daemon never does is re-serialise the
/// parsed config: that would materialise every schema default into the file and delete every
/// comment in it, turning one changed field into a diff nobody can review.
///
/// `validateOnly` runs the whole of a write - build the new text, parse it, check it against
/// the schema - and then does not write it. The result carries the document as it *would*
/// become plus `validation.errors`, so a form can mark its fields as somebody types.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigSetParams {
    /// Which document moved.
    pub document: ConfigDocument,
    /// The `revision` this edit was made against, from the `ConfigDocumentView` the client
    /// read. `""` asserts the file did not exist. A mismatch is `CONFIG_STALE`.
    pub expected_revision: String,
    /// Replace the file's bytes with these, after validating them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Or apply these field edits to the existing document, comments and all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<Vec<ConfigPatchEntry>>,
    /// Rich form operations lowered against the exact revision, preserving retained source spans.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<ConfigEditIntent>>,
    /// Validate and report, write nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_only: Option<bool>,
}

impl ConfigSetParams {
    /// The fields without a default. The others have theirs.
    pub fn new(document: ConfigDocument, expected_revision: String) -> Self {
        Self {
            document,
            expected_revision,
            text: None,
            patch: None,
            edits: None,
            validate_only: None,
        }
    }
}

/// A schema failure, keyed by the dotted path a form places it at (`hosts\[1].transport`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigValidationError {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigSetResult {
    /// The document as it now is - or, under `validateOnly`, as it would have been.
    pub document: ConfigDocumentView,
    /// Written to disk. False under `validateOnly`, and only then.
    pub written: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<ConfigGenerationStatus>,
    /// Present under `validateOnly`. A write that would fail raises `CONFIG_INVALID` instead;
    /// this is the same information, reported rather than thrown, for a form that asks as the
    /// person types.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation: Option<ConfigSetResultValidation>,
    /// Under `validateOnly` for the config document (#335): the capability sets the candidate
    /// would give each agent, so a form can preview them before saving and applying. Absent when
    /// the candidate does not parse against the schema, and from an older daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ConfigEffectiveCapabilities>,
    pub as_of: String,
}

impl ConfigSetResult {
    /// The fields without a default. The others have theirs.
    pub fn new(document: ConfigDocumentView, written: bool, as_of: String) -> Self {
        Self {
            document,
            written,
            generation: None,
            validation: None,
            capabilities: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsSaveJudgedRuleParams {
    /// The agent whose policy the rule joins; it must be one the active configuration declares.
    pub agent_id: String,
    /// The deterministic gate: which calls the judge is asked about at all.
    pub r#match: PermissionsSaveJudgedRuleParamsMatch,
    /// The sentence the judge applies, as the person wrote or accepted it.
    pub criterion: String,
    /// How long the rule lasts, in milliseconds from when the daemon writes it, as on
    /// `inputs.answer`'s `always`. Absent: until somebody removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
}

impl PermissionsSaveJudgedRuleParams {
    /// The fields without a default. The others have theirs.
    pub fn new(agent_id: String, r#match: PermissionsSaveJudgedRuleParamsMatch, criterion: String) -> Self {
        Self {
            agent_id,
            r#match,
            criterion,
            duration_ms: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsSaveJudgedRuleResult {
    pub agent_id: String,
    /// The rule's id as the judged lane and the decision record name it, `sidecar:N`.
    pub rule_id: String,
    /// `added`: appended. `extended`: the same rule (same match and criterion) was on file and
    /// ended sooner, so its end moved out in place. `already-present`: on file for at least as
    /// long, and nothing was written.
    pub outcome: PermissionsSaveJudgedRuleResultOutcome,
    /// When the rule stops deciding, stamped on the daemon's clock. Absent: until removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub as_of: String,
}

impl PermissionsSaveJudgedRuleResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        agent_id: String,
        rule_id: String,
        outcome: PermissionsSaveJudgedRuleResultOutcome,
        as_of: String,
    ) -> Self {
        Self {
            agent_id,
            rule_id,
            outcome,
            expires_at: None,
            as_of,
        }
    }
}

/// The whole of the config schema, flattened, in declaration order.
pub type ConfigSchemaDescription = Vec<ConfigFieldDescription>;

orrery_schema::string_enum! {
    pub enum ConfigFieldWirePresentationTier {
        Default = "default",
        Advanced = "advanced",
        Hidden = "hidden",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFieldShapeScalar {
    pub accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
    pub accepts_null: ConfigFieldShapeScalarAcceptsNull,
    pub visibility: ConfigFieldShapeScalarVisibility,
    pub default: ConfigFieldShapeScalarDefault,
    pub presentation: Option<ConfigFieldWirePresentation>,
    pub field: ConfigFieldDescription,
}

impl Serialize for ConfigFieldShapeScalar {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("acceptsAbsent", &self.accepts_absent)?;
        map.serialize_entry("acceptsNull", &self.accepts_null)?;
        map.serialize_entry("visibility", &self.visibility)?;
        map.serialize_entry("default", &self.default)?;
        if let Some(value) = &self.presentation {
            map.serialize_entry("presentation", value)?;
        }
        map.serialize_entry("kind", "scalar")?;
        map.serialize_entry("field", &self.field)?;
        map.end()
    }
}

impl ConfigFieldShapeScalar {
    pub const KIND: &'static str = "scalar";
}

impl ConfigFieldShapeScalar {
    /// The fields without a default. The others have theirs.
    pub fn new(
        accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
        accepts_null: ConfigFieldShapeScalarAcceptsNull,
        visibility: ConfigFieldShapeScalarVisibility,
        default: ConfigFieldShapeScalarDefault,
        field: ConfigFieldDescription,
    ) -> Self {
        Self {
            accepts_absent,
            accepts_null,
            visibility,
            default,
            presentation: None,
            field,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigFieldShapeScalarAcceptsAbsent {
    Boolean(bool),
    /// "metadata-unavailable"
    MetadataUnavailable,
}

impl Serialize for ConfigFieldShapeScalarAcceptsAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Boolean(value) => value.serialize(serializer),
            Self::MetadataUnavailable => "metadata-unavailable".serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ConfigFieldShapeScalarAcceptsAbsent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_boolean() {
            return types::read(value).map(Self::Boolean);
        }
        if value == "metadata-unavailable" {
            return Ok(Self::MetadataUnavailable);
        }
        Err(types::no_variant("ConfigFieldShapeScalarAcceptsAbsent"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigFieldShapeScalarAcceptsNull {
    Boolean(bool),
    /// "metadata-unavailable"
    MetadataUnavailable,
}

impl Serialize for ConfigFieldShapeScalarAcceptsNull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Boolean(value) => value.serialize(serializer),
            Self::MetadataUnavailable => "metadata-unavailable".serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ConfigFieldShapeScalarAcceptsNull {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_boolean() {
            return types::read(value).map(Self::Boolean);
        }
        if value == "metadata-unavailable" {
            return Ok(Self::MetadataUnavailable);
        }
        Err(types::no_variant("ConfigFieldShapeScalarAcceptsNull"))
    }
}

orrery_schema::string_enum! {
    pub enum ConfigFieldShapeScalarVisibility {
        NonSecret = "non-secret",
        Withheld = "withheld",
        MetadataUnavailable = "metadata-unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ConfigFieldShapeScalarDefault {
    None(ConfigFieldShapeScalarDefaultNone),
    Available(ConfigFieldShapeScalarDefaultAvailable),
    Withheld(ConfigFieldShapeScalarDefaultWithheld),
    MetadataUnavailable(ConfigFieldShapeScalarDefaultMetadataUnavailable),
}

impl<'de> Deserialize<'de> for ConfigFieldShapeScalarDefault {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("none") => types::read(value).map(Self::None),
            Some("available") => types::read(value).map(Self::Available),
            Some("withheld") => types::read(value).map(Self::Withheld),
            Some("metadata-unavailable") => types::read(value).map(Self::MetadataUnavailable),
            _ => Err(types::unknown_tag("ConfigFieldShapeScalarDefault", "state", &value)),
        }
    }
}

impl ConfigFieldShapeScalarDefault {
    pub fn state(&self) -> &'static str {
        match self {
            Self::None(_) => "none",
            Self::Available(_) => "available",
            Self::Withheld(_) => "withheld",
            Self::MetadataUnavailable(_) => "metadata-unavailable",
        }
    }
}

impl From<ConfigFieldShapeScalarDefaultNone> for ConfigFieldShapeScalarDefault {
    fn from(value: ConfigFieldShapeScalarDefaultNone) -> Self {
        Self::None(value)
    }
}

impl From<ConfigFieldShapeScalarDefaultAvailable> for ConfigFieldShapeScalarDefault {
    fn from(value: ConfigFieldShapeScalarDefaultAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<ConfigFieldShapeScalarDefaultWithheld> for ConfigFieldShapeScalarDefault {
    fn from(value: ConfigFieldShapeScalarDefaultWithheld) -> Self {
        Self::Withheld(value)
    }
}

impl From<ConfigFieldShapeScalarDefaultMetadataUnavailable> for ConfigFieldShapeScalarDefault {
    fn from(value: ConfigFieldShapeScalarDefaultMetadataUnavailable) -> Self {
        Self::MetadataUnavailable(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ConfigFieldShapeScalarDefaultNone {}

impl Serialize for ConfigFieldShapeScalarDefaultNone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "none")?;
        map.end()
    }
}

impl ConfigFieldShapeScalarDefaultNone {
    pub const STATE: &'static str = "none";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConfigFieldShapeScalarDefaultAvailable {
    pub value: Value,
}

impl Serialize for ConfigFieldShapeScalarDefaultAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl ConfigFieldShapeScalarDefaultAvailable {
    pub const STATE: &'static str = "available";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ConfigFieldShapeScalarDefaultWithheld {}

impl Serialize for ConfigFieldShapeScalarDefaultWithheld {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "withheld")?;
        map.end()
    }
}

impl ConfigFieldShapeScalarDefaultWithheld {
    pub const STATE: &'static str = "withheld";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ConfigFieldShapeScalarDefaultMetadataUnavailable {}

impl Serialize for ConfigFieldShapeScalarDefaultMetadataUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "metadata-unavailable")?;
        map.end()
    }
}

impl ConfigFieldShapeScalarDefaultMetadataUnavailable {
    pub const STATE: &'static str = "metadata-unavailable";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFieldShapeObject {
    pub accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
    pub accepts_null: ConfigFieldShapeScalarAcceptsNull,
    pub visibility: ConfigFieldShapeScalarVisibility,
    pub default: ConfigFieldShapeScalarDefault,
    pub presentation: Option<ConfigFieldWirePresentation>,
    pub fields: IndexMap<String, ConfigFieldShape>,
}

impl Serialize for ConfigFieldShapeObject {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("acceptsAbsent", &self.accepts_absent)?;
        map.serialize_entry("acceptsNull", &self.accepts_null)?;
        map.serialize_entry("visibility", &self.visibility)?;
        map.serialize_entry("default", &self.default)?;
        if let Some(value) = &self.presentation {
            map.serialize_entry("presentation", value)?;
        }
        map.serialize_entry("kind", "object")?;
        map.serialize_entry("fields", &self.fields)?;
        map.end()
    }
}

impl ConfigFieldShapeObject {
    pub const KIND: &'static str = "object";
}

impl ConfigFieldShapeObject {
    /// The fields without a default. The others have theirs.
    pub fn new(
        accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
        accepts_null: ConfigFieldShapeScalarAcceptsNull,
        visibility: ConfigFieldShapeScalarVisibility,
        default: ConfigFieldShapeScalarDefault,
        fields: IndexMap<String, ConfigFieldShape>,
    ) -> Self {
        Self {
            accepts_absent,
            accepts_null,
            visibility,
            default,
            presentation: None,
            fields,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFieldShapeArray {
    pub accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
    pub accepts_null: ConfigFieldShapeScalarAcceptsNull,
    pub visibility: ConfigFieldShapeScalarVisibility,
    pub default: ConfigFieldShapeScalarDefault,
    pub presentation: Option<ConfigFieldWirePresentation>,
    pub item: Box<ConfigFieldShape>,
}

impl Serialize for ConfigFieldShapeArray {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("acceptsAbsent", &self.accepts_absent)?;
        map.serialize_entry("acceptsNull", &self.accepts_null)?;
        map.serialize_entry("visibility", &self.visibility)?;
        map.serialize_entry("default", &self.default)?;
        if let Some(value) = &self.presentation {
            map.serialize_entry("presentation", value)?;
        }
        map.serialize_entry("kind", "array")?;
        map.serialize_entry("item", &self.item)?;
        map.end()
    }
}

impl ConfigFieldShapeArray {
    pub const KIND: &'static str = "array";
}

impl ConfigFieldShapeArray {
    /// The fields without a default. The others have theirs.
    pub fn new(
        accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
        accepts_null: ConfigFieldShapeScalarAcceptsNull,
        visibility: ConfigFieldShapeScalarVisibility,
        default: ConfigFieldShapeScalarDefault,
        item: Box<ConfigFieldShape>,
    ) -> Self {
        Self {
            accepts_absent,
            accepts_null,
            visibility,
            default,
            presentation: None,
            item,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFieldShapeRecord {
    pub accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
    pub accepts_null: ConfigFieldShapeScalarAcceptsNull,
    pub visibility: ConfigFieldShapeScalarVisibility,
    pub default: ConfigFieldShapeScalarDefault,
    pub presentation: Option<ConfigFieldWirePresentation>,
    pub value: Box<ConfigFieldShape>,
    pub key_format: Option<String>,
    pub value_kind: Option<ConfigFieldShapeRecordValueKind>,
}

impl Serialize for ConfigFieldShapeRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("acceptsAbsent", &self.accepts_absent)?;
        map.serialize_entry("acceptsNull", &self.accepts_null)?;
        map.serialize_entry("visibility", &self.visibility)?;
        map.serialize_entry("default", &self.default)?;
        if let Some(value) = &self.presentation {
            map.serialize_entry("presentation", value)?;
        }
        map.serialize_entry("kind", "record")?;
        map.serialize_entry("value", &self.value)?;
        if let Some(value) = &self.key_format {
            map.serialize_entry("keyFormat", value)?;
        }
        if let Some(value) = &self.value_kind {
            map.serialize_entry("valueKind", value)?;
        }
        map.end()
    }
}

impl ConfigFieldShapeRecord {
    pub const KIND: &'static str = "record";
}

impl ConfigFieldShapeRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(
        accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
        accepts_null: ConfigFieldShapeScalarAcceptsNull,
        visibility: ConfigFieldShapeScalarVisibility,
        default: ConfigFieldShapeScalarDefault,
        value: Box<ConfigFieldShape>,
    ) -> Self {
        Self {
            accepts_absent,
            accepts_null,
            visibility,
            default,
            presentation: None,
            value,
            key_format: None,
            value_kind: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ConfigFieldShapeRecordValueKind {
        Env = "env",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFieldShapeUnion {
    pub accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
    pub accepts_null: ConfigFieldShapeScalarAcceptsNull,
    pub visibility: ConfigFieldShapeScalarVisibility,
    pub default: ConfigFieldShapeScalarDefault,
    pub presentation: Option<ConfigFieldWirePresentation>,
    pub discriminator: String,
    pub branches: IndexMap<String, ConfigFieldShape>,
}

impl Serialize for ConfigFieldShapeUnion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("acceptsAbsent", &self.accepts_absent)?;
        map.serialize_entry("acceptsNull", &self.accepts_null)?;
        map.serialize_entry("visibility", &self.visibility)?;
        map.serialize_entry("default", &self.default)?;
        if let Some(value) = &self.presentation {
            map.serialize_entry("presentation", value)?;
        }
        map.serialize_entry("kind", "union")?;
        map.serialize_entry("discriminator", &self.discriminator)?;
        map.serialize_entry("branches", &self.branches)?;
        map.end()
    }
}

impl ConfigFieldShapeUnion {
    pub const KIND: &'static str = "union";
}

impl ConfigFieldShapeUnion {
    /// The fields without a default. The others have theirs.
    pub fn new(
        accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
        accepts_null: ConfigFieldShapeScalarAcceptsNull,
        visibility: ConfigFieldShapeScalarVisibility,
        default: ConfigFieldShapeScalarDefault,
        discriminator: String,
        branches: IndexMap<String, ConfigFieldShape>,
    ) -> Self {
        Self {
            accepts_absent,
            accepts_null,
            visibility,
            default,
            presentation: None,
            discriminator,
            branches,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFieldShapeUnsupported {
    pub accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
    pub accepts_null: ConfigFieldShapeScalarAcceptsNull,
    pub visibility: ConfigFieldShapeScalarVisibility,
    pub default: ConfigFieldShapeScalarDefault,
    pub presentation: Option<ConfigFieldWirePresentation>,
    pub reason: ConfigFieldShapeUnsupportedReason,
}

impl Serialize for ConfigFieldShapeUnsupported {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("acceptsAbsent", &self.accepts_absent)?;
        map.serialize_entry("acceptsNull", &self.accepts_null)?;
        map.serialize_entry("visibility", &self.visibility)?;
        map.serialize_entry("default", &self.default)?;
        if let Some(value) = &self.presentation {
            map.serialize_entry("presentation", value)?;
        }
        map.serialize_entry("kind", "unsupported")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl ConfigFieldShapeUnsupported {
    pub const KIND: &'static str = "unsupported";
}

impl ConfigFieldShapeUnsupported {
    /// The fields without a default. The others have theirs.
    pub fn new(
        accepts_absent: ConfigFieldShapeScalarAcceptsAbsent,
        accepts_null: ConfigFieldShapeScalarAcceptsNull,
        visibility: ConfigFieldShapeScalarVisibility,
        default: ConfigFieldShapeScalarDefault,
        reason: ConfigFieldShapeUnsupportedReason,
    ) -> Self {
        Self {
            accepts_absent,
            accepts_null,
            visibility,
            default,
            presentation: None,
            reason,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ConfigFieldShapeUnsupportedReason {
        Opaque = "opaque",
        MetadataUnavailable = "metadata-unavailable",
    }
}

orrery_schema::string_enum! {
    pub enum EffectiveJudgedRuleSource {
        Config = "config",
        Permissions = "permissions",
    }
}

/// A rule about one relayed MCP tool (#701 experimental `mcpCalls` class): its server and tool,
/// and the argument names the judge may see. Configured rules only; its `match` is then empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveJudgedRuleMcp {
    pub server: String,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Vec<String>>,
}

impl EffectiveJudgedRuleMcp {
    /// The fields without a default. The others have theirs.
    pub fn new(server: String, tool: String) -> Self {
        Self {
            server,
            tool,
            arguments: None,
        }
    }
}

/// A rule about network access (#1184, experimental `networkHosts` class): the host names it is
/// limited to, when it lists any. Configured rules only; its `match` is then empty or `{ kind: fetch }`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveJudgedRuleNetwork {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hosts: Option<Vec<String>>,
}

orrery_schema::string_enum! {
    /// An advice-only rule (#1151, #1152): the kind of ask it is about. Configured rules only; its `match` is empty.
    pub enum EffectiveJudgedRuleAdvice {
        OutsidePaths = "outsidePaths",
        Plans = "plans",
        Elicitations = "elicitations",
        IncomingPrompts = "incomingPrompts",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigAgentCapabilitiesMcpServers {
    pub id: String,
    pub source: String,
    pub catalog: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigAgentCapabilitiesSkills {
    pub id: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

impl ConfigAgentCapabilitiesSkills {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, source: String) -> Self {
        Self {
            id,
            source,
            version: None,
            digest: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ConfigGenerationStatusState {
        Active = "active",
        Pending = "pending",
        RestartRequired = "restart-required",
        Invalid = "invalid",
    }
}

orrery_schema::string_enum! {
    pub enum ConfigApplyResultOutcome {
        Applied = "applied",
        Unchanged = "unchanged",
        Validated = "validated",
        RestartRequired = "restart-required",
        Invalid = "invalid",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigApplyResultValidation {
    pub errors: Vec<ConfigApplyResultValidationErrors>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigApplyResultValidationErrors {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ConfigEditPathItem {
    String(String),
    Number(i64),
}

impl<'de> Deserialize<'de> for ConfigEditPathItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_number() {
            return types::read(value).map(Self::Number);
        }
        Err(types::no_variant("ConfigEditPathItem"))
    }
}

/// Literal tuple paths: a string key containing dots/brackets/numerals is never an index.
pub type ConfigEditPath = Vec<ConfigEditPathItem>;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConfigEditIntentSet {
    pub path: Vec<ConfigEditPathItem>,
    pub value: Value,
}

impl Serialize for ConfigEditIntentSet {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "set")?;
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl ConfigEditIntentSet {
    pub const KIND: &'static str = "set";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConfigEditIntentRemove {
    pub path: Vec<ConfigEditPathItem>,
}

impl Serialize for ConfigEditIntentRemove {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "remove")?;
        map.serialize_entry("path", &self.path)?;
        map.end()
    }
}

impl ConfigEditIntentRemove {
    pub const KIND: &'static str = "remove";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConfigEditIntentInsert {
    pub path: Vec<ConfigEditPathItem>,
    pub index: i64,
    pub value: Value,
}

impl Serialize for ConfigEditIntentInsert {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "insert")?;
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("index", &self.index)?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl ConfigEditIntentInsert {
    pub const KIND: &'static str = "insert";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConfigEditIntentMove {
    pub path: Vec<ConfigEditPathItem>,
    pub from: i64,
    pub to: i64,
}

impl Serialize for ConfigEditIntentMove {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "move")?;
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("from", &self.from)?;
        map.serialize_entry("to", &self.to)?;
        map.end()
    }
}

impl ConfigEditIntentMove {
    pub const KIND: &'static str = "move";
}

/// Present under `validateOnly`. A write that would fail raises `CONFIG_INVALID` instead;
/// this is the same information, reported rather than thrown, for a form that asks as the
/// person types.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigSetResultValidation {
    pub errors: Vec<ConfigValidationError>,
}

/// The deterministic gate: which calls the judge is asked about at all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsSaveJudgedRuleParamsMatch {
    pub kind: PermissionsSaveJudgedRuleParamsMatchKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<PermissionsSaveJudgedRuleParamsMatchScope>,
}

impl PermissionsSaveJudgedRuleParamsMatch {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: PermissionsSaveJudgedRuleParamsMatchKind) -> Self {
        Self {
            kind,
            title_pattern: None,
            path: None,
            path_prefix: None,
            scope: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum PermissionsSaveJudgedRuleParamsMatchKind {
        Read = "read",
        Search = "search",
    }
}

orrery_schema::string_enum! {
    pub enum PermissionsSaveJudgedRuleParamsMatchScope {
        Workspace = "workspace",
        OutsideWorkspace = "outside-workspace",
    }
}

orrery_schema::string_enum! {
    /// `added`: appended. `extended`: the same rule (same match and criterion) was on file and
    /// ended sooner, so its end moved out in place. `already-present`: on file for at least as
    /// long, and nothing was written.
    pub enum PermissionsSaveJudgedRuleResultOutcome {
        Added = "added",
        Extended = "extended",
        AlreadyPresent = "already-present",
    }
}

/// `ConfigDocumentSchema`
pub static CONFIG_DOCUMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 393);
/// `ConfigDocumentViewSchema`
pub static CONFIG_DOCUMENT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 395);
/// `ConfigFieldTypeSchema`
pub static CONFIG_FIELD_TYPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 396);
/// `ConfigFieldDescriptionSchema`
pub static CONFIG_FIELD_DESCRIPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 397);
/// `ConfigSchemaDescriptionSchema`
pub static CONFIG_SCHEMA_DESCRIPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 398);
/// `ConfigFieldWirePresentationSchema`
pub static CONFIG_FIELD_WIRE_PRESENTATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 404);
/// `ConfigFieldShapeSchema`
pub static CONFIG_FIELD_SHAPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 405);
/// `ConfigFormSchemaSchema`
pub static CONFIG_FORM_SCHEMA_SCHEMA: Schema = Schema::at(&super::GRAPH, 407);
/// `EffectiveRuleSourceSchema`
pub static EFFECTIVE_RULE_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 408);
/// `EffectivePermissionRuleSchema`
pub static EFFECTIVE_PERMISSION_RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 409);
/// `EffectiveJudgedRuleSchema`
pub static EFFECTIVE_JUDGED_RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 417);
/// `EffectiveAgentPolicySchema`
pub static EFFECTIVE_AGENT_POLICY_SCHEMA: Schema = Schema::at(&super::GRAPH, 421);
/// `ConfigEffectivePolicySchema`
pub static CONFIG_EFFECTIVE_POLICY_SCHEMA: Schema = Schema::at(&super::GRAPH, 423);
/// `CapabilityIssueSchema`
pub static CAPABILITY_ISSUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 424);
/// `ConfigAgentCapabilitiesSchema`
pub static CONFIG_AGENT_CAPABILITIES_SCHEMA: Schema = Schema::at(&super::GRAPH, 430);
/// `ConfigEffectiveCapabilitiesSchema`
pub static CONFIG_EFFECTIVE_CAPABILITIES_SCHEMA: Schema = Schema::at(&super::GRAPH, 432);
/// `ConfigGetParamsSchema`
pub static CONFIG_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 433);
/// `ConfigGenerationStatusSchema`
pub static CONFIG_GENERATION_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 435);
/// `ConfigApplyParamsSchema`
pub static CONFIG_APPLY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 436);
/// `ConfigApplyResultSchema`
pub static CONFIG_APPLY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 441);
/// `ConfigGetResultSchema`
pub static CONFIG_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 446);
/// `ConfigEditPathSchema`
pub static CONFIG_EDIT_PATH_SCHEMA: Schema = Schema::at(&super::GRAPH, 448);
/// `ConfigEditIntentSchema`
pub static CONFIG_EDIT_INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 457);
/// `ConfigPatchEntrySchema`
pub static CONFIG_PATCH_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 458);
/// `ConfigSetParamsSchema`
pub static CONFIG_SET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 463);
/// `ConfigValidationErrorSchema`
pub static CONFIG_VALIDATION_ERROR_SCHEMA: Schema = Schema::at(&super::GRAPH, 464);
/// `ConfigSetResultSchema`
pub static CONFIG_SET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 468);
/// `PermissionsSaveJudgedRuleParamsSchema`
pub static PERMISSIONS_SAVE_JUDGED_RULE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 474);
/// `PermissionsSaveJudgedRuleResultSchema`
pub static PERMISSIONS_SAVE_JUDGED_RULE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 476);
orrery_schema::parsed!(ConfigDocumentView, CONFIG_DOCUMENT_VIEW_SCHEMA);
orrery_schema::parsed!(ConfigFieldDescription, CONFIG_FIELD_DESCRIPTION_SCHEMA);
orrery_schema::parsed!(ConfigFieldWirePresentation, CONFIG_FIELD_WIRE_PRESENTATION_SCHEMA);
orrery_schema::parsed!(ConfigFieldShape, CONFIG_FIELD_SHAPE_SCHEMA);
orrery_schema::parsed!(ConfigFormSchema, CONFIG_FORM_SCHEMA_SCHEMA);
orrery_schema::parsed!(EffectivePermissionRule, EFFECTIVE_PERMISSION_RULE_SCHEMA);
orrery_schema::parsed!(EffectiveJudgedRule, EFFECTIVE_JUDGED_RULE_SCHEMA);
orrery_schema::parsed!(EffectiveAgentPolicy, EFFECTIVE_AGENT_POLICY_SCHEMA);
orrery_schema::parsed!(ConfigEffectivePolicy, CONFIG_EFFECTIVE_POLICY_SCHEMA);
orrery_schema::parsed!(CapabilityIssue, CAPABILITY_ISSUE_SCHEMA);
orrery_schema::parsed!(ConfigAgentCapabilities, CONFIG_AGENT_CAPABILITIES_SCHEMA);
orrery_schema::parsed!(ConfigEffectiveCapabilities, CONFIG_EFFECTIVE_CAPABILITIES_SCHEMA);
orrery_schema::parsed!(ConfigGetParams, CONFIG_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(ConfigGenerationStatus, CONFIG_GENERATION_STATUS_SCHEMA);
orrery_schema::parsed!(ConfigApplyParams, CONFIG_APPLY_PARAMS_SCHEMA);
orrery_schema::parsed!(ConfigApplyResult, CONFIG_APPLY_RESULT_SCHEMA);
orrery_schema::parsed!(ConfigGetResult, CONFIG_GET_RESULT_SCHEMA);
orrery_schema::parsed!(ConfigEditIntent, CONFIG_EDIT_INTENT_SCHEMA);
orrery_schema::parsed!(ConfigPatchEntry, CONFIG_PATCH_ENTRY_SCHEMA);
orrery_schema::parsed!(ConfigSetParams, CONFIG_SET_PARAMS_SCHEMA);
orrery_schema::parsed!(ConfigValidationError, CONFIG_VALIDATION_ERROR_SCHEMA);
orrery_schema::parsed!(ConfigSetResult, CONFIG_SET_RESULT_SCHEMA);
orrery_schema::parsed!(
    PermissionsSaveJudgedRuleParams,
    PERMISSIONS_SAVE_JUDGED_RULE_PARAMS_SCHEMA
);
orrery_schema::parsed!(
    PermissionsSaveJudgedRuleResult,
    PERMISSIONS_SAVE_JUDGED_RULE_RESULT_SCHEMA
);
