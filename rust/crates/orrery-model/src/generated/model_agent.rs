//! Generated from packages/core/src/model/agent.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::model_agent_own_memory::AgentOwnMemoryMode;
use super::model_capabilities::AuthorityCapabilityScope;
use super::model_secrets::EnvValue;
use super::model_tool_telemetry::AgentDiagnostics;

pub const LOCAL_HOST_ID: &str = "local";

/// Longest criterion a judged rule may carry, in characters.
pub const JUDGED_CRITERION_MAX: i64 = 2_048;

/// Longest host name a judged network rule may list (DNS's own limit).
pub const JUDGED_NETWORK_HOST_MAX: i64 = 253;

/// What an advice-only judged rule is about (#1151, #1152, experimental advice kinds): the judge is
/// asked for a recommendation on that kind of ask, shown to the person or recorded in the run, and
/// never allows, answers or blocks anything. Its `match` is empty.
///
/// - `outsidePaths`: an agent's ask to reach a path outside the workspace;
/// - `plans`: an agent's plan, put to a person for approval, beside the step's task;
/// - `elicitations`: a form or sign-in page an MCP server asks a person for;
/// - `incomingPrompts`: a prompt a run received from elsewhere (delegation, Orrery's ACP facade).
pub const JUDGED_ADVICE_KINDS: &[&str] = &["outsidePaths", "plans", "elicitations", "incomingPrompts"];

/// The type of [`JUDGED_ADVICE_CLASSES`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JudgedAdviceClasses {
    pub outside_paths: &'static str,
    pub plans: &'static str,
    pub elicitations: &'static str,
    pub incoming_prompts: &'static str,
}

/// The judge class (and so wire format and disclosure grant) for each advice kind.
pub const JUDGED_ADVICE_CLASSES: JudgedAdviceClasses = JudgedAdviceClasses {
    outside_paths: "outsidePath",
    plans: "plan",
    elicitations: "elicitation",
    incoming_prompts: "prompt",
};

/// Why a policy with `command` rules refuses `default: allow` and any allow that can match a
/// shell command (#702 review). Set `default: ask` (or leave it unset), and give an allow rule a
/// `kind` other than `execute`.
pub const COMMAND_POLICY_PERMISSIVE: &str = "a policy with command rules cannot also allow shell commands: set default to ask (or leave it unset) and give each allow rule a kind other than execute, so every command not denied is asked";

/// Why a `command` rule cannot `allow` (#702 review). Shell words are display text, not what
/// runs: the program a word names, the working directory, an alias, an npm script or a
/// config file decide what a command does, and Orrery attests none of them while the agent runs
/// the command in its own process. So a word match is a hint that can refuse or ask, never
/// proof for an automatic yes. An allow waits for an executor Orrery runs itself (#703).
pub const COMMAND_ALLOW_REFUSED: &str = "a command rule can deny or ask, not allow: Orrery cannot prove what a command will run from its words, so it asks each time";

/// The sidecar's filename, beside `orrery.config.yaml`. JSON rather than YAML because
/// `@orrery/agents`, which owns the reading and writing, depends on `@orrery/core` and the ACP
/// SDK and nothing else; a format is not worth a dependency edge. See ADR 0009.
pub const PERMISSION_POLICY_FILENAME: &str = "orrery.permissions.json";

/// Its name before the rename to Orrery: moved to the new one once, at start; never read or written.
pub const LEGACY_PERMISSION_POLICY_FILENAME: &str = "orca.permissions.json";

/// The kinds a saved judged rule may name (#701, first rollout): the known read-only operations
/// the judged lane can open for. A rule for any other kind could never allow anything, so the
/// app is refused one rather than told it was saved; a later stage that verifies effects widens
/// this together with the lane (`plain-language-rules.md`, section 3).
pub const SAVED_JUDGED_KINDS: &[&str] = &["read", "search"];

/// Longest `titlePattern` a saved judged rule may carry, in characters (#701 review).
pub const SAVED_TITLE_PATTERN_MAX: i64 = 256;

/// The longest lifetime a client may ask an "always" answer to carry (#702), so a typo in a
/// duration cannot quietly become a grant nobody will remember. "Until removed" is a separate,
/// explicit choice: leave the duration out.
pub const MAX_PERMISSION_RULE_LIFETIME_MS: i64 = 7_776_000_000;

/// The sidecar version a document with any timed rule is written as (#702).
///
/// Releases 0.7.0 and 0.7.1 read version 1 and strip keys they do not know, so a timed allow
/// in a version 1 file would be read there as a grant with no end. Those releases refuse any
/// other version instead: their session skips the file and turns every later `allow` into an
/// `ask`, their writers refuse to append to it or replace it, and their Config surface refuses
/// to edit it. So a lifetime moves the whole file across that boundary, and an older binary
/// reopening the workspace asks rather than grants. Version 2 is not used because the inactive
/// typed scoped-rule envelope (`typed-sidecar.ts` in `@orrery/agents`) already names it.
pub const PERMISSION_LIFETIME_VERSION: i64 = 3;

/// The sidecar version a document holding any saved judged rule is written as (#701). Every
/// earlier reader refuses it rather than dropping `judge`: 0.7.x refuses anything but version
/// 1, and a version-3 reader refuses the row (no `decision`). Either way the file is skipped
/// and every later `allow` becomes `ask`, never a judged rule read as a plain allow.
pub const PERMISSION_JUDGED_VERSION: i64 = 4;

/// The one name that no agent can have. What is kept for each agent, such as its saved rules, is an
/// object keyed by the agent's id, and there this name is no key like another: reading such an object
/// drops it, and setting it makes no entry. A deny saved for that agent would be lost without a word.
pub const RESERVED_AGENT_ID: &str = "__proto__";

/// What runs a step for an agent. `acp` (the default) spawns `command` on the agent's host and
/// speaks ACP to it. `orrery-daemon` (#883) delegates the step to another Orrery daemon instead: it
/// reaches the daemon named by `profile` (one of the config's `remotes`) over that profile's SSH
/// tunnel and runs `workflow` there, so the work is the remote daemon's own run, in its own run
/// list. `command`, `args`, `env` and `mcpServers` do not apply to it.
pub const DAEMON_AGENT_TYPE: &str = "orrery-daemon";

/// The executable a `driver: claude-agent-sdk` agent runs when its `command` is left out.
pub const CLAUDE_SDK_DEFAULT_COMMAND: &str = "claude";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshHost {
    pub id: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<i64>,
    pub identity_file: Option<String>,
    /// Extra `ssh` CLI arguments, e.g. \["-o", "ProxyJump=bastion"].
    pub ssh_args: Vec<String>,
    /// Path to the ssh binary.
    pub ssh_binary: String,
    /// Shell used to run the remote agent command (login shell so PATH/nvm etc. resolve).
    pub remote_shell: String,
    /// Root directory on the remote machine under which workspaces live.
    pub workspace_root: Option<String>,
    pub connect_timeout_ms: i64,
    /// At most this many agent sessions open on this host at once (#873). Absent means
    /// unlimited, which is the default: nothing is derived from the machine.
    pub max_sessions: Option<i64>,
}

impl Serialize for SshHost {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("type", "ssh")?;
        map.serialize_entry("host", &self.host)?;
        if let Some(value) = &self.user {
            map.serialize_entry("user", value)?;
        }
        if let Some(value) = &self.port {
            map.serialize_entry("port", value)?;
        }
        if let Some(value) = &self.identity_file {
            map.serialize_entry("identityFile", value)?;
        }
        map.serialize_entry("sshArgs", &self.ssh_args)?;
        map.serialize_entry("sshBinary", &self.ssh_binary)?;
        map.serialize_entry("remoteShell", &self.remote_shell)?;
        if let Some(value) = &self.workspace_root {
            map.serialize_entry("workspaceRoot", value)?;
        }
        map.serialize_entry("connectTimeoutMs", &self.connect_timeout_ms)?;
        if let Some(value) = &self.max_sessions {
            map.serialize_entry("maxSessions", value)?;
        }
        map.end()
    }
}

impl SshHost {
    pub const TYPE: &'static str = "ssh";
}

impl SshHost {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, host: String) -> Self {
        Self {
            id,
            host,
            user: None,
            port: None,
            identity_file: None,
            ssh_args: Vec::new(),
            ssh_binary: "ssh".to_owned(),
            remote_shell: "bash -lc".to_owned(),
            workspace_root: None,
            connect_timeout_ms: 20000,
            max_sessions: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalHost {
    pub id: String,
    pub workspace_root: Option<String>,
    /// At most this many agent sessions open on this host at once (#873). Absent means
    /// unlimited, which is the default: nothing is derived from the machine.
    pub max_sessions: Option<i64>,
}

impl Serialize for LocalHost {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("type", "local")?;
        if let Some(value) = &self.workspace_root {
            map.serialize_entry("workspaceRoot", value)?;
        }
        if let Some(value) = &self.max_sessions {
            map.serialize_entry("maxSessions", value)?;
        }
        map.end()
    }
}

impl LocalHost {
    pub const TYPE: &'static str = "local";
}

impl LocalHost {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            id,
            workspace_root: None,
            max_sessions: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HostSpec {
    Local(LocalHost),
    Ssh(SshHost),
}

impl<'de> Deserialize<'de> for HostSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("local") => types::read(value).map(Self::Local),
            Some("ssh") => types::read(value).map(Self::Ssh),
            _ => Err(types::unknown_tag("HostSpec", "type", &value)),
        }
    }
}

impl HostSpec {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::Local(_) => "local",
            Self::Ssh(_) => "ssh",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Local(inner) => &inner.id,
            Self::Ssh(inner) => &inner.id,
        }
    }

    pub fn workspace_root(&self) -> Option<&str> {
        match self {
            Self::Local(inner) => inner.workspace_root.as_deref(),
            Self::Ssh(inner) => inner.workspace_root.as_deref(),
        }
    }

    pub fn max_sessions(&self) -> Option<i64> {
        match self {
            Self::Local(inner) => inner.max_sessions,
            Self::Ssh(inner) => inner.max_sessions,
        }
    }
}

impl From<LocalHost> for HostSpec {
    fn from(value: LocalHost) -> Self {
        Self::Local(value)
    }
}

impl From<SshHost> for HostSpec {
    fn from(value: SshHost) -> Self {
        Self::Ssh(value)
    }
}

/// Another Orrery daemon this one may delegate steps to (#883), as the config's `remotes\[]`. The
/// connection fields are the desktop app's SSH profile fields (#874): typed fields only, no
/// free-form ssh options and no ssh config file. They are checked against the shared
/// `ConnectionProfileSchema` (`@orrery/protocol/remote-access`) when the daemon loads the config,
/// which stays their one definition; here they are only typed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteHop {
    /// `user@host` or `host`.
    pub destination: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_port: Option<i64>,
    /// A private key file, as an absolute path. Absent: the keys the SSH agent offers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
}

impl RemoteHop {
    /// The fields without a default. The others have theirs.
    pub fn new(destination: String) -> Self {
        Self {
            destination,
            ssh_port: None,
            identity_file: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteDaemonSpec {
    /// `user@host` or `host`.
    pub destination: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_port: Option<i64>,
    /// A private key file, as an absolute path. Absent: the keys the SSH agent offers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jump: Option<RemoteHop>,
    /// The daemon's port on the remote loopback. Default 6722.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_port: Option<i64>,
    /// The server's Orrery CLI, a command name or an absolute path. Omitted: `orrery`, as configs
    /// before 0.8.1 meant it; desktop installs provide `orrery`, so name it (#1207).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_command: Option<String>,
    /// The remote daemon's workspace config, as an absolute path on the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_config: Option<String>,
    /// The file holding the bearer credential the remote daemon issued for this daemon
    /// (`orrery auth issue … --json` there), relative to the config file. Default
    /// `auth/remotes/\<id>.token` beside the config. It is read at each session open, never logged,
    /// and must not be readable by other users.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_file: Option<String>,
    /// Bound to a node on this computer's tailnet (#1229, experimental flag `tailnet-hosts`): ssh
    /// dials that node's current Tailscale address, looked up from its stable node ID at each
    /// connect, instead of `destination`'s host (whose user is still used). A node that is gone,
    /// replaced or offline fails closed; it never falls back to the typed host. `name` is the
    /// MagicDNS name it had when bound, kept only to explain a refusal (default: `destination`'s
    /// host). Never with `jump`. Binding a remote, or binding it to another node, changes its
    /// route, so it is enrolled again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<RemoteDaemonSpecTailnet>,
}

impl RemoteDaemonSpec {
    /// The fields without a default. The others have theirs.
    pub fn new(destination: String, id: String) -> Self {
        Self {
            destination,
            ssh_port: None,
            identity_file: None,
            id,
            name: None,
            jump: None,
            remote_port: None,
            server_command: None,
            server_config: None,
            credential_file: None,
            tailnet: None,
        }
    }
}

/// A named group of `remotes\[]` that `type: orrery-daemon` agents can target with `pool:` instead
/// of one `profile:` (#1237, experimental flag `tailnet-hosts`), so adding a daemon host adds
/// capacity without rewiring agents. Each member is a `remotes\[].id`, enrolled as usual.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePoolSpec {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The `remotes\[].id` of each member, in the order they are tried.
    pub remotes: Vec<String>,
    /// Members being drained before they leave the pool: each a `remotes` entry here. A
    /// draining member is given no new step; a step already bound to it (running, or a retry
    /// its delegation receipt sends back there) still goes to it, so it can finish. Kept as a
    /// list beside `remotes` rather than a member object so `remotes` stays plain ids.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draining: Option<Vec<String>>,
}

impl RemotePoolSpec {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, remotes: Vec<String>) -> Self {
        Self {
            id,
            name: None,
            remotes,
            draining: None,
        }
    }
}

orrery_schema::string_enum! {
    /// ACP tool kinds, mirrored here so policies do not depend on the SDK types.
    pub enum ToolKind {
        Read = "read",
        Edit = "edit",
        Delete = "delete",
        Move = "move",
        Search = "search",
        Execute = "execute",
        Think = "think",
        Fetch = "fetch",
        SwitchMode = "switch_mode",
        Other = "other",
    }
}

orrery_schema::string_enum! {
    pub enum PermissionDecision {
        Allow = "allow",
        Deny = "deny",
        Ask = "ask",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub r#match: PermissionRuleMatch,
    pub decision: PermissionDecision,
}

/// A judged rule's `judge`: the criterion, trimmed and bounded (#702).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeCriterion {
    pub criterion: String,
}

/// The relayed MCP tool a judged rule is about (#701 experimental `mcpCalls` class): the server and
/// tool as Orrery's relay names them, matched as exact identifiers rather than through the display
/// title, and the top-level argument names the judge may see. Arguments not listed are never sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgedMcpTool {
    pub server: String,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Vec<String>>,
}

impl JudgedMcpTool {
    /// The fields without a default. The others have theirs.
    pub fn new(server: String, tool: String) -> Self {
        Self {
            server,
            tool,
            arguments: None,
        }
    }
}

/// The network access a judged rule is about (#1184 / #1150, experimental `networkHosts` class): one host an agent
/// asks to reach, as Orrery's own facts about the ask (host and protocol), never a URL path or the command around it.
/// `hosts`, when given, is an exact allow-list of host names the judge may be asked about at all; a host outside
/// it is never sent. A covered verdict allows that one access once, never a standing host grant.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgedNetwork {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hosts: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgedPermissionRule {
    pub r#match: PermissionRuleMatch,
    pub judge: JudgeCriterion,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<JudgedMcpTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<JudgedNetwork>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice: Option<JudgedPermissionRuleAdvice>,
}

impl JudgedPermissionRule {
    /// The fields without a default. The others have theirs.
    pub fn new(r#match: PermissionRuleMatch, judge: JudgeCriterion) -> Self {
        Self {
            r#match,
            judge,
            mcp: None,
            network: None,
            advice: None,
        }
    }
}

/// A configured rule as the config parses it: a typed rule that names no `judge`, or a judged
/// rule that names no `decision`. A rule with both is refused rather than read as either.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ConfiguredPermissionRule {
    Decision(ConfiguredPermissionRuleDecision),
    JudgedPermissionRule(JudgedPermissionRule),
}

impl<'de> Deserialize<'de> for ConfiguredPermissionRule {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["match", "decision", "judge"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Decision(inner));
        }
        if types::only(&value, &["match", "judge", "mcp", "network", "advice"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::JudgedPermissionRule(inner));
        }
        Err(types::no_variant("ConfiguredPermissionRule"))
    }
}

impl From<ConfiguredPermissionRuleDecision> for ConfiguredPermissionRule {
    fn from(value: ConfiguredPermissionRuleDecision) -> Self {
        Self::Decision(value)
    }
}

impl From<JudgedPermissionRule> for ConfiguredPermissionRule {
    fn from(value: JudgedPermissionRule) -> Self {
        Self::JudgedPermissionRule(value)
    }
}

/// Governs `session/request_permission` calls from an agent. "ask" is routed to
/// the HumanInputPort (or, in ACP-facade mode, forwarded to the upstream client).
///
/// This is the *configured* half and nothing else: `rules` is exactly what the file says, in
/// the order the file says it. `DEFAULT_PERMISSION_POLICY`'s rules are **not** folded in here
/// (#140) — they are the last layer, appended by `effectivePermissionPolicy`, so that a
/// sidecar `deny` still outranks a default `allow`. Injecting them here also meant anything
/// that re-serialises a parsed `AgentSpec` (`orrery demo`'s generated config, `config.get`'s
/// per-rule provenance) reported rules nobody had written as if they had been.
///
/// **`default` stays optional through parsing, and that absence is load-bearing.** It is the
/// difference between "nobody said" and "somebody said `ask`", which decides whether the
/// default rules apply at all. Resolving it to `"ask"` here would erase the distinction at
/// the only moment it is still knowable, so it is resolved at evaluation instead, by
/// `effectivePermissionPolicy`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<PermissionDecision>,
    pub rules: Vec<ConfiguredPermissionRule>,
}

/// A rule Orrery wrote itself, in answer to one permission request. The two extra fields are
/// provenance for whoever reads the diff; `decidePermission` ignores them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedPermissionRule {
    pub r#match: PermissionRuleMatch,
    pub decision: PermissionDecision,
    /// ISO-8601 instant the rule was written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    /// The tool call title that was answered "always", verbatim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_for: Option<String>,
    /// ISO-8601 instant after which the rule stops deciding anything (#702). Absent means the
    /// rule stands until somebody removes it. An expired rule stays in the file, so the diff
    /// still says what was granted and for how long; the evaluator just skips it, and the
    /// sidecar is read per ask, so the first ask after the instant is decided without it.
    /// A value that is not an instant is refused at parse rather than read as "forever".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl RecordedPermissionRule {
    /// The fields without a default. The others have theirs.
    pub fn new(r#match: PermissionRuleMatch, decision: PermissionDecision) -> Self {
        Self {
            r#match,
            decision,
            added_at: None,
            granted_for: None,
            expires_at: None,
        }
    }
}

/// A judged rule saved in the sidecar (#701): `match` and `judge` as in the config, with
/// provenance. Unlike a hand-written one it must name a kind, and one of `SAVED_JUDGED_KINDS`,
/// so the app can never write a match-everything judged rule; and it may carry a lifetime.
/// A row with both a `decision` and a `judge` is refused rather than read as either.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarJudgedPermissionRule {
    pub r#match: PermissionRuleMatch,
    pub judge: JudgeCriterion,
    /// ISO-8601 instant the rule was saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    /// As on a typed rule: when it stops deciding. Absent: until removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl SidecarJudgedPermissionRule {
    /// The fields without a default. The others have theirs.
    pub fn new(r#match: PermissionRuleMatch, judge: JudgeCriterion) -> Self {
        Self {
            r#match,
            judge,
            added_at: None,
            expires_at: None,
        }
    }
}

/// One row of a sidecar's rule list: a typed grant, or a saved judged rule (#701). The typed
/// branch refuses a `judge` so that a row carrying both is not read as a typed rule with the
/// criterion stripped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SidecarPermissionRule {
    GrantedFor(SidecarPermissionRuleGrantedFor),
    SidecarJudgedPermissionRule(SidecarJudgedPermissionRule),
}

impl<'de> Deserialize<'de> for SidecarPermissionRule {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(
            &value,
            &["match", "decision", "addedAt", "grantedFor", "expiresAt", "judge"],
        ) && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::GrantedFor(inner));
        }
        if types::only(
            &value,
            &[
                "match",
                "judge",
                "decision",
                "mcp",
                "network",
                "advice",
                "addedAt",
                "expiresAt",
            ],
        ) && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::SidecarJudgedPermissionRule(inner));
        }
        Err(types::no_variant("SidecarPermissionRule"))
    }
}

impl From<SidecarPermissionRuleGrantedFor> for SidecarPermissionRule {
    fn from(value: SidecarPermissionRuleGrantedFor) -> Self {
        Self::GrantedFor(value)
    }
}

impl From<SidecarJudgedPermissionRule> for SidecarPermissionRule {
    fn from(value: SidecarJudgedPermissionRule) -> Self {
        Self::SidecarJudgedPermissionRule(value)
    }
}

/// The sidecar document, keyed by agent id. `RESERVED_AGENT_ID` is looked for before the record is
/// read, which would drop it: a file with rules under that name is refused, so that every later
/// `allow` becomes an `ask`, and no writer leaves those rules out of what it writes.
///
/// There is deliberately no `default` here. A layer can only ever add rules: answering one
/// prompt with "always" never changes what happens to every *other* request, and leaving the
/// field out means the configured `default` is unambiguously the one that applies. The same
/// document shape is therefore valid at any scope, which is how a user-scoped file can later
/// layer *under* the workspace one without this schema changing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPolicyDocument {
    pub version: i64,
    pub agents: IndexMap<String, PermissionPolicyDocumentAgents>,
}

impl Default for PermissionPolicyDocument {
    fn default() -> Self {
        Self {
            version: 1,
            agents: IndexMap::new(),
        }
    }
}

/// The same document, for a writer rather than a reader: it *refuses* a `default` instead of
/// ignoring one.
///
/// `PermissionPolicyFileSchema` above has no `default` field, and zod strips keys it does not
/// know, so reading a sidecar that somehow grew one is silently tolerant - which is the right
/// reading behaviour, because a stripped key changes nothing about how the policy evaluates.
/// Writing is the other case. `config.set` on the `permissions` document (#266) takes a whole
/// document from a client, and a client that sent a `default` meant it: accepting the write
/// and dropping the field would report success for an edit that did nothing. Naming the key
/// and rejecting it says what ADR 0009 decided, at the moment somebody tries the opposite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritablePermissionPolicyFile {
    pub version: i64,
    pub agents: IndexMap<String, PermissionPolicyDocumentAgents>,
}

impl Default for WritablePermissionPolicyFile {
    fn default() -> Self {
        Self {
            version: 1,
            agents: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Literal values, or `{ secret: \<id> }` references read on the agent's host at session open (#336).
    pub env: IndexMap<String, EnvValue>,
}

impl McpServerConfig {
    /// The fields without a default. The others have theirs.
    pub fn new(name: String, command: String) -> Self {
        Self {
            name,
            command,
            args: Vec::new(),
            env: IndexMap::new(),
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentType {
        Acp = "acp",
        OrreryDaemon = "orrery-daemon",
    }
}

orrery_schema::string_enum! {
    /// How Orrery drives a process agent (#1118). `acp` (the default, and the meaning of leaving it
    /// out) speaks ACP to `command`. `claude-agent-sdk` runs Claude through the Claude Agent SDK
    /// instead, against the person's own installed, unmodified `claude` (`command`, `claude` on PATH
    /// when left out) and the login they made with `claude auth login`: Orrery offers no login and
    /// never reads Claude's credentials (#1153). `codex-app-server` starts the person's installed Codex
    /// CLI as `codex app-server` and speaks its protocol (#1154). Both are experimental and off by
    /// default: each needs its `experimental:` opt-in.
    pub enum AgentDriver {
        Acp = "acp",
        ClaudeAgentSdk = "claude-agent-sdk",
        CodexAppServer = "codex-app-server",
    }
}

/// The rules of Claude Code's command sandbox for one agent on the Claude Agent SDK route
/// (#1136). Giving them turns the sandbox on, as `sandbox: on` does, with these on top:
///
/// - `writePaths`: directories sandboxed commands may write beside the workspace (and the
/// session's `additionalDirectories`), which are all they may write when left out. A path that
/// is or holds one of Orrery's protected paths (its config, its store, its credentials) is
/// refused when the session opens, as is any on an SSH host, where Orrery cannot check it.
/// - `network.allowedDomains`: the only hosts sandboxed commands may reach. Every other host is
/// refused, and nobody is asked (Claude Code's strict allowlist): a host a person allowed
/// would stay allowed for the rest of the Claude session, out of Orrery's reach if its policy
/// changed, so interactive host grants are held on this route until their lifecycle is
/// decided (#1150).
/// - `network.allowUnixSockets`: Unix sockets sandboxed commands may connect to. macOS only:
/// Linux's sandbox cannot tell sockets apart by path and keeps every one closed.
///
/// Commands are still asked about as before (`autoAllowBashIfSandboxed` stays off), and none may
/// leave the sandbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeSandboxRules {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<ClaudeSandboxRulesNetwork>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpec {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub r#type: AgentType,
    /// Executable (resolved on the host). Required for an `acp` agent; an `orrery-daemon` agent has
    /// no process of its own and leaves it out.
    pub command: String,
    /// `orrery-daemon` only: the `remotes\[].id` whose daemon runs this agent's steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// `orrery-daemon` only, instead of `profile`: the `pools\[].id` whose members run this agent's
    /// steps (#1237, experimental flag `tailnet-hosts`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// `orrery-daemon` only: the workflow the remote daemon runs for each step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// `orrery-daemon` only: the remote workflow variable the step's task text is passed in.
    /// Default `prompt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_var: Option<String>,
    /// `orrery-daemon` only: a fully qualified git branch or tag (`refs/heads/…`, `refs/tags/…`)
    /// the remote run works from. The remote daemon fetches it from its workspace's fetch remote
    /// into the run's own checkout (an `isolateRoots` git-worktree workspace) when its
    /// administrator allows the ref (`workspace.allowedRefs`), and refuses the step otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    pub args: Vec<String>,
    /// Literal values, or `{ secret: \<id> }` references read on the agent's host at spawn (#336).
    pub env: IndexMap<String, EnvValue>,
    pub host_id: String,
    /// Roles this agent can fill (e.g. "planner", "builder", "reviewer").
    pub roles: Vec<String>,
    /// Absent means no configured rules and no chosen fallthrough, which is what opts the agent
    /// in to `DEFAULT_PERMISSION_POLICY`: reads, searches and file changes inside the run's own
    /// workspace, and `ask` for everything else. The default is `{ rules: \[] }` and *not*
    /// `{ default: "ask", rules: \[] }` — those two are different policies now, and the second
    /// one opts out. It is all layered at evaluation time, not here; see
    /// `effectivePermissionPolicy`.
    pub permissions: PermissionPolicy,
    /// How Orrery drives this agent's process (#1118): `acp` when left out. See `AgentDriverSchema`.
    /// Only for `type: acp`.
    ///
    /// `codex-app-server` (#1154, experimental and off by default): `command` then names the
    /// user's installed Codex CLI (`codex`, or a path to it), which Orrery starts as
    /// `codex app-server` on the user's own `codex login` and `CODEX_HOME`, with no sign-in of
    /// Orrery's own. Refused on any host but Orrery's own (#1166) and together with `nativeToolHook`
    /// (#1161). Together with `codexExecGate: experimental` it is the exec gate route (#1171),
    /// refused at the session factory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<AgentDriver>,
    /// Whether Orrery installs its pre-tool hook in this agent (#704, #705), so that
    /// `permissions` decides every tool call it hooks and not only the ones the agent asks
    /// about. **Experimental and not guard-qualified**: off by default, with no agent qualified
    /// by the #706 support matrix; what it covers, and what stays outside, is in
    /// `docs/agent-hook-coverage.md`. Turning it on takes the explicit `experimental`, which
    /// acknowledges that. `on` is kept for a guard-qualified hook, which no agent has yet: Orrery
    /// refuses a session with `on`, so a config that set it before the hook shipped stays
    /// inactive (#704 review). `experimental` installs it in an agent that takes one, today the
    /// Claude and Codex ACP adapters on
    /// the daemon's own host, with an adapter and runtime pair and on a platform Orrery's
    /// acceptance tests cover (`CLAUDE_HOOK_VERIFIED_PAIRS`, `CODEX_HOOK_VERIFIED_PAIRS`,
    /// `*_HOOK_VERIFIED_PLATFORMS`; the runtime's image is hashed from the process the session
    /// actually runs). Anywhere else (an SSH host, another adapter, an untested version,
    /// runtime or platform, a Codex that does not list the hook as trusted) Orrery refuses the
    /// session before giving it work, rather than run it unguarded. `off`, the meaning of
    /// leaving it out, sends no hook, so calls the agent allows by its own settings or
    /// remembered grants never reach Orrery. See `docs/agent-hook-coverage.md`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_tool_hook: Option<AgentSpecNativeToolHook>,
    /// Whether Codex runs every command, patch and file request through Orrery's gate in its
    /// executor path, into an executor in namespaces Orrery makes and checks (#1026), with nothing
    /// to fall back to. **Experimental, and refused for now**: Orrery checks the layout (its own
    /// files outside every directory the agent may write), the host and the closed executor,
    /// and refuses every session that asks for it with the reasons, since the route is not
    /// wired into sessions yet. Never together with `nativeToolHook`. Off when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_exec_gate: Option<AgentSpecCodexExecGate>,
    /// Claude Code settings for an agent that is the Claude ACP adapter (#1134), passed to
    /// Claude Code through `session/new`'s `_meta.claudeCode.options`. Left out, Claude Code
    /// loads every settings source and runs commands unsandboxed, as before. Orrery refuses the
    /// session when the agent turns out not to be the Claude adapter, rather than drop them.
    /// With `driver: claude-agent-sdk` Orrery passes them to Claude Code itself, and a
    /// `settingSources` left out loads none (#1126).
    ///
    /// - `settingSources`: which of Claude Code's own settings files it loads: `user`
    /// (`~/.claude/settings.json`), `project` (the checkout's `.claude/settings.json`) and
    /// `local` (`.claude/settings.local.json`). `\[]` loads none of them, so a checkout cannot
    /// add hooks, MCP servers or allow rules Orrery did not choose. Leaving out `project` also
    /// leaves out CLAUDE.md. Leaving out `project` or `local` turns bypass mode off too, since
    /// the adapter still reads the checkout's initial mode.
    /// - `sandbox: on`: Bash commands run in Claude Code's OS sandbox, or the session fails to
    /// start; no command may leave it, Orrery's private paths and the whole store are kept from
    /// its writes, and every command is still asked about as before. It needs
    /// `settingSources: \[]`, since Claude Code merges sandbox exceptions from every settings
    /// file it loads. With `driver: claude-agent-sdk` it may instead be the sandbox's rules for
    /// this agent (#1136), which turn it on: `writePaths` the sandbox may write beside the
    /// workspace, and `network` (`allowedDomains`, `allowUnixSockets`); see
    /// `ClaudeSandboxRulesSchema`.
    /// - `modelFallbackOffer` (`driver: claude-agent-sdk` only, #1135): whether Claude Code's
    /// offer to retry a flagged turn on another model is put to a person. `on` shows each
    /// eligible offer; `off` shows none, and a flagged turn ends with the refusal. Left out it
    /// is off, and the first eligible offer asks a person once whether to turn offers on; Orrery
    /// remembers that answer in its store, and setting it here overrides the answer.
    /// - `maxTurns`, `maxBudgetUsd` (`driver: claude-agent-sdk` only, #1138): hard caps that
    /// Claude Code enforces itself in each session Orrery opens for this agent. `maxTurns` is
    /// the most model turns (a model response and its tool calls) one prompt may take;
    /// `maxBudgetUsd` ends the turn once Claude Code's running estimate of its spend, in US
    /// dollars, has passed it: a stop, not a ceiling, since the call that crosses it is spent
    /// in full, and an estimate, not an invoice limit. A cap
    /// hit ends the step with `AGENT_CAP_REACHED`, the cap and the usage so far. With
    /// `sessionMode: per-step` a session is one step; with `per-run` the budget spans the
    /// steps that share the session. A step's `limits` can lower them for that step.
    /// - `read` (`driver: claude-agent-sdk` only, #1142): `orrery` takes Claude Code's own `Read`
    /// away and gives Claude Orrery's read tool in its place, so Orrery performs every file read
    /// itself, decided by `permissions` as an ACP agent's `fs/read_text_file` is, bound to the
    /// file it decided and recorded on the step. On Orrery's own machine only; `native`, the
    /// meaning of leaving it out, keeps Claude Code's `Read`.
    /// - `prewarm` (`driver: claude-agent-sdk` only, #1143): how many spare Claude Code
    /// processes Orrery keeps started for this agent, 0 to 4, so that a session starts without
    /// waiting for Claude Code to start. Each holds about 250 MB while it waits. Left out it is
    /// 0 (off). Spares are started after the agent's first session, kept only while the agent
    /// has sessions (closed after 10 minutes without one), and used only by a session with the
    /// same setup that Orrery starts fresh on its own machine: not for a resumed session, an SSH
    /// host, MCP servers, `read: orrery`, delivered secrets, turn or budget caps (#1138) or the
    /// `project` and `local` settings sources.
    /// - `fileCheckpoints` (`driver: claude-agent-sdk` only, #1139): `on` has Claude Code keep a
    /// copy of each file before its edit tools (Edit, Write, NotebookEdit) change it, and Orrery
    /// record a digest of each such file before and after the edit, so that an operator can
    /// restore an interrupted step's files (`runs.restoreFiles`) to what they held when the
    /// step started, but only while every one still holds what Claude's last edit left.
    /// Reviewing the step never touches a file. Files a shell command or another tool changed
    /// are not copied and are not put back; the restore says which calls those were. Off by
    /// default: the copies cost disk and time on every edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_code: Option<AgentSpecClaudeCode>,
    /// MCP servers passed in `session/new`. The legacy inline form: each one is on for this
    /// agent, as if it were in the catalog and enabled here. `capabilities` below selects from
    /// the shared catalog instead (#335).
    pub mcp_servers: Vec<McpServerConfig>,
    /// This agent's scope over the `capabilities` catalog (#335): what it gets by default, and
    /// (`available`) what workflows and nodes may turn on for it. See `capabilities.ts`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<AuthorityCapabilityScope>,
    /// Reuse one ACP session for a whole run, or open a fresh one per step.
    pub session_mode: AgentSpecSessionMode,
    /// Per-turn wall clock limit.
    pub turn_timeout_ms: i64,
    /// How long a turn may keep running after `session/cancel` (turn timeout, run
    /// cancellation, artifact-present completion) before the agent is treated as
    /// wedged and its process killed.
    pub cancel_grace_ms: i64,
    /// Models this agent offers, as declared in config (#186); applied per run in #187.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<AgentSpecModels>>,
    /// The model used when a run selects none; one of `models\[].id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// At most this many sessions of this agent open at once, across every run (#873), for a
    /// provider or account that limits concurrent use. Absent means unlimited, the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_sessions: Option<i64>,
    /// Diagnostics Orrery keeps about this agent's work (#1000). Absent, or every option `off`,
    /// keeps nothing beyond the run log. See `AgentDiagnosticsSchema`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<AgentDiagnostics>,
    /// This agent's own memory while project memory is on (#1399, incubating flag
    /// `project-memory`): the memory the agent product keeps for itself between sessions, such
    /// as Claude Code's auto memory or Codex's memories. With project memory on, Orrery switches it
    /// `off` where the agent has a switch Orrery knows, which is the meaning of leaving it out;
    /// `on` switches it on instead, for running both side by side. Instruction files in the
    /// workspace (`CLAUDE.md`, `AGENTS.md`) are read either way. With the flag off this does
    /// nothing and sessions start as before. What Orrery did is recorded on each session's
    /// `agent.session.opened` event; the agents it knows are in `docs/agent-support.md`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_memory: Option<AgentOwnMemoryMode>,
}

impl AgentSpec {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, permissions: PermissionPolicy) -> Self {
        Self {
            id,
            name: None,
            r#type: AgentType::Acp,
            command: String::new(),
            profile: None,
            pool: None,
            workflow: None,
            prompt_var: None,
            git_ref: None,
            args: Vec::new(),
            env: IndexMap::new(),
            host_id: "local".to_owned(),
            roles: Vec::new(),
            permissions,
            driver: None,
            native_tool_hook: None,
            codex_exec_gate: None,
            claude_code: None,
            mcp_servers: Vec::new(),
            capabilities: None,
            session_mode: AgentSpecSessionMode::PerStep,
            turn_timeout_ms: 1800000,
            cancel_grace_ms: 10000,
            models: None,
            default_model: None,
            max_sessions: None,
            diagnostics: None,
            own_memory: None,
        }
    }
}

/// How a workflow node picks an agent: by id, or by role (resolved from config).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AgentSelector {
    String(String),
    Id(AgentSelectorId),
    Role(AgentSelectorRole),
}

impl<'de> Deserialize<'de> for AgentSelector {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if types::only(&value, &["id"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Id(inner));
        }
        if types::only(&value, &["role"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Role(inner));
        }
        Err(types::no_variant("AgentSelector"))
    }
}

impl From<AgentSelectorId> for AgentSelector {
    fn from(value: AgentSelectorId) -> Self {
        Self::Id(value)
    }
}

impl From<AgentSelectorRole> for AgentSelector {
    fn from(value: AgentSelectorRole) -> Self {
        Self::Role(value)
    }
}

/// A session configuration option an agent advertises (ACP "Session Config Options"): a model
/// list, a mode, a reasoning level. Orrery's own shape, so the engine does not depend on the SDK's
/// — `normalizeConfigOption` in `@orrery/agents` converts. An agent's legacy `modes` arrive here as
/// one select with `category: "mode"`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigSelectOption {
    pub value: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl SessionConfigSelectOption {
    /// The fields without a default. The others have theirs.
    pub fn new(value: String, name: String) -> Self {
        Self {
            value,
            name,
            description: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigSelectGroup {
    pub group: String,
    pub name: String,
    pub options: Vec<SessionConfigSelectOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SessionConfigOption {
    Select(SessionConfigOptionSelect),
    Boolean(SessionConfigOptionBoolean),
}

impl<'de> Deserialize<'de> for SessionConfigOption {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("select") => types::read(value).map(Self::Select),
            Some("boolean") => types::read(value).map(Self::Boolean),
            _ => Err(types::unknown_tag("SessionConfigOption", "type", &value)),
        }
    }
}

impl SessionConfigOption {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::Select(_) => "select",
            Self::Boolean(_) => "boolean",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Select(inner) => &inner.id,
            Self::Boolean(inner) => &inner.id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Select(inner) => &inner.name,
            Self::Boolean(inner) => &inner.name,
        }
    }

    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Select(inner) => inner.description.as_deref(),
            Self::Boolean(inner) => inner.description.as_deref(),
        }
    }

    pub fn category(&self) -> Option<&str> {
        match self {
            Self::Select(inner) => inner.category.as_deref(),
            Self::Boolean(inner) => inner.category.as_deref(),
        }
    }
}

impl From<SessionConfigOptionSelect> for SessionConfigOption {
    fn from(value: SessionConfigOptionSelect) -> Self {
        Self::Select(value)
    }
}

impl From<SessionConfigOptionBoolean> for SessionConfigOption {
    fn from(value: SessionConfigOptionBoolean) -> Self {
        Self::Boolean(value)
    }
}

/// Bound to a node on this computer's tailnet (#1229, experimental flag `tailnet-hosts`): ssh
/// dials that node's current Tailscale address, looked up from its stable node ID at each
/// connect, instead of `destination`'s host (whose user is still used). A node that is gone,
/// replaced or offline fails closed; it never falls back to the typed host. `name` is the
/// MagicDNS name it had when bound, kept only to explain a refusal (default: `destination`'s
/// host). Never with `jump`. Binding a remote, or binding it to another node, changes its
/// route, so it is enrolled again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDaemonSpecTailnet {
    pub node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl RemoteDaemonSpecTailnet {
    /// The fields without a default. The others have theirs.
    pub fn new(node: String) -> Self {
        Self { node, name: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRuleMatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    /// Regular expression tested against the tool call title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_pattern: Option<String>,
    /// One exact tool call location path. A relative path is resolved against the run's
    /// workspace, which is what makes a rule survive a fresh git worktree at a new absolute
    /// path. This is the only path form Orrery writes itself: a request to touch one file
    /// justifies a grant for that file and for nothing beside it. A call that names several
    /// files is allowed only when each of them is; a deny or an ask holds when any of them matches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Glob-ish prefix of a tool call location path, each of a call's paths as for `path`. Hand-written only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_prefix: Option<String>,
    /// Where the tool call's locations are, relative to the run's workspace — the one match
    /// that needs no path written down, because the path it is about is the run's own.
    ///
    /// - `workspace`: the call has at least one location and *every* location resolves
    /// inside `Run.workspace.cwd`. A move out of the workspace is therefore not "in" it.
    /// - `outside-workspace`: at least one location does not. An absolute path when the
    /// workspace is unknown counts as outside — the safe reading of "cannot tell".
    ///
    /// A call with no locations at all (`execute`, mostly: its command text is the title and
    /// its location is only the directory it runs in) matches neither, and falls through to
    /// the policy `default`. That is deliberate: a shell command is not a place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<PermissionRuleMatchScope>,
    /// A shell command by its words (#702), such as `npm *` or `git push`; a final bare `*` is
    /// "and any further words". Only an `execute` call has one. It can `deny` or `ask`, never
    /// `allow` (`COMMAND_ALLOW_REFUSED`), and it matches leniently, so `git push` also catches
    /// `git -C repo push`. See `command-words.ts`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

orrery_schema::string_enum! {
    /// Where the tool call's locations are, relative to the run's workspace — the one match
    /// that needs no path written down, because the path it is about is the run's own.
    ///
    /// - `workspace`: the call has at least one location and *every* location resolves
    /// inside `Run.workspace.cwd`. A move out of the workspace is therefore not "in" it.
    /// - `outside-workspace`: at least one location does not. An absolute path when the
    /// workspace is unknown counts as outside — the safe reading of "cannot tell".
    ///
    /// A call with no locations at all (`execute`, mostly: its command text is the title and
    /// its location is only the directory it runs in) matches neither, and falls through to
    /// the policy `default`. That is deliberate: a shell command is not a place.
    pub enum PermissionRuleMatchScope {
        Workspace = "workspace",
        OutsideWorkspace = "outside-workspace",
    }
}

orrery_schema::string_enum! {
    pub enum JudgedPermissionRuleAdvice {
        OutsidePaths = "outsidePaths",
        Plans = "plans",
        Elicitations = "elicitations",
        IncomingPrompts = "incomingPrompts",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredPermissionRuleDecision {
    pub r#match: PermissionRuleMatch,
    pub decision: PermissionDecision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarPermissionRuleGrantedFor {
    pub r#match: PermissionRuleMatch,
    pub decision: PermissionDecision,
    /// ISO-8601 instant the rule was written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    /// The tool call title that was answered "always", verbatim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_for: Option<String>,
    /// ISO-8601 instant after which the rule stops deciding anything (#702). Absent means the
    /// rule stands until somebody removes it. An expired rule stays in the file, so the diff
    /// still says what was granted and for how long; the evaluator just skips it, and the
    /// sidecar is read per ask, so the first ask after the instant is decided without it.
    /// A value that is not an instant is refused at parse rather than read as "forever".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl SidecarPermissionRuleGrantedFor {
    /// The fields without a default. The others have theirs.
    pub fn new(r#match: PermissionRuleMatch, decision: PermissionDecision) -> Self {
        Self {
            r#match,
            decision,
            added_at: None,
            granted_for: None,
            expires_at: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPolicyDocumentAgents {
    pub rules: Vec<SidecarPermissionRule>,
}

/// The sidecar as read. A document is version 1 unless one of its rules has a lifetime, and
/// then it is `PERMISSION_LIFETIME_VERSION` (#702) — see that constant for why. A version 1
/// document carrying an `expiresAt` is refused: that is exactly the file a released reader
/// would take as a grant with no end, so this reader will not pretend it is well formed either.
pub type PermissionPolicyFile = PermissionPolicyDocument;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeSandboxRulesNetwork {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_domains: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_unix_sockets: Option<Vec<String>>,
}

orrery_schema::string_enum! {
    /// Whether Orrery installs its pre-tool hook in this agent (#704, #705), so that
    /// `permissions` decides every tool call it hooks and not only the ones the agent asks
    /// about. **Experimental and not guard-qualified**: off by default, with no agent qualified
    /// by the #706 support matrix; what it covers, and what stays outside, is in
    /// `docs/agent-hook-coverage.md`. Turning it on takes the explicit `experimental`, which
    /// acknowledges that. `on` is kept for a guard-qualified hook, which no agent has yet: Orrery
    /// refuses a session with `on`, so a config that set it before the hook shipped stays
    /// inactive (#704 review). `experimental` installs it in an agent that takes one, today the
    /// Claude and Codex ACP adapters on
    /// the daemon's own host, with an adapter and runtime pair and on a platform Orrery's
    /// acceptance tests cover (`CLAUDE_HOOK_VERIFIED_PAIRS`, `CODEX_HOOK_VERIFIED_PAIRS`,
    /// `*_HOOK_VERIFIED_PLATFORMS`; the runtime's image is hashed from the process the session
    /// actually runs). Anywhere else (an SSH host, another adapter, an untested version,
    /// runtime or platform, a Codex that does not list the hook as trusted) Orrery refuses the
    /// session before giving it work, rather than run it unguarded. `off`, the meaning of
    /// leaving it out, sends no hook, so calls the agent allows by its own settings or
    /// remembered grants never reach Orrery. See `docs/agent-hook-coverage.md`.
    pub enum AgentSpecNativeToolHook {
        On = "on",
        Off = "off",
        Experimental = "experimental",
    }
}

orrery_schema::string_enum! {
    /// Whether Codex runs every command, patch and file request through Orrery's gate in its
    /// executor path, into an executor in namespaces Orrery makes and checks (#1026), with nothing
    /// to fall back to. **Experimental, and refused for now**: Orrery checks the layout (its own
    /// files outside every directory the agent may write), the host and the closed executor,
    /// and refuses every session that asks for it with the reasons, since the route is not
    /// wired into sessions yet. Never together with `nativeToolHook`. Off when left out.
    pub enum AgentSpecCodexExecGate {
        Off = "off",
        Experimental = "experimental",
    }
}

/// Claude Code settings for an agent that is the Claude ACP adapter (#1134), passed to
/// Claude Code through `session/new`'s `_meta.claudeCode.options`. Left out, Claude Code
/// loads every settings source and runs commands unsandboxed, as before. Orrery refuses the
/// session when the agent turns out not to be the Claude adapter, rather than drop them.
/// With `driver: claude-agent-sdk` Orrery passes them to Claude Code itself, and a
/// `settingSources` left out loads none (#1126).
///
/// - `settingSources`: which of Claude Code's own settings files it loads: `user`
/// (`~/.claude/settings.json`), `project` (the checkout's `.claude/settings.json`) and
/// `local` (`.claude/settings.local.json`). `\[]` loads none of them, so a checkout cannot
/// add hooks, MCP servers or allow rules Orrery did not choose. Leaving out `project` also
/// leaves out CLAUDE.md. Leaving out `project` or `local` turns bypass mode off too, since
/// the adapter still reads the checkout's initial mode.
/// - `sandbox: on`: Bash commands run in Claude Code's OS sandbox, or the session fails to
/// start; no command may leave it, Orrery's private paths and the whole store are kept from
/// its writes, and every command is still asked about as before. It needs
/// `settingSources: \[]`, since Claude Code merges sandbox exceptions from every settings
/// file it loads. With `driver: claude-agent-sdk` it may instead be the sandbox's rules for
/// this agent (#1136), which turn it on: `writePaths` the sandbox may write beside the
/// workspace, and `network` (`allowedDomains`, `allowUnixSockets`); see
/// `ClaudeSandboxRulesSchema`.
/// - `modelFallbackOffer` (`driver: claude-agent-sdk` only, #1135): whether Claude Code's
/// offer to retry a flagged turn on another model is put to a person. `on` shows each
/// eligible offer; `off` shows none, and a flagged turn ends with the refusal. Left out it
/// is off, and the first eligible offer asks a person once whether to turn offers on; Orrery
/// remembers that answer in its store, and setting it here overrides the answer.
/// - `maxTurns`, `maxBudgetUsd` (`driver: claude-agent-sdk` only, #1138): hard caps that
/// Claude Code enforces itself in each session Orrery opens for this agent. `maxTurns` is
/// the most model turns (a model response and its tool calls) one prompt may take;
/// `maxBudgetUsd` ends the turn once Claude Code's running estimate of its spend, in US
/// dollars, has passed it: a stop, not a ceiling, since the call that crosses it is spent
/// in full, and an estimate, not an invoice limit. A cap
/// hit ends the step with `AGENT_CAP_REACHED`, the cap and the usage so far. With
/// `sessionMode: per-step` a session is one step; with `per-run` the budget spans the
/// steps that share the session. A step's `limits` can lower them for that step.
/// - `read` (`driver: claude-agent-sdk` only, #1142): `orrery` takes Claude Code's own `Read`
/// away and gives Claude Orrery's read tool in its place, so Orrery performs every file read
/// itself, decided by `permissions` as an ACP agent's `fs/read_text_file` is, bound to the
/// file it decided and recorded on the step. On Orrery's own machine only; `native`, the
/// meaning of leaving it out, keeps Claude Code's `Read`.
/// - `prewarm` (`driver: claude-agent-sdk` only, #1143): how many spare Claude Code
/// processes Orrery keeps started for this agent, 0 to 4, so that a session starts without
/// waiting for Claude Code to start. Each holds about 250 MB while it waits. Left out it is
/// 0 (off). Spares are started after the agent's first session, kept only while the agent
/// has sessions (closed after 10 minutes without one), and used only by a session with the
/// same setup that Orrery starts fresh on its own machine: not for a resumed session, an SSH
/// host, MCP servers, `read: orrery`, delivered secrets, turn or budget caps (#1138) or the
/// `project` and `local` settings sources.
/// - `fileCheckpoints` (`driver: claude-agent-sdk` only, #1139): `on` has Claude Code keep a
/// copy of each file before its edit tools (Edit, Write, NotebookEdit) change it, and Orrery
/// record a digest of each such file before and after the edit, so that an operator can
/// restore an interrupted step's files (`runs.restoreFiles`) to what they held when the
/// step started, but only while every one still holds what Claude's last edit left.
/// Reviewing the step never touches a file. Files a shell command or another tool changed
/// are not copied and are not put back; the restore says which calls those were. Off by
/// default: the copies cost disk and time on every edit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpecClaudeCode {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setting_sources: Option<Vec<AgentSpecClaudeCodeSettingSources>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<AgentSpecClaudeCodeSandbox>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_fallback_offer: Option<AgentSpecClaudeCodeModelFallbackOffer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_budget_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<AgentSpecClaudeCodeRead>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prewarm: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_checkpoints: Option<AgentSpecClaudeCodeFileCheckpoints>,
}

orrery_schema::string_enum! {
    pub enum AgentSpecClaudeCodeSettingSources {
        User = "user",
        Project = "project",
        Local = "local",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AgentSpecClaudeCodeSandbox {
    Known(AgentSpecClaudeCodeSandboxKnown),
    ClaudeSandboxRules(ClaudeSandboxRules),
}

impl<'de> Deserialize<'de> for AgentSpecClaudeCodeSandbox {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Known(inner));
        }
        if types::only(&value, &["writePaths", "network"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::ClaudeSandboxRules(inner));
        }
        Err(types::no_variant("AgentSpecClaudeCodeSandbox"))
    }
}

impl From<AgentSpecClaudeCodeSandboxKnown> for AgentSpecClaudeCodeSandbox {
    fn from(value: AgentSpecClaudeCodeSandboxKnown) -> Self {
        Self::Known(value)
    }
}

impl From<ClaudeSandboxRules> for AgentSpecClaudeCodeSandbox {
    fn from(value: ClaudeSandboxRules) -> Self {
        Self::ClaudeSandboxRules(value)
    }
}

orrery_schema::string_enum! {
    pub enum AgentSpecClaudeCodeSandboxKnown {
        Off = "off",
        On = "on",
    }
}

orrery_schema::string_enum! {
    pub enum AgentSpecClaudeCodeModelFallbackOffer {
        Off = "off",
        On = "on",
    }
}

orrery_schema::string_enum! {
    pub enum AgentSpecClaudeCodeRead {
        Native = "native",
        Orrery = "orrery",
    }
}

orrery_schema::string_enum! {
    pub enum AgentSpecClaudeCodeFileCheckpoints {
        Off = "off",
        On = "on",
    }
}

orrery_schema::string_enum! {
    /// Reuse one ACP session for a whole run, or open a fresh one per step.
    pub enum AgentSpecSessionMode {
        PerStep = "per-step",
        PerRun = "per-run",
    }
}

/// Models this agent offers, as declared in config (#186); applied per run in #187.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSpecModels {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl AgentSpecModels {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, name: String) -> Self {
        Self {
            id,
            name,
            description: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSelectorId {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSelectorRole {
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionConfigOptionSelect {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub current_value: String,
    pub options: SessionConfigOptionSelectOptions,
}

impl Serialize for SessionConfigOptionSelect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "select")?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("name", &self.name)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.category {
            map.serialize_entry("category", value)?;
        }
        map.serialize_entry("currentValue", &self.current_value)?;
        map.serialize_entry("options", &self.options)?;
        map.end()
    }
}

impl SessionConfigOptionSelect {
    pub const TYPE: &'static str = "select";
}

impl SessionConfigOptionSelect {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, name: String, current_value: String, options: SessionConfigOptionSelectOptions) -> Self {
        Self {
            id,
            name,
            description: None,
            category: None,
            current_value,
            options,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SessionConfigOptionSelectOptions {
    Options(Vec<SessionConfigSelectOption>),
    Groups(Vec<SessionConfigSelectGroup>),
}

impl<'de> Deserialize<'de> for SessionConfigOptionSelectOptions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Options(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Groups(inner));
        }
        Err(types::no_variant("SessionConfigOptionSelectOptions"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionConfigOptionBoolean {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub current_value: bool,
}

impl Serialize for SessionConfigOptionBoolean {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "boolean")?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("name", &self.name)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.category {
            map.serialize_entry("category", value)?;
        }
        map.serialize_entry("currentValue", &self.current_value)?;
        map.end()
    }
}

impl SessionConfigOptionBoolean {
    pub const TYPE: &'static str = "boolean";
}

impl SessionConfigOptionBoolean {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, name: String, current_value: bool) -> Self {
        Self {
            id,
            name,
            description: None,
            category: None,
            current_value,
        }
    }
}

/// `SshHostSchema`
pub static SSH_HOST_SCHEMA: Schema = Schema::at(&super::GRAPH, 127);
/// `LocalHostSchema`
pub static LOCAL_HOST_SCHEMA: Schema = Schema::at(&super::GRAPH, 129);
/// `HostSpecSchema`
pub static HOST_SPEC_SCHEMA: Schema = Schema::at(&super::GRAPH, 130);
/// `RemoteHopSchema`
pub static REMOTE_HOP_SCHEMA: Schema = Schema::at(&super::GRAPH, 133);
/// `RemoteDaemonSpecSchema`
pub static REMOTE_DAEMON_SPEC_SCHEMA: Schema = Schema::at(&super::GRAPH, 139);
/// `RemotePoolSpecSchema`
pub static REMOTE_POOL_SPEC_SCHEMA: Schema = Schema::at(&super::GRAPH, 143);
/// `ToolKindSchema`
pub static TOOL_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 144);
/// `PermissionDecisionSchema`
pub static PERMISSION_DECISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 145);
/// `PermissionRuleSchema`
pub static PERMISSION_RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 152);
/// `JudgeCriterionSchema`
pub static JUDGE_CRITERION_SCHEMA: Schema = Schema::at(&super::GRAPH, 154);
/// `JudgedMcpToolSchema`
pub static JUDGED_MCP_TOOL_SCHEMA: Schema = Schema::at(&super::GRAPH, 158);
/// `JudgedNetworkSchema`
pub static JUDGED_NETWORK_SCHEMA: Schema = Schema::at(&super::GRAPH, 162);
/// `JudgedPermissionRuleSchema`
pub static JUDGED_PERMISSION_RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 167);
/// `ConfiguredPermissionRuleSchema`
pub static CONFIGURED_PERMISSION_RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 171);
/// `PermissionPolicySchema`
pub static PERMISSION_POLICY_SCHEMA: Schema = Schema::at(&super::GRAPH, 175);
/// `RecordedPermissionRuleSchema`
pub static RECORDED_PERMISSION_RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 178);
/// `SidecarJudgedPermissionRuleSchema`
pub static SIDECAR_JUDGED_PERMISSION_RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 185);
/// `SidecarPermissionRuleSchema`
pub static SIDECAR_PERMISSION_RULE_SCHEMA: Schema = Schema::at(&super::GRAPH, 187);
/// `PermissionPolicyDocumentSchema`
pub static PERMISSION_POLICY_DOCUMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 199);
/// `PermissionPolicyFileSchema`
pub static PERMISSION_POLICY_FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 200);
/// `WritablePermissionPolicyFileSchema`
pub static WRITABLE_PERMISSION_POLICY_FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 203);
/// `McpServerConfigSchema`
pub static MCP_SERVER_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 204);
/// `AgentTypeSchema`
pub static AGENT_TYPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 205);
/// `AgentDriverSchema`
pub static AGENT_DRIVER_SCHEMA: Schema = Schema::at(&super::GRAPH, 206);
/// `SandboxDomainSchema`
pub static SANDBOX_DOMAIN_SCHEMA: Schema = Schema::at(&super::GRAPH, 207);
/// `SandboxPathSchema`
pub static SANDBOX_PATH_SCHEMA: Schema = Schema::at(&super::GRAPH, 208);
/// `ClaudeSandboxRulesSchema`
pub static CLAUDE_SANDBOX_RULES_SCHEMA: Schema = Schema::at(&super::GRAPH, 215);
/// `AgentSpecSchema`
pub static AGENT_SPEC_SCHEMA: Schema = Schema::at(&super::GRAPH, 255);
/// `AgentSelectorSchema`
pub static AGENT_SELECTOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 258);
/// `SessionConfigSelectOptionSchema`
pub static SESSION_CONFIG_SELECT_OPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 259);
/// `SessionConfigSelectGroupSchema`
pub static SESSION_CONFIG_SELECT_GROUP_SCHEMA: Schema = Schema::at(&super::GRAPH, 261);
/// `SessionConfigOptionSchema`
pub static SESSION_CONFIG_OPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 268);
orrery_schema::parsed!(SshHost, SSH_HOST_SCHEMA);
orrery_schema::parsed!(LocalHost, LOCAL_HOST_SCHEMA);
orrery_schema::parsed!(HostSpec, HOST_SPEC_SCHEMA);
orrery_schema::parsed!(RemoteHop, REMOTE_HOP_SCHEMA);
orrery_schema::parsed!(RemoteDaemonSpec, REMOTE_DAEMON_SPEC_SCHEMA);
orrery_schema::parsed!(RemotePoolSpec, REMOTE_POOL_SPEC_SCHEMA);
orrery_schema::parsed!(PermissionRule, PERMISSION_RULE_SCHEMA);
orrery_schema::parsed!(JudgeCriterion, JUDGE_CRITERION_SCHEMA);
orrery_schema::parsed!(JudgedMcpTool, JUDGED_MCP_TOOL_SCHEMA);
orrery_schema::parsed!(JudgedNetwork, JUDGED_NETWORK_SCHEMA);
orrery_schema::parsed!(JudgedPermissionRule, JUDGED_PERMISSION_RULE_SCHEMA);
orrery_schema::parsed!(ConfiguredPermissionRule, CONFIGURED_PERMISSION_RULE_SCHEMA);
orrery_schema::parsed!(PermissionPolicy, PERMISSION_POLICY_SCHEMA);
orrery_schema::parsed!(RecordedPermissionRule, RECORDED_PERMISSION_RULE_SCHEMA);
orrery_schema::parsed!(SidecarJudgedPermissionRule, SIDECAR_JUDGED_PERMISSION_RULE_SCHEMA);
orrery_schema::parsed!(SidecarPermissionRule, SIDECAR_PERMISSION_RULE_SCHEMA);
orrery_schema::parsed!(PermissionPolicyDocument, PERMISSION_POLICY_DOCUMENT_SCHEMA);
orrery_schema::parsed!(WritablePermissionPolicyFile, WRITABLE_PERMISSION_POLICY_FILE_SCHEMA);
orrery_schema::parsed!(McpServerConfig, MCP_SERVER_CONFIG_SCHEMA);
orrery_schema::parsed!(ClaudeSandboxRules, CLAUDE_SANDBOX_RULES_SCHEMA);
orrery_schema::parsed!(AgentSpec, AGENT_SPEC_SCHEMA);
orrery_schema::parsed!(AgentSelector, AGENT_SELECTOR_SCHEMA);
orrery_schema::parsed!(SessionConfigSelectOption, SESSION_CONFIG_SELECT_OPTION_SCHEMA);
orrery_schema::parsed!(SessionConfigSelectGroup, SESSION_CONFIG_SELECT_GROUP_SCHEMA);
orrery_schema::parsed!(SessionConfigOption, SESSION_CONFIG_OPTION_SCHEMA);
