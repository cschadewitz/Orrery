//! Claude Code settings isolation and command sandbox (#1134).
//!
//! On the ACP route, the Claude ACP adapter starts Claude Code with every filesystem settings source
//! (`user`, `project`, `local`), so a checkout's `.claude/settings.json` can add hooks, MCP servers,
//! environment and allow rules that Orrery did not choose. The adapter forwards the serializable
//! Agent SDK options it finds in `session/new`'s `_meta.claudeCode.options` and spreads them after its
//! own defaults (claude-agent-acp 0.109.1, `dist/v1/acp-agent.js`, the `...userProvidedOptions` spread
//! after `settingSources: ["user", "project", "local"]`), so an agent's `claudeCode` config can narrow
//! both without the SDK driver:
//!
//! - `settingSources` chooses which of the three Claude Code loads. Settings Orrery passes itself (its
//!   hook, the sandbox below) are in the `--settings` layer and apply regardless.
//! - `sandbox: on` runs Claude Code's Bash commands in its OS sandbox, refusing the session at startup
//!   when the sandbox cannot start, and never letting a command out of it. A sandboxed command is still
//!   asked about: `autoAllowBashIfSandboxed` stays off, so the sandbox adds a boundary and never takes
//!   a permission decision away from Orrery. It requires `settingSources: []`: Claude Code merges
//!   sandbox lists across settings layers (a user file's `sandbox.filesystem.allowWrite`, or
//!   `Edit(...)` allow rules, widen the sandbox Orrery asked for; observed on adapter 0.109.1 / Claude
//!   Code 2.1.330), so with any file source loaded the sandbox Orrery asked for is not the one that
//!   runs.
//!
//! The adapter's own settings reader still reads every source for the few decisions it makes before
//! starting Claude Code (the initial permission mode among them), so a narrowed `settingSources` also
//! turns off the bypass mode the checkout could otherwise start the session in
//! (`allowDangerouslySkipPermissions: false`).
//!
//! From packages/agents/src/claude-code-options.ts. Here rather than in `orrery-claude` because an
//! agent's own-memory switch, in this crate, goes through [`with_claude_code_options`].

use std::path::Path;

use orrery_base::node_path::join;
use orrery_base::{ErrorCode, JsonObject, OrreryError, Result, json};
use orrery_contracts::agents::{ProtectedPaths, SessionMeta};
use orrery_model::{
    AgentSpecClaudeCode, AgentSpecClaudeCodeSandbox, AgentSpecClaudeCodeSandboxKnown,
    AgentSpecClaudeCodeSettingSources, ClaudeSandboxRules,
};
use orrery_sys::fs::{Access, sync};
use serde_json::Value;

use crate::permissions::{PathAccess, protected_path_for};

/// The names the Claude ACP adapter reports in `initialize`'s `agentInfo`.
pub const CLAUDE_ADAPTER_NAMES: [&str; 2] = [
    "@agentclientprotocol/claude-agent-acp",
    "@zed-industries/claude-code-acp",
];

/// Whether the config turns Claude Code's command sandbox on.
pub fn claude_sandbox_requested(config: Option<&AgentSpecClaudeCode>) -> bool {
    config
        .and_then(|config| config.sandbox.as_ref())
        .is_some_and(|sandbox| {
            !matches!(
                sandbox,
                AgentSpecClaudeCodeSandbox::Known(AgentSpecClaudeCodeSandboxKnown::Off)
            )
        })
}

/// The agent's own sandbox rules (#1136), when it gives any beyond `sandbox: on`.
fn sandbox_rules(config: Option<&AgentSpecClaudeCode>) -> Option<&ClaudeSandboxRules> {
    match config?.sandbox.as_ref()? {
        AgentSpecClaudeCodeSandbox::ClaudeSandboxRules(rules) => Some(rules),
        AgentSpecClaudeCodeSandbox::Known(_) => None,
    }
}

fn setting_sources(config: Option<&AgentSpecClaudeCode>) -> Option<&[AgentSpecClaudeCodeSettingSources]> {
    config?.setting_sources.as_deref()
}

/// Whether the config asks for anything; nothing asked sends nothing, as before #1134.
pub fn claude_code_options_requested(config: Option<&AgentSpecClaudeCode>) -> bool {
    setting_sources(config).is_some() || claude_sandbox_requested(config)
}

/// Claude Code's `sandbox` settings for `sandbox: on`. Orrery's no-access paths are kept from sandboxed
/// commands entirely, and its read-only paths, the whole store included, from their writes; the sandbox
/// already keeps writes inside the session's directories. The store's agent areas (`work/`, `program/`)
/// are not opened to sandboxed commands: Claude Code's sandbox lets a deny win over an allow beneath it,
/// so an exception would not hold, and widening the deny to fit would open the rest of the store.
/// Claude's file tools (Write, Edit) are not sandboxed and still reach those areas through Orrery's
/// permission checks, which refuse the rest of the store.
///
/// `strict_network` (the Claude Agent SDK route, #1136) refuses every host off the allowlist with nobody
/// asked. Off, as on the ACP route, the network settings are Claude Code's own, unchanged since #1134.
pub fn claude_sandbox_settings(
    protected: Option<&ProtectedPaths>,
    rules: Option<&ClaudeSandboxRules>,
    strict_network: bool,
) -> Value {
    let no_access = protected.map_or(&[][..], |paths| &paths.no_access);
    let read_only = protected.map_or(&[][..], |paths| &paths.read_only);
    let allow_write = rules.and_then(|rules| rules.write_paths.as_deref()).unwrap_or(&[]);
    let mut settings = json!({
        "enabled": true,
        "failIfUnavailable": true,
        "autoAllowBashIfSandboxed": false,
        "allowUnsandboxedCommands": false,
    });
    let mut filesystem = JsonObject::new();
    if !allow_write.is_empty() {
        filesystem.insert("allowWrite".into(), json!(allow_write));
    }
    if !no_access.is_empty() {
        filesystem.insert("denyRead".into(), json!(no_access));
    }
    if !no_access.is_empty() || !read_only.is_empty() {
        filesystem.insert("denyWrite".into(), json!([read_only, no_access].concat()));
    }
    // On the SDK route a host off the allowlist is refused, never asked about (#1136 review): Claude
    // Code keeps a host a person allowed for the rest of its session, past any later change to Orrery's
    // policy, so interactive host grants are held until their lifecycle is decided (#1150).
    let mut network = JsonObject::new();
    let hosts = rules.and_then(|rules| rules.network.as_ref());
    if let Some(domains) = hosts
        .and_then(|hosts| hosts.allowed_domains.as_ref())
        .filter(|d| !d.is_empty())
    {
        network.insert("allowedDomains".into(), json!(domains));
    }
    if strict_network {
        network.insert("strictAllowlist".into(), json!(true));
    }
    if let Some(sockets) = hosts
        .and_then(|hosts| hosts.allow_unix_sockets.as_ref())
        .filter(|s| !s.is_empty())
    {
        network.insert("allowUnixSockets".into(), json!(sockets));
    }
    if !filesystem.is_empty() {
        settings["filesystem"] = Value::Object(filesystem);
    }
    if !network.is_empty() {
        settings["network"] = Value::Object(network);
    }
    settings
}

/// Why an agent's sandbox `writePaths` (#1136) cannot be opened to sandboxed commands, or `None` when
/// they can. A path that is, lies inside or holds one of Orrery's protected paths is refused, compared
/// as the file system resolves both (links followed, by path component), and one that cannot be resolved
/// counts as protected. The store's agent areas are no exception here: the sandbox keeps the whole store
/// from writes, so a path there would not be writable anyway. On an SSH host (#1130) the paths are on
/// another machine, where Orrery cannot check them, so any is refused.
pub fn claude_sandbox_write_paths_problem(
    rules: Option<&ClaudeSandboxRules>,
    protected: Option<&ProtectedPaths>,
    remote: bool,
) -> Option<String> {
    let paths = rules?.write_paths.as_ref().filter(|paths| !paths.is_empty())?;
    if remote {
        return Some(
            "sandbox writePaths are refused on an SSH host: they name paths on that machine, which Orrery cannot check \
             against its protected paths"
                .into(),
        );
    }
    let guards = protected.map(|protected| ProtectedPaths {
        agent_areas: Some(Vec::new()),
        ..protected.clone()
    });
    paths.iter().find_map(|path| {
        // Both what the path leads to and the entry it names: a link to the store is the store.
        let hit = protected_path_for(path, PathAccess::Remove, guards.as_ref(), None)
            .or_else(|| protected_path_for(path, PathAccess::Write, guards.as_ref(), None))?;
        Some(format!(
            "sandbox writePaths {path} is, lies inside or holds Orrery's protected path {hit}; sandboxed commands may \
             never write there"
        ))
    })
}

/// Whether Claude Code's command sandbox can start on this machine, as far as Orrery can tell before
/// starting it (#1136), and why not: on Linux it runs commands in bubblewrap (`bwrap`) and its network
/// proxy needs `socat`, both looked up on the `PATH` Claude Code is given; on macOS it uses the system's
/// `sandbox-exec`; on any other platform the Claude Agent SDK route does not run. A yes is not the whole
/// answer (bubblewrap may still be refused user namespaces): Claude Code is told to refuse the session
/// when the sandbox cannot start (`failIfUnavailable`), so a sandbox that was asked for never goes
/// missing silently.
pub fn claude_sandbox_availability(platform: &str, path_variable: Option<&str>) -> std::result::Result<(), String> {
    match platform {
        "linux" => {
            let missing: Vec<&str> = ["bwrap", "socat"]
                .into_iter()
                .filter(|name| !on_path(name, path_variable))
                .collect();
            if missing.is_empty() {
                return Ok(());
            }
            Err(format!(
                "Claude Code's sandbox on Linux needs {} on the PATH it runs with (install bubblewrap and socat)",
                missing.join(" and ")
            ))
        }
        "darwin" if executable("/usr/bin/sandbox-exec") => Ok(()),
        "darwin" => Err("Claude Code's sandbox on macOS needs /usr/bin/sandbox-exec, which is missing".into()),
        _ => Err(format!("Orrery does not run Claude Code's sandbox on {platform}")),
    }
}

fn on_path(name: &str, path_variable: Option<&str>) -> bool {
    let delimiter = if cfg!(windows) { ';' } else { ':' };
    path_variable
        .unwrap_or("")
        .split(delimiter)
        .any(|dir| !dir.is_empty() && executable(&join(&[dir, name])))
}

fn executable(file: &str) -> bool {
    let file = Path::new(file);
    sync::access(file, Access::X_OK).is_ok() && sync::stat(file).is_ok_and(|stat| stat.is_file())
}

/// Why a `claudeCode` config cannot be enforced as written, or `None` when it can.
pub fn claude_code_config_problem(config: Option<&AgentSpecClaudeCode>) -> Option<&'static str> {
    let isolated = setting_sources(config).is_some_and(<[_]>::is_empty);
    (claude_sandbox_requested(config) && !isolated).then_some(
        "sandbox: on needs settingSources: [], because Claude Code merges sandbox exceptions from every settings file \
         it loads (a user file's allowWrite or Edit allow rules widen it)",
    )
}

fn invalid(problem: impl std::fmt::Display) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, format!("claudeCode: {problem}"))
}

/// The `_meta.claudeCode.options` for an agent's `claudeCode` config, or `None` when it asks for
/// nothing.
pub fn claude_code_options(
    config: Option<&AgentSpecClaudeCode>,
    protected: Option<&ProtectedPaths>,
) -> Result<Option<JsonObject>> {
    if !claude_code_options_requested(config) {
        return Ok(None);
    }
    if let Some(problem) = claude_code_config_problem(config) {
        return Err(invalid(problem));
    }
    // Per-agent rules are the SDK route's (#1136): a network ask has to reach Orrery's policy, which is
    // observed there and not through the adapter.
    if sandbox_rules(config).is_some() {
        return Err(invalid(
            "sandbox rules (writePaths, network) need driver: claude-agent-sdk; on the Claude ACP adapter use sandbox: on",
        ));
    }
    let mut options = JsonObject::new();
    if let Some(sources) = setting_sources(config) {
        use AgentSpecClaudeCodeSettingSources::{Local, Project};
        options.insert("settingSources".into(), json!(sources));
        if !(sources.contains(&Project) && sources.contains(&Local)) {
            options.insert("allowDangerouslySkipPermissions".into(), json!(false));
        }
    }
    if claude_sandbox_requested(config) {
        let sandbox = claude_sandbox_settings(protected, None, false);
        options.insert("settings".into(), json!({ "sandbox": sandbox }));
    }
    Ok(Some(options))
}

/// Adds `options` to a session `_meta` that may already carry Orrery's hook settings. Each settings key
/// is set once: a clash means two parts of Orrery disagree, and the session is refused rather than one
/// of them dropped.
pub fn with_claude_code_options(meta: Option<JsonObject>, options: JsonObject) -> Result<JsonObject> {
    let mut meta = meta.unwrap_or_default();
    let mut claude_code = object_in(&mut meta, "claudeCode");
    let mut merged = object_in(&mut claude_code, "options");
    let mut settings = None;
    for (key, value) in options {
        if key == "settings" {
            settings = Some(value);
        } else if merged.contains_key(&key) {
            return Err(OrreryError::plain(format!("claudeCode option {key} is set twice")));
        } else {
            merged.insert(key, value);
        }
    }
    if let Some(Value::Object(added)) = settings {
        let mut settings = object_in(&mut merged, "settings");
        for (key, value) in added {
            if settings.contains_key(&key) {
                return Err(OrreryError::plain(format!("claudeCode setting {key} is set twice")));
            }
            settings.insert(key, value);
        }
        merged.insert("settings".into(), Value::Object(settings));
    }
    claude_code.insert("options".into(), Value::Object(merged));
    meta.insert("claudeCode".into(), Value::Object(claude_code));
    Ok(meta)
}

/// The object under `key`, left in its place: what is inserted there again keeps its position.
fn object_in(parent: &mut JsonObject, key: &str) -> JsonObject {
    match parent.get_mut(key).map(Value::take) {
        Some(Value::Object(object)) => object,
        _ => JsonObject::new(),
    }
}

/// Wraps a session's `session_meta` (or none) so an agent's `claudeCode` config reaches Claude Code.
/// Once the agent has said at `initialize` who it is, a config for an agent that is not the Claude ACP
/// adapter refuses the session: a sandbox Orrery was asked for and could not install is not dropped
/// silently.
pub fn claude_code_session_meta(
    agent_id: &str,
    config: Option<&AgentSpecClaudeCode>,
    protected: Option<&ProtectedPaths>,
    inner: Option<SessionMeta>,
) -> Result<Option<SessionMeta>> {
    let Some(options) = claude_code_options(config, protected)? else {
        return Ok(inner);
    };
    let agent_id = agent_id.to_owned();
    Ok(Some(std::rc::Rc::new(move |context| {
        let (agent_id, options, inner) = (agent_id.clone(), options.clone(), inner.clone());
        Box::pin(async move {
            let name = context.agent_info.as_ref().map(|info| info.name.as_str());
            if !name.is_some_and(|name| CLAUDE_ADAPTER_NAMES.contains(&name)) {
                return Err(not_the_adapter(&agent_id, name));
            }
            let meta = match inner {
                Some(inner) => inner(context).await?,
                None => None,
            };
            with_claude_code_options(meta, options).map(Some)
        })
    })))
}

fn not_the_adapter(agent_id: &str, name: Option<&str>) -> OrreryError {
    let said = name.map_or_else(
        || "did not say at initialize which adapter it is".to_owned(),
        |name| format!("says it is {name}"),
    );
    let mut details = json!({ "agentId": agent_id });
    if let Some(name) = name {
        details["adapter"] = json!(name);
    }
    OrreryError::new(
        ErrorCode::NotSupported,
        format!(
            "agent {agent_id} has claudeCode settings, which apply only to the Claude ACP adapter, and the agent {said}. \
             Orrery refuses the session rather than run it without them; remove claudeCode to run it as it is."
        ),
    )
    .with_details(details)
}

/// Where [`claude_sdk_setting_options`]' session runs, and who may be asked about a host.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClaudeSdkSettingsWhere {
    pub remote: bool,
    pub host_asks: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeSdkSettingOptions {
    pub setting_sources: Vec<AgentSpecClaudeCodeSettingSources>,
    pub sandbox: Option<Value>,
}

/// The Agent SDK options for an agent's `claudeCode` config on the Claude Agent SDK route (#1126,
/// #1134). That route starts Claude Code itself, so the options go straight to `query()` rather than
/// through an adapter's `_meta`.
///
/// - `settingSources` left out is `[]` there, not all three as on the ACP route: the SDK route has never
///   loaded a settings file (#1120), and a config that says nothing does not widen it. Listing sources
///   loads them. Orrery's decision still governs each tool call Claude asks for: Orrery's in-process
///   hook sees every call first, denies what its policy denies and sends what its policy asks about to
///   Orrery's ask, whatever a loaded allow rule, hook or `defaultMode` says; MCP servers they name stay
///   out (`strictMcpConfig`); and the permission mode stays `default`, with bypass mode off. It does not
///   govern what a loaded file runs itself: its hooks are programs Claude Code runs for every call, one
///   Orrery then denies included, unseen and unsandboxed by Orrery, so a file is to be listed only when
///   it is trusted. A loaded deny rule or hook can also refuse a call Orrery would allow, and managed
///   (administrator) settings, never one of the three, load regardless and take precedence over
///   everything else.
/// - `sandbox: on` is Claude Code's `sandbox` option, the same settings as on the ACP route. On an SSH
///   host (#1130) it runs on that machine's Claude Code while Orrery's protected paths name paths on
///   Orrery's machine, so there it is unverified beyond the sandbox starting.
/// - `sandbox` given as rules (#1136) is `sandbox: on` with the agent's own write paths and network
///   allowlist added ([`claude_sandbox_settings`]); write paths that touch Orrery's protected paths, or
///   any on an SSH host, refuse the session.
/// - A host off the allowlist is refused unasked (a strict allowlist), unless `host_asks`: the session's
///   judge or a person may grant hosts for the Claude session (#1150, `host_grants`), so Claude Code
///   asks about them.
pub fn claude_sdk_setting_options(
    config: Option<&AgentSpecClaudeCode>,
    protected: Option<&ProtectedPaths>,
    at: ClaudeSdkSettingsWhere,
) -> Result<ClaudeSdkSettingOptions> {
    if let Some(problem) = claude_code_config_problem(config) {
        return Err(invalid(problem));
    }
    let rules = sandbox_rules(config);
    if let Some(problem) = claude_sandbox_write_paths_problem(rules, protected, at.remote) {
        return Err(invalid(problem));
    }
    Ok(ClaudeSdkSettingOptions {
        setting_sources: setting_sources(config).unwrap_or(&[]).to_vec(),
        sandbox: claude_sandbox_requested(config).then(|| claude_sandbox_settings(protected, rules, !at.host_asks)),
    })
}
