//! One hook as an owner writes it, in any scope (the daemon's configuration, a workflow, a node).
//! Defaults (timeout, `payload: summary`, `enabled: true`, `onFailure: block`) are left unapplied,
//! so the definition stays as written: the trust hash covers it whole.

use indexmap::IndexMap;
use orrery_base::JsonObject;
use serde::{Deserialize, Serialize};

use super::decision::HookOnFailure;
use super::events::HookEventName;
use super::names;
use super::tool_handlers::{HookMcpHandler, HookOrreryHandler};

names! {
    /// The shells a command may name. Without one, the program is executed directly with its arguments.
    HookShell {
        Sh = "sh",
        Bash = "bash",
        Pwsh = "pwsh",
        Powershell = "powershell",
        Cmd = "cmd",
    }
}

names! {
    /// How much of the run a payload carries; absent is `summary`.
    HookPayloadMode {
        Summary = "summary",
        Full = "full",
    }
}

names! {
    /// The handler kinds a definition may name, exactly one of.
    HookHandlerKind {
        Command = "command",
        Http = "http",
        Mcp = "mcp",
        Orrery = "orrery",
    }
}

names! {
    /// `tool.pre` only: refuse a session unless its configuration shows this hook every class of
    /// tool call or proves the class absent.
    HookCoverage {
        Required = "required",
    }
}

/// A value in a hook's environment or headers: literal, or `{ secret: <id> }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HookValue {
    Literal(String),
    Secret(HookSecretRef),
}

impl HookValue {
    /// The secret it names.
    pub fn secret(&self) -> Option<&str> {
        match self {
            HookValue::Literal(_) => None,
            HookValue::Secret(reference) => Some(&reference.secret),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSecretRef {
    pub secret: String,
}

/// A program on the daemon's host. The payload goes to it on stdin only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookCommandHandler {
    /// An absolute path, or one under `${ORRERY_HOOKS_DIR}` or `${ORRERY_CONFIG_DIR}`.
    pub program: String,
    /// Runs `program` as its script; an absolute path, or a bare name looked up on `PATH` when the
    /// hook is trusted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpreter: Option<String>,
    /// The shell that runs `program` as its script, instead of an interpreter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<HookShell>,
    /// Literal arguments after the program.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
}

/// An HTTP endpoint the envelope is posted to; at a gate its 200 response body is the decision (#1942).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookHttpHandler {
    pub url: String,
    /// Signs the body (HMAC-SHA256); the key is a secret reference, never a literal.
    #[serde(rename = "signingKey", default, skip_serializing_if = "Option::is_none")]
    pub signing_key: Option<HookSecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<IndexMap<String, HookValue>>,
}

/// One event name or a list of them, as a hook's `event` field was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HookEvents {
    One(HookEventName),
    Many(Vec<HookEventName>),
}

impl HookEvents {
    pub fn as_slice(&self) -> &[HookEventName] {
        match self {
            HookEvents::One(event) => std::slice::from_ref(event),
            HookEvents::Many(events) => events,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookDefinition {
    pub id: String,
    /// One event, or several. A matcher must be valid for every one.
    pub event: HookEvents,
    #[serde(rename = "match", default, skip_serializing_if = "Option::is_none")]
    pub r#match: Option<JsonObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<HookCommandHandler>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HookHttpHandler>,
    /// A tool on a catalog MCP server granted to the trusting principal (#1943).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<HookMcpHandler>,
    /// A tool of the operator registry, called as the trusting principal (#1943).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orrery: Option<HookOrreryHandler>,
    /// Whole seconds, within every named event's bound (`hook_timeout_seconds`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<i64>,
    /// Gates other than `tool.pre` and `permission.request` only.
    #[serde(rename = "onFailure", default, skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<HookOnFailure>,
    /// `full` adds prompt, tool output and note text and absolute paths outside the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<HookPayloadMode>,
    /// Variables added to the hook's environment: literal, or `{ secret: <id> }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<IndexMap<String, HookValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<HookCoverage>,
}

/// The one handler kind `definition` names.
pub fn hook_handler_kind(definition: &HookDefinition) -> HookHandlerKind {
    if definition.command.is_some() {
        HookHandlerKind::Command
    } else if definition.http.is_some() {
        HookHandlerKind::Http
    } else if definition.mcp.is_some() {
        HookHandlerKind::Mcp
    } else {
        HookHandlerKind::Orrery
    }
}

/// The events a definition names, as a list.
pub fn hook_events(hook: &HookDefinition) -> &[HookEventName] {
    hook.event.as_slice()
}

/// A secret a definition names and where, with the path below the definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedHookSecret {
    pub path: Vec<super::PathSegment>,
    pub secret: String,
}

/// Each secret reference in `hook`, with its path below the definition.
pub fn hook_secret_refs(hook: &HookDefinition) -> Vec<LocatedHookSecret> {
    let mut refs = Vec::new();
    for (name, value) in hook.env.iter().flatten() {
        if let Some(secret) = value.secret() {
            refs.push(LocatedHookSecret {
                path: vec!["env".into(), name.as_str().into()],
                secret: secret.to_owned(),
            });
        }
    }
    let Some(http) = &hook.http else { return refs };
    if let Some(key) = &http.signing_key {
        refs.push(LocatedHookSecret {
            path: vec!["http".into(), "signingKey".into()],
            secret: key.secret.clone(),
        });
    }
    for (name, value) in http.headers.iter().flatten() {
        if let Some(secret) = value.secret() {
            refs.push(LocatedHookSecret {
                path: vec!["http".into(), "headers".into(), name.as_str().into()],
                secret: secret.to_owned(),
            });
        }
    }
    refs
}
