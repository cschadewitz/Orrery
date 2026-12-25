//! The Claude `PreToolUse` hook that puts Orrery's permission policy in front of every tool call
//! (#704), not only in front of the ones Claude decides to ask about.
//!
//! Orrery decides a tool call when the agent sends ACP `session/request_permission`
//! (`resolve_permission` in `permissions`). Claude Code sends that only when its own
//! permission check has no answer. Once somebody has answered "always allow" natively, Claude
//! remembers the grant and the next identical call never reaches Orrery, so a grant that Orrery
//! revoked, or a policy that changed since, does not apply to it. `PreToolUse` runs before
//! Claude's permission check on every call, remembered grant or not, which is the one place
//! Orrery can see a cached repeat.
//!
//! The hook is a command Claude Code runs per tool call. It reads the call from stdin, decides
//! it against the same layered policy the ACP ask uses (`load_effective_permission_policy`, read
//! fresh per call, so a revoked grant decides the very next call) and answers:
//!
//! - **allow**: exit 0 with no output. That is Claude's "no decision": the call goes on to
//!   Claude's own permission check, so an Orrery allow never widens what Claude would allow on
//!   its own. A call Claude would ask about still asks, and that ask still reaches Orrery.
//! - **ask**: `permissionDecision: "ask"`. Claude asks even when it remembers a grant, and the
//!   ask arrives at Orrery as `session/request_permission`, where a person or the run's answerer
//!   decides it. This is what a revoked grant turns into.
//! - **deny**: `permissionDecision: "deny"`. Nothing runs.
//! - **anything going wrong** (a frame it cannot read, a context file it cannot read, a frame
//!   over the size limit, a panic): exit 2, which Claude treats as a block. The hook
//!   never fails open on its own errors. A hook that cannot start at all is the settings'
//!   `onFailure: "block"`'s to handle ([`claude_pre_tool_hook_settings`]).
//!
//! The hook is never the one that says `allow`. A `permissionDecision: "allow"` would skip
//! Claude's own permission check, and an Orrery rule must not grant more than the native policy
//! and sandbox already would.
//!
//! What the hook knows about the session comes from a context file Orrery writes when it opens
//! the session ([`ClaudeHookContext`]): the agent's configured rules, the sidecar files, the
//! workspace and Orrery's protected paths. The context lives with Orrery's private files and the
//! hook refuses native tool calls that touch protected paths, so the agent cannot rewrite what
//! the hook checks against through the tools the hook guards.
//!
//! Limits, said plainly: a hook is not an operating-system boundary. It sees one tool call's
//! input, not every file a shell command goes on to touch, and a command's title is matched
//! as text. The native sandbox and Orrery's protected-path rules for its own file handlers stay
//! in force beside it.
//!
//! The process around this is `pre_tool_hook_program`.

use std::cell::Cell;
use std::time::Instant;

use hmac::{Hmac, KeyInit as _, Mac as _};
use orrery_base::node_path::{SEP, dirname, is_absolute};
use orrery_base::{JsonObject, OrreryError};
use orrery_contracts::agents::ProtectedPaths;
use orrery_js::json::{parse, stringify};
use orrery_js::{date, regexp};
use orrery_model::permission::ConfiguredPermissionPolicy;
use orrery_model::permission::PermissionBasis;
use orrery_model::{HookTelemetryDecision, HookTelemetryLine, PERMISSION_POLICY_SCHEMA, PermissionDecision, ToolKind};
use orrery_sys::fs::{WriteOptions, read_file, read_text, write_file_with};
use serde_json::{Value, json};
use sha2::Sha256;

use crate::claude_acp_title::claude_acp_title;
use crate::hook_telemetry::{HookTelemetryTarget, fit_hook_telemetry_line};
use crate::memory_tool_names::{ORRERY_MEMORY_SERVER, is_orrery_memory_tool};
use crate::peer_tools::{ORRERY_PEERS_SERVER, is_orrery_peer_tool};
use crate::permissions::{
    PathAccess, PermissionEvalContext, PolicyLoad, decide_permission, existing_directory_within, explain_permission,
    load_effective_permission_policy, protected_path_for,
};
use crate::policy_call::PolicyCall;

/// The largest frame the hook reads. A `Write` carries the whole file, so this is generous.
pub const CLAUDE_PRE_TOOL_FRAME_LIMIT: usize = 4 * 1024 * 1024;

/// The largest context file the hook reads.
const CONTEXT_LIMIT: usize = 1024 * 1024;

/// How long Claude Code gives the hook, in seconds, before `onFailure` blocks the call.
pub const CLAUDE_PRE_TOOL_TIMEOUT_SECONDS: u32 = 10;

/// What Orrery tells the hook about the session it guards. Written once, when the session opens.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeHookContext {
    /// The agent whose sidecar rules apply (`agents[].id`).
    pub agent_id: String,
    /// The agent's configured rules, exactly as `agents[].permissions` parsed.
    pub permissions: ConfiguredPermissionPolicy,
    /// The sidecar files, in layering order; read fresh on every call.
    pub permission_files: Vec<String>,
    /// Absolute path of the run's workspace, which rules are relative to.
    pub workspace_cwd: String,
    /// Other directories the session may work in. A call whose cwd is in none of these asks.
    pub additional_directories: Vec<String>,
    /// Orrery's own files, which no rule opens to an agent (C4-01).
    pub protected_paths: Option<ProtectedPaths>,
    /// The key the hook signs its startup-probe receipt with (#705), 32 random bytes as hex. It
    /// lives only here, in a file no agent may read, so a receipt that verifies shows Orrery that
    /// whatever answered the probe could read this context and blocked the probe's call. It does
    /// not tell Orrery's hook apart from another process under the same OS account.
    pub probe_key: Option<String>,
    /// Where the hook records what it decided (#1000), when the agent keeps tool-call telemetry
    /// (`diagnostics.toolCalls: keep`): the spool Orrery made beside this context file, and the
    /// device and inode it made it with. Absent, the hook records nothing.
    pub telemetry: Option<HookTelemetryTarget>,
    /// Orrery's own project memory tools the session was offered (#1398, #1401), by name: each one
    /// the owner opted in to, which stands in for the policy's default decision: a call to one is
    /// allowed unless a rule that matches it asks or denies, as the relay that serves it decides.
    pub memory_tools: Vec<String>,
    /// Orrery's own peer tools the session was offered (#376), by name: the node's collaboration
    /// grant stands in for the policy's default decision, exactly as for `memory_tools`.
    pub peer_tools: Vec<String>,
}

impl ClaudeHookContext {
    /// The context file's JSON, which [`parse_claude_hook_context`] reads.
    pub fn to_json(&self) -> Value {
        let mut context = json!({
            "version": 1,
            "agentId": self.agent_id,
            "permissions": self.permissions,
            "permissionFiles": self.permission_files,
            "workspaceCwd": self.workspace_cwd,
        });
        for (name, list) in [
            ("additionalDirectories", &self.additional_directories),
            ("memoryTools", &self.memory_tools),
            ("peerTools", &self.peer_tools),
        ] {
            if !list.is_empty() {
                context[name] = json!(list);
            }
        }
        if let Some(paths) = &self.protected_paths {
            context["protectedPaths"] = json!({ "readOnly": paths.read_only, "noAccess": paths.no_access });
            if let Some(areas) = &paths.agent_areas {
                context["protectedPaths"]["agentAreas"] = json!(areas);
            }
        }
        if let Some(key) = &self.probe_key {
            context["probeKey"] = json!(key);
        }
        if let Some(target) = &self.telemetry {
            context["telemetry"] = json!(target);
        }
        context
    }
}

/// The part of Claude's `PreToolUse` input the hook decides on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudePreToolFrame {
    pub tool_name: String,
    pub tool_input: JsonObject,
    /// The directory the tool call runs in, as Claude reports it.
    pub cwd: String,
    pub tool_use_id: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudePreToolReason {
    Policy,
    Protected,
    CwdOutsideWorkspace,
    SidecarUnreadable,
    HookError,
}

impl ClaudePreToolReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Policy => "policy",
            Self::Protected => "protected",
            Self::CwdOutsideWorkspace => "cwd-outside-workspace",
            Self::SidecarUnreadable => "sidecar-unreadable",
            Self::HookError => "hook-error",
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Policy => "Orrery's permission policy",
            Self::Protected => "the call touches Orrery's own files, which no rule opens to an agent",
            Self::CwdOutsideWorkspace => "the call runs outside the run's workspace, so no workspace grant covers it",
            Self::SidecarUnreadable => "Orrery's permission sidecar could not be read, so its grants are not assumed",
            Self::HookError => "Orrery could not check this call",
        }
    }
}

/// A tool call as an ACP `session/request_permission` would describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeToolCall {
    pub title: String,
    pub kind: ToolKind,
    /// The paths the call names.
    pub locations: Vec<String>,
}

impl ClaudeToolCall {
    fn new(title: impl Into<String>, kind: ToolKind, locations: Vec<String>) -> Self {
        Self {
            title: title.into(),
            kind,
            locations,
        }
    }

    /// The neutral call the policy decides (#1119): what an ACP ask for this call would carry.
    fn policy_call(&self) -> PolicyCall {
        PolicyCall {
            title: self.title.clone(),
            kind: self.kind.as_str().to_owned(),
            locations: self.locations.clone(),
            ..PolicyCall::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudePreToolVerdict {
    /// The policy's answer for this call, after the hook's own checks.
    pub decision: PermissionDecision,
    pub reason: ClaudePreToolReason,
    /// The ACP-shaped tool call the policy decided, for logging and tests.
    pub tool_call: ClaudeToolCall,
}

/// What the hook process writes and how it exits.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudePreToolHookResult {
    /// 0, or 2 for a block.
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// The telemetry line to record once the answer is out (#1000), and where. Only a
    /// [`run_claude_pre_tool_hook`] whose context carries `telemetry` sets it; the hook program
    /// writes it after answering and ignores whether that worked.
    pub telemetry: Option<(HookTelemetryTarget, HookTelemetryLine)>,
}

impl ClaudePreToolHookResult {
    /// Exit 0 and nothing else: the call is not Orrery's to stop.
    fn silent() -> Self {
        Self {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            telemetry: None,
        }
    }

    pub(crate) fn block(stderr: String) -> Self {
        Self {
            exit_code: 2,
            stderr,
            ..Self::silent()
        }
    }
}

/// Why the hook could not decide a call. Only what is wrong with the hook's own input is told.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HookError {
    #[error("{0}")]
    Input(String),
    #[error("internal error")]
    Internal,
}

impl HookError {
    fn input(message: impl Into<String>) -> Self {
        Self::Input(message.into())
    }
}

impl From<OrreryError> for HookError {
    fn from(_: OrreryError) -> Self {
        Self::Internal
    }
}

type HookResult<T> = Result<T, HookError>;

fn string_array(value: Option<&Value>, what: &str) -> HookResult<Vec<String>> {
    value
        .and_then(Value::as_array)
        .and_then(|items| items.iter().map(|item| item.as_str().map(str::to_owned)).collect())
        .ok_or_else(|| HookError::input(format!("{what} must be a list of strings")))
}

/// Read and check a context file's JSON. Anything missing or mistyped is an error, never a default.
pub fn parse_claude_hook_context(raw: &Value) -> HookResult<ClaudeHookContext> {
    let wrong = |message: &str| Err(HookError::input(message));
    let Some(raw) = raw.as_object() else {
        return wrong("hook context must be a JSON object");
    };
    let text = |name: &str| raw.get(name).and_then(Value::as_str);
    if raw.get("version").and_then(Value::as_i64) != Some(1) {
        return wrong("hook context version is not supported");
    }
    let Some(agent_id) = text("agentId").filter(|id| !id.is_empty()) else {
        return wrong("hook context has no agentId");
    };
    let Some(workspace_cwd) = text("workspaceCwd").filter(|cwd| is_absolute(cwd)) else {
        return wrong("hook context workspaceCwd must be an absolute path");
    };
    let permissions = raw
        .get("permissions")
        .map(|permissions| PERMISSION_POLICY_SCHEMA.read(permissions));
    let Some(Ok(permissions)) = permissions else {
        return wrong("hook context permissions are invalid");
    };
    let permission_files = string_array(raw.get("permissionFiles"), "permissionFiles")?;
    if !permission_files.iter().all(|file| is_absolute(file)) {
        return wrong("hook context permissionFiles must be absolute");
    }
    // Absent is none; anything else there must be a list of strings.
    let list = |name: &str| match raw.get(name) {
        Some(value) => string_array(Some(value), name),
        None => Ok(Vec::new()),
    };
    let additional_directories = list("additionalDirectories")?;
    let probe_key = match raw.get("probeKey") {
        None => None,
        Some(Value::String(key)) if regexp!("^[0-9a-f]{64}$").test(key) => Some(key.clone()),
        Some(_) => return wrong("hook context probeKey must be 64 hex digits"),
    };
    let telemetry = raw.get("telemetry").map(telemetry_target).transpose()?;
    let memory_tools = list("memoryTools")?;
    if !memory_tools
        .iter()
        .all(|tool| is_orrery_memory_tool(ORRERY_MEMORY_SERVER, tool))
    {
        return wrong("hook context memoryTools must name Orrery's memory tools");
    }
    let peer_tools = list("peerTools")?;
    if !peer_tools
        .iter()
        .all(|tool| is_orrery_peer_tool(ORRERY_PEERS_SERVER, tool))
    {
        return wrong("hook context peerTools must name Orrery's peer tools");
    }
    let protected_paths = match raw.get("protectedPaths") {
        None => None,
        Some(Value::Object(paths)) => Some(ProtectedPaths {
            read_only: string_array(paths.get("readOnly"), "protectedPaths.readOnly")?,
            no_access: string_array(paths.get("noAccess"), "protectedPaths.noAccess")?,
            agent_areas: match paths.get("agentAreas") {
                Some(areas) => Some(string_array(Some(areas), "protectedPaths.agentAreas")?),
                None => None,
            },
        }),
        Some(_) => return wrong("hook context protectedPaths must be an object"),
    };
    Ok(ClaudeHookContext {
        agent_id: agent_id.to_owned(),
        permissions,
        permission_files,
        workspace_cwd: workspace_cwd.to_owned(),
        additional_directories,
        protected_paths,
        probe_key,
        telemetry,
        memory_tools,
        peer_tools,
    })
}

fn telemetry_target(telemetry: &Value) -> HookResult<HookTelemetryTarget> {
    let text = |name: &str| telemetry.get(name).and_then(Value::as_str);
    let number = |name: &str| text(name).filter(|digits| regexp!(r"^\d{1,40}$").test(digits));
    match (text("file"), number("dev"), number("ino")) {
        (Some(file), Some(dev), Some(ino)) if is_absolute(file) => Ok(HookTelemetryTarget {
            file: file.to_owned(),
            dev: dev.to_owned(),
            ino: ino.to_owned(),
        }),
        _ => Err(HookError::input(
            "hook context telemetry must name an absolute file, its device and its inode",
        )),
    }
}

/// Read Claude's `PreToolUse` stdin. Only a well-formed `PreToolUse` frame is accepted.
pub fn parse_claude_pre_tool_frame(text: &str) -> HookResult<ClaudePreToolFrame> {
    let wrong = |message: &str| Err(HookError::input(message));
    if text.len() > CLAUDE_PRE_TOOL_FRAME_LIMIT {
        return wrong("tool call is too large to check");
    }
    let Ok(raw) = parse(text) else {
        return wrong("tool call input is not JSON");
    };
    let Value::Object(mut raw) = raw else {
        return wrong("tool call input is not a JSON object");
    };
    let text = |name: &str| raw.get(name).and_then(Value::as_str).map(str::to_owned);
    if text("hook_event_name").as_deref() != Some("PreToolUse") {
        return wrong("not a PreToolUse event");
    }
    let Some(tool_name) = text("tool_name").filter(|name| !name.is_empty()) else {
        return wrong("tool call has no tool_name");
    };
    if !raw.get("tool_input").is_some_and(Value::is_object) {
        return wrong("tool call has no tool_input object");
    }
    let Some(cwd) = text("cwd").filter(|cwd| is_absolute(cwd)) else {
        return wrong("tool call has no absolute cwd");
    };
    let (tool_use_id, session_id) = (text("tool_use_id"), text("session_id"));
    let tool_input = match raw.get_mut("tool_input") {
        Some(Value::Object(input)) => std::mem::take(input),
        _ => JsonObject::new(),
    };
    Ok(ClaudePreToolFrame {
        tool_name,
        tool_input,
        cwd,
        tool_use_id,
        session_id,
    })
}

/// `mcp__<server>__<tool>`, split the way the Claude ACP adapter splits it.
fn mcp_tool_name(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some((server, tool))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexPatchOp {
    Add,
    Update,
    Delete,
    Move,
}

/// The files a Codex `apply_patch` touches (#705), read from its file headers the way Codex
/// 0.171's parser (`codex-rs/apply-patch`) reads them: each line trimmed, then matched by
/// prefix. Any line that could be a header counts, so a context line that happens to look
/// like one adds a location rather than hiding one. A patch that picks another environment
/// (`*** Environment ID:`) runs somewhere the call's cwd says nothing about, so it is not
/// decided here at all: the hook blocks it.
pub fn codex_patch_files(patch: &str) -> HookResult<Vec<(CodexPatchOp, String)>> {
    const HEADERS: [(&str, CodexPatchOp); 4] = [
        ("*** Add File: ", CodexPatchOp::Add),
        ("*** Update File: ", CodexPatchOp::Update),
        ("*** Delete File: ", CodexPatchOp::Delete),
        ("*** Move to: ", CodexPatchOp::Move),
    ];
    let mut ops = Vec::new();
    for line in patch.split('\n') {
        // Codex trims with this same function.
        let line = line.trim();
        if line.starts_with("*** Environment ID:") {
            return Err(HookError::input(
                "the patch names another environment, which the hook cannot check",
            ));
        }
        for (prefix, op) in HEADERS {
            if let Some(path) = line.strip_prefix(prefix).filter(|path| !path.is_empty()) {
                ops.push((op, path.to_owned()));
            }
        }
    }
    Ok(ops)
}

/// The tool call as an ACP `session/request_permission` would describe it, so that one rule
/// decides a call the same way whether it arrives as an ask or through the hook.
///
/// The kinds, the titles a rule can match (`execute`'s command, a fetch's URL, an MCP tool's
/// `server: tool`) and the locations follow the Claude ACP adapter's tool reporters. Titles
/// the adapter only shows to people (a read's line range, a search's flags) are kept close,
/// but no Orrery-written rule matches them: Orrery scopes those grants by path. A tool this does
/// not know is `other`, which the default policy asks about.
pub fn claude_tool_call(frame: &ClaudePreToolFrame) -> HookResult<ClaudeToolCall> {
    let text = |name: &str| {
        let value = frame.tool_input.get(name).and_then(Value::as_str);
        value.filter(|text| !text.is_empty())
    };
    // A relative path is joined to the call's cwd as text, never folded with `resolve`: folding
    // `link/..` before the link is followed names a different file from the one the tool opens,
    // and `protected_path_for` resolves the components physically, in order, as the open would.
    let placed = |path: &str| match is_absolute(path) {
        true => path.to_owned(),
        false => format!("{}{SEP}{path}", frame.cwd),
    };
    let at = |path: Option<&str>| path.map(placed).into_iter().collect::<Vec<_>>();
    // `<verb> <path>`, or what the call is called without one.
    let on_path = |verb: &str, path: Option<&str>, without: &str, kind: ToolKind| {
        let title = path.map_or_else(|| without.to_owned(), |path| format!("{verb} {path}"));
        ClaudeToolCall::new(title, kind, at(path))
    };
    let words = |words: [Option<&str>; 3]| words.into_iter().flatten().collect::<Vec<_>>().join(" ");
    Ok(match frame.tool_name.as_str() {
        "Bash" | "PowerShell" => ClaudeToolCall::new(text("command").unwrap_or("Terminal"), ToolKind::Execute, vec![]),
        "Read" => on_path("Read", text("file_path"), "Read File", ToolKind::Read),
        "Write" => on_path("Write", text("file_path"), "Write", ToolKind::Edit),
        "Edit" | "MultiEdit" => on_path("Edit", text("file_path"), "Edit", ToolKind::Edit),
        "NotebookEdit" => on_path("Edit notebook", text("notebook_path"), "Edit notebook", ToolKind::Edit),
        "Glob" => ClaudeToolCall::new(
            words([Some("Find"), text("path"), text("pattern")]),
            ToolKind::Search,
            at(text("path").or(Some(&frame.cwd))),
        ),
        "Grep" => {
            let pattern = text("pattern").map(|pattern| format!("\"{pattern}\""));
            ClaudeToolCall::new(
                words([Some("grep"), pattern.as_deref(), text("path")]),
                ToolKind::Search,
                at(text("path").or(Some(&frame.cwd))),
            )
        }
        "WebFetch" => {
            let title = text("url").map_or_else(|| "Fetch".to_owned(), |url| format!("Fetch {url}"));
            ClaudeToolCall::new(title, ToolKind::Fetch, vec![])
        }
        // Not a tool call: Claude Code's sandbox asking whether a command may reach a host that is
        // not on its allowlist (#1136). It reaches Orrery only as an ask, never through a hook.
        "SandboxNetworkAccess" => {
            let host = text("host").unwrap_or("a host");
            ClaudeToolCall::new(format!("Connect to {host}"), ToolKind::Fetch, vec![])
        }
        "WebSearch" => {
            let title = text("query").map_or_else(|| "Web search".to_owned(), |q| format!("Search \"{q}\""));
            ClaudeToolCall::new(title, ToolKind::Fetch, vec![])
        }
        // Codex (#705) reports its shell as `Bash` above, and these two by their own names.
        "apply_patch" => {
            let ops = codex_patch_files(text("command").unwrap_or_default())?;
            let does = |wanted| ops.iter().any(|(op, _)| *op == wanted);
            let kind = if does(CodexPatchOp::Delete) {
                ToolKind::Delete
            } else if does(CodexPatchOp::Move) {
                ToolKind::Move
            } else {
                ToolKind::Edit
            };
            let mut paths: Vec<&str> = Vec::new();
            for (_, path) in &ops {
                if !paths.contains(&path.as_str()) {
                    paths.push(path);
                }
            }
            let title = match paths.as_slice() {
                [] => "Edit".to_owned(),
                paths => format!("Edit {}", paths.join(", ")),
            };
            ClaudeToolCall::new(title, kind, paths.into_iter().map(placed).collect())
        }
        "view_image" => on_path("Read", text("path"), "Read File", ToolKind::Read),
        "Agent" | "Task" => ClaudeToolCall::new(text("description").unwrap_or("Task"), ToolKind::Think, vec![]),
        name @ ("TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet") => {
            ClaudeToolCall::new(name, ToolKind::Think, vec![])
        }
        name => {
            let title =
                mcp_tool_name(name).map_or_else(|| name.to_owned(), |(server, tool)| format!("{server}: {tool}"));
            ClaudeToolCall::new(title, ToolKind::Other, vec![])
        }
    })
}

/// A Claude tool call as the policy reads it (#1119), from the tool's name and input the way
/// the Claude Agent SDK hands them to `canUseTool` or a hook: [`claude_tool_call`]'s kind and
/// locations, with the input and the tool's own name kept as an ACP ask's `rawInput` would keep
/// them, so one rule decides the call alike on the ACP route and the SDK route.
///
/// The title is the one Claude's ACP adapter would give the call (`claude_acp_title`), since title
/// rules are written against that text; the hook's own form, where it differs, is kept as a
/// further form a deny or an ask is matched by. Where the adapter's ask cannot be reproduced
/// with certainty, the call is `approximate`: no allow decides it, and every deny or ask title
/// rule whose other conditions hold does, so a route switch never loosens a rule.
pub fn claude_tool_policy_call(frame: &ClaudePreToolFrame) -> HookResult<PolicyCall> {
    let tool_call = claude_tool_call(frame)?;
    let acp_title = claude_acp_title(&frame.tool_name, &frame.tool_input, &frame.cwd);
    // Glob and Grep name their search root here (the cwd when no path is given), where the
    // adapter names none or the path as written, so their ACP locations are not reproduced either.
    let approximate = acp_title.is_none();
    let title = acp_title.unwrap_or_else(|| tool_call.title.clone());
    let title_forms = if tool_call.title == title {
        vec![]
    } else {
        vec![tool_call.title]
    };
    Ok(PolicyCall {
        title,
        kind: tool_call.kind.as_str().to_owned(),
        input: Some(Value::Object(frame.tool_input.clone())),
        locations: tool_call.locations,
        tool_name: Some(frame.tool_name.clone()),
        title_forms,
        approximate,
        ..PolicyCall::default()
    })
}

/// Decide one tool call. It fails only when the context or the files it names cannot be read in a
/// way that leaves no safe answer, and the hook turns that into a block.
pub async fn check_claude_pre_tool(
    context: &ClaudeHookContext,
    frame: &ClaudePreToolFrame,
) -> HookResult<ClaudePreToolVerdict> {
    let tool_call = claude_tool_call(frame)?;
    if let Some((server, tool)) = mcp_tool_name(&frame.tool_name) {
        let offered = |tools: &[String]| tools.iter().any(|offered| offered == tool);
        if (server == ORRERY_MEMORY_SERVER && offered(&context.memory_tools))
            || (server == ORRERY_PEERS_SERVER && offered(&context.peer_tools))
        {
            return check_offered_tool_call(context, tool_call).await;
        }
    }
    check_pre_tool_call(context, tool_call, &frame.cwd).await
}

fn scope(context: &ClaudeHookContext) -> PermissionEvalContext {
    PermissionEvalContext {
        workspace_cwd: Some(context.workspace_cwd.clone()),
        protected_paths: context.protected_paths.clone(),
    }
}

/// A call to one of Orrery's memory tools (#1398, #1401) or peer tools (#376) the session was
/// offered: the owner's opt-in stands in for the policy's default decision, so the default never
/// asks a person about it. A rule that matches the call (or a protected location) decides it as for
/// any tool: ask asks, deny refuses. Orrery decides the call the same way again where it serves it.
async fn check_offered_tool_call(
    context: &ClaudeHookContext,
    tool_call: ClaudeToolCall,
) -> HookResult<ClaudePreToolVerdict> {
    let policy = load_effective_permission_policy(
        &context.agent_id,
        &context.permissions,
        &context.permission_files,
        PolicyLoad::default(),
    )
    .await?;
    let call = PolicyCall {
        locations: vec![],
        ..tool_call.policy_call()
    };
    let explained = explain_permission(&policy, &call, Some(&scope(context)));
    // The opt-in stands in for the policy's default only: a matching rule decides as for any tool.
    let (decision, reason) = match explained.basis {
        PermissionBasis::Default => (PermissionDecision::Allow, ClaudePreToolReason::Policy),
        PermissionBasis::Protected => (explained.decision, ClaudePreToolReason::Protected),
        PermissionBasis::Rule
        | PermissionBasis::CommandRestricted
        | PermissionBasis::UnverifiedIdentity
        | PermissionBasis::Judged => (explained.decision, ClaudePreToolReason::Policy),
    };
    Ok(ClaudePreToolVerdict {
        decision,
        reason,
        tool_call,
    })
}

/// Decide a call that is already in ACP shape: [`check_claude_pre_tool`] without the reading of a
/// hook frame. `cwd` is the directory the call runs in. A relative location is read against it.
pub async fn check_pre_tool_call(
    context: &ClaudeHookContext,
    tool_call: ClaudeToolCall,
    cwd: &str,
) -> HookResult<ClaudePreToolVerdict> {
    let verdict = |decision, reason, tool_call| {
        Ok(ClaudePreToolVerdict {
            decision,
            reason,
            tool_call,
        })
    };
    // Orrery's own files first: nothing below reaches them, the same order `resolve_permission` uses.
    let access = match tool_call.kind {
        ToolKind::Read | ToolKind::Search => PathAccess::Read,
        ToolKind::Delete | ToolKind::Move => PathAccess::Remove,
        ToolKind::Edit
        | ToolKind::Execute
        | ToolKind::Think
        | ToolKind::Fetch
        | ToolKind::SwitchMode
        | ToolKind::Other => PathAccess::Write,
    };
    let protected = context.protected_paths.as_ref();
    let touches = |path: &String| protected_path_for(path, access, protected, Some(cwd)).is_some();
    if tool_call.locations.iter().any(touches) {
        return verdict(PermissionDecision::Deny, ClaudePreToolReason::Protected, tool_call);
    }

    let unreadable = Cell::new(false);
    let load = PolicyLoad {
        on_unreadable: Some(&|_, _| unreadable.set(true)),
        ..PolicyLoad::default()
    };
    let (agent, files) = (&context.agent_id, &context.permission_files);
    let policy = load_effective_permission_policy(agent, &context.permissions, files, load).await?;
    let decision = decide_permission(&policy, &tool_call.policy_call(), Some(&scope(context)));
    if decision != PermissionDecision::Allow {
        let reason = match unreadable.get() {
            true => ClaudePreToolReason::SidecarUnreadable,
            false => ClaudePreToolReason::Policy,
        };
        return verdict(decision, reason, tool_call);
    }

    // A rule is relative to the workspace; a call running somewhere else is not the call it granted.
    // Not `protected_path_for`: there a path it cannot resolve counts as protected, which here would
    // mean "inside" (#706 review). This check proves both are existing directories, or says no.
    let mut roots = std::iter::once(&context.workspace_cwd).chain(&context.additional_directories);
    if !roots.any(|root| existing_directory_within(cwd, root)) {
        return verdict(
            PermissionDecision::Ask,
            ClaudePreToolReason::CwdOutsideWorkspace,
            tool_call,
        );
    }
    verdict(decision, ClaudePreToolReason::Policy, tool_call)
}

/// How the hook answers Claude Code for a verdict.
pub fn claude_pre_tool_hook_output(verdict: &ClaudePreToolVerdict) -> ClaudePreToolHookResult {
    let why = verdict.reason.text();
    let reason = match verdict.decision {
        PermissionDecision::Allow => return ClaudePreToolHookResult::silent(),
        PermissionDecision::Deny => format!("Denied by Orrery: {why}."),
        PermissionDecision::Ask => format!("Orrery asks first: {why}."),
    };
    let answer = json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": verdict.decision.as_str(),
            "permissionDecisionReason": reason,
        },
    });
    ClaudePreToolHookResult {
        stdout: format!("{}\n", stringify(&answer)),
        ..ClaudePreToolHookResult::silent()
    }
}

/// How the hook answers Codex for a verdict (#705). Codex 0.171 blocks a call only on a
/// `deny` or on exit 2; an `ask`, an `allow`, exit 1 and output it cannot read all let the
/// call run. So every answer but allow is exit 2 with the reason on stderr, which Codex blocks
/// on whatever else is on stdout (a login shell's profile can print there), and an `ask`
/// blocks too: Codex cannot pause a call for a person from a hook, and an ask that runs the
/// call would be an allow. Allow is exit 0 and nothing else, as for Claude: Codex's own
/// approval and sandbox still apply to the call.
pub fn codex_pre_tool_hook_output(verdict: &ClaudePreToolVerdict) -> ClaudePreToolHookResult {
    let why = verdict.reason.text();
    match verdict.decision {
        PermissionDecision::Allow => ClaudePreToolHookResult::silent(),
        PermissionDecision::Deny => ClaudePreToolHookResult::block(format!("Denied by Orrery: {why}.\n")),
        PermissionDecision::Ask => ClaudePreToolHookResult::block(format!(
            "Blocked by Orrery: its policy asks a person first ({why}), and Codex cannot pause a call for that, so it does not run. A rule in Orrery can allow it.\n"
        )),
    }
}

/// The nonce of Orrery's startup probe of the Codex hook (#705), which sends a frame with the
/// tool-use id `orrery-hook-probe:<nonce>`. Codex makes its own ids; this one only matters with a
/// `probe_key`.
pub fn codex_probe_nonce(tool_use_id: &str) -> Option<&str> {
    let nonce = tool_use_id.strip_prefix("orrery-hook-probe:")?;
    let hex = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    (nonce.len() == 32 && nonce.bytes().all(hex)).then_some(nonce)
}

/// The receipt line the hook adds to its stderr when it blocks the probe's call: an HMAC, under
/// the context's `probe_key`, of the block and the probe's nonce: evidence that the answer came
/// from something holding this session's context and that it blocked that very frame, not
/// proof of which program it was (the OS account is the boundary). The hook adds it only to a
/// decided block: a hook that fails, or allows, writes none.
pub fn codex_probe_receipt(probe_key: &str, nonce: &str) -> String {
    // `Buffer.from(key, "hex")`, for a key that was checked when it was read.
    let key = hex::decode(probe_key).unwrap_or_default();
    // An HMAC takes a key of any length, so there is always one.
    let mac = Hmac::<Sha256>::new_from_slice(&key).map(|mut mac| {
        mac.update(format!("orrery-hook-probe-block:{nonce}").as_bytes());
        hex::encode(mac.finalize().into_bytes())
    });
    format!("orrery-hook-receipt: {}", mac.unwrap_or_default())
}

/// The answer for a hook that could not decide: exit 2, which Claude Code treats as a block.
pub fn claude_pre_tool_hook_failure(error: &HookError) -> ClaudePreToolHookResult {
    let why = ClaudePreToolReason::HookError.text();
    ClaudePreToolHookResult::block(format!("Blocked by Orrery: {why} ({error}).\n"))
}

/// Run the hook once: `args` is `[context_file]` for Claude or `["--codex", context_file]` for
/// Codex (#705), `input` is the agent's stdin. Every failure is a block (exit 2, which both
/// agents block on). This is the whole of the hook process (`pre_tool_hook_program`),
/// kept here so it is tested without spawning anything.
pub async fn run_claude_pre_tool_hook(args: &[String], input: &str) -> ClaudePreToolHookResult {
    let started = Instant::now();
    let at = date::now_iso();
    let mut seen = Seen::default();
    let (out, decided) = match decide(args, input, &mut seen).await {
        Ok((out, verdict)) => (out, verdict.map(Ok)),
        Err(error) => (claude_pre_tool_hook_failure(&error), Some(Err(error))),
    };
    // The answer is settled. Recording is added beside it and can never replace it.
    let (Some(target), Some(decided)) = (seen.target, decided) else {
        return out;
    };
    let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
    let line = pre_tool_telemetry_line(seen.frame, decided, at, latency_ms);
    ClaudePreToolHookResult {
        telemetry: fit_hook_telemetry_line(line).map(|line| (target, line)),
        ..out
    }
}

/// What was read on the way to a decision, for the telemetry line.
#[derive(Default)]
struct Seen {
    target: Option<HookTelemetryTarget>,
    frame: Option<ClaudePreToolFrame>,
}

/// Decide one call. The verdict is `None` for Orrery's own Codex startup probe, which is not one
/// of the agent's calls and is not recorded.
async fn decide(
    args: &[String],
    input: &str,
    seen: &mut Seen,
) -> HookResult<(ClaudePreToolHookResult, Option<ClaudePreToolVerdict>)> {
    let (codex, file) = match args {
        [flag, file] if flag == "--codex" => (true, file),
        [file] => (false, file),
        _ => (false, &String::new()),
    };
    if !is_absolute(file) {
        return Err(HookError::input(
            "the hook takes the absolute path of its context file, after --codex for Codex",
        ));
    }
    let Ok(text) = read_file(file).await else {
        return Err(HookError::input("hook context file cannot be read"));
    };
    let text = String::from_utf8_lossy(&text);
    if text.len() > CONTEXT_LIMIT {
        return Err(HookError::input("hook context file is too large"));
    }
    let Ok(raw) = parse(&text) else {
        return Err(HookError::input("hook context file is not JSON"));
    };
    let mut context = parse_claude_hook_context(&raw)?;
    // The spool must be the one Orrery made beside this context; any other path records nothing.
    let telemetry = context.telemetry.take();
    seen.target = telemetry.filter(|target| dirname(&target.file) == dirname(file));
    let frame = seen.frame.insert(parse_claude_pre_tool_frame(input)?);
    let nonce = frame.tool_use_id.as_deref().and_then(codex_probe_nonce);
    let verdict = check_claude_pre_tool(&context, frame).await?;
    let mut out = match codex {
        false => claude_pre_tool_hook_output(&verdict),
        true => codex_pre_tool_hook_output(&verdict),
    };
    if codex
        && out.exit_code == 2
        && let (Some(key), Some(nonce)) = (&context.probe_key, nonce)
    {
        out.stderr += &codex_probe_receipt(key, nonce);
        out.stderr.push('\n');
    }
    Ok((out, nonce.is_none().then_some(verdict)))
}

/// The telemetry line for one answered call (#1000). `decision` is the policy's answer
/// (`allow`, `ask`, `deny`), as for Claude, also for Codex, where the hook blocks an `ask`
/// because Codex cannot pause for it; `block` is the hook's own failure. `rule` is the reason
/// the hook decided for. A frame the hook could not read is recorded as `(unreadable)`.
pub fn pre_tool_telemetry_line(
    frame: Option<ClaudePreToolFrame>,
    decided: Result<ClaudePreToolVerdict, HookError>,
    at: String,
    latency_ms: f64,
) -> HookTelemetryLine {
    let (tool, tool_use_id, input) = match frame {
        Some(frame) => (frame.tool_name, frame.tool_use_id, Some(frame.tool_input.into())),
        None => ("(unreadable)".to_owned(), None, None),
    };
    let line = HookTelemetryLine {
        at,
        tool,
        tool_use_id,
        kind: None,
        title: None,
        input,
        decision: HookTelemetryDecision::Block,
        rule: Some(ClaudePreToolReason::HookError.as_str().to_owned()),
        latency_ms,
        hook_error: None,
    };
    match decided {
        Err(error) => HookTelemetryLine {
            hook_error: Some(error.to_string()),
            ..line
        },
        Ok(verdict) => HookTelemetryLine {
            kind: Some(verdict.tool_call.kind.as_str().to_owned()),
            title: Some(verdict.tool_call.title),
            decision: match verdict.decision {
                PermissionDecision::Allow => HookTelemetryDecision::Allow,
                PermissionDecision::Ask => HookTelemetryDecision::Ask,
                PermissionDecision::Deny => HookTelemetryDecision::Deny,
            },
            rule: Some(verdict.reason.as_str().to_owned()),
            ..line
        },
    }
}

/// Where the session-start hook records the runtime it ran under, beside the context file.
pub fn claude_runtime_attestation_file(context_file: &str) -> String {
    format!("{context_file}.runtime.json")
}

/// The session-start half of the hook (`--attest <context file>`): Claude Code runs it when the
/// session starts, before `session/new` returns. It records its parent's process id, which is meant
/// to be Claude Code itself: `{"version":1,"pid":…}`. That is only a pointer. Orrery never runs or
/// trusts anything the record names: it checks from its own side that the process is one the agent it
/// started runs, and that the image that process actually runs is a pinned one. Every failure
/// records nothing, which Orrery reads as an unverified runtime.
pub async fn run_claude_runtime_attestation(args: &[String], input: &str, parent: u32) -> ClaudePreToolHookResult {
    match attest(args, input, parent).await {
        Ok(()) => ClaudePreToolHookResult::silent(),
        Err(error) => claude_pre_tool_hook_failure(&error),
    }
}

async fn attest(args: &[String], input: &str, parent: u32) -> HookResult<()> {
    let file = match args {
        [flag, file] if flag == "--attest" && is_absolute(file) => file,
        _ => {
            return Err(HookError::input(
                "the attestation takes --attest and the absolute path of the context file",
            ));
        }
    };
    let Ok(frame) = parse(input) else {
        return Err(HookError::input("session start input is not JSON"));
    };
    if frame.get("hook_event_name").and_then(Value::as_str) != Some("SessionStart") {
        return Err(HookError::input("not a SessionStart event"));
    }
    let target = claude_runtime_attestation_file(file);
    let record = stringify(&json!({ "version": 1, "pid": parent }));
    match write_file_with(&target, record, WriteOptions::new_file(0o600)).await {
        // A session that resumes or compacts starts again in the process it was checked in;
        // the first record stands, and another process is reported, never recorded.
        Err(error) if error.is("EEXIST") => {
            let first = read_text(&target).await.map_err(OrreryError::from)?;
            let first = parse(&first).map_err(|_| HookError::Internal)?;
            match first.get("pid") == Some(&parent.into()) {
                true => Ok(()),
                false => Err(HookError::input(
                    "the session restarted in another process than the one it was checked in",
                )),
            }
        }
        written => Ok(written.map_err(OrreryError::from)?),
    }
}

/// How Claude Code should run the hook: an executable and its arguments, never a shell line.
#[derive(Clone, Debug)]
pub struct ClaudePreToolHookCommand {
    /// Absolute path of the executable, normally the daemon's own.
    pub command: String,
    /// Its arguments, normally the hook's entry and the context file.
    pub args: Vec<String>,
    /// The arguments for the session-start attestation (`[entry, "--attest", context_file]`).
    /// Given, the settings also run it when the session starts.
    pub attest_args: Option<Vec<String>>,
}

/// The Claude settings that install the hook: one `PreToolUse` matcher for every tool, run in
/// exec form (`command` + `args`, no shell), and `onFailure: "block"` so that a hook that
/// cannot start, times out or answers garbage blocks the call instead of letting it through.
///
/// It goes in the programmatic settings tier of the session (the Claude ACP adapter's
/// `_meta.claudeCode.options.settings`), as an object: a string there is read as a file
/// relative to the session's cwd, which the agent can write.
pub fn claude_pre_tool_hook_settings(hook: &ClaudePreToolHookCommand) -> Result<Value, OrreryError> {
    if !is_absolute(&hook.command) || hook.args.iter().any(String::is_empty) {
        return Err(OrreryError::plain("the hook command must be an absolute path"));
    }
    let timeout = CLAUDE_PRE_TOOL_TIMEOUT_SECONDS;
    let run = |args: &[String]| json!({ "type": "command", "command": hook.command, "args": args, "timeout": timeout });
    let mut hooks = JsonObject::new();
    if let Some(args) = &hook.attest_args {
        hooks.insert("SessionStart".to_owned(), json!([{ "hooks": [run(args)] }]));
    }
    let mut check = run(&hook.args);
    check["onFailure"] = json!("block");
    hooks.insert("PreToolUse".to_owned(), json!([{ "matcher": "*", "hooks": [check] }]));
    Ok(json!({ "hooks": hooks }))
}
