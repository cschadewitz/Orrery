//! Generated from packages/protocol/src/secrets.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

pub const SECRETS_LIST_METHOD: &str = "secrets.list";

pub const SECRETS_CHECK_METHOD: &str = "secrets.check";

pub const SECRET_METHODS: &[&str] = &["secrets.list", "secrets.check"];

/// Why a reference is not available, never in the provider's own words: `missing` (the
/// variable is unset or empty, or the file is absent, unreadable or empty), `unreachable` (the
/// host did not answer), `unknown-host` (the configured host does not exist), `busy` (too many
/// remote checks are already running; nothing was started, try again).
pub const SECRET_UNAVAILABLE_REASONS: &[&str] = &["missing", "unreachable", "unknown-host", "busy"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretReferenceView {
    pub id: String,
    /// The one host the value is read on.
    pub host: String,
    pub provider: SecretReferenceViewProvider,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `provider: env`: the variable, shown only with `config.read`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `provider: file`: the path on the host, shown only with `config.read`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl SecretReferenceView {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, host: String, provider: SecretReferenceViewProvider) -> Self {
        Self {
            id,
            host,
            provider,
            description: None,
            name: None,
            path: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretsListParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretsListResult {
    pub secrets: Vec<SecretReferenceView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretsCheckParams {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretsCheckResult {
    pub id: String,
    pub host: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<SecretsCheckResultReason>,
}

impl SecretsCheckResult {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, host: String, available: bool) -> Self {
        Self {
            id,
            host,
            available,
            reason: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum SecretReferenceViewProvider {
        Env = "env",
        File = "file",
    }
}

orrery_schema::string_enum! {
    pub enum SecretsCheckResultReason {
        Missing = "missing",
        Unreachable = "unreachable",
        UnknownHost = "unknown-host",
        Busy = "busy",
    }
}

/// `SecretIdSchema`
pub static SECRET_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1891);
/// `SecretReferenceViewSchema`
pub static SECRET_REFERENCE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1893);
/// `SecretsListParamsSchema`
pub static SECRETS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1894);
/// `SecretsListResultSchema`
pub static SECRETS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1896);
/// `SecretsCheckParamsSchema`
pub static SECRETS_CHECK_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1897);
/// `SecretsCheckResultSchema`
pub static SECRETS_CHECK_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1900);
orrery_schema::parsed!(SecretReferenceView, SECRET_REFERENCE_VIEW_SCHEMA);
orrery_schema::parsed!(SecretsListParams, SECRETS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(SecretsListResult, SECRETS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(SecretsCheckParams, SECRETS_CHECK_PARAMS_SCHEMA);
orrery_schema::parsed!(SecretsCheckResult, SECRETS_CHECK_RESULT_SCHEMA);
