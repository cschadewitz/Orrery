//! Codex app-server asks as calls Orrery's policy decides (#1159), and the one-time answers that
//! go back. Each ask is mapped into the neutral call shape the ACP and Claude Agent SDK routes
//! map into (`PolicyCall`, #1119, #1155), so one policy decides all three routes and no rule
//! changes with the route: each call is the one the ACP route would decide for the same effect,
//! and what Codex says beyond it (the command's directory and parsed actions, its reason, the
//! network access, the MCP tool) is kept in the call's `context`, shown and never decided by.
//! Each effect also carries the ACP-shaped ask a person is shown, built from that very call.
//!
//! Only one-time answers leave Orrery: `accept`, `decline` or `cancel`, and for a permissions ask
//! nothing (`permissions: {}`, `scope: "turn"`). Never `acceptForSession`, an
//! exec-policy or network-policy amendment, a session-scoped grant or `strictAutoReview`: Codex
//! would remember those, and later calls would skip Orrery's policy (a rule removed, expired or
//! narrowed would never be consulted again). Orrery's own "always" answers go to its sidecar.
//!
//! From packages/agents/src/codex-app-server-asks.ts.

use std::collections::HashSet;

use orrery_base::json;
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate};
use orrery_guards::policy_call::{
    PolicyCall, PolicyCallContext, PolicyCallMcp, PolicyCallNetwork, PolicyCommandAction, PolicyCommandActionType,
};
use orrery_model::command_words::{McpToolClaim, McpToolClaimSource, McpToolIdentity};
use serde_json::{Map, Value};

use crate::json::nullable_string;

type Object = Map<String, Value>;

/// The asks Orrery answers through its policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexPolicyAsk {
    CommandExecution,
    FileChange,
    Permissions,
    /// An MCP tool call Codex asks about (#1163); any other elicitation is declined.
    McpElicitation,
}

impl CodexPolicyAsk {
    /// `CODEX_POLICY_ASKS`.
    pub const ALL: &'static [CodexPolicyAsk] = &[
        CodexPolicyAsk::CommandExecution,
        CodexPolicyAsk::FileChange,
        CodexPolicyAsk::Permissions,
        CodexPolicyAsk::McpElicitation,
    ];

    pub fn method(self) -> &'static str {
        match self {
            CodexPolicyAsk::CommandExecution => "item/commandExecution/requestApproval",
            CodexPolicyAsk::FileChange => "item/fileChange/requestApproval",
            CodexPolicyAsk::Permissions => "item/permissions/requestApproval",
            CodexPolicyAsk::McpElicitation => "mcpServer/elicitation/request",
        }
    }

    /// `isCodexPolicyAsk(method)`.
    pub fn of(method: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|ask| ask.method() == method)
    }
}

/// Orrery's answer to one ask, before it is put in the ask's own response shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexAskOutcome {
    Accept,
    Decline,
    Cancel,
}

impl CodexAskOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            CodexAskOutcome::Accept => "accept",
            CodexAskOutcome::Decline => "decline",
            CodexAskOutcome::Cancel => "cancel",
        }
    }
}

/// The one-time choices an ask offers: Orrery's policy picks between them, and so does a person.
pub fn codex_ask_options() -> Vec<PermissionOption> {
    vec![
        PermissionOption::new("accept", "Allow once", PermissionOptionKind::AllowOnce),
        PermissionOption::new("decline", "Decline", PermissionOptionKind::RejectOnce),
    ]
}

/// What the ask is about, for matching it to the live turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexAskTarget {
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
}

/// An ask as Orrery's policy sees it: `effects` are the calls it would make, each decided on its own
/// by the policy: one refused declines the whole ask, which Codex carries out as one. `review` is
/// what a person is shown when the policy asks them: every effect, so the answer covers all of them.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexMappedAsk {
    pub target: CodexAskTarget,
    pub effects: Vec<CodexAskEffect>,
    pub review: RequestPermissionRequest,
    pub network: Option<CodexAskNetwork>,
}

/// The network access a command ask carries (`networkApprovalContext`, #1184): its host and protocol
/// as Codex's structured field names them, and the index of its own effect in `effects`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexAskNetwork {
    pub host: String,
    pub protocol: String,
    pub effect: usize,
}

/// Why Orrery declines an ask without asking anybody.
///
/// A refused ask Orrery could read still says what it is in the neutral shape (`call`), for the
/// record: nothing decides it, and the refusal stands whatever the policy would say of it.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexRefusedAsk {
    pub target: Option<CodexAskTarget>,
    pub refused: String,
    pub call: Option<PolicyCall>,
}

/// `CodexAskMapping`.
pub type CodexAskMapping = Result<CodexMappedAsk, Box<CodexRefusedAsk>>;

/// One call an ask would make: `call`, the neutral call Orrery's policy decides (#1155), and
/// `request`, the same call as an ACP ask built from it, which a person is shown and whose
/// options an answer is picked from.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexAskEffect {
    pub call: PolicyCall,
    pub request: RequestPermissionRequest,
}

/// An MCP tool call item Codex started and has not finished, as Orrery read it from `item/started`.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexMcpCall {
    pub item_id: String,
    pub turn_id: String,
    pub server: String,
    pub tool: String,
    pub arguments: Option<Value>,
    /// Set once an ask was bound to this call: one call gets one decision.
    pub asked: bool,
}

/// What a mapping needs beyond the ask itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct CodexAskContext<'a> {
    /// The changes of the file change item Codex started for the ask, in the same turn, as Codex sent
    /// them.
    pub changes: Option<&'a [Value]>,
    /// The MCP tool calls Codex started in the live turn and has not finished: what an MCP ask is about.
    pub mcp_calls: &'a [CodexMcpCall],
    /// The MCP servers Orrery configured for the session: an ask from any other is declined.
    pub mcp_servers: Option<&'a HashSet<String>>,
    /// The one Codex environment whose commands Orrery's checks decide: `local` (this machine)
    /// unless given. On the exec gate route (#1171) it is the gate's, which runs on this machine's
    /// filesystem through Orrery's executor, and `local` is attached to no thread.
    pub environment: Option<&'a str>,
}

fn refused(target: Option<CodexAskTarget>, why: impl Into<String>, call: Option<PolicyCall>) -> CodexAskMapping {
    Err(Box::new(CodexRefusedAsk {
        target,
        refused: why.into(),
        call,
    }))
}

/// `optionalString(p[name])`.
fn optional_string(object: &Object, name: &str) -> bool {
    nullable_string(object.get(name)).is_some()
}

/// `str(p[name])`: a string that says something.
fn said<'a>(object: &'a Object, name: &str) -> Option<&'a str> {
    object.get(name)?.as_str().filter(|text| !text.is_empty())
}

fn present<'a>(object: &'a Object, name: &str) -> Option<&'a Value> {
    object.get(name).filter(|value| !value.is_null())
}

fn content(lines: impl IntoIterator<Item = Option<String>>) -> Vec<Value> {
    let lines: Vec<String> = lines.into_iter().flatten().filter(|line| !line.is_empty()).collect();
    if lines.is_empty() {
        return Vec::new();
    }
    vec![json!({"type": "content", "content": {"type": "text", "text": lines.join("\n")}})]
}

/// Codex's parsed actions in the neutral shape, or `None` when they are not ones Orrery knows. A
/// read's `name` is the last part of its path and is left out; an empty path or query is no path or
/// query.
fn parsed_actions(value: Option<&Value>) -> Option<Vec<PolicyCommandAction>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Some(Vec::new());
    };
    value.as_array()?.iter().map(parsed_action).collect()
}

fn parsed_action(value: &Value) -> Option<PolicyCommandAction> {
    let action = value.as_object()?;
    let command = action.get("command")?.as_str()?.to_owned();
    let made = |r#type, path: Option<&str>, query: Option<&str>| {
        Some(PolicyCommandAction {
            r#type,
            command: command.clone(),
            path: path.map(str::to_owned),
            query: query.map(str::to_owned),
        })
    };
    match action.get("type")?.as_str()? {
        "unknown" => made(PolicyCommandActionType::Unknown, None, None),
        "read" => {
            action.get("name")?.as_str()?;
            made(PolicyCommandActionType::Read, Some(action.get("path")?.as_str()?), None)
        }
        kind @ ("listFiles" | "search") if optional_string(action, "path") && optional_string(action, "query") => {
            let path = said(action, "path");
            if kind == "search" {
                made(PolicyCommandActionType::Search, path, said(action, "query"))
            } else {
                made(PolicyCommandActionType::ListFiles, path, None)
            }
        }
        _ => None,
    }
}

/// Codex's parsed actions for a command, as a person reads them.
fn action_line(action: &PolicyCommandAction) -> String {
    let path = action.path.as_deref();
    let in_path = path.map(|path| format!(" in {path}")).unwrap_or_default();
    match action.r#type {
        PolicyCommandActionType::Read => format!("read {}", path.unwrap_or_default()),
        PolicyCommandActionType::ListFiles => format!("list files{in_path}"),
        PolicyCommandActionType::Search => {
            let query = action.query.as_ref().map(|query| format!(" for {query}"));
            format!("search{}{in_path}", query.unwrap_or_default())
        }
        PolicyCommandActionType::Unknown => format!("run {}", action.command),
    }
}

fn target_of(params: &Object) -> Option<CodexAskTarget> {
    let text = |name: &str| Some(params.get(name)?.as_str()?.to_owned());
    Some(CodexAskTarget {
        thread_id: text("threadId")?,
        turn_id: text("turnId")?,
        item_id: text("itemId")?,
    })
}

/// A pending call, with `fields` in their order.
fn request(session_id: &str, fields: impl IntoIterator<Item = (&'static str, Value)>) -> RequestPermissionRequest {
    let mut call = Object::new();
    call.insert("status".into(), json!("pending"));
    for (name, value) in fields {
        call.insert(name.into(), value);
    }
    RequestPermissionRequest::new(session_id, ToolCallUpdate::from(call), codex_ask_options())
}

/// What an effect is to the policy: exactly the fields an ACP ask for it would carry.
struct EffectShape {
    title: String,
    kind: &'static str,
    input: Option<Value>,
    /// `None` where the ACP ask names none (a command), empty where it names an empty list.
    locations: Option<Vec<String>>,
    /// An MCP tool Codex names and Orrery cannot verify: decided as a claim (#1021).
    mcp_claim: Option<McpToolClaim>,
}

impl EffectShape {
    fn new(title: String, kind: &'static str) -> Self {
        EffectShape {
            title,
            kind,
            input: None,
            locations: None,
            mcp_claim: None,
        }
    }

    fn input(mut self, input: Option<Value>) -> Self {
        self.input = input;
        self
    }

    fn at(mut self, locations: &[&str]) -> Self {
        self.locations = Some(locations.iter().map(|&path| path.to_owned()).collect());
        self
    }
}

/// What only Codex says about an effect: kept with the call, never decided by.
#[derive(Clone, Default)]
struct EffectAccount {
    reason: Option<String>,
    context: PolicyCallContext,
}

fn located<'a>(paths: impl IntoIterator<Item = &'a String>) -> Value {
    paths.into_iter().map(|path| json!({"path": path})).collect()
}

/// One effect: the neutral call, with Codex's reason and context, and the ACP ask built from the
/// same title, kind, input and locations. So the ACP route, handed that ask, decides the very
/// call the policy decides here: `policy_call_from_acp(request)` is `call` less Codex's account.
fn effect(session_id: &str, tool_call_id: &str, shape: EffectShape, account: &EffectAccount) -> CodexAskEffect {
    let mut fields = vec![
        ("toolCallId", json!(tool_call_id)),
        ("title", json!(shape.title)),
        ("kind", json!(shape.kind)),
    ];
    if let Some(locations) = &shape.locations {
        fields.push(("locations", located(locations)));
    }
    if let Some(input) = &shape.input {
        fields.push(("rawInput", input.clone()));
    }
    let call = PolicyCall {
        title: shape.title,
        kind: shape.kind.to_owned(),
        input: shape.input,
        locations: shape.locations.unwrap_or_default(),
        reason: account.reason.clone(),
        context: Some(account.context.clone()).filter(|context| *context != PolicyCallContext::default()),
        mcp_claim: shape.mcp_claim,
        ..PolicyCall::default()
    };
    CodexAskEffect {
        call,
        request: request(session_id, fields),
    }
}

/// One ask's effects, and the review a person sees: the one effect, or all of them as one call.
fn mapped(
    session_id: &str,
    target: CodexAskTarget,
    effects: Vec<CodexAskEffect>,
    title: String,
    lines: Vec<Option<String>>,
) -> CodexMappedAsk {
    let review = if let [only] = effects.as_slice() {
        let content = content(lines);
        let mut review = only.request.clone();
        if !content.is_empty() {
            review.tool_call = review.tool_call.with("content", content);
        }
        review
    } else {
        let listed = effects.iter().map(|effect| Some(format!("- {}", effect.call.title)));
        let named: Value = effects
            .iter()
            .map(|effect| json!({"kind": effect.call.kind, "title": effect.call.title}))
            .collect();
        let fields = [
            ("toolCallId", json!(target.item_id)),
            ("title", json!(title)),
            ("kind", json!("other")),
            (
                "locations",
                located(effects.iter().flat_map(|effect| &effect.call.locations)),
            ),
            ("rawInput", json!({"effects": named})),
            ("content", Value::Array(content(lines.into_iter().chain(listed)))),
        ];
        request(session_id, fields)
    };
    CodexMappedAsk {
        target,
        effects,
        review,
        network: None,
    }
}

fn command_ask(session_id: &str, params: &Object, target: CodexAskTarget, environment: &str) -> CodexAskMapping {
    match present(params, "kind").map(Value::as_str) {
        None | Some(Some("command" | "humanCommand")) => {}
        // Input to a running terminal, which the ask does not show: no rule about the command decides it.
        Some(Some("writeStdin")) => {
            let why = "a write to a running terminal, whose input the ask does not show";
            return refused(Some(target), why, stdin_call(params));
        }
        Some(_) => return refused(Some(target), "a command ask of a kind Orrery does not know", None),
    }
    for field in ["command", "cwd", "reason", "approvalId", "environmentId"] {
        if !optional_string(params, field) {
            return refused(
                Some(target),
                format!("a command ask whose {field} is not a string"),
                None,
            );
        }
    }
    // Orrery's checks read this machine's filesystem: a command in another of Codex's environments
    // is not one they can decide.
    if params.get("environmentId").and_then(Value::as_str) != Some(environment) {
        let why = "a command in a Codex environment other than this machine, which Orrery's checks do not read";
        return refused(Some(target), why, None);
    }
    let Some(actions) = parsed_actions(params.get("commandActions")) else {
        let why = "a command ask with parsed command actions Orrery does not know";
        return refused(Some(target), why, None);
    };
    let network = match present(params, "networkApprovalContext") {
        None => None,
        Some(network) => {
            let network = network.as_object().and_then(|network| {
                Some(PolicyCallNetwork {
                    host: said(network, "host")?.to_owned(),
                    protocol: network.get("protocol")?.as_str()?.to_owned(),
                })
            });
            if network.is_none() {
                let why = "a command ask whose network context Orrery does not know";
                return refused(Some(target), why, None);
            }
            network
        }
    };
    let command = said(params, "command");
    let cwd = said(params, "cwd");
    if command.is_none() && network.is_none() {
        return refused(Some(target), "a command ask that names no command", None);
    }
    let action_lines: Vec<String> = actions.iter().map(action_line).collect();
    let tool_call_id = said(params, "approvalId").unwrap_or(&target.item_id).to_owned();
    // Codex's own account of the ask, kept on each effect: its directory, how it reads the
    // command, and the network access it asks for alongside. None of it decides anything.
    let reason = said(params, "reason").map(str::to_owned);
    let account = EffectAccount {
        reason: reason.clone(),
        context: PolicyCallContext {
            cwd: cwd.map(str::to_owned),
            command_actions: Some(actions).filter(|actions| !actions.is_empty()),
            network: network.clone(),
            ..PolicyCallContext::default()
        },
    };
    let mut effects = Vec::new();
    if let Some(command) = command {
        // The command is the call's input, so every command rule decides it whatever its title.
        let mut input = json!({"command": command});
        if let Some(cwd) = cwd {
            input["cwd"] = json!(cwd);
        }
        let shape = EffectShape::new(command.to_owned(), "execute").input(Some(input));
        effects.push(effect(session_id, &tool_call_id, shape, &account));
    }
    // The network access is an effect of its own: a rule about the command does not decide it.
    if let Some(PolicyCallNetwork { host, protocol }) = &network {
        let shape = EffectShape::new(format!("Network access to {host} ({protocol})"), "fetch")
            .input(Some(json!({"url": format!("{protocol}://{host}")})));
        let id = match command {
            Some(_) => format!("{tool_call_id}:network"),
            None => tool_call_id,
        };
        effects.push(effect(session_id, &id, shape, &account));
    }
    let title = match (command, &network) {
        (Some(command), Some(network)) => format!("{command}, with network access to {}", network.host),
        _ => String::new(),
    };
    let reads = (!action_lines.is_empty()).then(|| format!("Codex reads it as: {}", action_lines.join("; ")));
    let lines = vec![reason, cwd.map(|cwd| format!("in {cwd}")), reads];
    let effect = effects.len() - 1;
    Ok(CodexMappedAsk {
        network: network.map(|PolicyCallNetwork { host, protocol }| CodexAskNetwork { host, protocol, effect }),
        ..mapped(session_id, target, effects, title, lines)
    })
}

/// A write to a running terminal in the neutral shape, for the record of its refusal, when Orrery
/// can read the ask: the command it types into (its input is not shown), where, and why. It is
/// `approximate` and has no input, so were it ever decided no allow and no command rule could
/// pass it: the command named is the one running, not what is typed into it.
fn stdin_call(params: &Object) -> Option<PolicyCall> {
    if !["command", "cwd", "reason"]
        .iter()
        .all(|field| optional_string(params, field))
    {
        return None;
    }
    Some(PolicyCall {
        title: format!("Input to {}", said(params, "command").unwrap_or("a running command")),
        kind: "execute".into(),
        approximate: true,
        reason: said(params, "reason").map(str::to_owned),
        context: Some(PolicyCallContext {
            stdin: true,
            cwd: said(params, "cwd").map(str::to_owned),
            ..PolicyCallContext::default()
        }),
        ..PolicyCall::default()
    })
}

enum ChangeKind<'a> {
    Add,
    Delete,
    Update { move_path: Option<&'a str> },
}

/// A change of a file change item, or `None` when Orrery cannot show it.
fn change_of(change: &Value) -> Option<(&str, ChangeKind<'_>)> {
    let change = change.as_object()?;
    let path = said(change, "path")?;
    let kind = change.get("kind")?.as_object()?;
    let kind = match kind.get("type")?.as_str()? {
        "add" => ChangeKind::Add,
        "delete" => ChangeKind::Delete,
        "update" if optional_string(kind, "move_path") => ChangeKind::Update {
            move_path: said(kind, "move_path"),
        },
        _ => return None,
    };
    Some((path, kind))
}

/// One change of a patch as the calls it makes, each with its own semantics: an edit or a
/// deletion; a move is the move itself (its rule, and the removal of both entries), the write of
/// its destination (edit rules and write protection) and the deletion of its source (delete
/// rules), as Codex's apply-patch writes the destination and then removes the original. Each
/// must hold.
fn change_effects(
    session_id: &str,
    id: &str,
    path: &str,
    kind: &ChangeKind<'_>,
    account: &EffectAccount,
) -> Vec<CodexAskEffect> {
    let one = |id: &str, title: String, kind: &'static str, locations: &[&str]| {
        effect(session_id, id, EffectShape::new(title, kind).at(locations), account)
    };
    match kind {
        ChangeKind::Delete => vec![one(id, format!("Delete {path}"), "delete", &[path])],
        ChangeKind::Update { move_path: Some(to) } => vec![
            one(id, format!("Move {path} to {to}"), "move", &[path, to]),
            one(&format!("{id}:destination"), format!("Write {to}"), "edit", &[to]),
            one(&format!("{id}:source"), format!("Delete {path}"), "delete", &[path]),
        ],
        ChangeKind::Add => vec![one(id, format!("Add {path}"), "edit", &[path])],
        ChangeKind::Update { move_path: None } => vec![one(id, format!("Edit {path}"), "edit", &[path])],
    }
}

fn file_change_ask(
    session_id: &str,
    params: &Object,
    target: CodexAskTarget,
    changes: Option<&[Value]>,
) -> CodexAskMapping {
    if !optional_string(params, "reason") || !optional_string(params, "grantRoot") {
        let why = "a file change ask whose reason or root is not a string";
        return refused(Some(target), why, None);
    }
    // A write root for the rest of the session is a standing grant: Orrery answers each change.
    if said(params, "grantRoot").is_some() {
        let why = "a file change ask for a write root for the rest of the session";
        return refused(Some(target), why, None);
    }
    // The ask itself names no file: the change it is about is the item Codex started for it.
    let changes = changes.unwrap_or_default();
    if changes.is_empty() {
        let why = "a file change ask for no change Orrery was shown";
        return refused(Some(target), why, None);
    }
    let Some(changes) = changes.iter().map(change_of).collect::<Option<Vec<_>>>() else {
        return refused(Some(target), "a file change Orrery cannot show", None);
    };
    let reason = said(params, "reason").map(str::to_owned);
    let account = EffectAccount {
        reason: reason.clone(),
        context: PolicyCallContext::default(),
    };
    let effects = changes.iter().enumerate().flat_map(|(i, (path, kind))| {
        let id = format!("{}:{i}", target.item_id);
        change_effects(session_id, &id, path, kind, &account)
    });
    let effects = effects.collect();
    let title = format!("Change {} files", changes.len());
    Ok(mapped(session_id, target, effects, title, vec![reason]))
}

/// A permissions ask grants network access, or access to whole directories, for the rest of the
/// turn. Orrery's policy decides one call at a time: an allow for one call does not authorize every
/// call such a grant covers, and checking a few paths does not show every descendant is allowed.
/// So it is declined until Orrery has policy for grants with an extent (#1159 review); the calls
/// Codex then makes one by one are each asked about as usual.
///
/// An ask Orrery can read is still kept in the neutral shape, for the record (`grant_call`).
fn permissions_ask(params: &Object, target: CodexAskTarget) -> CodexAskMapping {
    let why = "a grant for the rest of the turn, which Orrery's one-call policy cannot decide";
    refused(Some(target), why, grant_call(params))
}

/// The paths a permissions ask's profile names, in order, or `None` when it has not the shape Codex
/// 0.180.0 documents for it.
fn grant_paths(profile: &Value) -> Option<Vec<&str>> {
    let profile = profile.as_object()?;
    if let Some(network) = present(profile, "network") {
        match network.as_object()?.get("enabled")? {
            Value::Null | Value::Bool(_) => {}
            _ => return None,
        }
    }
    let Some(fs) = present(profile, "fileSystem") else {
        return Some(Vec::new());
    };
    let fs = fs.as_object()?;
    let mut paths = Vec::new();
    for list in ["read", "write"] {
        if let Some(listed) = present(fs, list) {
            for path in listed.as_array()? {
                paths.push(path.as_str()?);
            }
        }
    }
    if let Some(entries) = fs.get("entries") {
        for entry in entries.as_array()? {
            let entry = entry.as_object()?;
            if !matches!(entry.get("access")?.as_str()?, "read" | "write" | "deny") {
                return None;
            }
            let path = entry.get("path")?.as_object()?;
            match path.get("type")?.as_str()? {
                "path" => {
                    let path = path.get("path")?.as_str()?;
                    if !path.is_empty() {
                        paths.push(path);
                    }
                }
                "glob_pattern" | "special" => {}
                _ => return None,
            }
        }
    }
    Some(paths)
}

/// A permissions ask in the neutral shape, when Orrery can read it: the profile as Codex sent it
/// (its input), the paths it names, and that it is a grant for the turn. It is `approximate`, so
/// were it ever decided no allow could pass it. `None` for an ask whose shape is unknown.
fn grant_call(params: &Object) -> Option<PolicyCall> {
    params.get("cwd")?.as_str()?;
    if !optional_string(params, "reason") {
        return None;
    }
    let permissions = params.get("permissions")?;
    let mut locations: Vec<String> = Vec::new();
    for path in grant_paths(permissions)? {
        if !locations.iter().any(|named| named == path) {
            locations.push(path.to_owned());
        }
    }
    Some(PolicyCall {
        title: "Access for the rest of the turn".into(),
        kind: "other".into(),
        input: Some(json!({"permissions": permissions})),
        locations,
        approximate: true,
        reason: said(params, "reason").map(str::to_owned),
        context: Some(PolicyCallContext {
            turn_grant: true,
            cwd: said(params, "cwd").map(str::to_owned),
            ..PolicyCallContext::default()
        }),
        ..PolicyCall::default()
    })
}

/// Codex's id for the environment on the machine it runs on: every command ask the pinned Codex
/// (0.180.0) sends for a local command names it. Anything else, absent and null included, is
/// not positive evidence of this machine, whose filesystem Orrery's protected-path and rule
/// checks read, so it is not decided as one.
pub const CODEX_LOCAL_ENVIRONMENT_ID: &str = "local";

pub fn is_codex_local_environment(id: Option<&Value>) -> bool {
    id.and_then(Value::as_str) == Some(CODEX_LOCAL_ENVIRONMENT_ID)
}

/// What is wrong with a `thread/environment/connected` payload, or `None` when it names a thread and
/// an environment.
pub fn codex_environment_problem(params: &Value) -> Option<&'static str> {
    let Some(params) = params.as_object() else {
        return Some("params that are not an object");
    };
    if said(params, "threadId").is_none() {
        return Some("an environment connection without its thread");
    }
    if !params.get("environmentId").is_some_and(Value::is_string) {
        return Some("an environment connection without its id");
    }
    None
}

/// Whether a `thread/environment/connected` fences the connection: a connection of any thread
/// on it (subagent threads act under the same checks) to an environment other than `local`, or
/// a report Orrery cannot read.
pub fn codex_environment_foreign(params: &Value) -> bool {
    codex_environment_problem(params).is_some() || !is_codex_local_environment(params.get("environmentId"))
}

/// Codex's ask as the calls Orrery's policy decides, or why Orrery declines it unasked. A file change
/// ask names no file: `ctx.changes` is the file change item Codex started for it.
pub fn codex_ask_request(
    session_id: &str,
    ask: CodexPolicyAsk,
    params: &Value,
    ctx: &CodexAskContext<'_>,
) -> CodexAskMapping {
    let Some(params) = params.as_object() else {
        return refused(None, "an ask whose params are not an object", None);
    };
    if ask == CodexPolicyAsk::McpElicitation {
        return mcp_ask(session_id, params, ctx);
    }
    let Some(target) = target_of(params) else {
        return refused(None, "an ask without its thread, turn and item", None);
    };
    match ask {
        CodexPolicyAsk::CommandExecution => {
            let environment = ctx.environment.unwrap_or(CODEX_LOCAL_ENVIRONMENT_ID);
            command_ask(session_id, params, target, environment)
        }
        CodexPolicyAsk::FileChange => file_change_ask(session_id, params, target, ctx.changes),
        CodexPolicyAsk::Permissions | CodexPolicyAsk::McpElicitation => permissions_ask(params, target),
    }
}

/// Codex's mark on an elicitation that asks to run an MCP tool call, not for a server's own form.
pub const CODEX_MCP_TOOL_CALL_ASK: &str = "mcp_tool_call";

/// An MCP tool call Codex asks about (#1163), decided as the ACP route decides one: Orrery's
/// policy for `<server>: <tool>`, of kind `other`. The elicitation names no item, so it is
/// matched to the call Codex started in the same turn for the same server, tool and arguments,
/// and those are what is decided: a server Orrery did not configure, an ask for no started call,
/// and anything else elicited (a server's own form or URL, a non-goal) are declined, as is an ask
/// that matches several running calls (identical ones in flight) or a call already asked about.
/// The session binds the decision to the matched call and accepts only while it still runs.
fn mcp_ask(session_id: &str, params: &Object, ctx: &CodexAskContext<'_>) -> CodexAskMapping {
    let text = |name: &str| params.get(name).and_then(Value::as_str);
    let (Some(thread_id), Some(turn_id), Some(server)) = (text("threadId"), text("turnId"), text("serverName")) else {
        return refused(None, "an MCP ask without its thread, turn and server", None);
    };
    let meta = params.get("_meta").and_then(Value::as_object);
    let Some(meta) = meta.filter(|meta| {
        text("mode") == Some("form")
            && meta.get("codex_approval_kind").and_then(Value::as_str) == Some(CODEX_MCP_TOOL_CALL_ASK)
    }) else {
        return refused(None, "an MCP elicitation that is not a tool call ask", None);
    };
    if !ctx.mcp_servers.is_some_and(|servers| servers.contains(server)) {
        return refused(None, "an MCP ask from a server Orrery did not configure", None);
    }
    let Some(tool) = said(meta, "tool_name") else {
        return refused(None, "an MCP ask without its tool", None);
    };
    let args = meta.get("tool_params").unwrap_or(&Value::Null);
    let mut matches = ctx.mcp_calls.iter().filter(|call| {
        call.turn_id == turn_id
            && call.server == server
            && call.tool == tool
            && call.arguments.as_ref().unwrap_or(&Value::Null) == args
    });
    let Some(call) = matches.next() else {
        return refused(None, "an MCP ask for no call Codex started in this turn", None);
    };
    // Identical calls in flight: the ask names no item, so which one it is about is unknown.
    if matches.next().is_some() {
        return refused(None, "an MCP ask that matches more than one running call", None);
    }
    // One decision per call: a second ask for a call already asked about is not attributed to it.
    if call.asked {
        return refused(None, "a second MCP ask for one call", None);
    }
    let target = CodexAskTarget {
        thread_id: thread_id.to_owned(),
        turn_id: call.turn_id.clone(),
        item_id: call.item_id.clone(),
    };
    let title = format!("{}: {}", call.server, call.tool);
    let description = said(meta, "tool_description").map(str::to_owned);
    // Titled `server: tool`, but decided as a claim (#1021, #1155 review): the server is one Orrery
    // configured (checked above), yet the tool's name, arguments and description are Codex's
    // account, which Orrery cannot bind to what the server will do. So no allow of any kind decides
    // it (a typed or default allow included), while a deny or ask written for `server: tool` still
    // applies, and the call is asked each time unless something denies it.
    let shape = EffectShape {
        mcp_claim: Some(McpToolClaim {
            source: McpToolClaimSource::CodexAppServerElicitation,
            identity: Some(McpToolIdentity {
                server: call.server.clone(),
                tool: call.tool.clone(),
            }),
        }),
        ..EffectShape::new(title.clone(), "other")
            .input(call.arguments.clone())
            .at(&[])
    };
    let account = EffectAccount {
        reason: None,
        context: PolicyCallContext {
            mcp: Some(PolicyCallMcp {
                server: call.server.clone(),
                tool: call.tool.clone(),
                description: description.clone(),
                server_configured: true,
            }),
            ..PolicyCallContext::default()
        },
    };
    let only = effect(session_id, &call.item_id, shape, &account);
    Ok(mapped(session_id, target, vec![only], title, vec![description]))
}

/// The response to `ask` for `outcome`: only ever a one-time decision. A permissions ask is
/// never granted (see `permissions_ask`): it gets nothing, for this turn.
pub fn codex_ask_response(ask: CodexPolicyAsk, outcome: CodexAskOutcome) -> Value {
    match ask {
        CodexPolicyAsk::Permissions => json!({"permissions": {}, "scope": "turn"}),
        // No content and no `_meta`: nothing Codex would remember for the next call.
        CodexPolicyAsk::McpElicitation => json!({"action": outcome.as_str(), "content": null, "_meta": null}),
        CodexPolicyAsk::CommandExecution | CodexPolicyAsk::FileChange => json!({"decision": outcome.as_str()}),
    }
}

/// An argv vector as one shell-readable line: each word quoted only when it needs it.
pub fn codex_command_line(argv: &[String]) -> String {
    let plain = |word: &str| {
        !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b))
    };
    let words: Vec<String> = argv
        .iter()
        .map(|word| {
            if plain(word) {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', r"'\''"))
            }
        })
        .collect();
    words.join(" ")
}

/// The permission Orrery decides before a sandboxed command step runs (#1180): an execute call
/// titled with the command line, as an agent's own command would be, offering one-time choices only.
pub fn codex_command_step_request(
    session_id: &str,
    tool_call_id: &str,
    argv: &[String],
    cwd: &str,
) -> RequestPermissionRequest {
    let fields = [
        ("toolCallId", json!(tool_call_id)),
        ("title", json!(codex_command_line(argv))),
        ("kind", json!("execute")),
        ("rawInput", json!({"command": argv, "cwd": cwd})),
    ];
    request(session_id, fields)
}

#[cfg(test)]
mod tests;
