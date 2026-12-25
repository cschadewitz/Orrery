//! Generated from packages/core/src/model/capabilities.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use serde::Deserialize;
use serde::Serialize;

use super::model_secrets::EnvValue;

pub const CAPABILITY_KINDS: &[&str] = &["mcpServers", "skills"];

/// What a workflow or node may write: narrow, or opt in to what the agent permits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilitySelection {
    /// The whole set from here on. Cannot be combined with `enable` or `disable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable: Option<Vec<String>>,
}

/// What the config scopes may write: a selection plus entries workflows may opt in to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorityCapabilitySelection {
    /// The whole set from here on. Cannot be combined with `enable` or `disable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable: Option<Vec<String>>,
    /// Not on by default, but a workflow or node may `enable` (or `replace` to) it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityScope {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<CapabilitySelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<CapabilitySelection>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorityCapabilityScope {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<AuthorityCapabilitySelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<AuthorityCapabilitySelection>,
}

/// An outbound MCP server passed to an agent in `session/new`. The catalog key is its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerDefinition {
    pub command: String,
    pub args: Vec<String>,
    pub env: IndexMap<String, EnvValue>,
}

impl McpServerDefinition {
    /// The fields without a default. The others have theirs.
    pub fn new(command: String) -> Self {
        Self {
            command,
            args: Vec::new(),
            env: IndexMap::new(),
        }
    }
}

/// A skill directory (or single file) on the daemon's machine. Orrery never fetches or installs
/// one. `digest` pins its content: a skill whose files no longer hash to it is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDefinition {
    /// Relative to the config file's directory, or absolute.
    pub path: String,
    /// The author's version label, recorded in provenance. Orrery does not interpret it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl SkillDefinition {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String) -> Self {
        Self {
            path,
            version: None,
            digest: None,
            description: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilitiesConfig {
    pub mcp_servers: IndexMap<String, McpServerDefinition>,
    pub skills: IndexMap<String, SkillDefinition>,
    /// The workspace scope: what every agent starts from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<AuthorityCapabilityScope>,
}

/// What provenance, previews and events may carry: identities and sources, never definitions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactedCapabilityManifest {
    pub mcp_servers: Vec<RedactedCapabilityManifestMcpServers>,
    pub skills: Vec<RedactedCapabilityManifestSkills>,
}

/// A catalog key: what selections, provenance and errors name an entry by.
pub type CapabilityId = String;

pub type SkillDigest = String;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedCapabilityManifestMcpServers {
    pub id: String,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedCapabilityManifestSkills {
    pub id: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

impl RedactedCapabilityManifestSkills {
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
