//! Generated from packages/core/src/config.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::hooks_config::HooksConfig;
use super::model_agent::{AgentSpec, HostSpec, RemoteDaemonSpec, RemotePoolSpec};
use super::model_capabilities::CapabilitiesConfig;
use super::model_feedback_triggers::FeedbackTriggersConfig;
use super::model_plan::{RiskLevel, RiskMatrixInput, SchedulingPolicyWeights, SchedulingStrategy};
use super::model_secrets::SecretDefinition;
use super::peers_collaboration::PeerCollaborationConfig;

/// The names config discovery looks for in each directory, in order.
pub const CONFIG_FILENAMES: &[&str] = &["orrery.config.yaml", "orrery.config.yml", "orrery.config.json"];

/// The same names before the rename to Orrery. Discovery refuses one that has no current name
/// beside it, rather than start without it. A config named explicitly may still have such a name:
/// app workspaces and servers set up on 0.8 keep theirs, so agents may not write them either.
pub const LEGACY_CONFIG_FILENAMES: &[&str] = &["orca.config.yaml", "orca.config.yml", "orca.config.json"];

/// The config version that may hold `command` permission rules (#702).
pub const CONFIG_COMMAND_RULES_VERSION: i64 = 2;

/// The config version that may hold `hooks:` (#1933, experimental flag `hooks`). Releases without
/// hooks accept only 1 and 2 and drop keys they do not know, so they would run without the hooks'
/// gates; asking for 3 makes them refuse the file instead (`hooks/older-releases.ts`).
pub const CONFIG_HOOKS_VERSION: i64 = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum WorkspaceProviderConfig {
    Local(WorkspaceProviderConfigLocal),
    GitWorktree(WorkspaceProviderConfigGitWorktree),
    Kepler(WorkspaceProviderConfigKepler),
}

impl<'de> Deserialize<'de> for WorkspaceProviderConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("provider").and_then(Value::as_str) {
            Some("local") => types::read(value).map(Self::Local),
            Some("git-worktree") => types::read(value).map(Self::GitWorktree),
            Some("kepler") => types::read(value).map(Self::Kepler),
            _ => Err(types::unknown_tag("WorkspaceProviderConfig", "provider", &value)),
        }
    }
}

impl WorkspaceProviderConfig {
    pub fn provider(&self) -> &'static str {
        match self {
            Self::Local(_) => "local",
            Self::GitWorktree(_) => "git-worktree",
            Self::Kepler(_) => "kepler",
        }
    }

    pub fn host_id(&self) -> &str {
        match self {
            Self::Local(inner) => &inner.host_id,
            Self::GitWorktree(inner) => &inner.host_id,
            Self::Kepler(inner) => &inner.host_id,
        }
    }
}

impl From<WorkspaceProviderConfigLocal> for WorkspaceProviderConfig {
    fn from(value: WorkspaceProviderConfigLocal) -> Self {
        Self::Local(value)
    }
}

impl From<WorkspaceProviderConfigGitWorktree> for WorkspaceProviderConfig {
    fn from(value: WorkspaceProviderConfigGitWorktree) -> Self {
        Self::GitWorktree(value)
    }
}

impl From<WorkspaceProviderConfigKepler> for WorkspaceProviderConfig {
    fn from(value: WorkspaceProviderConfigKepler) -> Self {
        Self::Kepler(value)
    }
}

/// `mobile.push` (#475): the push provider attention alerts go through. Secrets are named by
/// file, never written here: the relay credential's file, and the APNs signing key's `.p8`. A
/// relative path is resolved against the config file's directory.
///
/// - `relay`: HTTPS to the push-only relay Worker (`tools/deploy/push-relay`), which holds the
/// APNs key and the FCM service account (#1848) and sends each device's address to its own
/// service. The daemon holds only its relay credential.
/// - `apns`: the daemon signs and calls APNs itself, for a host that holds its own key. It cannot
/// send to an Android (FCM) address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobilePushConfig {
    None(MobilePushConfigNone),
    Relay(MobilePushConfigRelay),
    Apns(MobilePushConfigApns),
}

impl<'de> Deserialize<'de> for MobilePushConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("provider").and_then(Value::as_str) {
            Some("none") => types::read(value).map(Self::None),
            Some("relay") => types::read(value).map(Self::Relay),
            Some("apns") => types::read(value).map(Self::Apns),
            _ => Err(types::unknown_tag("MobilePushConfig", "provider", &value)),
        }
    }
}

impl MobilePushConfig {
    pub fn provider(&self) -> &'static str {
        match self {
            Self::None(_) => "none",
            Self::Relay(_) => "relay",
            Self::Apns(_) => "apns",
        }
    }
}

impl From<MobilePushConfigNone> for MobilePushConfig {
    fn from(value: MobilePushConfigNone) -> Self {
        Self::None(value)
    }
}

impl From<MobilePushConfigRelay> for MobilePushConfig {
    fn from(value: MobilePushConfigRelay) -> Self {
        Self::Relay(value)
    }
}

impl From<MobilePushConfigApns> for MobilePushConfig {
    fn from(value: MobilePushConfigApns) -> Self {
        Self::Apns(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HumanInputConfig {
    Pause(HumanInputConfigPause),
    Cli(HumanInputConfigCli),
    Auto(HumanInputConfigAuto),
}

impl<'de> Deserialize<'de> for HumanInputConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("mode").and_then(Value::as_str) {
            Some("pause") => types::read(value).map(Self::Pause),
            Some("cli") => types::read(value).map(Self::Cli),
            Some("auto") => types::read(value).map(Self::Auto),
            _ => Err(types::unknown_tag("HumanInputConfig", "mode", &value)),
        }
    }
}

impl HumanInputConfig {
    pub fn mode(&self) -> &'static str {
        match self {
            Self::Pause(_) => "pause",
            Self::Cli(_) => "cli",
            Self::Auto(_) => "auto",
        }
    }
}

impl From<HumanInputConfigPause> for HumanInputConfig {
    fn from(value: HumanInputConfigPause) -> Self {
        Self::Pause(value)
    }
}

impl From<HumanInputConfigCli> for HumanInputConfig {
    fn from(value: HumanInputConfigCli) -> Self {
        Self::Cli(value)
    }
}

impl From<HumanInputConfigAuto> for HumanInputConfig {
    fn from(value: HumanInputConfigAuto) -> Self {
        Self::Auto(value)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfig {
    /// 1, or 2 when an agent's permission rules use `command` (#702). Releases before 0.8 accept
    /// only 1 and drop keys they do not know, so they would read `{kind: execute, command: "npm *"}`
    /// as every command; asking for 2 makes them refuse the file instead. 3 when the file has
    /// `hooks:` (#1933), which only a process with the experimental `hooks` flag on accepts.
    pub version: i64,
    /// Where event logs, artifacts and indexes are stored (relative to the config file).
    pub store_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission_retry: Option<OrreryConfigAdmissionRetry>,
    /// Daemon-wide ceilings (#873). Absent means unlimited, the default: a cap applies only when
    /// it is written here, and none is derived from the machine. Per-agent and per-host caps are
    /// `agents\[].maxSessions` and `hosts\[].maxSessions`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<OrreryConfigLimits>,
    /// Outbound MCP servers and skills agents may be given, and the workspace scope that every
    /// agent starts from (#335). Agents, workflows and nodes select from this catalog.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<CapabilitiesConfig>,
    /// Where each referenced credential lives, and on which host (#336). Env values elsewhere
    /// name one as `{ secret: \<id> }`; the value is read on that host when it is needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secrets: Option<IndexMap<String, SecretDefinition>>,
    /// Review judges (#701). `plainRules.judge` configures the hosted judge for plain-language
    /// permission rules; it is validated where it is used (`@orrery/agents`). A session gets a judge
    /// only once the owner's grant and the daily budget are in place too (docs/plain-language-rules.md).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<OrreryConfigReview>,
    pub hosts: Vec<HostSpec>,
    pub agents: Vec<AgentSpec>,
    /// Other Orrery daemons that `type: orrery-daemon` agents delegate steps to (#883).
    pub remotes: Vec<RemoteDaemonSpec>,
    /// Named groups of `remotes` that `type: orrery-daemon` agents target with `pool:` (#1237,
    /// experimental flag `tailnet-hosts`).
    pub pools: Vec<RemotePoolSpec>,
    /// The daemon dashboard (#2012, experimental flag `daemon-dashboard`; read only with it on).
    /// `members` names the `remotes` this daemon reads for its dashboard, at most 16: with any, it
    /// is a hub, and its `dashboard.fleet` shows each member's last overview and how fresh it is.
    /// Each member is read with the credential `orrery remote enroll \<id> --dashboard` issued, and
    /// with nothing else. Read when the daemon starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dashboard: Option<OrreryConfigDashboard>,
    /// Explicit role -> agent id mapping. Falls back to the first agent listing the role.
    pub roles: IndexMap<String, String>,
    /// Glob patterns (relative to the config file) for workflow YAML files.
    pub workflows: Vec<String>,
    /// Glob patterns for prompt template markdown files.
    pub templates: Vec<String>,
    pub program: OrreryConfigProgram,
    /// Long-term planning defaults applied to plans created by Orrery (see docs/PLANNING.md).
    pub planning: OrreryConfigPlanning,
    pub workspace: WorkspaceProviderConfig,
    pub human_input: HumanInputConfig,
    /// Plugin module specifiers (ESM) loaded at startup; see docs/EXTENSIBILITY.md.
    pub plugins: Vec<String>,
    /// Opt-ins to experimental features, by flag name, each off unless `true` (`ExperimentalOptInsSchema`).
    /// `claude-agent-sdk` lets agents with `driver: claude-agent-sdk` run; that integration is not
    /// officially approved by Anthropic and is used at your own risk. `codex-app-server` lets agents
    /// with `driver: codex-app-server` run. Read when each session opens, so an applied edit reaches
    /// the next session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub experimental: Option<IndexMap<String, bool>>,
    /// Peer collaboration (#373, experimental flag `peer-collaboration`; ADR 0013): the groups a
    /// workflow's agent nodes may join and the workspace's mailbox limits. Read only with the flag
    /// on; absent, no node may collaborate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<PeerCollaborationConfig>,
    /// Feedback triggers' daemon settings (#1852, experimental flag `feedback-triggers`;
    /// docs/feedback-triggers.md): read only with the flag on, when `orrery serve` starts. Absent:
    /// verify evidence is provisional and every push is held. `verifyIsolation.toolchain` turns on
    /// sealed verify where the host offers it (`FeedbackTriggersConfigSchema`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback_triggers: Option<FeedbackTriggersConfig>,
    /// Hooks (#1933, experimental flag `hooks`; docs/hooks.md): handlers the owner configures and
    /// trusts at Orrery's lifecycle points. Needs `version: 3`, and is refused while the flag is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<HooksConfig>,
    /// Project memory (#1395, #1396; experimental flag `project-memory`): read only with the flag on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<OrreryConfigMemory>,
    /// The mobile companion (#475; experimental flag `mobile-companion`): read only with the flag on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mobile: Option<OrreryConfigMobile>,
    /// The coordinator agent (#1881; incubating flag `coordinator`, ADR 0014): read only with the
    /// flag on. Like every setting outside `RELOADABLE_CONFIG_FIELDS`, an edit applies when the
    /// daemon restarts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<OrreryConfigCoordinator>,
}

impl OrreryConfig {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hosts: Vec<HostSpec>,
        program: OrreryConfigProgram,
        planning: OrreryConfigPlanning,
        workspace: WorkspaceProviderConfig,
        human_input: HumanInputConfig,
    ) -> Self {
        Self {
            version: 1,
            store_dir: ".orrery".to_owned(),
            admission_retry: None,
            limits: None,
            capabilities: None,
            secrets: None,
            review: None,
            hosts,
            agents: Vec::new(),
            remotes: Vec::new(),
            pools: Vec::new(),
            dashboard: None,
            roles: IndexMap::new(),
            workflows: vec!["workflows/**/*.yaml".to_owned(), "workflows/**/*.yml".to_owned()],
            templates: vec!["templates/**/*.md".to_owned()],
            program,
            planning,
            workspace,
            human_input,
            plugins: Vec::new(),
            experimental: None,
            collaboration: None,
            feedback_triggers: None,
            hooks: None,
            memory: None,
            mobile: None,
            coordinator: None,
        }
    }
}

/// `experimental:` - the owner's opt-ins to `experimental` feature flags (packages/core/src/features.ts),
/// by flag name: `experimental: { claude-agent-sdk: true }`. Each is off unless set to `true` here.
/// A name that is not an experimental flag is refused, so a typo or an incubating flag (which only a
/// developer's environment turns on) fails loudly instead of reading as on.
pub type ExperimentalOptIns = IndexMap<String, bool>;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceProviderConfigLocal {
    pub root: Option<String>,
    pub host_id: String,
}

impl Serialize for WorkspaceProviderConfigLocal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "local")?;
        if let Some(value) = &self.root {
            map.serialize_entry("root", value)?;
        }
        map.serialize_entry("hostId", &self.host_id)?;
        map.end()
    }
}

impl WorkspaceProviderConfigLocal {
    pub const PROVIDER: &'static str = "local";
}

impl Default for WorkspaceProviderConfigLocal {
    fn default() -> Self {
        Self {
            root: None,
            host_id: "local".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceProviderConfigGitWorktree {
    pub repo: String,
    pub worktree_root: Option<String>,
    pub base_branch: String,
    pub branch_prefix: String,
    /// Opt-in owned direct/root worktrees on the built-in local Linux host.
    pub isolate_roots: Option<bool>,
    /// The git remote a delegated run's named ref is fetched from (#883). Default `origin`.
    pub fetch_remote: Option<String>,
    /// The refs a delegated run may name (#883): fully qualified (`refs/heads/main`), or a
    /// prefix ending in `/*` (`refs/heads/release/*`). Absent or empty, every ref is refused.
    pub allowed_refs: Option<Vec<String>>,
    pub host_id: String,
}

impl Serialize for WorkspaceProviderConfigGitWorktree {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "git-worktree")?;
        map.serialize_entry("repo", &self.repo)?;
        if let Some(value) = &self.worktree_root {
            map.serialize_entry("worktreeRoot", value)?;
        }
        map.serialize_entry("baseBranch", &self.base_branch)?;
        map.serialize_entry("branchPrefix", &self.branch_prefix)?;
        if let Some(value) = &self.isolate_roots {
            map.serialize_entry("isolateRoots", value)?;
        }
        if let Some(value) = &self.fetch_remote {
            map.serialize_entry("fetchRemote", value)?;
        }
        if let Some(value) = &self.allowed_refs {
            map.serialize_entry("allowedRefs", value)?;
        }
        map.serialize_entry("hostId", &self.host_id)?;
        map.end()
    }
}

impl WorkspaceProviderConfigGitWorktree {
    pub const PROVIDER: &'static str = "git-worktree";
}

impl WorkspaceProviderConfigGitWorktree {
    /// The fields without a default. The others have theirs.
    pub fn new(repo: String) -> Self {
        Self {
            repo,
            worktree_root: None,
            base_branch: "main".to_owned(),
            branch_prefix: "orrery/".to_owned(),
            isolate_roots: None,
            fetch_remote: None,
            allowed_refs: None,
            host_id: "local".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceProviderConfigKepler {
    pub task_dir: Option<String>,
    pub host_id: String,
}

impl Serialize for WorkspaceProviderConfigKepler {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "kepler")?;
        if let Some(value) = &self.task_dir {
            map.serialize_entry("taskDir", value)?;
        }
        map.serialize_entry("hostId", &self.host_id)?;
        map.end()
    }
}

impl WorkspaceProviderConfigKepler {
    pub const PROVIDER: &'static str = "kepler";
}

impl Default for WorkspaceProviderConfigKepler {
    fn default() -> Self {
        Self {
            task_dir: None,
            host_id: "local".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct MobilePushConfigNone {}

impl Serialize for MobilePushConfigNone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "none")?;
        map.end()
    }
}

impl MobilePushConfigNone {
    pub const PROVIDER: &'static str = "none";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePushConfigRelay {
    /// The relay's base URL. `https:` only.
    pub url: String,
    /// A file holding this daemon's relay credential (a bearer token), and nothing else.
    pub credential_file: String,
}

impl Serialize for MobilePushConfigRelay {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "relay")?;
        map.serialize_entry("url", &self.url)?;
        map.serialize_entry("credentialFile", &self.credential_file)?;
        map.end()
    }
}

impl MobilePushConfigRelay {
    pub const PROVIDER: &'static str = "relay";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobilePushConfigApns {
    /// The APNs auth key (`AuthKey_\<keyId>.p8`), PKCS#8 PEM.
    pub key_file: String,
    /// The key's ten-character id.
    pub key_id: String,
    /// The Apple developer team id.
    pub team_id: String,
    /// The app's bundle id, sent as `apns-topic`.
    pub topic: String,
}

impl Serialize for MobilePushConfigApns {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "apns")?;
        map.serialize_entry("keyFile", &self.key_file)?;
        map.serialize_entry("keyId", &self.key_id)?;
        map.serialize_entry("teamId", &self.team_id)?;
        map.serialize_entry("topic", &self.topic)?;
        map.end()
    }
}

impl MobilePushConfigApns {
    pub const PROVIDER: &'static str = "apns";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct HumanInputConfigPause {}

impl Serialize for HumanInputConfigPause {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("mode", "pause")?;
        map.end()
    }
}

impl HumanInputConfigPause {
    pub const MODE: &'static str = "pause";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct HumanInputConfigCli {}

impl Serialize for HumanInputConfigCli {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("mode", "cli")?;
        map.end()
    }
}

impl HumanInputConfigCli {
    pub const MODE: &'static str = "cli";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct HumanInputConfigAuto {
    pub option: Option<String>,
}

impl Serialize for HumanInputConfigAuto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("mode", "auto")?;
        if let Some(value) = &self.option {
            map.serialize_entry("option", value)?;
        }
        map.end()
    }
}

impl HumanInputConfigAuto {
    pub const MODE: &'static str = "auto";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigAdmissionRetry {
    pub max_claims_per_workspace: i64,
    pub max_claims_per_principal: i64,
}

impl Default for OrreryConfigAdmissionRetry {
    fn default() -> Self {
        Self {
            max_claims_per_workspace: 100000,
            max_claims_per_principal: 10000,
        }
    }
}

/// Daemon-wide ceilings (#873). Absent means unlimited, the default: a cap applies only when
/// it is written here, and none is derived from the machine. Per-agent and per-host caps are
/// `agents\[].maxSessions` and `hosts\[].maxSessions`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigLimits {
    /// At most this many agent sessions open at once in this daemon, across every run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_agent_sessions: Option<i64>,
    /// How long a step may wait for an agent slot before it fails with `STEP_TIMEOUT`. Absent
    /// means no deadline: a long queue drains however long the turns ahead of it take. Set it
    /// to bound waits the queue reports as possibly never granted (per-run sessions of runs
    /// that are themselves waiting).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_slot_wait_ms: Option<i64>,
}

/// Review judges (#701). `plainRules.judge` configures the hosted judge for plain-language
/// permission rules; it is validated where it is used (`@orrery/agents`). A session gets a judge
/// only once the owner's grant and the daily budget are in place too (docs/plain-language-rules.md).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigReview {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plain_rules: Option<OrreryConfigReviewPlainRules>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrreryConfigReviewPlainRules {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub judge: Option<Value>,
    /// The owner's opt-in to automatic decisions (#701 activation review): only `true` lets a judge be
    /// prepared for a session at all. Absent or `false` (every config written before activation), nothing is
    /// sent to the judge and every call a plain-language rule would cover goes to a person, whatever else is
    /// set up. Pinned per run like the rest of `plainRules`; a change through the daemon needs
    /// `permissions.grant`. Set it back to `false` (or remove it) to turn the judge off for new runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Experimental, each off by default (#701, Cal 2026-11-23): kinds of call beyond reads and
    /// searches a judge may be asked about. Each also needs its own owner disclosure grant
    /// (`orrery auth issue --judge-disclosure --judge-disclosure-kind ...`).
    ///
    /// - `edits`: advisory only (#701 review). A write Orrery performs itself through its file
    /// gate, to an existing file it resolved in the workspace: the judge's view is shown with
    /// the ask, and you answer it. A path does not show what a write changes.
    /// - `mcpCalls`: a call to a tool on an MCP server Orrery runs, by a rule naming that server
    /// and tool in `mcp`; a covered verdict allows that one call once, while it stays
    /// eligible. Agent-reported MCP calls still ask.
    /// - `commands`: advisory only. The judge's view is shown with the ask, and you answer it.
    /// - `networkHosts`: network access an agent asks for, by a rule with `network` (#1184, #1150):
    /// the judge sees only the host and protocol, and a covered verdict allows that one access
    /// once. Never a standing host grant: the next access asks again.
    /// - `outsidePaths`, `plans`, `elicitations`, `incomingPrompts` (#1151, #1152): advisory
    /// only, by a rule with `advice` naming the kind. The judge's view of an ask to reach a
    /// path outside the workspace, a plan put to you for approval, an MCP server's form or
    /// sign-in page, or a prompt a run received from elsewhere is shown or recorded; it
    /// never answers, allows or blocks anything.
    ///
    /// A judge's answer is never saved as a standing grant, and typed deny and ask rules
    /// still decide first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub experimental: Option<OrreryConfigReviewPlainRulesExperimental>,
}

/// Experimental, each off by default (#701, Cal 2026-11-23): kinds of call beyond reads and
/// searches a judge may be asked about. Each also needs its own owner disclosure grant
/// (`orrery auth issue --judge-disclosure --judge-disclosure-kind ...`).
///
/// - `edits`: advisory only (#701 review). A write Orrery performs itself through its file
/// gate, to an existing file it resolved in the workspace: the judge's view is shown with
/// the ask, and you answer it. A path does not show what a write changes.
/// - `mcpCalls`: a call to a tool on an MCP server Orrery runs, by a rule naming that server
/// and tool in `mcp`; a covered verdict allows that one call once, while it stays
/// eligible. Agent-reported MCP calls still ask.
/// - `commands`: advisory only. The judge's view is shown with the ask, and you answer it.
/// - `networkHosts`: network access an agent asks for, by a rule with `network` (#1184, #1150):
/// the judge sees only the host and protocol, and a covered verdict allows that one access
/// once. Never a standing host grant: the next access asks again.
/// - `outsidePaths`, `plans`, `elicitations`, `incomingPrompts` (#1151, #1152): advisory
/// only, by a rule with `advice` naming the kind. The judge's view of an ask to reach a
/// path outside the workspace, a plan put to you for approval, an MCP server's form or
/// sign-in page, or a prompt a run received from elsewhere is shown or recorded; it
/// never answers, allows or blocks anything.
///
/// A judge's answer is never saved as a standing grant, and typed deny and ask rules
/// still decide first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrreryConfigReviewPlainRulesExperimental {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kinds: Option<OrreryConfigReviewPlainRulesExperimentalKinds>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigReviewPlainRulesExperimentalKinds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commands: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_hosts: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside_paths: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plans: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elicitations: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incoming_prompts: Option<bool>,
}

/// The daemon dashboard (#2012, experimental flag `daemon-dashboard`; read only with it on).
/// `members` names the `remotes` this daemon reads for its dashboard, at most 16: with any, it
/// is a hub, and its `dashboard.fleet` shows each member's last overview and how fresh it is.
/// Each member is read with the credential `orrery remote enroll \<id> --dashboard` issued, and
/// with nothing else. Read when the daemon starts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrreryConfigDashboard {
    pub members: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigProgram {
    /// Workflow that accepts a Request and decomposes it.
    pub workflow: String,
    /// Workflow run per work item.
    pub item_workflow: String,
}

impl Default for OrreryConfigProgram {
    fn default() -> Self {
        Self {
            workflow: "program".to_owned(),
            item_workflow: "ai-sdlc".to_owned(),
        }
    }
}

/// Long-term planning defaults applied to plans created by Orrery (see docs/PLANNING.md).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigPlanning {
    /// Plan requests join unless the request says otherwise (`--var plan=\<key>`).
    pub plan: String,
    pub plan_name: String,
    pub policy: OrreryConfigPlanningPolicy,
    /// Partial: thresholds left out follow `scale` (see `RiskMatrixConfigSchema`).
    pub risk_matrix: RiskMatrixInput,
}

impl OrreryConfigPlanning {
    /// The fields without a default. The others have theirs.
    pub fn new(policy: OrreryConfigPlanningPolicy, risk_matrix: RiskMatrixInput) -> Self {
        Self {
            plan: "default".to_owned(),
            plan_name: "Default plan".to_owned(),
            policy,
            risk_matrix,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigPlanningPolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<SchedulingStrategy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weights: Option<SchedulingPolicyWeights>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_appetite: Option<RiskLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold_above_appetite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigate_first: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order_soft_dependencies: Option<bool>,
}

/// Project memory (#1395, #1396; experimental flag `project-memory`): read only with the flag on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigMemory {
    /// Whether entries marked `private` may be given to agent sessions in this workspace. Orrery
    /// does not know whether a repository is public, so the default is that they may not.
    pub private_entries: bool,
    /// The remote that names this workspace's repository, for entries placed in a repo. Set
    /// here by the owner, never read from the checkout, which an agent can change. Absent:
    /// no entry is placed in a repo here, and repo entries reach no session here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// A step's brief, pinned core included, in tokens (estimated at four characters each).
    pub brief_tokens: i64,
    /// Whether agent steps may search project memory mid-turn with Orrery's `memory_search` tool
    /// (#1398). A separate disclosure path from the brief, so off unless the owner opts in.
    pub search: bool,
    /// Whether agent steps may leave marks on the record and propose notes, with Orrery's
    /// `memory_mark` and `memory_propose` tools (#1401). Off unless the owner opts in.
    pub marks: bool,
    /// Pause learning (#1403): no consolidation and no admission while on, so nothing new is
    /// learned or made active; what memory holds is still read, briefed and searched.
    pub learning_paused: bool,
    /// How a learned note becomes active (#1403): `ask` (default), a person accepts every one;
    /// `auto`, the admission policy makes the narrowest ones active, those their owner said word
    /// for word in two different actions (undoable from the digest). One name per method in
    /// `MEMORY_ADMISSION_METHODS` (memory/admission.ts), which must name exactly these; it applies
    /// only while the run's admitted configuration agrees.
    pub admission: OrreryConfigMemoryAdmission,
    /// Consolidation (#1402): after a request ends, a built-in workflow reads its record and
    /// proposes notes for the person it worked for. It spends an agent turn per request, so it
    /// is off unless the owner opts in. It runs only in the daemon that owns the workspace.
    pub consolidate: OrreryConfigMemoryConsolidate,
    /// The promotion ladder's rules (#1404; `memory/promotion.ts`), applied after each
    /// consolidation. Starting values from the design, to be tuned against the benchmark.
    pub promotion: OrreryConfigMemoryPromotion,
}

impl OrreryConfigMemory {
    /// The fields without a default. The others have theirs.
    pub fn new(consolidate: OrreryConfigMemoryConsolidate, promotion: OrreryConfigMemoryPromotion) -> Self {
        Self {
            private_entries: false,
            repo: None,
            brief_tokens: 1500,
            search: false,
            marks: false,
            learning_paused: false,
            admission: OrreryConfigMemoryAdmission::Ask,
            consolidate,
            promotion,
        }
    }
}

orrery_schema::string_enum! {
    /// How a learned note becomes active (#1403): `ask` (default), a person accepts every one;
    /// `auto`, the admission policy makes the narrowest ones active, those their owner said word
    /// for word in two different actions (undoable from the digest). One name per method in
    /// `MEMORY_ADMISSION_METHODS` (memory/admission.ts), which must name exactly these; it applies
    /// only while the run's admitted configuration agrees.
    pub enum OrreryConfigMemoryAdmission {
        Ask = "ask",
        Auto = "auto",
    }
}

/// Consolidation (#1402): after a request ends, a built-in workflow reads its record and
/// proposes notes for the person it worked for. It spends an agent turn per request, so it
/// is off unless the owner opts in. It runs only in the daemon that owns the workspace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigMemoryConsolidate {
    pub enabled: bool,
    /// The workflow that consolidates; the shipped one is `memory-consolidate`.
    pub workflow: String,
    /// The agent that fills the workflow's `reviewer` role in this run only; absent: the config's reviewer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The model it runs, for that agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// An evidence-size limit: the most of a request's record the agent is shown, in
    /// characters. It bounds the input, not what the agent turn costs (that is `maxBudgetUsd`).
    pub evidence_chars: i64,
    /// The per-request spend cap, in US dollars: the most one request's consolidation may
    /// spend, all its attempts together. Each attempt's agent turn is capped at what is
    /// left, and a request with nothing left is not tried again. Claude Code enforces the
    /// cap on its estimate of the spend (the call that crosses it is spent), so only an
    /// agent with `driver: claude-agent-sdk` can consolidate under it; any other agent is
    /// refused before it starts, never run uncapped. Absent: no spend cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_budget_usd: Option<f64>,
}

impl Default for OrreryConfigMemoryConsolidate {
    fn default() -> Self {
        Self {
            enabled: false,
            workflow: "memory-consolidate".to_owned(),
            agent: None,
            model: None,
            evidence_chars: 24000,
            max_budget_usd: None,
        }
    }
}

/// The promotion ladder's rules (#1404; `memory/promotion.ts`), applied after each
/// consolidation. Starting values from the design, to be tuned against the benchmark.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigMemoryPromotion {
    /// The kinds the promotion policy may pin to the core (L3) by itself, once a note is
    /// read and confirmed often enough. Empty (the default): every pin is a person's, and a
    /// note that qualifies is only suggested. Kinds are written out here, as in
    /// `MemoryKindSchema` (which this file does not import), less `person`: a note about a
    /// person is never pinned by a policy.
    pub pin_kinds: Vec<OrreryConfigMemoryPromotionPinKinds>,
    /// How many times later work must have confirmed a note before it may be pinned.
    pub pin_confirmations: i64,
    /// How many briefs or search results must have carried a note before it may be pinned.
    pub pin_reads: i64,
    /// An inferred note never confirmed and not read for this many days fades (is marked stale).
    pub fade_days: i64,
}

impl Default for OrreryConfigMemoryPromotion {
    fn default() -> Self {
        Self {
            pin_kinds: Vec::new(),
            pin_confirmations: 2,
            pin_reads: 5,
            fade_days: 90,
        }
    }
}

orrery_schema::string_enum! {
    /// The kinds the promotion policy may pin to the core (L3) by itself, once a note is
    /// read and confirmed often enough. Empty (the default): every pin is a person's, and a
    /// note that qualifies is only suggested. Kinds are written out here, as in
    /// `MemoryKindSchema` (which this file does not import), less `person`: a note about a
    /// person is never pinned by a policy.
    pub enum OrreryConfigMemoryPromotionPinKinds {
        Preference = "preference",
        Convention = "convention",
        Lesson = "lesson",
        Rationale = "rationale",
        Context = "context",
    }
}

/// The mobile companion (#475; experimental flag `mobile-companion`): read only with the flag on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrreryConfigMobile {
    /// How attention alerts leave the daemon. Read when `orrery serve` starts. Absent or `none`:
    /// phones can register, and nothing is sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push: Option<MobilePushConfig>,
}

/// The coordinator agent (#1881; incubating flag `coordinator`, ADR 0014): read only with the
/// flag on. Like every setting outside `RELOADABLE_CONFIG_FIELDS`, an edit applies when the
/// daemon restarts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigCoordinator {
    /// The `agents\[]` id that hosts the coordinator's session. Absent: no coordinator agent, so a
    /// person's message is recorded and no turn starts. The agent must be one whose route can
    /// take its own tools away (see `ownTools` in `@orrery/agents`); any other is refused when
    /// the first turn opens it, with the reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// How many coordinator sessions may be live at once. Each holds a slot reserved for the
    /// coordinator, outside `limits.maxAgentSessions` and every agent and host cap, so a daemon
    /// whose slots are all busy can still be asked what is running.
    pub max_live_sessions: i64,
    /// A live session with no turn for this long is closed; its thread stays.
    pub idle_close_minutes: i64,
    /// Once the messages a thread has not summarized yet hold this many characters, the turn
    /// that crossed it ends by asking the session's model for a summary (`thread.summarized`), and
    /// a fresh session is primed from that summary and what follows it rather than from every
    /// message. The summary is labelled as the model's, never as a record. `0`: never summarize.
    pub summary_after_chars: i64,
    /// A closed thread's content is purged this many days after it closed: its journal keeps only
    /// ids, owner, event types and times (`thread.redacted`). A thread with an action that is not
    /// settled is kept until it is. `0`: keep closed threads forever.
    pub retention_days: i64,
    /// How long a proposed action waits for a person before it expires (into `expired`, never a
    /// yes): 24 hours by default, at most 7 days (#1885).
    pub action_expiry_minutes: i64,
    /// What the gateway does with each side-effect class of tool. `read` runs as the thread's
    /// owner (`allow`) or is not offered (`deny`). The other classes become actions that wait for
    /// a person (`ask`, the action gate, #1885) or are not offered (`deny`). The one exception,
    /// `memory_propose` (#1905, ADR 0014), is a private pending write for the owner to accept in
    /// the memory review, not an action; it is offered only under `mutate: ask`, and never under
    /// `mutate: deny`.
    pub approvals: OrreryConfigCoordinatorApprovals,
    /// The daemons this coordinator reaches as linked daemons (#1898): ids from `remotes\[]`, each
    /// enrolled for the coordinator (`orrery remote enroll \<id> --coordinator`), listed by
    /// `list_daemons` in this order after this daemon. Not a `peers:` key: peers belong to peer
    /// collaboration. A tailnet-bound remote also needs the `tailnet-hosts` feature.
    pub linked_daemons: Vec<String>,
    /// The limits of a mandate (#1894): the most actions one may cover and the longest it may
    /// last. A mandate request over either is refused, and a person can only narrow one. A
    /// mandate covers only what an `ask` class above offers, and never an answer, a revision,
    /// publishing or a draft. `maxActions: 0` turns mandates off: `request_mandate` is not
    /// offered and no mandate covers anything, so every change is an ordinary card.
    pub mandates: OrreryConfigCoordinatorMandates,
    /// One-off workflows (#2445, incubating `one-off-workflows`): the most agent turns a one-off
    /// run may take when its proposal names no limit. Unset: `ONE_OFF_DEFAULT_MAX_TURNS`. The
    /// approval card always shows the limit that applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_off_max_turns: Option<i64>,
}

impl OrreryConfigCoordinator {
    /// The fields without a default. The others have theirs.
    pub fn new(approvals: OrreryConfigCoordinatorApprovals, mandates: OrreryConfigCoordinatorMandates) -> Self {
        Self {
            agent: None,
            max_live_sessions: 1,
            idle_close_minutes: 10,
            summary_after_chars: 24000,
            retention_days: 30,
            action_expiry_minutes: 1440,
            approvals,
            linked_daemons: Vec::new(),
            mandates,
            one_off_max_turns: None,
        }
    }
}

/// What the gateway does with each side-effect class of tool. `read` runs as the thread's
/// owner (`allow`) or is not offered (`deny`). The other classes become actions that wait for
/// a person (`ask`, the action gate, #1885) or are not offered (`deny`). The one exception,
/// `memory_propose` (#1905, ADR 0014), is a private pending write for the owner to accept in
/// the memory review, not an action; it is offered only under `mutate: ask`, and never under
/// `mutate: deny`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrreryConfigCoordinatorApprovals {
    pub read: OrreryConfigCoordinatorApprovalsRead,
    pub message: OrreryConfigCoordinatorApprovalsMessage,
    pub mutate: OrreryConfigCoordinatorApprovalsMutate,
    pub run: OrreryConfigCoordinatorApprovalsRun,
}

impl Default for OrreryConfigCoordinatorApprovals {
    fn default() -> Self {
        Self {
            read: OrreryConfigCoordinatorApprovalsRead::Allow,
            message: OrreryConfigCoordinatorApprovalsMessage::Ask,
            mutate: OrreryConfigCoordinatorApprovalsMutate::Ask,
            run: OrreryConfigCoordinatorApprovalsRun::Ask,
        }
    }
}

orrery_schema::string_enum! {
    pub enum OrreryConfigCoordinatorApprovalsRead {
        Allow = "allow",
        Deny = "deny",
    }
}

orrery_schema::string_enum! {
    pub enum OrreryConfigCoordinatorApprovalsMessage {
        Ask = "ask",
        Deny = "deny",
    }
}

orrery_schema::string_enum! {
    pub enum OrreryConfigCoordinatorApprovalsMutate {
        Ask = "ask",
        Deny = "deny",
    }
}

orrery_schema::string_enum! {
    pub enum OrreryConfigCoordinatorApprovalsRun {
        Ask = "ask",
        Deny = "deny",
    }
}

/// The limits of a mandate (#1894): the most actions one may cover and the longest it may
/// last. A mandate request over either is refused, and a person can only narrow one. A
/// mandate covers only what an `ask` class above offers, and never an answer, a revision,
/// publishing or a draft. `maxActions: 0` turns mandates off: `request_mandate` is not
/// offered and no mandate covers anything, so every change is an ordinary card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrreryConfigCoordinatorMandates {
    pub max_actions: i64,
    pub max_hours: i64,
}

impl Default for OrreryConfigCoordinatorMandates {
    fn default() -> Self {
        Self {
            max_actions: 20,
            max_hours: 24,
        }
    }
}

/// `ExperimentalOptInsSchema`
pub static EXPERIMENTAL_OPT_INS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1416);
/// `WorkspaceProviderConfigSchema`
pub static WORKSPACE_PROVIDER_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 1427);
/// `MobilePushConfigSchema`
pub static MOBILE_PUSH_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 1437);
/// `HumanInputConfigSchema`
pub static HUMAN_INPUT_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 1444);
/// `OrreryConfigSchema`
pub static ORRERY_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 1554);
orrery_schema::parsed!(WorkspaceProviderConfig, WORKSPACE_PROVIDER_CONFIG_SCHEMA);
orrery_schema::parsed!(MobilePushConfig, MOBILE_PUSH_CONFIG_SCHEMA);
orrery_schema::parsed!(HumanInputConfig, HUMAN_INPUT_CONFIG_SCHEMA);
orrery_schema::parsed!(OrreryConfig, ORRERY_CONFIG_SCHEMA);
