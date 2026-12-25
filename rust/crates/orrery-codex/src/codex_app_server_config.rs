//! Setting and checking the configuration a Codex app-server thread runs with (#1160).
//!
//! Orrery hands Codex its approval policy, reviewer and sandbox twice: as session flags on the
//! command line (`-c key=value`, [`codex_session_flags`]), which win over the user's, the project's
//! and the system's `config.toml`, and again as `thread/start` / `thread/resume` parameters. It
//! then reads back what Codex will actually run with, and refuses the session when that is not
//! what Orrery set ([`codex_config_check`]):
//!
//! - `config/read` (with the session's cwd, so project layers count): the effective
//!   `approval_policy`, `approvals_reviewer` and `sandbox_mode` must be Orrery's. A layer above the
//!   session flags (a managed `config.toml`) that overrides one is refused, and so is any other
//!   layer in force (user, project, system) that sets one of them to anything else: Orrery names
//!   the setting and the file rather than run over the user's choice silently.
//!   Any MCP server in force is refused too: Orrery hands the thread its own (#1163,
//!   `codex_app_server_mcp`), and one from a config file would run outside Orrery's view. So
//!   is an entry, even disabled, named like one of Orrery's: its settings would merge into Orrery's.
//! - `configRequirements/read`: managed requirements that do not allow Orrery's approval policy or
//!   sandbox are refused.
//! - `hooks/list`: any enabled hook (user, project, plugin or managed) is refused: it would run
//!   in Codex's own runner, outside Orrery's view. With Orrery's own hook (#1161), every directory
//!   listed must show exactly that hook, from Orrery's session flags, trusted and enabled
//!   ([`codex_hook_list_problem`]), and the effective `web_search` must be `disabled`.
//!
//! The check reads only the keys above. The raw config, which can carry an MCP server's
//! environment and its secrets, is never logged, returned or put in an error.
//!
//! Writable roots: a workspace-write thread may write its cwd, the roots Codex reports, `/tmp`
//! and `$TMPDIR` unless excluded. None of them may overlap a path Orrery protects (its config
//! directory and sidecars), checked against the sandbox the thread came back with
//! ([`codex_writable_roots_problem`]).

use std::io;

use orrery_base::{ErrorCode, OrreryError, Result, json, node_path};
use orrery_guards::codex_hook_list::{CODEX_HOOK_KEY, codex_hook_list_problem};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::json::{nullable_string, quote, text};

/// The only policy Codex 0.171.0 still supports that asks before acting outside the sandbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum CodexApprovalPolicy {
    #[serde(rename = "on-request")]
    OnRequest,
}

impl CodexApprovalPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OnRequest => "on-request",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CodexSandboxMode {
    ReadOnly,
    WorkspaceWrite,
}

impl CodexSandboxMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
        }
    }
}

/// Who answers Codex's asks: always the client, never Codex's own reviewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum CodexApprovalsReviewer {
    #[serde(rename = "user")]
    User,
}

/// The policy Orrery runs a Codex thread with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodexThreadPolicy {
    pub approval_policy: CodexApprovalPolicy,
    pub sandbox: CodexSandboxMode,
}

/// The config keys Orrery sets, with the value each must have.
fn policy_keys(policy: CodexThreadPolicy) -> [(&'static str, &'static str); 3] {
    [
        ("approval_policy", policy.approval_policy.as_str()),
        ("approvals_reviewer", "user"),
        ("sandbox_mode", policy.sandbox.as_str()),
    ]
}

/// The `-c` session flags that set Orrery's policy, placed before the `app-server` subcommand.
/// Each value is a TOML basic string.
pub fn codex_session_flags(policy: CodexThreadPolicy) -> Vec<String> {
    policy_keys(policy)
        .into_iter()
        .flat_map(|(key, value)| ["-c".to_owned(), format!("{key}={}", quote(value))])
        .collect()
}

/// Where a config value came from, as Codex names its layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CodexConfigLayerType {
    Mdm,
    System,
    EnterpriseManaged,
    User,
    Project,
    SessionFlags,
    LegacyManagedConfigTomlFromFile,
    LegacyManagedConfigTomlFromMdm,
    PackagedDefaults,
}

impl CodexConfigLayerType {
    const ALL: [Self; 9] = [
        Self::Mdm,
        Self::System,
        Self::EnterpriseManaged,
        Self::User,
        Self::Project,
        Self::SessionFlags,
        Self::LegacyManagedConfigTomlFromFile,
        Self::LegacyManagedConfigTomlFromMdm,
        Self::PackagedDefaults,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mdm => "mdm",
            Self::System => "system",
            Self::EnterpriseManaged => "enterpriseManaged",
            Self::User => "user",
            Self::Project => "project",
            Self::SessionFlags => "sessionFlags",
            Self::LegacyManagedConfigTomlFromFile => "legacyManagedConfigTomlFromFile",
            Self::LegacyManagedConfigTomlFromMdm => "legacyManagedConfigTomlFromMdm",
            Self::PackagedDefaults => "packagedDefaults",
        }
    }

    fn of(name: &Value) -> Option<Self> {
        let name = text(name, "type")?;
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

/// The layer each of Orrery's settings came from: the session flags, or a managed layer that sets the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CodexConfigOrigins {
    pub approval_policy: CodexConfigLayerType,
    pub approvals_reviewer: CodexConfigLayerType,
    pub sandbox_mode: CodexConfigLayerType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CodexConfigLayer {
    #[serde(rename = "type")]
    pub kind: CodexConfigLayerType,
    pub enabled: bool,
}

/// What Orrery checked and found, kept with the session for diagnostics. No config values beyond these.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexVerifiedConfig {
    pub approval_policy: CodexApprovalPolicy,
    pub approvals_reviewer: CodexApprovalsReviewer,
    pub sandbox: CodexSandboxMode,
    pub origins: CodexConfigOrigins,
    /// Codex's config layers, highest first, and whether each was in force.
    pub layers: Vec<CodexConfigLayer>,
    /// Whether managed requirements were present (and allowed Orrery's policy).
    pub requirements: bool,
}

/// A layer as a person would find it: its type and, for a file, its path. Never its contents.
fn describe_layer(kind: CodexConfigLayerType, name: &Value) -> String {
    let at = |field: &str| text(name, field).map_or_else(String::new, |path| format!(" ({path})"));
    match kind {
        CodexConfigLayerType::User => format!("the user config.toml{}", at("file")),
        CodexConfigLayerType::Project => format!(
            "the project config{}",
            text(name, "dotCodexFolder").map_or_else(String::new, |folder| format!(" in {folder}"))
        ),
        CodexConfigLayerType::System => format!("the system config.toml{}", at("file")),
        CodexConfigLayerType::LegacyManagedConfigTomlFromFile => format!("the managed config{}", at("file")),
        CodexConfigLayerType::EnterpriseManaged => "the enterprise-managed config".to_owned(),
        CodexConfigLayerType::Mdm | CodexConfigLayerType::LegacyManagedConfigTomlFromMdm => {
            "the managed config from device management".to_owned()
        }
        CodexConfigLayerType::SessionFlags => "the session flags".to_owned(),
        CodexConfigLayerType::PackagedDefaults => "the packagedDefaults config".to_owned(),
    }
}

/// The values Codex 0.171.0 defines for each setting Orrery checks. Only these are ever repeated
/// in an error or its details; anything else (a granular policy object, a value from a newer
/// Codex, a stray string) is summarized, so no raw config value leaves the check.
fn known_values(setting: &str) -> &'static [&'static str] {
    match setting {
        "approval_policy" | "allowedApprovalPolicies" => &["untrusted", "on-request", "never"],
        "approvals_reviewer" => &["user", "auto_review", "guardian_subagent"],
        "sandbox_mode" | "allowedSandboxModes" => &["read-only", "workspace-write", "danger-full-access"],
        "web_search" => &["disabled", "cached", "live"],
        _ => &[],
    }
}

fn known<'a>(setting: &str, value: Option<&'a Value>) -> Option<&'a str> {
    value?.as_str().filter(|value| known_values(setting).contains(value))
}

/// `value` as it may appear in an error: a known enum value quoted, otherwise a summary.
fn shown(setting: &str, value: Option<&Value>) -> String {
    if value.is_none_or(Value::is_null) {
        return "nothing".to_owned();
    }
    known(setting, value).map_or_else(|| "a value Orrery does not know".to_owned(), quote)
}

/// `value` as it may appear in an error's details: a known enum value, otherwise null.
fn detail(setting: &str, value: Option<&Value>) -> Value {
    known(setting, value).into()
}

const HOOK_EVENTS: [&str; 14] = [
    "preModelRequest",
    "postModelRequest",
    "preToolUse",
    "permissionRequest",
    "postToolUse",
    "preCompact",
    "postCompact",
    "sessionStart",
    "sessionEnd",
    "userPromptSubmit",
    "subagentStart",
    "subagentStop",
    "stop",
    "interrupt",
];
const HOOK_SOURCES: [&str; 11] = [
    "system",
    "user",
    "project",
    "mdm",
    "sessionFlags",
    "plugin",
    "cloudRequirements",
    "cloudManagedConfig",
    "legacyManagedConfigFile",
    "legacyManagedConfigMdm",
    "unknown",
];

/// An MCP server's name, when it is a plain identifier (`/^[A-Za-z0-9_.-]{1,64}$/`); never
/// anything else from its entry.
fn is_server_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn plural(items: &[String]) -> &'static str {
    if items.len() > 1 { "s" } else { "" }
}

/// Codex's three answers a session is checked against.
#[derive(Clone, Copy, Debug)]
pub struct CodexConfigAnswers<'a> {
    /// `config/read` `{includeLayers: true, cwd}`.
    pub config: &'a Value,
    /// `configRequirements/read`.
    pub requirements: &'a Value,
    /// `hooks/list`.
    pub hooks: &'a Value,
}

struct Check<'a> {
    agent_id: &'a str,
}

impl Check<'_> {
    fn malformed(&self, method: &str) -> OrreryError {
        let agent_id = self.agent_id;
        OrreryError::new(
            ErrorCode::AgentProtocol,
            format!("agent {agent_id}: codex app-server answered {method} with a shape Orrery does not know"),
        )
        .with_details(json!({ "agentId": agent_id }))
    }

    fn refuse(&self, what: &str, details: Value) -> OrreryError {
        let agent_id = self.agent_id;
        let mut all = Map::new();
        all.insert("agentId".to_owned(), agent_id.into());
        if let Value::Object(details) = details {
            all.extend(details);
        }
        OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {agent_id}: {what}. Orrery runs Codex only with the approval policy, reviewer and sandbox it \
                 sets, and refuses the session."
            ),
        )
        .with_details(all)
    }
}

struct Layer<'a> {
    name: &'a Value,
    kind: CodexConfigLayerType,
    enabled: bool,
    config: Option<&'a Map<String, Value>>,
}

fn read_layer(layer: &Value) -> Option<Layer<'_>> {
    let name = layer.get("name").filter(|name| name.is_object())?;
    Some(Layer {
        name,
        kind: CodexConfigLayerType::of(name)?,
        // Codex 0.171.0 leaves `disabledReason` out for a layer in force, though its type says null.
        enabled: nullable_string(layer.get("disabledReason"))?.is_none(),
        config: match layer.get("config") {
            None | Some(Value::Null) => None,
            Some(config) => Some(config.as_object()?),
        },
    })
}

/// Check what Codex reports it will run with against Orrery's policy. `own_hook` is Orrery's own
/// hook's command, when the session installs it (#1161), and `own_mcp_servers` the MCP servers
/// Orrery hands the thread (#1163). Returns what was verified; fails with `NOT_SUPPORTED` naming
/// the setting when Codex would run with anything else, `AGENT_PROTOCOL` when an answer is
/// malformed.
pub fn codex_config_check(
    agent_id: &str,
    policy: CodexThreadPolicy,
    answers: CodexConfigAnswers<'_>,
    own_hook: Option<&str>,
    own_mcp_servers: &[String],
) -> Result<CodexVerifiedConfig> {
    let check = Check { agent_id };
    let (origins, layers) = check_settings(&check, policy, answers.config, own_hook, own_mcp_servers)?;
    let requirements = check_requirements(&check, policy, answers.requirements)?;
    check_hooks(&check, answers.hooks, own_hook)?;
    Ok(CodexVerifiedConfig {
        approval_policy: policy.approval_policy,
        approvals_reviewer: CodexApprovalsReviewer::User,
        sandbox: policy.sandbox,
        origins,
        layers,
        requirements,
    })
}

/// `config/read`.
fn check_settings(
    check: &Check<'_>,
    policy: CodexThreadPolicy,
    read: &Value,
    own_hook: Option<&str>,
    own_mcp_servers: &[String],
) -> Result<(CodexConfigOrigins, Vec<CodexConfigLayer>)> {
    let malformed = || check.malformed("config/read");
    let config = read.get("config").and_then(Value::as_object).ok_or_else(malformed)?;
    let origins = read.get("origins").and_then(Value::as_object).ok_or_else(malformed)?;
    let layers = read
        .get("layers")
        .and_then(Value::as_array)
        .ok_or_else(malformed)?
        .iter()
        .map(|layer| read_layer(layer).ok_or_else(malformed))
        .collect::<Result<Vec<_>>>()?;

    let setting = |(key, want): (&'static str, &'static str)| -> Result<CodexConfigLayerType> {
        let value = config.get(key);
        let from = match origins.get(key) {
            None => None,
            Some(origin) => {
                let name = origin.get("name").filter(|name| text(name, "type").is_some());
                Some(name.ok_or_else(malformed)?)
            }
        };
        let layer = from.and_then(CodexConfigLayerType::of);
        let origin = match layer {
            Some(layer) if value.and_then(Value::as_str) == Some(want) => layer,
            _ => {
                let source = from.zip(layer).map_or_else(String::new, |(name, kind)| {
                    format!(" from {}", describe_layer(kind, name))
                });
                return Err(check.refuse(
                    &format!(
                        "Codex would run with {key} = {}{source}, not Orrery's {}",
                        shown(key, value),
                        quote(want)
                    ),
                    json!({
                        "setting": key,
                        "value": detail(key, value),
                        "layer": layer.map(CodexConfigLayerType::as_str),
                    }),
                ));
            }
        };
        // A setting in force below the session flags that says otherwise is the user's choice:
        // Orrery names it rather than run over it.
        for layer in &layers {
            if !layer.enabled || layer.kind == CodexConfigLayerType::SessionFlags {
                continue;
            }
            let Some(value) = layer.config.and_then(|config| config.get(key)) else {
                continue;
            };
            if value.as_str() != Some(want) {
                return Err(check.refuse(
                    &format!(
                        "{} sets {key} = {}, not Orrery's {want}; remove it or set it to {want}",
                        describe_layer(layer.kind, layer.name),
                        shown(key, Some(value)),
                        want = quote(want)
                    ),
                    json!({
                        "setting": key,
                        "value": detail(key, Some(value)),
                        "layer": layer.kind.as_str(),
                    }),
                ));
            }
        }
        Ok(origin)
    };
    let [approval_policy, approvals_reviewer, sandbox_mode] = policy_keys(policy);
    let found = CodexConfigOrigins {
        approval_policy: setting(approval_policy)?,
        approvals_reviewer: setting(approvals_reviewer)?,
        sandbox_mode: setting(sandbox_mode)?,
    };

    // Hosted web search runs at the model provider, where no hook sees it (#1161).
    let web_search = config.get("web_search");
    if own_hook.is_some() && web_search.and_then(Value::as_str) != Some("disabled") {
        return Err(check.refuse(
            &format!(
                "Codex would run with web_search = {}, not \"disabled\", which Orrery's hook needs",
                shown("web_search", web_search)
            ),
            json!({ "setting": "web_search", "value": detail("web_search", web_search) }),
        ));
    }

    if let Some(mcp) = config.get("mcp_servers").filter(|mcp| !mcp.is_null()) {
        let running: Vec<String> = mcp
            .as_object()
            .ok_or_else(malformed)?
            .iter()
            .filter(|(name, server)| {
                own_mcp_servers.contains(name) || server.get("enabled") != Some(&Value::Bool(false))
            })
            .map(|(name, _)| {
                if is_server_name(name) {
                    name.clone()
                } else {
                    "(a server whose name Orrery does not repeat)".to_owned()
                }
            })
            .collect();
        if !running.is_empty() {
            return Err(check.refuse(
                &format!(
                    "Codex's config adds the MCP server{} {}",
                    plural(&running),
                    running.join(", ")
                ),
                json!({ "setting": "mcp_servers", "servers": running }),
            ));
        }
    }
    let layers = layers
        .iter()
        .map(|layer| CodexConfigLayer {
            kind: layer.kind,
            enabled: layer.enabled,
        })
        .collect();
    Ok((found, layers))
}

/// `configRequirements/read`. Whether there were any.
fn check_requirements(check: &Check<'_>, policy: CodexThreadPolicy, answer: &Value) -> Result<bool> {
    let malformed = || check.malformed("configRequirements/read");
    let requirements = match answer.get("requirements") {
        Some(Value::Null) => return Ok(false),
        Some(Value::Object(requirements)) => requirements,
        _ => return Err(malformed()),
    };
    for (field, want) in [
        ("allowedApprovalPolicies", policy.approval_policy.as_str()),
        ("allowedSandboxModes", policy.sandbox.as_str()),
    ] {
        let Some(allowed) = requirements.get(field).filter(|allowed| !allowed.is_null()) else {
            continue;
        };
        let allowed = allowed.as_array().ok_or_else(malformed)?;
        if allowed.iter().any(|a| a.as_str() == Some(want)) {
            continue;
        }
        let names: Vec<String> = allowed.iter().map(|a| shown(field, Some(a))).collect();
        let names = if names.is_empty() {
            "nothing".to_owned()
        } else {
            names.join(", ")
        };
        return Err(check.refuse(
            &format!(
                "Codex's managed requirements allow {field} {names}, without Orrery's {}",
                quote(want)
            ),
            json!({
                "setting": field,
                "allowed": allowed.iter().map(|a| detail(field, Some(a))).collect::<Vec<_>>(),
            }),
        ));
    }
    Ok(true)
}

/// `hooks/list`.
fn check_hooks(check: &Check<'_>, listed: &Value, own_hook: Option<&str>) -> Result<()> {
    let malformed = || check.malformed("hooks/list");
    let data = listed.get("data").and_then(Value::as_array).ok_or_else(malformed)?;
    if own_hook.is_some() && data.is_empty() {
        return Err(check.refuse(
            "Codex listed no hooks, so Orrery's hook is not in force",
            json!({ "setting": "hooks" }),
        ));
    }
    let mut hooks: Vec<String> = Vec::new();
    for entry in data {
        let of_entry = entry.get("hooks").and_then(Value::as_array).ok_or_else(malformed)?;
        if let Some(command) = own_hook
            && let Some(problem) = codex_hook_list_problem(entry.get("hooks"), command)
        {
            return Err(check.refuse(&problem, json!({ "setting": "hooks" })));
        }
        for hook in of_entry {
            let enabled = hook.get("enabled").and_then(Value::as_bool).ok_or_else(malformed)?;
            let source = text(hook, "source");
            let ours =
                own_hook.is_some() && text(hook, "key") == Some(CODEX_HOOK_KEY) && source == Some("sessionFlags");
            if enabled && !ours {
                let event = text(hook, "eventName")
                    .filter(|event| HOOK_EVENTS.contains(event))
                    .unwrap_or("a hook");
                let source = source
                    .filter(|source| HOOK_SOURCES.contains(source))
                    .unwrap_or("unknown source");
                hooks.push(format!("{event} ({source})"));
            }
        }
    }
    if !hooks.is_empty() {
        return Err(check.refuse(
            &format!("Codex would run the hook{} {}", plural(&hooks), hooks.join(", ")),
            json!({ "setting": "hooks", "hooks": hooks }),
        ));
    }
    Ok(())
}

/// `p` with every link it goes through resolved: the deepest ancestor that exists is resolved by
/// the host, and the missing rest appended, so a sidecar not yet created under a linked
/// directory resolves where it will be. `None` when that cannot be known: a relative path, a
/// `..` segment (which a link before it would change), or an ancestor that cannot be resolved for
/// any reason but not existing.
fn resolved_path(p: &str) -> Option<String> {
    if !node_path::is_absolute(p) || p.split(['\\', '/']).any(|segment| segment == "..") {
        return None;
    }
    let mut missing: Vec<String> = Vec::new();
    let mut at = node_path::resolve(&[p]);
    loop {
        match std::fs::canonicalize(&at) {
            Ok(real) => {
                // A name that is not UTF-8 is told apart from no other, so nothing can be said of it.
                let mut parts = vec![real.to_str()?.to_owned()];
                parts.extend(missing.into_iter().rev());
                return Some(node_path::join(&parts.iter().map(String::as_str).collect::<Vec<_>>()));
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                let parent = node_path::dirname(&at).to_owned();
                if parent == at {
                    return None;
                }
                missing.push(node_path::basename(&at).to_owned());
                at = parent;
            }
            Err(_) => return None,
        }
    }
}

/// Whether `inner` is `outer` or inside it, compared segment by segment.
fn within(inner: &str, outer: &str) -> bool {
    let mut inner = inner.split(node_path::SEP).filter(|segment| !segment.is_empty());
    outer
        .split(node_path::SEP)
        .filter(|segment| !segment.is_empty())
        .all(|segment| inner.next() == Some(segment))
}

fn overlap(a: &str, b: &str) -> bool {
    within(a, b) || within(b, a)
}

/// `writableRoots` of a `workspaceWrite` sandbox, or `None` when they are not a list of paths.
fn reported_roots(sandbox: &Value) -> Option<Vec<String>> {
    sandbox
        .get("writableRoots")?
        .as_array()?
        .iter()
        .map(|root| root.as_str().map(str::to_owned))
        .collect()
}

/// The roots a thread's sandbox lets Codex write, as `thread/start` / `thread/resume` reported
/// it: none for `readOnly`; for `workspaceWrite` the cwd, its `writableRoots`, `/tmp` and
/// `$TMPDIR` unless excluded. `None` for a sandbox Orrery does not know.
pub fn codex_writable_roots(sandbox: &Value, cwd: &str, tmpdir: Option<&str>) -> Option<Vec<String>> {
    match text(sandbox, "type")? {
        "readOnly" => Some(Vec::new()),
        "workspaceWrite" => {
            let mut roots = vec![cwd.to_owned()];
            roots.extend(reported_roots(sandbox)?);
            let exclude_slash_tmp = sandbox.get("excludeSlashTmp")?.as_bool()?;
            let exclude_tmpdir = sandbox.get("excludeTmpdirEnvVar")?.as_bool()?;
            if !exclude_slash_tmp {
                roots.push("/tmp".to_owned());
            }
            if !exclude_tmpdir && let Some(tmpdir) = tmpdir.filter(|dir| !dir.is_empty()) {
                roots.push(tmpdir.to_owned());
            }
            Some(roots)
        }
        _ => None,
    }
}

/// The workspace a thread works in (#1175): its cwd and the extra `writableRoots` its sandbox
/// reported, without the shared `/tmp` and `$TMPDIR` every thread on the machine may write.
/// `None` for a sandbox Orrery does not know.
pub fn codex_workspace_roots(sandbox: &Value, cwd: &str) -> Option<Vec<String>> {
    match text(sandbox, "type")? {
        "readOnly" => Some(vec![cwd.to_owned()]),
        "workspaceWrite" => {
            let mut roots = vec![cwd.to_owned()];
            roots.extend(reported_roots(sandbox)?);
            Some(roots)
        }
        _ => None,
    }
}

/// Where two sets of workspace roots meet (#1175), described; `None` when no root of one is
/// the other's, inside it or around it. Fails closed: a root whose real location cannot be
/// resolved is a problem too, and so is an empty set.
pub fn codex_workspace_overlap(ours: &[String], theirs: &[String]) -> Option<String> {
    if ours.is_empty() || theirs.is_empty() {
        return Some("a workspace with no roots Orrery knows".to_owned());
    }
    let real = |roots: &[String]| -> std::result::Result<Vec<(String, String)>, String> {
        roots
            .iter()
            .map(|root| match resolved_path(root) {
                Some(at) => Ok((root.clone(), at)),
                None => Err(format!("Orrery could not resolve where {root} is")),
            })
            .collect()
    };
    let (ours, theirs) = match (real(ours), real(theirs)) {
        (Ok(ours), Ok(theirs)) => (ours, theirs),
        (Err(problem), _) | (_, Err(problem)) => return Some(problem),
    };
    for (root, at) in &ours {
        for (other, there) in &theirs {
            if overlap(at, there) {
                return Some(format!("{root} overlaps {other}"));
            }
        }
    }
    None
}

/// A writable root that overlaps a protected path, described; `None` when none does. Fails
/// closed: a root or protected path whose real location cannot be resolved is a problem too.
pub fn codex_writable_roots_problem(roots: &[String], protected_paths: &[String]) -> Option<String> {
    if protected_paths.is_empty() {
        return None;
    }
    let mut guarded = Vec::new();
    for path in protected_paths {
        match resolved_path(path) {
            Some(real) => guarded.push((path, real)),
            None => return Some(format!("Orrery could not resolve where its protected {path} is")),
        }
    }
    for root in roots {
        let Some(real) = resolved_path(root) else {
            return Some(format!("Orrery could not resolve where the writable root {root} is"));
        };
        for (path, at) in &guarded {
            if overlap(at, &real) {
                return Some(format!(
                    "the thread could write {root}, which overlaps Orrery's protected {path}"
                ));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
