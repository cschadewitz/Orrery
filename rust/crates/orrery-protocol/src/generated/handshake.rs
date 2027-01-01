//! Generated from packages/protocol/src/handshake.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::agents::SessionSlotsSummary;
use super::version::ProtocolVersion;

pub const HELLO_METHOD: &str = "hello";

/// The methods behind the `runs.read` capability. A capability says a daemon has a class of
/// functionality; `HelloResult.methods` says exactly which calls it answers, so a newer
/// client can light up one screen against an older daemon instead of the whole surface or
/// none of it.
pub const READ_METHODS: &[&str] = &[
    "runs.list",
    "runs.get",
    "runs.events",
    "inputs.list",
    "claims.list",
    "artifacts.list",
    "artifacts.get",
    "workflows.list",
    "workflows.get",
    "config.get",
    "search",
    "runs.recovery",
    "runs.dryRunReport",
];

/// The plan reads, behind the `plan.read` capability. They are listed apart from
/// `READ_METHODS` for the same reason the agent methods are: a daemon serving a store with no
/// plan in it still answers them (`plans.list` returns nothing), but a client that wants to
/// know whether this daemon speaks the plan surface at all asks the handshake once rather
/// than nine times.
pub const PLAN_READ_METHODS: &[&str] = &[
    "plans.list",
    "plan.get",
    "items.list",
    "schedule.get",
    "schedule.explain",
    "dependencies.list",
    "risks.list",
    "decisions.list",
    "journal.list",
];

/// The methods behind the `runs.control` capability - the ones that write.
///
/// `orrery serve --read-only` leaves every one of them out of the dispatch table *and* out of
/// `HelloResult.methods`, and drops `runs.control` from `capabilities`. That is the whole of
/// the difference: a read-only daemon answers "unknown method", it does not answer a control
/// call and then refuse it, because a client should be able to hide a button rather than
/// discover at the moment of pressing it that there is nothing behind it.
///
/// `config.set` joins them (#174). It writes no run and takes no lease, but it writes a file
/// this daemon is serving, and "read-only" that edited the configuration would be a read-only
/// daemon in name only. It reuses `runs.control` rather than minting a capability of its own,
/// for the same reason `config.get` reuses `runs.read`.
///
/// The four plan writes and `claims.release` joined them in protocol 1.7 too (#169, #88). They
/// are one list rather than two because `--read-only` is one switch: a daemon that will not
/// drive a run will not waive a dependency either, and a client that asked two questions to
/// draw one disabled state would eventually get a different answer to each.
pub const CONTROL_METHODS: &[&str] = &[
    "requests.submit",
    "requests.reconcile",
    "requests.admission",
    "requests.admissions",
    "config.apply",
    "inputs.answer",
    "runs.resume",
    "runs.cancel",
    "runs.start",
    "runs.reviewEffect",
    "runs.restoreFiles",
    "runs.liveSession",
    "runs.controlSession",
    "config.set",
    "permissions.saveJudgedRule",
    "dependencies.waive",
    "decisions.decide",
    "decisions.reopen",
    "risks.update",
    "claims.release",
];

/// The agent methods. They sit under `runs.read` rather than `runs.control`, and a read-only
/// daemon answers both: `agents.list` is a projection of in-memory health, and `agents.ping`
/// spawns an agent, shakes hands and closes without touching a run, a lease or a log;
/// `agents.detect` (#1370) looks for agent commands on the daemon's machine without running one. It is
/// listed here rather than in `READ_METHODS` only because a daemon needs a configured
/// registry to answer them and may have a store without one.
pub const AGENT_METHODS: &[&str] = &["agents.list", "agents.ping", "agents.detect"];

/// The methods behind the `runs.subscribe` capability. They are answered on the WebSocket
/// endpoint only - `/rpc` has nowhere to push a notification to - so a daemon lists them in
/// `HelloResult.methods` whether the handshake arrived over HTTP or over the socket, and a
/// client that wants them opens a socket.
pub const SUBSCRIPTION_METHODS: &[&str] = &["subscribe", "unsubscribe"];

/// What a daemon can do; a client checks these rather than the Orrery version.
///
/// **Do not add a name.** Every client up to 0.9.1 parses `hello.capabilities` as a closed list, so
/// one name it does not know fails its whole handshake (#2376). Each also offers 2.0 whatever it is
/// (`CLIENT_PROTOCOL`) and sends no `reads`, so a daemon cannot tell them apart. Something new is
/// found by its method in `hello.methods`, which every client reads as plain strings.
pub const DAEMON_CAPABILITIES: &[&str] = &[
    "operator.discover",
    "operator.page",
    "operator.config",
    "operator.preflight",
    "operator.artifact",
    "operator.hostResources",
    "operator.submitRequest",
    "operator.admitRun",
    "operator.admission",
    "operator.reconcileAdmission",
    "operator.cancel",
    "operator.answer",
    "operator.commandStatus",
    "operator.continueRun",
    "operator.continuation",
    "operator.reconcileContinuation",
    "operator.revise",
    "inputs.live",
    "inputs.revise",
    "inputs.revisionPending",
    "inputs.replaceRevision",
    "runs.read",
    "runs.subscribe",
    "runs.admit",
    "admissions.get",
    "admissions.reconcile",
    "runs.continue",
    "continuations.get",
    "continuations.reconcile",
    "runs.control",
    "plan.read",
    "plan.write",
    "workflows.validateInputs",
];

/// The type of [`CONTAINER_DEPLOYMENT_SINCE`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContainerDeploymentSince {
    pub major: i64,
    pub minor: i64,
}

/// The protocol that first carries the `container` kind of `hello.deployment` (#1866, protocol
/// 2.160). A client from 2.2 to 2.159 parses `deployment.kind` as the literal `managed`, so a
/// container deployment would fail its whole `hello`.
pub const CONTAINER_DEPLOYMENT_SINCE: ContainerDeploymentSince = ContainerDeploymentSince { major: 2, minor: 160 };

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloParams {
    /// Client identity for logs and the daemon's session list, e.g. `orrery-app/0.3.1`.
    pub client: String,
    pub protocol: ProtocolVersion,
    /// The previous-major version this client can also speak, sent only while its build has a
    /// compatibility window open (protocol 2.1, #880). A daemon that does not speak `protocol`
    /// answers in this one instead, and says so in `HelloResult.protocol`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<ProtocolVersion>,
    /// The protocol whose replies this client can parse: its build's own version (protocol 2.183,
    /// #2380). `protocol` is lower, the oldest daemon it works with. It decides only what the answer
    /// may carry (`deploymentForReader`), never whether the two sides are compatible. Absent from an
    /// older client, which is then read as before, by its offer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reads: Option<ProtocolVersion>,
}

impl HelloParams {
    /// The fields without a default. The others have theirs.
    pub fn new(client: String, protocol: ProtocolVersion) -> Self {
        Self {
            client,
            protocol,
            fallback: None,
            reads: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum DaemonCapability {
        OperatorDiscover = "operator.discover",
        OperatorPage = "operator.page",
        OperatorConfig = "operator.config",
        OperatorPreflight = "operator.preflight",
        OperatorArtifact = "operator.artifact",
        OperatorHostResources = "operator.hostResources",
        OperatorSubmitRequest = "operator.submitRequest",
        OperatorAdmitRun = "operator.admitRun",
        OperatorAdmission = "operator.admission",
        OperatorReconcileAdmission = "operator.reconcileAdmission",
        OperatorCancel = "operator.cancel",
        OperatorAnswer = "operator.answer",
        OperatorCommandStatus = "operator.commandStatus",
        OperatorContinueRun = "operator.continueRun",
        OperatorContinuation = "operator.continuation",
        OperatorReconcileContinuation = "operator.reconcileContinuation",
        OperatorRevise = "operator.revise",
        InputsLive = "inputs.live",
        InputsRevise = "inputs.revise",
        InputsRevisionPending = "inputs.revisionPending",
        InputsReplaceRevision = "inputs.replaceRevision",
        RunsRead = "runs.read",
        RunsSubscribe = "runs.subscribe",
        RunsAdmit = "runs.admit",
        AdmissionsGet = "admissions.get",
        AdmissionsReconcile = "admissions.reconcile",
        RunsContinue = "runs.continue",
        ContinuationsGet = "continuations.get",
        ContinuationsReconcile = "continuations.reconcile",
        RunsControl = "runs.control",
        PlanRead = "plan.read",
        PlanWrite = "plan.write",
        WorkflowsValidateInputs = "workflows.validateInputs",
    }
}

orrery_schema::string_enum! {
    /// A server ring, as the update feed names it (docs/UPDATING.md "Rings and controlled rollouts").
    pub enum ServerRing {
        Internal = "internal",
        Preview = "preview",
        Stable = "stable",
    }
}

/// How this daemon was installed, when the managed server updater (`orrery-release.py`, Debian)
/// launched it (#879). The app updates such a server by running that updater over the
/// person's own SSH connection, never through the daemon: these are the two paths to run it
/// with, and the ring it follows when its deployment names one. Absent for every other daemon
/// (a desktop's bundled daemon, a source checkout, `orrery serve` by hand), which the app then
/// explains it cannot update.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ManagedDeployment {
    /// The updater script: `orrery-release.py`, outside the replaceable releases.
    pub adapter: String,
    /// The deployment manifest it takes as `--deployment`.
    pub manifest: String,
    pub ring: Option<ServerRing>,
}

impl Serialize for ManagedDeployment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "managed")?;
        map.serialize_entry("adapter", &self.adapter)?;
        map.serialize_entry("manifest", &self.manifest)?;
        if let Some(value) = &self.ring {
            map.serialize_entry("ring", value)?;
        }
        map.end()
    }
}

impl ManagedDeployment {
    pub const KIND: &'static str = "managed";
}

impl ManagedDeployment {
    /// The fields without a default. The others have theirs.
    pub fn new(adapter: String, manifest: String) -> Self {
        Self {
            adapter,
            manifest,
            ring: None,
        }
    }
}

/// How this daemon was installed, when it runs in a container from Orrery's server image
/// (#1866, protocol 2.160): the image reference the operator pinned, and its digest when they
/// pinned one. A container has no systemd and is never updated in place: the app shows the
/// image and says to pull a newer one and recreate the container, and offers no SSH update.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ContainerDeployment {
    pub image: String,
    pub digest: Option<String>,
}

impl Serialize for ContainerDeployment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "container")?;
        map.serialize_entry("image", &self.image)?;
        if let Some(value) = &self.digest {
            map.serialize_entry("digest", value)?;
        }
        map.end()
    }
}

impl ContainerDeployment {
    pub const KIND: &'static str = "container";
}

impl ContainerDeployment {
    /// The fields without a default. The others have theirs.
    pub fn new(image: String) -> Self {
        Self { image, digest: None }
    }
}

/// `hello.deployment`: how this daemon was installed, by kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Deployment {
    Managed(ManagedDeployment),
    Container(ContainerDeployment),
}

impl<'de> Deserialize<'de> for Deployment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("managed") => types::read(value).map(Self::Managed),
            Some("container") => types::read(value).map(Self::Container),
            _ => Err(types::unknown_tag("Deployment", "kind", &value)),
        }
    }
}

impl Deployment {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Managed(_) => "managed",
            Self::Container(_) => "container",
        }
    }
}

impl From<ManagedDeployment> for Deployment {
    fn from(value: ManagedDeployment) -> Self {
        Self::Managed(value)
    }
}

impl From<ContainerDeployment> for Deployment {
    fn from(value: ContainerDeployment) -> Self {
        Self::Container(value)
    }
}

/// The store a daemon serves (#339, protocol 2.7): its metadata backend, and whether this daemon
/// could switch it to SQLite in place on a launch the desktop app asks for. That is only ever the
/// case for the app's own workspace, under its writer fence, and never on Windows (#947).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreStatus {
    pub backend: StoreStatusBackend,
    pub sqlite_switch: StoreStatusSqliteSwitch,
    /// Whether this daemon could switch its store back from SQLite to files in place, on the same
    /// terms (#339). Optional: a daemon from before the switch back sends none, which means
    /// unavailable. Only the app's own bundled daemon is ever asked, so no version gates it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files_switch: Option<StoreStatusFilesSwitch>,
    /// How the switch the app asked for on this daemon's launch ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_switch: Option<StoreStatusLastSwitch>,
}

impl StoreStatus {
    /// The fields without a default. The others have theirs.
    pub fn new(backend: StoreStatusBackend, sqlite_switch: StoreStatusSqliteSwitch) -> Self {
        Self {
            backend,
            sqlite_switch,
            files_switch: None,
            last_switch: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orca_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<HelloResultIdentity>,
    pub protocol: ProtocolVersion,
    /// The release the daemon runs. Sent under its old name too (legacy-wire.ts).
    pub orrery_version: String,
    /// Local supervisors bind health/admission to the process they actually own. Protocol 1.8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_id: Option<i64>,
    /// Absolute path of the `.orrery` store the daemon serves, for a client that also reads files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_dir: Option<String>,
    pub capabilities: Vec<DaemonCapability>,
    /// Every method this daemon answers, `hello` included. Added in protocol 1.1; absent from an older daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub methods: Option<Vec<String>>,
    /// Agent session slots at the moment of the handshake (#873): the daemon-wide cap when one is
    /// configured, sessions open and steps queued. Present when the daemon serves the agent
    /// surface; `agents.list` carries the per-agent and per-host detail. Optional.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_slots: Option<SessionSlotsSummary>,
    /// How this daemon was installed, for a caller holding `config.read`: the managed server
    /// updater that launched it (#879, protocol 2.2), or the container image it runs from
    /// (#1866, protocol 2.160; withheld from an older client, `deploymentForReader`). Absent
    /// for any other daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deployment: Option<Deployment>,
    /// The optional `runs.admit` fields this daemon takes and records (#883), named explicitly
    /// because `runs.admit` params are strict: a caller sends such a field only to a daemon that
    /// lists it here, never on the strength of a protocol minor alone. Protocol 2.6: `origin`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admit_fields: Option<Vec<String>>,
    /// The optional `files.stat` and `files.read` parameters this daemon takes (`FILE_FIELDS`, 2.199,
    /// #2545), named for the same reason: those params are strict too. Absent from a daemon without them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_fields: Option<Vec<String>>,
    /// The optional `hooks.test` and `hooks.deliveries.list` parameters this daemon takes (#2073),
    /// named for the same reason as `admitFields`: those params are strict, so a client sends one only
    /// to a daemon that lists it here. Absent with hooks off. Protocol 2.201: `assurance`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_fields: Option<Vec<String>>,
    /// The methods of this daemon that take the optional `protocol` parameter naming the protocol the
    /// caller reads the host snapshot in (#1819): `operator.hostResources` and `dashboard.overview`.
    /// Named for the same reason as `admitFields`: those params are strict, so a client sends the
    /// parameter only to a method listed here, never on the strength of a protocol minor. Protocol 2.200.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_reading_methods: Option<Vec<String>>,
    /// The store this daemon serves and whether the app may switch it to SQLite (#339). Protocol 2.7.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<StoreStatus>,
}

impl HelloResult {
    /// The fields without a default. The others have theirs.
    pub fn new(protocol: ProtocolVersion, orrery_version: String, capabilities: Vec<DaemonCapability>) -> Self {
        Self {
            orca_version: None,
            identity: None,
            protocol,
            orrery_version,
            process_id: None,
            store_dir: None,
            capabilities,
            methods: None,
            session_slots: None,
            deployment: None,
            admit_fields: None,
            file_fields: None,
            hook_fields: None,
            host_reading_methods: None,
            store: None,
        }
    }
}

/// An absolute POSIX path on the daemon's machine that is safe to put, single-quoted, in a
/// remote shell command: no `..` segment, no quote, whitespace, glob or other shell character.
/// The managed updater's own paths (`/srv/dev/orrery-live/...`) fit; anything else is not offered.
pub type ServerPath = String;

/// A container image reference as `docker pull` takes it: an optional registry host (with an
/// optional port), slash-separated lowercase path components, an optional tag and an optional
/// `@sha256:` digest. Plain reference characters only, no whitespace, bounded.
pub type ContainerImage = String;

/// A content digest of an image, as a registry names it.
pub type ImageDigest = String;

orrery_schema::string_enum! {
    pub enum StoreStatusBackend {
        File = "file",
        Sqlite = "sqlite",
    }
}

orrery_schema::string_enum! {
    pub enum StoreStatusSqliteSwitch {
        Available = "available",
        Unavailable = "unavailable",
    }
}

orrery_schema::string_enum! {
    /// Whether this daemon could switch its store back from SQLite to files in place, on the same
    /// terms (#339). Optional: a daemon from before the switch back sends none, which means
    /// unavailable. Only the app's own bundled daemon is ever asked, so no version gates it.
    pub enum StoreStatusFilesSwitch {
        Available = "available",
        Unavailable = "unavailable",
    }
}

/// How the switch the app asked for on this daemon's launch ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreStatusLastSwitch {
    /// Which way it was asked for; absent means to SQLite (a daemon from before the switch back).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<StoreStatusLastSwitchTo>,
    pub status: StoreStatusLastSwitchStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl StoreStatusLastSwitch {
    /// The fields without a default. The others have theirs.
    pub fn new(status: StoreStatusLastSwitchStatus) -> Self {
        Self {
            to: None,
            status,
            reason: None,
            message: None,
        }
    }
}

orrery_schema::string_enum! {
    /// Which way it was asked for; absent means to SQLite (a daemon from before the switch back).
    pub enum StoreStatusLastSwitchTo {
        Sqlite = "sqlite",
        Files = "files",
    }
}

orrery_schema::string_enum! {
    pub enum StoreStatusLastSwitchStatus {
        Switched = "switched",
        Current = "current",
        Refused = "refused",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloResultIdentity {
    pub workspace_id: String,
    pub instance_id: String,
}

/// `HelloParamsSchema`
pub static HELLO_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2030);
/// `DaemonCapabilitySchema`
pub static DAEMON_CAPABILITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2031);
/// `ReadCapabilitiesSchema`
pub static READ_CAPABILITIES_SCHEMA: Schema = Schema::at(&super::GRAPH, 2034);
/// `ServerPathSchema`
pub static SERVER_PATH_SCHEMA: Schema = Schema::at(&super::GRAPH, 2035);
/// `ServerRingSchema`
pub static SERVER_RING_SCHEMA: Schema = Schema::at(&super::GRAPH, 2036);
/// `ManagedDeploymentSchema`
pub static MANAGED_DEPLOYMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2039);
/// `ContainerImageSchema`
pub static CONTAINER_IMAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2040);
/// `ImageDigestSchema`
pub static IMAGE_DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2041);
/// `ContainerDeploymentSchema`
pub static CONTAINER_DEPLOYMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2044);
/// `DeploymentSchema`
pub static DEPLOYMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2045);
/// `StoreStatusSchema`
pub static STORE_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2054);
/// `HelloResultSchema`
pub static HELLO_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2061);
orrery_schema::parsed!(HelloParams, HELLO_PARAMS_SCHEMA);
orrery_schema::parsed!(ManagedDeployment, MANAGED_DEPLOYMENT_SCHEMA);
orrery_schema::parsed!(ContainerDeployment, CONTAINER_DEPLOYMENT_SCHEMA);
orrery_schema::parsed!(Deployment, DEPLOYMENT_SCHEMA);
orrery_schema::parsed!(StoreStatus, STORE_STATUS_SCHEMA);
orrery_schema::parsed!(HelloResult, HELLO_RESULT_SCHEMA);
