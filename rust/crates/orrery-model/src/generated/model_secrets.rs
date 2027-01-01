//! Generated from packages/core/src/model/secrets.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The uses a pinned secret (one with a `destination`) can be for.
pub const SECRET_PURPOSES: &[&str] = &[
    "review-judge",
    "feedback-source",
    "feedback-publisher",
    "tracker-source",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretRef {
    pub secret: String,
}

/// An environment value: a literal (legacy, stored in config as written) or a reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum EnvValue {
    String(String),
    SecretRef(SecretRef),
}

impl<'de> Deserialize<'de> for EnvValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if types::only(&value, &["secret"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::SecretRef(inner));
        }
        Err(types::no_variant("EnvValue"))
    }
}

impl From<SecretRef> for EnvValue {
    fn from(value: SecretRef) -> Self {
        Self::SecretRef(value)
    }
}

/// Where a secret's value is read, on its host. Only metadata: never the value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SecretSource {
    Env(SecretSourceEnv),
    File(SecretSourceFile),
}

impl<'de> Deserialize<'de> for SecretSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("provider").and_then(Value::as_str) {
            Some("env") => types::read(value).map(Self::Env),
            Some("file") => types::read(value).map(Self::File),
            _ => Err(types::unknown_tag("SecretSource", "provider", &value)),
        }
    }
}

impl SecretSource {
    pub fn provider(&self) -> &'static str {
        match self {
            Self::Env(_) => "env",
            Self::File(_) => "file",
        }
    }
}

impl From<SecretSourceEnv> for SecretSource {
    fn from(value: SecretSourceEnv) -> Self {
        Self::Env(value)
    }
}

impl From<SecretSourceFile> for SecretSource {
    fn from(value: SecretSourceFile) -> Self {
        Self::File(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SecretDefinition {
    Env(SecretDefinitionEnv),
    File(SecretDefinitionFile),
}

impl<'de> Deserialize<'de> for SecretDefinition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("provider").and_then(Value::as_str) {
            Some("env") => types::read(value).map(Self::Env),
            Some("file") => types::read(value).map(Self::File),
            _ => Err(types::unknown_tag("SecretDefinition", "provider", &value)),
        }
    }
}

impl SecretDefinition {
    pub fn provider(&self) -> &'static str {
        match self {
            Self::Env(_) => "env",
            Self::File(_) => "file",
        }
    }

    pub fn host(&self) -> &str {
        match self {
            Self::Env(inner) => &inner.host,
            Self::File(inner) => &inner.host,
        }
    }

    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Env(inner) => inner.description.as_deref(),
            Self::File(inner) => inner.description.as_deref(),
        }
    }

    pub fn destination(&self) -> Option<&str> {
        match self {
            Self::Env(inner) => inner.destination.as_deref(),
            Self::File(inner) => inner.destination.as_deref(),
        }
    }

    pub fn purpose(&self) -> Option<SecretDefinitionEnvPurpose> {
        match self {
            Self::Env(inner) => inner.purpose,
            Self::File(inner) => inner.purpose,
        }
    }
}

impl From<SecretDefinitionEnv> for SecretDefinition {
    fn from(value: SecretDefinitionEnv) -> Self {
        Self::Env(value)
    }
}

impl From<SecretDefinitionFile> for SecretDefinition {
    fn from(value: SecretDefinitionFile) -> Self {
        Self::File(value)
    }
}

pub type Env = IndexMap<String, EnvValue>;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SecretSourceEnv {
    pub name: String,
}

impl Serialize for SecretSourceEnv {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "env")?;
        map.serialize_entry("name", &self.name)?;
        map.end()
    }
}

impl SecretSourceEnv {
    pub const PROVIDER: &'static str = "env";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SecretSourceFile {
    pub path: String,
}

impl Serialize for SecretSourceFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "file")?;
        map.serialize_entry("path", &self.path)?;
        map.end()
    }
}

impl SecretSourceFile {
    pub const PROVIDER: &'static str = "file";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SecretDefinitionEnv {
    pub host: String,
    pub description: Option<String>,
    pub destination: Option<String>,
    pub purpose: Option<SecretDefinitionEnvPurpose>,
    pub name: String,
}

impl Serialize for SecretDefinitionEnv {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("host", &self.host)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.destination {
            map.serialize_entry("destination", value)?;
        }
        if let Some(value) = &self.purpose {
            map.serialize_entry("purpose", value)?;
        }
        map.serialize_entry("provider", "env")?;
        map.serialize_entry("name", &self.name)?;
        map.end()
    }
}

impl SecretDefinitionEnv {
    pub const PROVIDER: &'static str = "env";
}

impl SecretDefinitionEnv {
    /// The fields without a default. The others have theirs.
    pub fn new(host: String, name: String) -> Self {
        Self {
            host,
            description: None,
            destination: None,
            purpose: None,
            name,
        }
    }
}

orrery_schema::string_enum! {
    pub enum SecretDefinitionEnvPurpose {
        ReviewJudge = "review-judge",
        FeedbackSource = "feedback-source",
        FeedbackPublisher = "feedback-publisher",
        TrackerSource = "tracker-source",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SecretDefinitionFile {
    pub host: String,
    pub description: Option<String>,
    pub destination: Option<String>,
    pub purpose: Option<SecretDefinitionEnvPurpose>,
    pub path: String,
}

impl Serialize for SecretDefinitionFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("host", &self.host)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.destination {
            map.serialize_entry("destination", value)?;
        }
        if let Some(value) = &self.purpose {
            map.serialize_entry("purpose", value)?;
        }
        map.serialize_entry("provider", "file")?;
        map.serialize_entry("path", &self.path)?;
        map.end()
    }
}

impl SecretDefinitionFile {
    pub const PROVIDER: &'static str = "file";
}

impl SecretDefinitionFile {
    /// The fields without a default. The others have theirs.
    pub fn new(host: String, path: String) -> Self {
        Self {
            host,
            description: None,
            destination: None,
            purpose: None,
            path,
        }
    }
}

pub type SecretsConfig = IndexMap<String, SecretDefinition>;

/// `SecretIdSchema`
pub static SECRET_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1);
/// `SecretRefSchema`
pub static SECRET_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 2);
/// `EnvValueSchema`
pub static ENV_VALUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 4);
/// `EnvSchema`
pub static ENV_SCHEMA: Schema = Schema::at(&super::GRAPH, 5);
/// `SecretSourceSchema`
pub static SECRET_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 12);
/// `SecretDefinitionSchema`
pub static SECRET_DEFINITION_SCHEMA: Schema = Schema::at(&super::GRAPH, 20);
/// `SecretsConfigSchema`
pub static SECRETS_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 21);
orrery_schema::parsed!(SecretRef, SECRET_REF_SCHEMA);
orrery_schema::parsed!(EnvValue, ENV_VALUE_SCHEMA);
orrery_schema::parsed!(SecretSource, SECRET_SOURCE_SCHEMA);
orrery_schema::parsed!(SecretDefinition, SECRET_DEFINITION_SCHEMA);
