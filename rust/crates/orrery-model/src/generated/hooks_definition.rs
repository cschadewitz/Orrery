//! Generated from packages/core/src/hooks/definition.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

use super::hooks_decision::HookOnFailure;
use super::hooks_events::HookEvents;
use super::hooks_payloads::HookPayloadMode;
use super::hooks_tool_handlers::{HookMcpHandler, HookOrreryHandler};
use super::model_secrets::{EnvValue, SecretRef};

/// The only `${…}` references a command's words may hold, resolved when the hook is trusted.
pub const HOOK_COMMAND_VARIABLES: &[&str] = &["ORRERY_HOOKS_DIR", "ORRERY_CONFIG_DIR"];

/// The handler kinds a definition may name, exactly one of.
pub const HOOK_HANDLER_KINDS: &[&str] = &["command", "http", "mcp", "orrery"];

orrery_schema::string_enum! {
    /// The shells a command may name. Without one, the program is executed directly with its arguments.
    pub enum HookShell {
        Sh = "sh",
        Bash = "bash",
        Pwsh = "pwsh",
        Powershell = "powershell",
        Cmd = "cmd",
    }
}

/// A program on the daemon's host. The payload goes to it on stdin only.
///
/// - `program`: an absolute path, or one under `${ORRERY_HOOKS_DIR}` or `${ORRERY_CONFIG_DIR}`.
/// - `interpreter`: runs `program` as its script; an absolute path, or a bare name looked up on
/// `PATH` when the hook is trusted.
/// - `shell`: the shell that runs `program` as its script, instead of an interpreter. A `.cmd` or
/// `.bat` program needs `shell: cmd`, and a `.ps1` program `pwsh` or `powershell`.
/// - `args`: literal arguments after the program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookCommandHandler {
    pub program: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interpreter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<HookShell>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
}

impl HookCommandHandler {
    /// The fields without a default. The others have theirs.
    pub fn new(program: String) -> Self {
        Self {
            program,
            interpreter: None,
            shell: None,
            args: None,
        }
    }
}

/// An HTTP endpoint the envelope is posted to; at a gate its 200 response body is the decision
/// (docs/hooks.md "The `http` handler's contract", #1942). The URL must also match
/// `hooks.http.allowedUrls`, and be https unless its host is loopback (`hookHttpUrlRefusal`), which
/// is checked where the configuration is validated and again at every send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookHttpHandler {
    pub url: String,
    /// Signs the body (HMAC-SHA256); the key is a secret reference, never a literal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signing_key: Option<SecretRef>,
    /// Extra request headers: a literal or `{ secret: \<id> }`. `Orrery-*` names are Orrery's own, and
    /// the headers that frame the request are Node's; both are refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<IndexMap<String, HookHttpHandlerHeaders>>,
}

impl HookHttpHandler {
    /// The fields without a default. The others have theirs.
    pub fn new(url: String) -> Self {
        Self {
            url,
            signing_key: None,
            headers: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDefinition {
    pub id: String,
    /// One event, or several. A matcher must be valid for every one.
    pub event: HookEvents,
    /// Validated against each named event's matcher (`hookMatchSchema`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#match: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<HookCommandHandler>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http: Option<HookHttpHandler>,
    /// A tool on a catalog MCP server granted to the trusting principal (#1943).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<HookMcpHandler>,
    /// A tool of the operator registry, called as the trusting principal (#1943).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orrery: Option<HookOrreryHandler>,
    /// Whole seconds, within every named event's bound (`hookTimeoutSeconds`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<i64>,
    /// Gates other than `tool.pre` and `permission.request` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<HookOnFailure>,
    /// `full` adds prompt, tool output and note text and absolute paths outside the workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<HookPayloadMode>,
    /// Variables added to the hook's environment: literal, or `{ secret: \<id> }`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<IndexMap<String, EnvValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// `tool.pre` only: refuse a session unless its configuration shows this hook every class of tool
    /// call or proves the class absent (`TOOL_CALL_CLASSES` in `@orrery/agents`; docs/hooks.md).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<HookDefinitionCoverage>,
}

impl HookDefinition {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, event: HookEvents) -> Self {
        Self {
            id,
            event,
            r#match: None,
            command: None,
            http: None,
            mcp: None,
            orrery: None,
            timeout: None,
            on_failure: None,
            payload: None,
            env: None,
            enabled: None,
            coverage: None,
        }
    }
}

/// Extra request headers: a literal or `{ secret: \<id> }`. `Orrery-*` names are Orrery's own, and
/// the headers that frame the request are Node's; both are refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookHttpHandlerHeaders {
    String(String),
    SecretRef(SecretRef),
}

impl<'de> Deserialize<'de> for HookHttpHandlerHeaders {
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
        Err(types::no_variant("HookHttpHandlerHeaders"))
    }
}

impl From<SecretRef> for HookHttpHandlerHeaders {
    fn from(value: SecretRef) -> Self {
        Self::SecretRef(value)
    }
}

/// A hook id: kebab-case.
pub type HookId = String;

orrery_schema::string_enum! {
    /// `tool.pre` only: refuse a session unless its configuration shows this hook every class of tool
    /// call or proves the class absent (`TOOL_CALL_CLASSES` in `@orrery/agents`; docs/hooks.md).
    pub enum HookDefinitionCoverage {
        Required = "required",
    }
}

/// `word`
pub static WORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1217);
/// `HookShellSchema`
pub static HOOK_SHELL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1218);
/// `HookCommandHandlerSchema`
pub static HOOK_COMMAND_HANDLER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1225);
/// `HookHttpHandlerSchema`
pub static HOOK_HTTP_HANDLER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1233);
/// `HookIdSchema`
pub static HOOK_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1234);
/// `HookDefinitionSchema`
pub static HOOK_DEFINITION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1246);
orrery_schema::parsed!(HookCommandHandler, HOOK_COMMAND_HANDLER_SCHEMA);
orrery_schema::parsed!(HookHttpHandler, HOOK_HTTP_HANDLER_SCHEMA);
orrery_schema::parsed!(HookDefinition, HOOK_DEFINITION_SCHEMA);
