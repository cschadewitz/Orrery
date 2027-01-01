//! Who a caller is once the transport has verified them, and what they may do.
//!
//! A principal is always made here, on the server, from a verified credential record or from
//! the explicit loopback compatibility mode. Nothing a caller sends - a params field, a header,
//! a subscription id - ever names one. Three things are kept apart on purpose:
//!
//! - **Authentication** (credentials.rs, transport.rs) decides *which* principal this is.
//! - **Operation authorization** (operations.rs) decides whether that principal may call a
//!   method at all: a permission name per operation, deny by default.
//! - **Resource authorization** (resources.rs, guard.rs) decides which runs, workflows and
//!   artifacts the call may see or touch: a scope per principal.

use std::fmt;

use indexmap::IndexSet;
use serde::{Deserialize, Serialize};

use crate::parse::present;
use orrery_core::features::{feature_enabled, feature_enabled_by_env};

macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident = $text:literal,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$doc])* #[serde(rename = $text)] $variant,)*
        }

        impl $name {
            /// Every name, in the order the TypeScript declares them.
            pub const ALL: &'static [$name] = &[$($name::$variant,)*];

            pub const fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text,)* }
            }

            pub fn parse(text: &str) -> Option<$name> {
                match text { $($text => Some($name::$variant),)* _ => None }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

names! {
    /// The operation grants. Each daemon method needs exactly one of these (operations.rs has the
    /// inventory); a credential holds a list of them. They are deliberately coarser than methods
    /// - a client is granted "read runs", not "call runs.events" - and deliberately finer than
    /// "read" and "write": answering a gate, writing a standing permission rule, and editing the
    /// configuration are each their own grant, because each is a different thing to trust a
    /// client with.
    Permission {
        /// Advisory host aggregate telemetry (#491): in the owner, client and dashboard presets only.
        HostTelemetryRead = "host.telemetry.read",
        /// runs.list/get/events, inputs.list, claims.list, and run notifications on a socket.
        RunsRead = "runs.read",
        /// artifacts.list/get: artifact metadata and bodies.
        ArtifactsRead = "artifacts.read",
        /// workflows.list/get and workflows.changed.
        WorkflowsRead = "workflows.read",
        /// runs.start, and the reserved workflows.validateInputs preflight.
        RunsStart = "runs.start",
        /// runs.resume and runs.cancel.
        RunsControl = "runs.control",
        /// inputs.answer for one gate or permission ask: a one-time answer.
        InputsAnswer = "inputs.answer",
        /// inputs.answer with `always`: writing a standing permission rule to the sidecar.
        PermissionsGrant = "permissions.grant",
        /// claims.release.
        ClaimsRelease = "claims.release",
        /// The nine plan reads and plan.changed; plan-scoped principals hold it for their plans (#366).
        PlanRead = "plan.read",
        /// dependencies.waive, decisions.decide, decisions.reopen, risks.update.
        PlanWrite = "plan.write",
        /// agents.list and agent.changed.
        AgentsRead = "agents.read",
        /// agents.ping: spawns an agent to shake hands with it.
        AgentsPing = "agents.ping",
        /// config.get, which returns the configuration's unredacted bytes, and config.changed.
        ConfigRead = "config.read",
        /// config.set.
        ConfigWrite = "config.write",
        /// The update coordinator's maintenance method.
        DaemonMaintenance = "daemon.maintenance",
        /// secrets.list and secrets.check: secret reference metadata, never a value (#336).
        SecretsRead = "secrets.read",
        /// The principal's runs may receive values for the references its `secrets` grant names (#336).
        SecretsUse = "secrets.use",
        /// The principal's runs may be given the catalog MCP servers its `capabilities` grant names (#337).
        CapabilitiesUse = "capabilities.use",
        /// Project memory reads (#1395, experimental flag `project-memory`); never in the bounded client preset.
        MemoryRead = "memory.read",
        /// Project memory writes (#1395): add, supersede, pin, unpin, forget; never in the bounded client preset.
        MemoryWrite = "memory.write",
        /// Pair, list, rename, revoke and set the policy of mobile devices (#472, experimental flag
        /// `mobile-companion`). The owner preset's only, and only while the flag is on.
        DevicesManage = "devices.manage",
        /// The coordinator (#1880, incubating flag `coordinator`): open, read, talk in and close one's own
        /// threads, cancel a turn, stop the coordinator; never in the bounded client preset.
        CoordinatorUse = "coordinator.use",
        /// Feedback trigger reads (#1852, experimental flag `feedback-triggers`): triggers.list/get and
        /// triggers.changed.
        TriggersRead = "triggers.read",
        /// Feedback trigger mutations (#1852): pause and resume a binding. Nothing answers under it in 2.79.
        TriggersManage = "triggers.manage",
        /// Agent-designed UI reads (#1965, #1967, #1972; incubating flag `agent-ui`): the catalog, the
        /// validator, and the caller's own views with `ui.changed` and the comments on them. A view's
        /// data is never read under this grant. Never in the bounded client preset.
        UiRead = "ui.read",
        /// Agent-designed UI proposals (#1967): `ui.views.save`, which adds a draft or a revision to
        /// the caller's own views and moves nothing a person sees. With `ui.read` it is all a proposer
        /// holds (an outside agent's credential, the coordinator's gateway). Never in the bounded
        /// client preset.
        UiPropose = "ui.propose",
        /// Agent-designed UI decisions (#1967, #1972): activate, pin, unpin, rename, delete, comment and
        /// resolve a comment. The person's own authority over their views; a save or a comment is
        /// recorded as a person's only on a call that holds it.
        /// Never given to a proposer, and never in the bounded client preset.
        UiManage = "ui.manage",
        /// Agent-designed UI data (#1968): `ui.data.query`, which has the daemon resolve the bindings of
        /// a stored revision of the caller's own view. The viewer's authority, apart from `ui.read` on
        /// purpose: reading the catalog, the validator and a view's spec never carries the right to see
        /// what the view shows. Each binding is then read as the caller under the grant its own source
        /// names. Never given to a proposer, and never in the bounded client preset.
        UiDataRead = "ui.data.read",
        /// Trusting and revoking hooks (#1934, experimental flag `hooks`): what lets a hook's program run on
        /// the daemon's host. Owner preset only, and only with the flag on; never in the bounded client preset.
        HooksTrust = "hooks.trust",
        /// The principal's runs may collaborate as peers (#373, experimental flag `peer-collaboration`):
        /// their agent steps may join collaboration groups and exchange messages. Issued only while the
        /// flag is on, and counted only while it is on (`granted_permissions`). Stored here; the peer
        /// service is what asks for it at each operation.
        PeersUse = "peers.use",
        /// The principal may itself be a participant in a collaboration scope (#1890, protocol 2.104;
        /// experimental flags `peer-collaboration` and `coordinator`): its coordinator threads may join a
        /// run's collaboration as it, read their inbox and send. Issued and counted only while both flags
        /// are on. A different trust from `peers.use`, which covers the principal's own runs.
        PeersParticipate = "peers.participate",
        /// Reading a file in the workspace of a run the principal may see (#2539, incubating flag
        /// `remote-files`), besides `runs.read`: far more than the artifacts a run chose to record, so it
        /// is a grant of its own. In the owner, operator and client presets only while the flag is on, and
        /// counted only while it is on. Never in the viewer, dashboard or coordinator preset.
        FilesRead = "files.read",
    }
}

names! {
    /// What a device credential may hold (#472). These are not `Permission`s on purpose: no preset,
    /// no `--permission` flag and no operation outside `MOBILE_OPERATIONS` (operations.rs) can name
    /// one, and a principal that is not a device never holds one.
    MobilePermission {
        /// The mobile read contract, once the read facade serves it.
        Read = "mobile.read",
        /// The device credential's own command grant (#476). Only the owner's `devices.setPolicy` or
        /// `devices.setMode` with `commands` adds it to the enrollment's credential, and `read-only`
        /// takes it away. With the enrollment's policy, it lets that credential act, by itself, with
        /// exactly the permission a served kind needs (`inputs.answer` or `runs.control`), within its
        /// own scope. It is never a `Permission`, and never reaches another credential of the person.
        Command = "mobile.command",
        /// The single-use pairing credential's only grant.
        Pair = "mobile.pair",
    }
}

/// A set that keeps the order its members were added in, as a JavaScript `Set` does.
pub type PermissionSet = IndexSet<Permission>;
pub type MobilePermissionSet = IndexSet<MobilePermission>;

use Permission::*;

/// Project memory's grants (#1395). A credential gets them with the owner preset only while the
/// `project-memory` flag is on (`owner_preset_permissions`): a release from before them refuses a
/// credentials file that names a permission it does not know, so a credential issued with the
/// flag off must not hold them. Promoting the flag needs that downgrade answered first.
pub const MEMORY_PERMISSIONS: &[Permission] = &[MemoryRead, MemoryWrite];

/// Device administration's grant (#472). Issued with the owner preset only while the
/// `mobile-companion` flag is on, and stored apart from `permissions` (`devicePermissions` in
/// credentials.rs), for the reason the memory grants are: a release from before it refuses a
/// credentials file that names a permission it does not know.
pub const DEVICE_ADMIN_PERMISSIONS: &[Permission] = &[DevicesManage];

/// The coordinator's grant (#1880), held back from the owner preset like the memory grants: only
/// while the `coordinator` flag is on, because a release from before it refuses a credentials file
/// naming it. Promoting the flag needs that downgrade answered first.
pub const COORDINATOR_PERMISSIONS: &[Permission] = &[CoordinatorUse];

/// Feedback triggers' grants (#1852), on the same terms as `MEMORY_PERMISSIONS`: with the owner
/// preset only while `feedback-triggers` is on, and stored apart from `permissions`
/// (`triggerPermissions`) so a release from before them reads the file and grants neither.
pub const TRIGGER_PERMISSIONS: &[Permission] = &[TriggersRead, TriggersManage];

/// Agent-designed UI's grants (#1965). Like the memory grants, a credential gets them with the
/// owner preset only while the `agent-ui` flag is on, and a record keeps them apart from
/// `permissions` (`uiPermissions`), so a release from before them still reads the file. Unlike
/// them they are not workspace-wide: they cover only the caller's own views, and what a view
/// shows is read as its caller, so a restricted scope may hold them.
pub const UI_PERMISSIONS: &[Permission] = &[UiRead, UiPropose, UiManage, UiDataRead];

/// All a proposer holds of the view grants (ADR 0016, "Authority"): read the catalog and the
/// principal's own views, and add a draft or a revision. A credential issued with these and
/// without `UI_OWNER_PERMISSIONS` cannot keep, switch, pin, rename or delete a view, or have one's
/// data resolved, through any method, and what it saves is recorded as an agent's.
pub const UI_PROPOSER_PERMISSIONS: &[Permission] = &[UiRead, UiPropose];

/// What only the person's own credential holds: the decisions about a view, and its data.
pub const UI_OWNER_PERMISSIONS: &[Permission] = &[UiManage, UiDataRead];

/// The hooks grant (#1934), like the memory grants: in the owner preset only while the `hooks` flag
/// is on, and stored apart from `permissions` (`hookPermissions`) so a release from before it
/// still reads the credentials file.
pub const HOOK_PERMISSIONS: &[Permission] = &[HooksTrust];

/// Peer collaboration's grant (#373). Like the memory grants it is kept in a field of its own on a
/// credential (`peerPermissions`) and given by the owner preset only while `peer-collaboration`
/// is on, so a release from before it still reads the credentials file. It is not a workspace
/// grant: a restricted principal's own runs may collaborate.
pub const PEER_PERMISSIONS: &[Permission] = &[PeersUse];

/// A principal may itself be a participant (#1890; reserved by #373, ADR 0013 "Compatibility with a
/// daemon-level coordinator"). A different trust from `peers.use`. Kept in a field of its own on a
/// credential (`participatePermissions`), so a release from before it reads the file and grants
/// none; issued and counted only while both `peer-collaboration` and `coordinator` are on
/// (`peer_participation_enabled`).
pub const PEER_PARTICIPATE_PERMISSION: Permission = PeersParticipate;
pub const PEER_PARTICIPATE_PERMISSIONS: &[Permission] = &[PEER_PARTICIPATE_PERMISSION];

/// Whether principal participation (#1890) is on: both its flags.
pub fn peer_participation_enabled() -> bool {
    feature_enabled("peer-collaboration") && feature_enabled("coordinator")
}

/// The incubating flag a run's files are behind (#2533).
pub const REMOTE_FILES_FLAG: &str = "remote-files";

/// The workspace file grant (#2539). Like the memory grants it is kept in a field of its own on a
/// credential (`filePermissions`), so a release from before it still reads the credentials file and
/// grants none. It is not a workspace-wide grant: it covers the runs the principal may see, so a
/// restricted scope may hold it.
pub const FILE_PERMISSIONS: &[Permission] = &[FilesRead];

/// The presets that carry `FILE_PERMISSIONS`, only while `remote-files` is on.
const FILE_PRESETS: &[PresetName] = &[PresetName::Owner, PresetName::Operator, PresetName::Client];

/// Grants a flag adds to the owner preset, which `PresetName::Owner` itself therefore leaves out.
const FLAGGED_PERMISSIONS: &[&[Permission]] = &[
    MEMORY_PERMISSIONS,
    DEVICE_ADMIN_PERMISSIONS,
    COORDINATOR_PERMISSIONS,
    TRIGGER_PERMISSIONS,
    UI_PERMISSIONS,
    HOOK_PERMISSIONS,
    PEER_PERMISSIONS,
    PEER_PARTICIPATE_PERMISSIONS,
    FILE_PERMISSIONS,
];

/// The owner preset's permissions as issued now: the memory grants only with `project-memory` on,
/// device administration only with `mobile-companion` on, the coordinator's only with
/// `coordinator` on, the trigger grants only with `feedback-triggers` on, the view grants only
/// with `agent-ui` on, the hooks grant only with `hooks` on, the peer grant only with
/// `peer-collaboration` on, `peers.participate` only with both `peer-collaboration` and
/// `coordinator` on (#1890), and the workspace file grant only with `remote-files` on (#2539).
pub fn owner_preset_permissions() -> Vec<Permission> {
    owner_permissions_with(feature_enabled)
}

fn owner_permissions_with(on: impl Fn(&str) -> bool) -> Vec<Permission> {
    let mut granted = PresetName::Owner.permissions();
    for (on, permissions) in [
        (on("project-memory"), MEMORY_PERMISSIONS),
        (on("mobile-companion"), DEVICE_ADMIN_PERMISSIONS),
        (on("coordinator"), COORDINATOR_PERMISSIONS),
        (on("feedback-triggers"), TRIGGER_PERMISSIONS),
        (on("agent-ui"), UI_PERMISSIONS),
        (on("hooks"), HOOK_PERMISSIONS),
        (on("peer-collaboration"), PEER_PERMISSIONS),
        (
            on("peer-collaboration") && on("coordinator"),
            PEER_PARTICIPATE_PERMISSIONS,
        ),
        (on(REMOTE_FILES_FLAG), FILE_PERMISSIONS),
    ] {
        if on {
            granted.extend_from_slice(permissions);
        }
    }
    granted
}

/// The coordinator preset's permissions as issued now (#1890): its reads, and `peers.participate`
/// (which #1853 reserved for it) only with both of its flags on. On the daemon that issues it, the
/// grant lets nothing participate by itself: a principal participant is only ever a coordinator
/// thread of that daemon, so a linked daemon's coordinator holding it reaches no peer method there.
pub fn coordinator_preset_permissions() -> Vec<Permission> {
    let mut granted = PresetName::Coordinator.permissions();
    if peer_participation_enabled() {
        granted.extend_from_slice(PEER_PARTICIPATE_PERMISSIONS);
    }
    granted
}

/// What a credential issued from `preset` holds now: the preset's own list and what a flag that is
/// on adds to it. `PresetName::permissions` alone is only the part no flag decides.
pub fn preset_permissions(preset: PresetName) -> Vec<Permission> {
    match preset {
        PresetName::Owner => owner_preset_permissions(),
        PresetName::Coordinator => coordinator_preset_permissions(),
        preset => {
            let mut granted = preset.permissions();
            if FILE_PRESETS.contains(&preset) && feature_enabled(REMOTE_FILES_FLAG) {
                granted.extend_from_slice(FILE_PERMISSIONS);
            }
            granted
        }
    }
}

/// The audience of a device credential. It is what fences one (guard.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceAudience {
    #[serde(rename = "mobile")]
    Mobile,
}

/// The enrollment a device credential is bound to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceBinding {
    pub enrollment_id: String,
    pub audience: DeviceAudience,
}

/// Permissions over things that belong to the whole workspace rather than to a run: the
/// configuration, the plan (which links runs across every owner), the agent registry (whose
/// health view names what is claimed), standing permission rules and admission. A principal
/// whose resource scope is restricted cannot hold them - they would show it, or let it change,
/// what its scope hides - so a credential that asks for one is refused at issue and the check
/// refuses it again at call time.
pub const WORKSPACE_PERMISSIONS: &[Permission] = &[
    PermissionsGrant,
    PlanRead,
    PlanWrite,
    AgentsRead,
    AgentsPing,
    ConfigRead,
    ConfigWrite,
    DaemonMaintenance,
    SecretsRead,
    MemoryRead,
    MemoryWrite,
    DevicesManage,
    CoordinatorUse,
    TriggersRead,
    TriggersManage,
    HooksTrust,
];

/// `"*"` or a list: every one, or those named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Grant<T> {
    All,
    Only(Vec<T>),
}

impl<T> Grant<T> {
    pub fn is_all(&self) -> bool {
        matches!(self, Grant::All)
    }

    pub fn listed(&self) -> Option<&[T]> {
        match self {
            Grant::All => None,
            Grant::Only(items) => Some(items),
        }
    }
}

impl<T: Serialize> Serialize for Grant<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Grant::All => serializer.serialize_str("*"),
            Grant::Only(items) => items.serialize(serializer),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Grant<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw<T> {
            Text(String),
            Only(Vec<T>),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Text(text) if text == "*" => Ok(Grant::All),
            Raw::Text(_) => Err(serde::de::Error::custom("expected \"*\" or a list")),
            Raw::Only(items) => Ok(Grant::Only(items)),
        }
    }
}

/// Which runs of its workflows a scope covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunScope {
    All,
    Owned,
}

/// Which resources a principal's grants apply to.
///
/// `workflows` limits everything by the *root* workflow id: the workflows it may list, read
/// and launch, and the runs it may see (a run's access is its root run's, so a child running a
/// sub-workflow is reachable exactly when its parent is). `runs` says whether it sees every run
/// of those workflows (`all`) or only the runs it started itself, and their descendants
/// (`owned`). Runs that predate authentication have no owner, so only an `all` principal sees
/// them.
///
/// `plans` (#366) limits the plan methods to the plans it names, each by id or key. Absent is
/// `"*"`, which is what every record issued before it meant. A list makes the scope restricted
/// (workspace grants are refused) and is the only way a restricted scope holds a plan grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceScope {
    pub workflows: Grant<String>,
    pub runs: RunScope,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub plans: Option<Grant<String>>,
}

/// `UNRESTRICTED`.
pub fn unrestricted() -> ResourceScope {
    ResourceScope {
        workflows: Grant::All,
        runs: RunScope::All,
        plans: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretProvider {
    Env,
    File,
}

impl SecretProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            SecretProvider::Env => "env",
            SecretProvider::File => "file",
        }
    }
}

/// The one purpose a secret or a disclosure is granted for, other than delivery to an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewJudge {
    #[serde(rename = "review-judge")]
    ReviewJudge,
}

impl ReviewJudge {
    pub const TEXT: &'static str = "review-judge";
}

/// One secret a principal may use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretGrantEntry {
    pub secret: String,
    pub provider: SecretProvider,
    pub host: String,
    /// The host's endpoint binding when granted (`secret_host_binding`).
    pub binding: String,
    /// #701: a grant for a secret pinned to a destination is a review-judge grant for that
    /// one destination. It never covers delivery to an agent, and an entry without these
    /// (an agent grant) never covers a judge's use.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub purpose: Option<ReviewJudge>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// A review-judge grant's source binding (`secret_source_binding`): the variable the value
    /// is read from. Rotating the value there is covered; pointing the id elsewhere is not.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// The secret references a principal may use (#336): every one (`*`), or each id together
/// with its provider, the host it is bound to and that host's endpoint binding. A grant does
/// not follow an id the config rebinds to another host or provider, nor a host id pointed at
/// another endpoint. See docs/secret-use-authority.md.
pub type SecretGrant = Grant<SecretGrantEntry>;

names! {
    FeedbackSecretPurpose {
        /// Read the provider.
        Source = "feedback-source",
        /// Publish to it.
        Publisher = "feedback-publisher",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeedbackSecretProvider {
    Env,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackSecretGrantEntry {
    pub secret: String,
    pub provider: FeedbackSecretProvider,
    pub host: String,
    pub binding: String,
    pub purpose: FeedbackSecretPurpose,
    pub destination: String,
    pub source: String,
}

/// The feedback-trigger tokens (#1852, experimental) a principal may have Orrery read for it: each
/// entry one secret, pinned to one destination for one purpose (`feedback-source` to read the
/// provider, `feedback-publisher` to publish), on one host with its endpoint binding, read from one
/// source (`secret_source_binding`). There is no wildcard, and `secrets: "*"` does not cover these
/// uses. Kept apart from `secrets` so a release from before it drops the field and reads the record
/// as granting none, instead of refusing the whole credentials file over a purpose it does not know.
pub type FeedbackSecretGrant = Vec<FeedbackSecretGrantEntry>;

/// Whether `grant` names exactly this use: every field equal.
pub fn feedback_grant_covers(grant: Option<&FeedbackSecretGrant>, use_: &FeedbackSecretGrantEntry) -> bool {
    grant.is_some_and(|grant| grant.contains(use_))
}

/// What `grant_covers` is asked about: one secret, read by a provider, on a host, for a purpose.
#[derive(Clone, Copy, Debug)]
pub struct SecretUseQuery<'a> {
    pub secret: &'a str,
    pub provider: &'a str,
    pub host_id: &'a str,
    pub host_binding: &'a str,
    pub purpose: Option<ReviewJudge>,
    pub destination: Option<&'a str>,
    pub source_binding: Option<&'a str>,
}

/// Whether `grant` covers one use: that secret, read by that provider, on that host, for that
/// purpose. An agent use carries no purpose; a review-judge use (#701) carries its destination,
/// and only an entry for the same purpose and destination covers it. `*` covers every use.
pub fn grant_covers(grant: Option<&SecretGrant>, use_: SecretUseQuery<'_>) -> bool {
    match grant {
        None => false,
        Some(Grant::All) => true,
        Some(Grant::Only(entries)) => entries.iter().any(|g| {
            g.secret == use_.secret
                && g.provider.as_str() == use_.provider
                && g.host == use_.host_id
                && g.binding == use_.host_binding
                && g.purpose == use_.purpose
                && g.destination.as_deref() == use_.destination
                && g.source.as_deref() == use_.source_binding
        }),
    }
}

/// The request schemas a disclosure grant may name: `PLAIN_RULE_REQUEST_SCHEMAS` in orrery-judge.
/// The old product name stays: it is the judge wire format named in issued disclosure grants and
/// hashed into the provider version.
pub const JUDGE_DISCLOSURE_REQUEST_SCHEMAS: &[&str] = &[
    "orca-plain-rule-request/v1",
    "orca-plain-rule-request/edit/v1",
    "orca-plain-rule-request/mcp/v1",
    "orca-plain-rule-request/command/v1",
    "orca-plain-rule-request/network/v1",
    "orca-plain-rule-request/outside-path/v1",
    "orca-plain-rule-request/plan/v1",
    "orca-plain-rule-request/elicitation/v1",
    "orca-plain-rule-request/prompt/v1",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DisclosureGrantEntry {
    pub purpose: ReviewJudge,
    pub destination: String,
    pub provider_version: String,
    /// One entry per class the owner lets a judge see (#701 per-kind switches): reads and searches,
    /// and the experimental edit, MCP and command classes, each its own wire format and grant.
    /// One of `JUDGE_DISCLOSURE_REQUEST_SCHEMAS`.
    pub request_schema: String,
}

/// What a principal's runs may send to a plain-rule review judge (#701): the owner's approval that
/// the evidence of an action may be disclosed to one destination, through one provider
/// configuration, in one wire format. Each entry is exactly the disclosure query a prepared judge
/// asks for (`plain_rule_disclosure_query`), so a changed destination, provider, model, prompt or
/// wire format is not covered until it is granted again. There is no wildcard.
pub type DisclosureGrant = Vec<DisclosureGrantEntry>;

/// Whether `grant` names exactly this disclosure: same purpose, destination, provider version and
/// wire format.
pub fn disclosure_grant_entry<'a>(
    grant: Option<&'a DisclosureGrant>,
    purpose: &str,
    destination: &str,
    provider_version: &str,
    request_schema: &str,
) -> Option<&'a DisclosureGrantEntry> {
    grant?.iter().find(|g| {
        purpose == ReviewJudge::TEXT
            && g.destination == destination
            && g.provider_version == provider_version
            && g.request_schema == request_schema
    })
}

/// The two kinds of catalog capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CapabilityKind {
    McpServer,
    Skill,
}

/// `true`, and nothing else: the value of `any`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct True;

impl Serialize for True {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(true)
    }
}

impl<'de> Deserialize<'de> for True {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? {
            Ok(True)
        } else {
            Err(serde::de::Error::custom("expected true"))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CapabilityGrantEntry {
    Any(AnyCapability),
    One(OneCapability),
}

/// Every entry of one kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnyCapability {
    pub kind: CapabilityKind,
    pub any: True,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum OneCapability {
    McpServer {
        id: String,
        host: String,
        binding: String,
        /// `mcp_server_definition_digest` of the definition when granted.
        definition: String,
    },
    Skill {
        id: String,
        /// The skill's content digest when granted: an edited skill is not covered.
        digest: String,
    },
}

/// The catalog capabilities a principal's runs may be given (#337). A list of entries, each of
/// one kind: an MCP server id together with the host it runs on, that host's endpoint binding
/// and the server's definition digest when granted; a skill id with its content digest; or
/// every entry of one kind (`{ kind, any: true }`). A grant does not follow an id the config
/// points at another command, nor a host id pointed at another endpoint, nor an edited skill.
///
/// The bare `"*"` keeps the meaning `--mcp-server '*'` first gave it: every catalog **MCP
/// server**, and no skill. A wildcard never crosses kinds by itself: a credential is given
/// every skill only by an explicit `{ kind: "skill", any: true }` entry. See
/// docs/secret-use-authority.md.
pub type CapabilityGrant = Grant<CapabilityGrantEntry>;

/// Every catalog MCP server and every catalog skill, each kind named explicitly.
pub fn every_capability() -> CapabilityGrant {
    let any = |kind| CapabilityGrantEntry::Any(AnyCapability { kind, any: True });
    Grant::Only(vec![any(CapabilityKind::McpServer), any(CapabilityKind::Skill)])
}

/// Whether `grant` gives every entry of `kind`. The bare `"*"` gives every server only.
pub fn grants_every(grant: Option<&CapabilityGrant>, kind: CapabilityKind) -> bool {
    match grant {
        None => false,
        Some(Grant::All) => kind == CapabilityKind::McpServer,
        Some(Grant::Only(entries)) => entries.iter().any(|g| match g {
            CapabilityGrantEntry::Any(any) => any.kind == kind,
            CapabilityGrantEntry::One(_) => false,
        }),
    }
}

/// Whether `principal` may be the one an `mcp` hook uses catalog server `server` as (#1943), checked
/// when the hook is trusted: it holds `capabilities.use` and its grant names the server (by id, or
/// every server). The full check of one use, the definition and host included, is made again at
/// every call (`capability_grant_covers`).
pub fn hook_server_named(principal: &Principal, server: &str) -> bool {
    let grant = principal.capabilities.as_ref();
    let named = |entries: &[CapabilityGrantEntry]| {
        entries
            .iter()
            .any(|g| matches!(g, CapabilityGrantEntry::One(OneCapability::McpServer { id, .. }) if id == server))
    };
    holds(principal, CapabilitiesUse)
        && (grants_every(grant, CapabilityKind::McpServer) || grant.and_then(Grant::listed).is_some_and(named))
}

/// One capability a run is about to be given.
#[derive(Clone, Copy, Debug)]
pub enum CapabilityUseQuery<'a> {
    McpServer {
        id: &'a str,
        host_id: &'a str,
        host_binding: &'a str,
        definition: &'a str,
        trusted_executable: bool,
    },
    Skill {
        id: &'a str,
        digest: &'a str,
    },
}

/// Whether `grant` covers one use. A server: that id, defined that way, on that host and
/// endpoint, and only when its command was checked on that host to be a trusted executable
/// (`TRUSTED_EXECUTABLE_POLICY`: an absolute, canonical, administrator-owned path), so the
/// definition pinned names the program itself rather than whatever a `PATH` search, a working
/// directory, a symbolic link or a writable directory turns up. A skill: that id with exactly
/// that content digest.
pub fn capability_grant_covers(grant: Option<&CapabilityGrant>, use_: CapabilityUseQuery<'_>) -> bool {
    let kind = match use_ {
        CapabilityUseQuery::McpServer { .. } => CapabilityKind::McpServer,
        CapabilityUseQuery::Skill { .. } => CapabilityKind::Skill,
    };
    if grants_every(grant, kind) {
        return true;
    }
    let Some(entries) = grant.and_then(Grant::listed) else {
        return false;
    };
    entries.iter().any(|entry| match (entry, use_) {
        (
            CapabilityGrantEntry::One(OneCapability::Skill { id, digest }),
            CapabilityUseQuery::Skill { id: used, digest: now },
        ) => id == used && digest == now,
        (
            CapabilityGrantEntry::One(OneCapability::McpServer {
                id,
                host,
                binding,
                definition,
            }),
            CapabilityUseQuery::McpServer {
                id: used,
                host_id,
                host_binding,
                definition: now,
                trusted_executable,
            },
        ) => trusted_executable && id == used && host == host_id && binding == host_binding && definition == now,
        _ => false,
    })
}

/// Every workflow, every run and every plan: the scope that skips resource checks entirely.
pub fn is_unrestricted(scope: &ResourceScope) -> bool {
    runs_unrestricted(scope) && !plans_restricted(scope)
}

/// Every workflow and every run, whatever the plan scope says. The run checks only ask this:
/// a plan list narrows the plans, not the runs.
pub fn runs_unrestricted(scope: &ResourceScope) -> bool {
    scope.workflows.is_all() && scope.runs == RunScope::All
}

/// Whether the scope names its plans, so the plan methods check each plan against it (#366).
pub fn plans_restricted(scope: &ResourceScope) -> bool {
    matches!(scope.plans, Some(Grant::Only(_)))
}

/// Whether a plan, known by its id and key, is in the scope. An entry may name either.
pub fn plan_allowed(scope: &ResourceScope, id: &str, key: &str) -> bool {
    match &scope.plans {
        Some(Grant::Only(plans)) => plans.iter().any(|plan| plan == id || plan == key),
        Some(Grant::All) | None => true,
    }
}

/// The grants a plan-scoped principal may hold, for its own plans only.
pub const PLAN_PERMISSIONS: &[Permission] = &[PlanRead, PlanWrite];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrincipalKind {
    Credential,
    Local,
}

impl PrincipalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PrincipalKind::Credential => "credential",
            PrincipalKind::Local => "local",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Principal {
    /// Stable across credential rotation: ownership and audit are recorded against this.
    pub id: String,
    pub kind: PrincipalKind,
    /// The credential that authenticated this call, for audit and revocation. Never the secret.
    pub credential_id: Option<String>,
    pub permissions: PermissionSet,
    pub scope: ResourceScope,
    /// The secret references this principal may use; none when absent (#336).
    pub secrets: Option<SecretGrant>,
    /// The catalog capabilities this principal's runs may be given; none when absent (#337).
    pub capabilities: Option<CapabilityGrant>,
    /// What this principal's runs may disclose to a plain-rule review judge; none when absent (#701).
    pub disclosures: Option<DisclosureGrant>,
    /// The feedback-trigger tokens Orrery may read for this principal; none when absent (#1852).
    pub feedback_secrets: Option<FeedbackSecretGrant>,
    /// When the credential behind this principal expires, if it does (ISO).
    pub expires_at: Option<String>,
    /// Set when the credential is a device's (#472). Such a principal holds no `Permission` at all
    /// and may call only the methods in `MOBILE_OPERATIONS`, each under one of `mobile_permissions`.
    pub device: Option<DeviceBinding>,
    /// A device principal's grants; absent on every other principal.
    pub mobile_permissions: Option<MobilePermissionSet>,
}

impl Principal {
    /// `{ principalId, credentialId? }`: who a write is recorded as.
    pub fn actor(&self) -> orrery_model::MutationActor {
        orrery_model::MutationActor {
            principal_id: self.id.clone(),
            credential_id: self.credential_id.clone(),
            via: None,
        }
    }
}

/// Whether the principal holds `permission`, with the workspace rule applied: a restricted
/// principal never holds a workspace-wide permission, whatever its record says.
pub fn holds(principal: &Principal, permission: Permission) -> bool {
    // A device holds none, whatever its record says: its audience is the mobile table alone.
    if principal.device.is_some() {
        return false;
    }
    if !principal.permissions.contains(&permission) {
        return false;
    }
    !WORKSPACE_PERMISSIONS.contains(&permission) || is_unrestricted(&principal.scope)
}

/// Whether the principal holds a plan grant for the plan methods (#366): as `holds` says, or,
/// for a scope that names its plans, from its record alone. Each call is then checked against
/// the plan it names. Use it only where that per-plan check follows.
pub fn holds_plan(principal: &Principal, permission: Permission) -> bool {
    if holds(principal, permission) {
        return true;
    }
    if principal.device.is_some() {
        return false;
    }
    PLAN_PERMISSIONS.contains(&permission)
        && principal.permissions.contains(&permission)
        && plans_restricted(&principal.scope)
}

/// Whether a device principal holds a mobile grant. Never true for any other principal.
pub fn holds_mobile(principal: &Principal, permission: MobilePermission) -> bool {
    principal.device.is_some()
        && principal
            .mobile_permissions
            .as_ref()
            .is_some_and(|held| held.contains(&permission))
}

/// The root of an inline graph id (`parent::node`) - what a workflow allowlist names.
pub fn root_workflow_id(workflow_id: &str) -> &str {
    workflow_id.split_once("::").map_or(workflow_id, |(root, _)| root)
}

pub fn workflow_allowed(scope: &ResourceScope, workflow_id: &str) -> bool {
    match &scope.workflows {
        Grant::All => true,
        Grant::Only(ids) => ids.iter().any(|id| id == root_workflow_id(workflow_id)),
    }
}

names! {
    /// Named grant sets, expanded when a credential is issued so a record always says exactly
    /// what it grants. A later change to a preset changes no existing credential.
    PresetName {
        /// Everything, including advisory host telemetry (#491): the owner already sees every run, and the
        /// daemon machine's load is what it needs before launching more. Local bootstrap credential.
        Owner = "owner",
        /// Drive and watch every run, plan and agent; no configuration, standing rules or admission.
        Operator = "operator",
        /// Watch everything except the configuration's raw bytes; change nothing.
        Viewer = "viewer",
        /// A browser signed in to the daemon dashboard (#2010, experimental flag `daemon-dashboard`): the
        /// viewer's grants plus the daemon machine's advisory host telemetry (#491), which the
        /// dashboard's host panel shows. It changes nothing. Every name in it is one the releases before
        /// the dashboard already know, so a record issued from it stays readable by them.
        Dashboard = "dashboard",
        /// A bounded client - an adapter or a bot: launch workflows and steer and answer the runs it
        /// launched, and see nothing else of the workspace. It may read the daemon machine's advisory
        /// CPU, memory and disk (#490), so it can tell whether the machine has room before it launches.
        /// Narrow `workflows` at issue time to bound it further.
        Client = "client",
        /// A coordinator on another daemon (#1897, incubating flag `coordinator`): the credential this
        /// daemon issues when another workspace's coordinator enrolls it as a linked daemon. Read runs,
        /// artifacts, workflows, plans and agents, and nothing else: no start, control or answer, and no
        /// configuration, standing rule, secret, memory, maintenance, telemetry, plan write, claim or
        /// agent ping grant. Every permission here is one a release from before the coordinator already
        /// knows by the same name, so an older daemon reads such a record as exactly these reads and
        /// never as more.
        ///
        /// Read-only on purpose: the coordinator's rules (an approved action, bound by digest; never a
        /// permission ask) are kept on the enrolling side, and nothing on this daemon can check them
        /// yet. A write grant here would let the holder start, control and answer anything in this
        /// workspace at this daemon's own API, whatever the other side promised. `runs.start`,
        /// `runs.control` and `inputs.answer` come with a boundary this daemon enforces itself, in a
        /// follow-up with the linked-daemon work (#1898, #1899), and under a grant an older release
        /// cannot read as a plain write grant.
        ///
        /// The peer-collaboration workstream (#1853) reserved `peers.participate` for this preset: it
        /// carries it while both its flags are on (`coordinator_preset_permissions`, #1890), stored apart
        /// from `permissions` (`participatePermissions`), so a release from before it reads the record as
        /// holding none of it rather than refusing the credentials file.
        Coordinator = "coordinator",
    }
}

impl PresetName {
    /// `PRESETS[name].permissions`.
    pub fn permissions(self) -> Vec<Permission> {
        let named: &[Permission] = match self {
            PresetName::Owner => {
                let flagged = |p: &Permission| FLAGGED_PERMISSIONS.iter().any(|group| group.contains(p));
                return Permission::ALL.iter().copied().filter(|p| !flagged(p)).collect();
            }
            PresetName::Operator => &[
                RunsRead,
                ArtifactsRead,
                WorkflowsRead,
                RunsStart,
                RunsControl,
                InputsAnswer,
                ClaimsRelease,
                PlanRead,
                PlanWrite,
                AgentsRead,
                AgentsPing,
            ],
            PresetName::Viewer | PresetName::Coordinator => {
                &[RunsRead, ArtifactsRead, WorkflowsRead, PlanRead, AgentsRead]
            }
            PresetName::Dashboard => &[
                RunsRead,
                ArtifactsRead,
                WorkflowsRead,
                PlanRead,
                AgentsRead,
                HostTelemetryRead,
            ],
            PresetName::Client => &[
                RunsRead,
                ArtifactsRead,
                WorkflowsRead,
                RunsStart,
                RunsControl,
                InputsAnswer,
                HostTelemetryRead,
            ],
        };
        named.to_vec()
    }

    /// `PRESETS[name].scope`.
    pub fn scope(self) -> ResourceScope {
        match self {
            PresetName::Client => ResourceScope {
                workflows: Grant::All,
                runs: RunScope::Owned,
                plans: None,
            },
            _ => unrestricted(),
        }
    }

    /// `PRESETS[name].secrets`.
    pub fn secrets(self) -> Option<SecretGrant> {
        (self == PresetName::Owner).then_some(Grant::All)
    }

    /// `PRESETS[name].capabilities`.
    pub fn capabilities(self) -> Option<CapabilityGrant> {
        (self == PresetName::Owner).then(every_capability)
    }

    /// `FLAGGED_PRESETS`: the flag a preset is offered under, if only while one is on.
    pub fn flag(self) -> Option<&'static str> {
        match self {
            PresetName::Coordinator => Some("coordinator-remote"),
            PresetName::Dashboard => Some("daemon-dashboard"),
            _ => None,
        }
    }
}

/// Whether `preset` may be issued now: every preset, `coordinator` only with the incubating
/// `coordinator-remote` flag on (#1908: it is held only by another workspace's coordinator or an app
/// relay, the coordinator's remote use), and `dashboard` only with the `daemon-dashboard` flag on.
pub fn preset_available(preset: PresetName) -> bool {
    preset.flag().is_none_or(feature_enabled)
}

/// The presets that may be issued now (`preset_available`), in declaration order.
pub fn available_preset_names() -> Vec<PresetName> {
    PresetName::ALL
        .iter()
        .copied()
        .filter(|preset| preset_available(*preset))
        .collect()
}

/// `LOCAL_PRINCIPAL`: the principal the explicit loopback compatibility mode speaks for. It is the
/// owner, because that mode is exactly the pre-authentication daemon - every local process could do
/// everything - kept available for a supervisor that has not been migrated yet, and only on
/// loopback (transport.rs refuses it anywhere else). Without the workspace file grant (#2539), which
/// is newer than that mode: every read under it is written down with who made it, and nobody is named
/// here.
///
/// The TypeScript builds it once, when the module loads, so before a configuration's
/// `experimental:` section is read: only flags the environment names count.
pub fn local_principal() -> Principal {
    Principal {
        id: "local-unauthenticated".to_owned(),
        kind: PrincipalKind::Local,
        credential_id: None,
        permissions: owner_permissions_with(feature_enabled_by_env)
            .into_iter()
            .filter(|permission| !FILE_PERMISSIONS.contains(permission))
            .collect(),
        scope: unrestricted(),
        secrets: Some(Grant::All),
        capabilities: Some(every_capability()),
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}
