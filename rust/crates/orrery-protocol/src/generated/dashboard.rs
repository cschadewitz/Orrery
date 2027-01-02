//! Generated from packages/protocol/src/dashboard.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::agents::AgentHealthState;
use super::dashboard_files::DashboardFileList;
use super::host_resources::HostResourceSnapshot;
use super::read_projections::{
    ProjectionAttentionItemEvidence, ProjectionAttentionItemLifetime, ProjectionAttentionItemOwner,
    ProjectionAttentionItemSource, ProjectionAttentionItemState, ProjectionFailure, ProjectionGenericAttentionItem,
    ProjectionLimits, ProjectionRunArtifacts, ProjectionRunDetailCompleteness,
};
use super::status::DisplayStatus;
use super::version::ProtocolVersion;

/// The packet schema major this build reads and writes. A change of mandatory meaning bumps it.
pub const DASHBOARD_SCHEMA_MAJOR: i64 = 1;

/// The packet schema minor this build writes. Additions raise it: 1 added the `runs`, `run`,
/// `attention` and `agents` packets (#2005); 2 added the `fleet` packet (#2012); 3 added `member`
/// to the four row packets, on a read a hub relays to a member (#2012, protocol 2.97); 4 added
/// `configuredMembers` to the `fleet` packet (#2331, protocol 2.187); 5 added the `files` packet, and
/// `files` to the session (#2547, protocol 2.197).
pub const DASHBOARD_SCHEMA_MINOR: i64 = 5;

/// The daemon protocol major a packet must report.
pub const DASHBOARD_PROTOCOL_MAJOR: i64 = 2;

pub const DASHBOARD_SESSION_METHOD: &str = "dashboard.session";

pub const DASHBOARD_OVERVIEW_METHOD: &str = "dashboard.overview";

pub const DASHBOARD_RUNS_METHOD: &str = "dashboard.runs";

pub const DASHBOARD_RUN_METHOD: &str = "dashboard.run";

pub const DASHBOARD_ATTENTION_METHOD: &str = "dashboard.attention";

pub const DASHBOARD_AGENTS_METHOD: &str = "dashboard.agents";

/// A hub's members (#2012, protocol 2.96). Answered only by a daemon that reads members.
pub const DASHBOARD_FLEET_METHOD: &str = "dashboard.fleet";

/// Every `dashboard.*` method that answers a packet, all of them reads. A daemon answers them only
/// with the flag on. {@link DASHBOARD_WATCH_METHOD} is not among them: it answers no packet and
/// exists only where the daemon can push.
pub const DASHBOARD_METHODS: &[&str] = &[
    "dashboard.session",
    "dashboard.overview",
    "dashboard.runs",
    "dashboard.run",
    "dashboard.attention",
    "dashboard.agents",
    "dashboard.fleet",
    "dashboard.files",
];

/// How one part of a packet stands.
pub const DASHBOARD_SECTION_STATES: &[&str] = &["ok", "forbidden", "unavailable", "not-measured"];

/// Why a part is `unavailable`, as a fixed word and never the error behind it:
/// - `no-source`: this daemon has nothing that supplies the part (it serves no store, has no agent
/// registry, or was started without a host collector).
/// - `busy`: the read behind it is rate limited, timed out or changed while it was taken. Asking
/// again later can answer.
/// - `failed`: the read behind it failed.
pub const DASHBOARD_UNAVAILABLE_REASONS: &[&str] = &["no-source", "busy", "failed"];

/// The parts of the overview. Each is read under its own grant.
pub const DASHBOARD_SECTIONS: &[&str] = &["runs", "attention", "sessions", "agents", "host"];

/// The most members one hub reads (`dashboard.members` in the configuration).
pub const DASHBOARD_FLEET_MAX_MEMBERS: i64 = 16;

/// How a member stands, as the hub sees it now:
///
/// | State | Means | `overview` | `lastHeardAt` |
/// | --- | --- | --- | --- |
/// | `current` | The hub's last read of it succeeded, recently. | its last overview | when |
/// | `stale` | It answered once, and has not since: unreachable, timed out, busy, or late. | the last overview it gave, kept | when it last answered |
/// | `never` | The hub has not read it since the hub started. "Not read yet", never zero work. | none | none |
/// | `refused` | Its credential was refused, has expired, is not enrolled, or now holds more than reads. The held overview is dropped at once. | none | none |
/// | `identity-changed` | The daemon behind the link is not the one enrolled (another workspace or principal). Nothing was sent to it and the held overview is dropped. | none | none |
/// | `unsupported` | It serves no dashboard: an earlier release, or the flag is off there. | none | none |
/// | `forbidden` | The caller may not see members through this hub: its credential's scope is restricted. | none | none |
///
/// Only a `current` member's numbers count toward a total, and the daemon adds up no totals: a
/// consumer that shows one says how many members it covers.
pub const DASHBOARD_MEMBER_STATES: &[&str] = &[
    "current",
    "stale",
    "never",
    "refused",
    "identity-changed",
    "unsupported",
    "forbidden",
];

/// Why a member is not `current`, as a fixed word for a screen to translate, never the error
/// behind it, a host name, an address or a credential id:
///
/// - `not-read-yet`: no read has finished since the hub started.
/// - `unreachable`: the link gave no connection, or the connection broke.
/// - `tunnel-refused`: ssh refused the pinned link (a changed host key, a failed sign-in).
/// - `timed-out`: the member did not answer within the hub's deadline.
/// - `busy`: the member asked the hub to read less often, or is answering no proofs for now.
/// - `late`: no read has finished for longer than the hub polls at its slowest.
/// - `invalid-answer`: the member answered something this contract does not read.
/// - `failed`: the read failed for another reason.
/// - `enrolling`: an enrollment of the member is under way on the hub.
/// - `not-enrolled`: the member is not enrolled for the dashboard, its route changed since, or the
/// credential on file is not the enrolled one.
/// - `expired`: the enrolled credential has expired.
/// - `credential-refused`: the member refused the credential (revoked there, or expired there).
/// - `scope-changed`: the member now grants the credential more than reads.
/// - `workspace-changed`: the daemon behind the link serves another workspace.
/// - `principal-changed`: it answers for another principal than the enrolled one.
/// - `no-dashboard`: it does not serve the dashboard's reads.
/// - `protocol`: it speaks a protocol major this hub cannot read.
/// - `scope-restricted`: the caller's own scope is restricted, or for a member's files (#2547) it lacks
/// `runs.read` or `artifacts.read` here (`forbidden`).
pub const DASHBOARD_MEMBER_REASONS: &[&str] = &[
    "not-read-yet",
    "unreachable",
    "tunnel-refused",
    "timed-out",
    "busy",
    "late",
    "invalid-answer",
    "failed",
    "enrolling",
    "not-enrolled",
    "expired",
    "credential-refused",
    "scope-changed",
    "workspace-changed",
    "principal-changed",
    "no-dashboard",
    "protocol",
    "scope-restricted",
];

/// How the hub reaches a member: a pinned ssh tunnel, or the member's tailnet binding over ssh.
pub const DASHBOARD_MEMBER_LINKS: &[&str] = &["ssh", "tailnet"];

/// How the member a relayed read named answered it (protocol 2.97, #2012). A row read that names
/// `daemon` on a hub is made of that member at once, never from a held copy, so there are three
/// states, not the fleet's seven:
///
/// | State | Means | The packet's parts |
/// | --- | --- | --- |
/// | `current` | The member answered this read; `asOf` is its own. | as the member answered, each under its grant on the hub |
/// | `unavailable` | It did not: `reason` is the fleet's fixed word for why (`unreachable`, `credential-refused`, `no-dashboard`, ...). | every part `unavailable` |
/// | `forbidden` | The caller's scope on the hub is restricted, so it sees no member, or it asked for files without the grants for them (both `scope-restricted`). Nothing was asked of the member. | every part `forbidden` |
pub const DASHBOARD_RELAY_STATES: &[&str] = &["current", "unavailable", "forbidden"];

pub const DASHBOARD_PACKET_KINDS: &[&str] = &[
    "session",
    "overview",
    "runs",
    "run",
    "attention",
    "agents",
    "fleet",
    "files",
];

/// `dashboard.watch {}`: start hearing `dashboard.invalidated` on this connection. Like
/// `subscribe` it exists only where the daemon can push, so over the WebSocket endpoint with a
/// bearer credential; over `/rpc` it is refused with `NOT_SUPPORTED`. A connection holds one
/// watch: calling again answers the same and starts no second one. Closing the connection ends it.
pub const DASHBOARD_WATCH_METHOD: &str = "dashboard.watch";

/// The notification a watching caller receives. It names what to reread and carries no content.
pub const DASHBOARD_INVALIDATED: &str = "dashboard.invalidated";

/// What an invalidation can name. Each is reread with the method beside it:
///
/// | Collection | Reread | Named when |
/// | --- | --- | --- |
/// | `overview` | `dashboard.overview` | a run, a step, an ask or an agent's health changed |
/// | `runs` | `dashboard.runs`, and `dashboard.run` for `runId` | a run or one of its steps changed |
/// | `attention` | `dashboard.attention`, and `dashboard.run` for `runId` | an ask opened, was answered or lapsed, or a run changed |
/// | `agents` | `dashboard.agents` | an agent's health changed, or a step began or ended |
/// | `fleet` | `dashboard.fleet`, and a read relayed to `daemon` | what the caller sees of a hub's member changed (#2012). A standalone daemon never names it. |
/// | `session` | `dashboard.session`, then everything | the caller's own grants changed, or the daemon dropped the watch |
pub const DASHBOARD_COLLECTIONS: &[&str] = &["overview", "runs", "attention", "agents", "fleet", "session"];

/// The collections an invalidation can narrow to one run. Every other is reread whole.
pub const DASHBOARD_RUN_COLLECTIONS: &[&str] = &["runs", "attention"];

/// Why, as a fixed word for logs and tests. It is never shown, and it never says what changed:
/// - `changed`: something the collection reads changed.
/// - `grant-changed`: the caller's own permissions or scope changed. Always on `session`.
/// - `overflow`: more of what the caller may see changed than the daemon holds for one watcher,
/// or its connection stopped reading. Always on `session`.
pub const DASHBOARD_INVALIDATION_REASONS: &[&str] = &["changed", "grant-changed", "overflow"];

/// A daemon sends at most one invalidation for one collection and one run in this long.
pub const DASHBOARD_INVALIDATION_INTERVAL_MS: i64 = 1_000;

/// Where a browser session hears the same invalidations: `GET` this path on the dashboard's own
/// origin, with the session cookie, and read server-sent events (#2007). It is an HTTP route like
/// the session routes, not a protocol method, so `hello.methods` does not list it. Each event is
///
/// ```text
/// event: dashboard.invalidated
/// data: <one DashboardInvalidatedParams, as JSON on one line>
/// ```
///
/// and a line that starts with `:` is a comment (the heartbeat), which carries nothing. A daemon
/// sends a session only the collections it can reread through the methods a browser may call:
/// today `session`, `overview`, `runs`, `attention` and `agents` (never `fleet`). The
/// stream never replays: a page that connects or reconnects rereads what it shows. It ends when
/// the session or its credential does, and after a `session` invalidation. The request carries
/// the dashboard's own header (`X-Orrery-Dashboard: 1`), so a page reads it with `fetch`, not
/// `EventSource`.
pub const DASHBOARD_EVENTS_PATH: &str = "/dashboard/api/events";

/// The stream sends a comment at least this often, so a dropped connection is noticed.
pub const DASHBOARD_EVENTS_HEARTBEAT_MS: i64 = 15_000;

/// Event streams one browser session may hold open at once. One more is refused with `WATCH_LIMITED`.
pub const DASHBOARD_EVENT_STREAMS_PER_SESSION: i64 = 4;

/// Characters of one event a page reads. An event is about a hundred; a longer one is not read.
pub const DASHBOARD_EVENT_LENGTH: i64 = 4_096;

/// The code of the refusal to start one more watch (`DASHBOARD_ERROR_CODES` in errors.ts).
pub const DASHBOARD_WATCH_LIMITED: &str = "WATCH_LIMITED";

/// Reads of `dashboard.*` one credential or browser session may make in {@link DASHBOARD_RATE_WINDOW_MS}.
pub const DASHBOARD_READS_PER_MINUTE: i64 = 120;

pub const DASHBOARD_RATE_WINDOW_MS: i64 = 60_000;

/// The code of the refusal past that limit (`DASHBOARD_ERROR_CODES` in errors.ts).
pub const DASHBOARD_RATE_LIMITED: &str = "RATE_LIMITED";

/// Who a packet was produced for: the workspace, the daemon boot and the principal. A consumer
/// compares it with what it signed in to before it renders anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardContext {
    pub workspace_id: String,
    /// The daemon boot. A change ends every revision and cursor handed out before it.
    pub instance_id: String,
    pub principal_id: String,
}

orrery_schema::string_enum! {
    pub enum DashboardSectionState {
        Ok = "ok",
        Forbidden = "forbidden",
        Unavailable = "unavailable",
        NotMeasured = "not-measured",
    }
}

orrery_schema::string_enum! {
    pub enum DashboardUnavailableReason {
        NoSource = "no-source",
        Busy = "busy",
        Failed = "failed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Protocol {
    pub minor: i64,
}

impl Serialize for Protocol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &2)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl Protocol {
    pub const MAJOR: i64 = 2;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSessionData {
    pub protocol: Protocol,
    /// `standalone`: this daemon answers for itself. `hub`: it also reads enrolled members.
    pub role: DashboardSessionDataRole,
    /// What the caller's grants reach: every run or the ones it started, of which workflows.
    pub scope: DashboardSessionDataScope,
    /// How each part of the overview stands for this caller, before it reads one.
    pub sections: DashboardSessionDataSections,
    pub limits: ProjectionLimits,
    /// This daemon answers `dashboard.files` (2.197). Absent: it does not, so it is not asked.
    #[serde(default)]
    pub files: bool,
    /// When the credential behind this caller expires. Absent when it does not.
    pub credential_expires_at: Option<String>,
    /// When the browser session ends. Absent for a caller that holds no session, such as a bearer credential.
    pub session_expires_at: Option<String>,
}

impl Serialize for DashboardSessionData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("protocol", &self.protocol)?;
        map.serialize_entry("mode", "read-only")?;
        map.serialize_entry("role", &self.role)?;
        map.serialize_entry("scope", &self.scope)?;
        map.serialize_entry("sections", &self.sections)?;
        map.serialize_entry("limits", &self.limits)?;
        if self.files {
            map.serialize_entry("files", &true)?;
        }
        if let Some(value) = &self.credential_expires_at {
            map.serialize_entry("credentialExpiresAt", value)?;
        }
        if let Some(value) = &self.session_expires_at {
            map.serialize_entry("sessionExpiresAt", value)?;
        }
        map.end()
    }
}

impl DashboardSessionData {
    pub const MODE: &'static str = "read-only";
}

impl DashboardSessionData {
    /// The fields without a default. The others have theirs.
    pub fn new(
        protocol: Protocol,
        role: DashboardSessionDataRole,
        scope: DashboardSessionDataScope,
        sections: DashboardSessionDataSections,
        limits: ProjectionLimits,
    ) -> Self {
        Self {
            protocol,
            role,
            scope,
            sections,
            limits,
            files: false,
            credential_expires_at: None,
            session_expires_at: None,
        }
    }
}

/// Run counts, one per display status: the eight in `status.ts`, never a ninth.
///
/// The eight are assembled from separate reads, one per status, and are not an atomic snapshot: a
/// run that moves from one status to another while they are taken is counted under both or under
/// neither. A consumer treats them as counts that settle on the next packet, not as a ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardRunCounts {
    pub counts: DashboardRunCountsCounts,
    /// The eight added up, so the numbers on one packet always agree with each other. It is their
    /// sum as read, so it carries the same run twice or not at all when a count does.
    pub total: i64,
}

/// The daemon's one count of what waits on a person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAttentionSummary {
    pub waiting: i64,
}

/// Agent session slots: open, queued, and the daemon-wide cap when one is configured.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSessionSlots {
    pub in_use: i64,
    /// Absent when no cap is configured: sessions are then unlimited, which is not a cap of zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap: Option<i64>,
    pub queued: i64,
}

impl DashboardSessionSlots {
    /// The fields without a default. The others have theirs.
    pub fn new(in_use: i64, queued: i64) -> Self {
        Self {
            in_use,
            cap: None,
            queued,
        }
    }
}

/// Configured agents by handshake health.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAgentHealth {
    pub health: DashboardAgentHealthHealth,
    pub total: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardDaemon {
    /// The name its operator gave this daemon. Absent when it was given none; the daemon never
    /// sends its machine's host name in its place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The release it runs.
    pub release: String,
    pub protocol: Protocol,
    /// When this boot began serving. With `asOf`, how long it has been up.
    pub started_at: String,
    /// It drives no run and writes nothing (`orrery serve --read-only`).
    pub read_only: bool,
    /// It admits no new work while what it has finishes, as before an update.
    pub draining: bool,
}

impl DashboardDaemon {
    /// The fields without a default. The others have theirs.
    pub fn new(release: String, protocol: Protocol, started_at: String, read_only: bool, draining: bool) -> Self {
        Self {
            name: None,
            release,
            protocol,
            started_at,
            read_only,
            draining,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DashboardOverviewData {
    pub daemon: DashboardDaemon,
    /// Every run the caller can see, by display status: child runs included, dry runs left out, as
    /// `runs.list` counts them.
    pub runs: DashboardOverviewDataRuns,
    pub attention: DashboardOverviewDataAttention,
    pub sessions: DashboardOverviewDataSessions,
    pub agents: DashboardOverviewDataAgents,
    pub host: DashboardOverviewDataHost,
}

/// An agent, and the host it is spawned on. `hostId` is present only when one of the caller's own
/// reads names it: `agents.list` for a run or a step (so it needs `agents.read`), the ask itself
/// for an attention item. Absent says the caller was not told, not that there is no host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAgentRef {
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
}

impl DashboardAgentRef {
    /// The fields without a default. The others have theirs.
    pub fn new(agent_id: String) -> Self {
        Self {
            agent_id,
            host_id: None,
        }
    }
}

orrery_schema::string_enum! {
    /// How much of a bounded list a part holds: all of it, or what fitted the row and byte limits.
    pub enum ListCompleteness {
        Complete = "complete",
        Truncated = "truncated",
    }
}

/// One step attempt: the shared step row, and beside it which attempt, on which agent, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunStep {
    pub step_run_id: String,
    pub node_id: String,
    pub status: DisplayStatus,
    pub updated_at: String,
    /// The node's type in the workflow (`agent`, `gate`, `loop`, ...). `other` for a word this daemon cannot send.
    pub node_type: String,
    /// 1 for the first attempt at the node. A retry is a row of its own with the same `nodeId`.
    pub attempt: i64,
    /// The loop iteration the attempt belongs to, inside a loop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration: Option<i64>,
    /// The agent whose session the step opened. Absent for a step no agent works.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<DashboardAgentRef>,
    pub scheduled_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// What a parked step waits on, as the engine names it (`human-input`, `dependencies`, `agent-slot`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<ProjectionFailure>,
}

impl DashboardRunStep {
    /// The fields without a default. The others have theirs.
    pub fn new(
        step_run_id: String,
        node_id: String,
        status: DisplayStatus,
        updated_at: String,
        node_type: String,
        attempt: i64,
        scheduled_at: String,
    ) -> Self {
        Self {
            step_run_id,
            node_id,
            status,
            updated_at,
            node_type,
            attempt,
            iteration: None,
            agent: None,
            scheduled_at,
            started_at: None,
            finished_at: None,
            waiting_on: None,
            failure: None,
        }
    }
}

/// One run: the shared run row, and beside it when it began, where it is now, and where it came
/// from.
///
/// In a list (`dashboard.runs`) a row's `steps` are `omitted` and `currentStep` names the agent of
/// the run's latest session and what the run waits on, without the step: the list read does not
/// carry which step that is. `dashboard.run` lists the steps and names the step in `currentStep`.
/// `artifacts` are `omitted` in both: this contract reads no artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRun {
    pub run_id: String,
    pub workflow_id: String,
    pub status: DisplayStatus,
    /// The public projection of the run's title, never a launch variable or a prompt.
    pub title: String,
    pub updated_at: String,
    /// This run's own event position. Never compared with another run's.
    pub observed_seq: i64,
    pub steps: Vec<DashboardRunStep>,
    pub artifacts: Vec<ProjectionRunArtifacts>,
    pub detail_completeness: ProjectionRunDetailCompleteness,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Where the run is now. Absent for a finished run, and when nothing about it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_step: Option<DashboardRunCurrentStep>,
    /// The run that spawned this one, on this daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    /// A delegated run: the daemon that started it here, by its workspace, and the run and step it
    /// was started for over there. Those ids are another daemon's; none of them is a row here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegated_by: Option<DashboardRunDelegatedBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<ProjectionFailure>,
}

impl DashboardRun {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        run_id: String,
        workflow_id: String,
        status: DisplayStatus,
        title: String,
        updated_at: String,
        observed_seq: i64,
        steps: Vec<DashboardRunStep>,
        artifacts: Vec<ProjectionRunArtifacts>,
        detail_completeness: ProjectionRunDetailCompleteness,
        created_at: String,
    ) -> Self {
        Self {
            run_id,
            workflow_id,
            status,
            title,
            updated_at,
            observed_seq,
            steps,
            artifacts,
            detail_completeness,
            created_at,
            started_at: None,
            finished_at: None,
            current_step: None,
            parent_run_id: None,
            delegated_by: None,
            failure: None,
        }
    }
}

/// One page of runs, in the order of the caller's own `runs.list`: newest created first, child
/// runs included, dry runs left out. Each row's `updatedAt` is its last activity. `truncated`
/// says more rows follow, whether the page stopped at `limit` or at the byte limit; `nextCursor`
/// continues it. A cursor belongs to one daemon boot, one caller and one `status` filter: any
/// other answers `restartRequired` with no row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunsPage {
    pub items: Vec<DashboardRun>,
    pub next_cursor: Option<String>,
    /// About the page of runs only; each run says how complete its own detail is.
    pub truncated: bool,
    /// The page no longer continues the one before it: drop the cursors and read page one.
    pub restart_required: bool,
}

impl DashboardRunsPage {
    /// The fields without a default. The others have theirs.
    pub fn new(items: Vec<DashboardRun>, truncated: bool, restart_required: bool) -> Self {
        Self {
            items,
            next_cursor: None,
            truncated,
            restart_required,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardRunsData {
    pub runs: DashboardRunsDataRuns,
}

/// One thing that waits on a person: the shared item, and beside it the node and the agent it
/// blocks. `source` is `gate` for a workflow gate or an agent's question, `permission` for a tool
/// call held for approval, `failure` for a failed run. `summary` is the public title of the run it
/// is in; `evidence` is always `omitted`. The dashboard answers nothing: the item says what waits
/// and where, and a person answers it in the Orrery app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAttentionItem {
    pub source: ProjectionAttentionItemSource,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    /// A human-input id, not a Request id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// `durable`: recorded in the run's log. `live`: held open with an agent's turn, and gone with it.
    pub lifetime: ProjectionAttentionItemLifetime,
    pub state: ProjectionAttentionItemState,
    /// Public text that places the item. Never an option, an answer value or a tool call's arguments.
    pub summary: String,
    pub opened_at: String,
    /// Whether what would take an answer is there: a `live` item's agent turn can be gone.
    pub owner: ProjectionAttentionItemOwner,
    pub evidence: ProjectionAttentionItemEvidence,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// The agent whose turn the ask holds open. Absent for a workflow gate and for a failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<DashboardAgentRef>,
    /// A `failure` item's code, when the run's log records an error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<ProjectionFailure>,
}

impl DashboardAttentionItem {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: ProjectionAttentionItemSource,
        run_id: String,
        lifetime: ProjectionAttentionItemLifetime,
        state: ProjectionAttentionItemState,
        summary: String,
        opened_at: String,
        owner: ProjectionAttentionItemOwner,
        evidence: ProjectionAttentionItemEvidence,
    ) -> Self {
        Self {
            source,
            run_id,
            step_run_id: None,
            request_id: None,
            lifetime,
            state,
            summary,
            opened_at,
            owner,
            evidence,
            node_id: None,
            agent: None,
            failure: None,
        }
    }
}

/// A row of the attention list: an item of a source this build knows, or the generic row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardAttentionRow {
    DashboardAttentionItem(DashboardAttentionItem),
    ProjectionGenericAttentionItem(ProjectionGenericAttentionItem),
}

impl<'de> Deserialize<'de> for DashboardAttentionRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(
            &value,
            &[
                "source",
                "runId",
                "stepRunId",
                "requestId",
                "lifetime",
                "state",
                "summary",
                "openedAt",
                "owner",
                "evidence",
                "nodeId",
                "agent",
                "failure",
            ],
        ) && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::DashboardAttentionItem(inner));
        }
        if types::only(&value, &["source", "runId", "openedAt"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::ProjectionGenericAttentionItem(inner));
        }
        Err(types::no_variant("DashboardAttentionRow"))
    }
}

impl From<DashboardAttentionItem> for DashboardAttentionRow {
    fn from(value: DashboardAttentionItem) -> Self {
        Self::DashboardAttentionItem(value)
    }
}

impl From<ProjectionGenericAttentionItem> for DashboardAttentionRow {
    fn from(value: ProjectionGenericAttentionItem) -> Self {
        Self::ProjectionGenericAttentionItem(value)
    }
}

/// One page of what waits on a person: open gates and permission asks, longest waiting first,
/// then failed runs, newest first. `waiting` is the daemon's one count of the open asks, the
/// number `dashboard.overview` carries; failures are not in it. Cursors are as for runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAttentionPage {
    pub items: Vec<DashboardAttentionRow>,
    pub waiting: i64,
    pub next_cursor: Option<String>,
    pub truncated: bool,
    /// The page no longer continues the one before it: drop the cursors and read page one.
    pub restart_required: bool,
}

impl DashboardAttentionPage {
    /// The fields without a default. The others have theirs.
    pub fn new(items: Vec<DashboardAttentionRow>, waiting: i64, truncated: bool, restart_required: bool) -> Self {
        Self {
            items,
            waiting,
            next_cursor: None,
            truncated,
            restart_required,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAttentionData {
    pub attention: DashboardAttentionDataAttention,
}

/// A bounded list of attention rows that is not paged: what one run waits on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAttentionList {
    pub items: Vec<DashboardAttentionRow>,
    pub completeness: ListCompleteness,
}

/// One run with its steps, and what it waits on. A run with more step attempts than fit holds the
/// latest ones and says `truncated` in `detailCompleteness.steps`. `attention` lists the open asks
/// of this run and of the runs under it, each naming its own `runId`.
///
/// A run the caller may not see, a run that does not exist and a dry run all answer the same
/// `RUN_NOT_FOUND`, never a packet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardRunData {
    pub run: DashboardRunDataRun,
    pub attention: DashboardRunDataAttention,
}

/// The files of one run (#2547). A run that `dashboard.run` does not find is not found here either.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardFilesData {
    pub files: DashboardFilesDataFiles,
}

/// One configured agent: what it is, where it runs, how its last handshake went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAgent {
    pub agent_id: String,
    /// The display name its configuration gives it, when it gives one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What kind of agent it is (`claude`, `codex`, `orrery-daemon`, `custom`, ...). An unknown word reads as `custom`.
    pub kind: String,
    pub host_id: String,
    /// The roles it fills, in configuration order.
    pub roles: Vec<String>,
    pub roles_completeness: ListCompleteness,
    pub health: AgentHealthState,
    /// The last handshake attempt, successful or not. Absent while `unknown`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_handshake_at: Option<String>,
    /// Why the last handshake failed, while the agent is `down`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<ProjectionFailure>,
    /// Sessions open on this agent, and its own cap when one is configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sessions: Option<DashboardAgentSessions>,
}

impl DashboardAgent {
    /// The fields without a default. The others have theirs.
    pub fn new(
        agent_id: String,
        kind: String,
        host_id: String,
        roles: Vec<String>,
        roles_completeness: ListCompleteness,
        health: AgentHealthState,
    ) -> Self {
        Self {
            agent_id,
            name: None,
            kind,
            host_id,
            roles,
            roles_completeness,
            health,
            last_handshake_at: None,
            failure: None,
            sessions: None,
        }
    }
}

/// A step in progress that opened an agent session: which agent serves which run and step. Read
/// from the logs of the caller's own running and waiting runs, so it lists what those logs say is
/// in progress, for the runs the caller can see, and is not a census of agent processes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardLiveSession {
    pub agent: DashboardAgentRef,
    pub run_id: String,
    pub step_run_id: String,
    pub node_id: String,
    /// The step's status: `running`, or `waiting` while its turn is held for a person.
    pub status: DisplayStatus,
    /// When the step began.
    pub since: String,
}

/// The agents surface. `agents` is the caller's own `agents.list`: the same health and, per agent,
/// the same session use. `sessions` is the daemon-wide slot summary `hello` tells every caller,
/// the part `dashboard.overview` carries under the same name. The three parts are separate reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAgentsData {
    pub agents: DashboardAgentsDataAgents,
    pub sessions: DashboardAgentsDataSessions,
    pub live_sessions: DashboardAgentsDataLiveSessions,
}

orrery_schema::string_enum! {
    pub enum DashboardMemberState {
        Current = "current",
        Stale = "stale",
        Never = "never",
        Refused = "refused",
        IdentityChanged = "identity-changed",
        Unsupported = "unsupported",
        Forbidden = "forbidden",
    }
}

orrery_schema::string_enum! {
    pub enum DashboardMemberReason {
        NotReadYet = "not-read-yet",
        Unreachable = "unreachable",
        TunnelRefused = "tunnel-refused",
        TimedOut = "timed-out",
        Busy = "busy",
        Late = "late",
        InvalidAnswer = "invalid-answer",
        Failed = "failed",
        Enrolling = "enrolling",
        NotEnrolled = "not-enrolled",
        Expired = "expired",
        CredentialRefused = "credential-refused",
        ScopeChanged = "scope-changed",
        WorkspaceChanged = "workspace-changed",
        PrincipalChanged = "principal-changed",
        NoDashboard = "no-dashboard",
        Protocol = "protocol",
        ScopeRestricted = "scope-restricted",
    }
}

orrery_schema::string_enum! {
    pub enum DashboardMemberLink {
        Ssh = "ssh",
        Tailnet = "tailnet",
    }
}

/// A member's last overview, as the hub holds it and as the caller may see it: the member's own
/// `asOf`, and its data. The member's `context` is left out, since it names the member's workspace
/// and the hub's principal there, which are the link's business and not the caller's. A part the
/// caller lacks the grant for on the hub is `forbidden` here, whatever the member answered for it.
/// `revision` is the hub's, per caller, over exactly what this caller sees of the member (each
/// part and its state, as an overview's revision counts them): never the member's own, which
/// covers parts the caller may not read, so a change confined to such a part does not move it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardMemberOverview {
    pub as_of: String,
    pub revision: String,
    pub data: DashboardOverviewData,
}

/// One member of a hub. Which fields it carries follows from `state` ({@link DASHBOARD_MEMBER_STATES}).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardFleetMember {
    /// The member's id in the hub's `remotes:`.
    pub id: String,
    /// The name the hub's operator gave the remote, when one was given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub link: DashboardMemberLink,
    pub state: DashboardMemberState,
    /// Why it is not `current`. Absent exactly when it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DashboardMemberReason>,
    /// When the member last answered this hub. Only on `current` and `stale`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_heard_at: Option<String>,
    /// The release the member said it runs, when the hub learned it: on `unsupported` too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// Its last overview. Only on `current` and `stale`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<DashboardMemberOverview>,
}

impl DashboardFleetMember {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, link: DashboardMemberLink, state: DashboardMemberState) -> Self {
        Self {
            id,
            name: None,
            link,
            state,
            reason: None,
            last_heard_at: None,
            release: None,
            overview: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardFleetData {
    /// One group per configured member, in the configuration's order.
    pub members: Vec<DashboardFleetMember>,
    /// The ids the hub's saved configuration lists now, in its order, only while they are not the
    /// ones in `members` (#2331, protocol 2.187): the hub reads the list when it starts, so a
    /// restart is pending. Absent when they match, when the saved configuration cannot be read, and
    /// for a caller whose scope is restricted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_members: Option<Vec<String>>,
}

impl DashboardFleetData {
    /// The fields without a default. The others have theirs.
    pub fn new(members: Vec<DashboardFleetMember>) -> Self {
        Self {
            members,
            configured_members: None,
        }
    }
}

/// The answer to `since` naming the current revision: nothing to reread. Every count, row and
/// discrete state in the held packet is current, a host metric's status included; its ages are
/// older by the time since its `asOf`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardUnchangedData {}

impl Serialize for DashboardUnchangedData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("unchanged", &true)?;
        map.end()
    }
}

impl DashboardUnchangedData {
    pub const UNCHANGED: bool = true;
}

orrery_schema::string_enum! {
    pub enum DashboardRelayState {
        Current = "current",
        Unavailable = "unavailable",
        Forbidden = "forbidden",
    }
}

/// The member beside a relayed packet. Absent on a packet about the daemon that answered it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRelayedMember {
    /// The member's id in the hub's `remotes:`, as the read named it.
    pub id: String,
    pub state: DashboardRelayState,
    /// Why it is not `current`. Absent exactly when it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DashboardMemberReason>,
    /// The member's own `asOf` for this read. Only on `current`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of: Option<String>,
}

impl DashboardRelayedMember {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, state: DashboardRelayState) -> Self {
        Self {
            id,
            state,
            reason: None,
            as_of: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSessionPacket {
    pub schema: DashboardSessionPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardSessionData,
}

impl Serialize for DashboardSessionPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "session")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl DashboardSessionPacket {
    pub const KIND: &'static str = "session";
}

/// An overview that carries its data.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardOverviewFullPacket {
    pub schema: DashboardOverviewFullPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    pub revision: String,
    pub data: DashboardOverviewData,
}

impl Serialize for DashboardOverviewFullPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "overview")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl DashboardOverviewFullPacket {
    pub const KIND: &'static str = "overview";
}

/// An overview that says only that `since` is still current.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardOverviewUnchangedPacket {
    pub schema: DashboardOverviewUnchangedPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardUnchangedData,
}

impl Serialize for DashboardOverviewUnchangedPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "overview")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl DashboardOverviewUnchangedPacket {
    pub const KIND: &'static str = "overview";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunsFullPacket {
    pub schema: DashboardRunsFullPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardRunsData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardRunsFullPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "runs")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardRunsFullPacket {
    pub const KIND: &'static str = "runs";
}

impl DashboardRunsFullPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardRunsFullPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardRunsData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunsUnchangedPacket {
    pub schema: DashboardRunsUnchangedPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardUnchangedData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardRunsUnchangedPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "runs")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardRunsUnchangedPacket {
    pub const KIND: &'static str = "runs";
}

impl DashboardRunsUnchangedPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardRunsUnchangedPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardUnchangedData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunFullPacket {
    pub schema: DashboardRunFullPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardRunData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardRunFullPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "run")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardRunFullPacket {
    pub const KIND: &'static str = "run";
}

impl DashboardRunFullPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardRunFullPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardRunData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunUnchangedPacket {
    pub schema: DashboardRunUnchangedPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardUnchangedData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardRunUnchangedPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "run")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardRunUnchangedPacket {
    pub const KIND: &'static str = "run";
}

impl DashboardRunUnchangedPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardRunUnchangedPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardUnchangedData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAttentionFullPacket {
    pub schema: DashboardAttentionFullPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardAttentionData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardAttentionFullPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "attention")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardAttentionFullPacket {
    pub const KIND: &'static str = "attention";
}

impl DashboardAttentionFullPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardAttentionFullPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardAttentionData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAttentionUnchangedPacket {
    pub schema: DashboardAttentionUnchangedPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardUnchangedData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardAttentionUnchangedPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "attention")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardAttentionUnchangedPacket {
    pub const KIND: &'static str = "attention";
}

impl DashboardAttentionUnchangedPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardAttentionUnchangedPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardUnchangedData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAgentsFullPacket {
    pub schema: DashboardAgentsFullPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardAgentsData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardAgentsFullPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "agents")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardAgentsFullPacket {
    pub const KIND: &'static str = "agents";
}

impl DashboardAgentsFullPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardAgentsFullPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardAgentsData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAgentsUnchangedPacket {
    pub schema: DashboardAgentsUnchangedPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardUnchangedData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardAgentsUnchangedPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "agents")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardAgentsUnchangedPacket {
    pub const KIND: &'static str = "agents";
}

impl DashboardAgentsUnchangedPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardAgentsUnchangedPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardUnchangedData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardFilesFullPacket {
    pub schema: DashboardFilesFullPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardFilesData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardFilesFullPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "files")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardFilesFullPacket {
    pub const KIND: &'static str = "files";
}

impl DashboardFilesFullPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardFilesFullPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardFilesData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardFilesUnchangedPacket {
    pub schema: DashboardFilesUnchangedPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardUnchangedData,
    pub member: Option<DashboardRelayedMember>,
}

impl Serialize for DashboardFilesUnchangedPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "files")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.member {
            map.serialize_entry("member", value)?;
        }
        map.end()
    }
}

impl DashboardFilesUnchangedPacket {
    pub const KIND: &'static str = "files";
}

impl DashboardFilesUnchangedPacket {
    /// The fields without a default. The others have theirs.
    pub fn new(
        schema: DashboardFilesUnchangedPacketSchema,
        context: DashboardContext,
        as_of: String,
        revision: String,
        data: DashboardUnchangedData,
    ) -> Self {
        Self {
            schema,
            context,
            as_of,
            revision,
            data,
            member: None,
        }
    }
}

/// A hub's members. It takes no `since`: every read carries the whole fleet, which is small.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardFleetPacket {
    pub schema: DashboardFleetPacketSchema,
    pub context: DashboardContext,
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    pub data: DashboardFleetData,
}

impl Serialize for DashboardFleetPacket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        map.serialize_entry("kind", "fleet")?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl DashboardFleetPacket {
    pub const KIND: &'static str = "fleet";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSessionParams {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardOverviewParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Protocol 2.200: the protocol a caller with a credential (a hub) reads the host part in, as
    /// `operator.hostResources` takes it. The dashboard's own page needs none. A daemon without
    /// the parameter refuses it: it goes only to one that lists this method in `hello.hostReadingMethods`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProtocolVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardRunsParams {
    /// Keep only these display statuses, applied by the daemon to the whole store. Absent: all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<DisplayStatus>>,
    /// The `nextCursor` of the page before, handed back as received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub limit: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
}

impl Default for DashboardRunsParams {
    fn default() -> Self {
        Self {
            status: None,
            cursor: None,
            limit: 50,
            since: None,
            daemon: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunParams {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
}

impl DashboardRunParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            since: None,
            daemon: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAttentionParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub limit: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
}

impl Default for DashboardAttentionParams {
    fn default() -> Self {
        Self {
            cursor: None,
            limit: 50,
            since: None,
            daemon: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAgentsParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardFleetParams {}

/// The params of `dashboard.invalidated`: reread `collection`, or one run of it. Names and ids
/// only. It carries no title, no status, no text, no count and no time, and no subscription id:
/// a connection holds one watch.
///
/// - `runId` narrows `runs` or `attention` to one run. A consumer showing that run rereads
/// `dashboard.run`; one showing the list rereads the list. The other collections take none.
/// - `seq` is that run's own event position, the `observedSeq` of the run's row, and comes only
/// with a `runId`. A consumer holding the run at that position or later rereads nothing.
/// - `daemon` names the member a hub's invalidation is about (#2012). A standalone daemon never
/// sends it. A hub sends `fleet` with `daemon` when what this caller sees of that member moved:
/// its state, its reason, its release, or a part of its overview the caller holds the grant for
/// (counted as the fleet revision counts it, without times). A change confined to a part the
/// caller may not read, or to a caller whose scope is restricted, sends nothing. A consumer
/// showing a read relayed to that member rereads it then too, and otherwise on its own
/// schedule: the hub does not follow a member's own invalidations.
///
/// **What it is sent for.** The daemon derives it from its run, step, ask and agent notifications,
/// each checked against the watcher's grants as they stand at that moment: an invalidation that
/// a run caused reaches only a caller whose own reads show that run, so it says nothing a reread
/// would not. Several changes to one collection and run within
/// {@link DASHBOARD_INVALIDATION_INTERVAL_MS} are one invalidation.
///
/// **What it is not sent for.** Anything only the clock changes: a run whose lease lapsed, a
/// host metric that turned stale, an age. Those are the absence of an event, and a consumer that
/// shows them rereads on its own schedule (`since` makes that an `unchanged` answer).
///
/// **`session` ends the watch.** After a `session` invalidation the daemon sends this watcher
/// nothing more: the caller rereads `dashboard.session` and every collection it shows, and
/// watches again. Nothing missed is replayed, here or after a dropped connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardInvalidatedParams {
    pub collection: DashboardInvalidatedParamsCollection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    pub reason: DashboardInvalidatedParamsReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
}

impl DashboardInvalidatedParams {
    /// The fields without a default. The others have theirs.
    pub fn new(collection: DashboardInvalidatedParamsCollection, reason: DashboardInvalidatedParamsReason) -> Self {
        Self {
            collection,
            run_id: None,
            seq: None,
            reason,
            daemon: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardWatchParams {}

/// The answer to `dashboard.watch`: what this daemon announces, and how often at most.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardWatchResult {
    /// The collections this daemon names in an invalidation. One that is absent is never announced
    /// (`fleet` on a standalone daemon), so a consumer showing it rereads on its own schedule.
    pub collections: Vec<DashboardInvalidatedParamsCollection>,
    /// At most one invalidation for one collection and one run in this many milliseconds.
    pub interval_ms: i64,
}

/// The `details` of a `WATCH_LIMITED` refusal: which limit is full. `session`: the event streams
/// of this browser session ({@link DASHBOARD_EVENT_STREAMS_PER_SESSION}). `credential`: the
/// watches made from this credential. `daemon`: every watch on this daemon. It is retryable: the
/// same call succeeds once a watch that counts against that limit has ended. Nothing was started.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardWatchLimitDetails {
    pub limit: DashboardWatchLimitDetailsLimit,
}

impl Serialize for DashboardWatchLimitDetails {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("retryable", &true)?;
        map.serialize_entry("limit", &self.limit)?;
        map.end()
    }
}

impl DashboardWatchLimitDetails {
    pub const RETRYABLE: bool = true;
}

/// The `details` of a `RATE_LIMITED` refusal. It is retryable: the same call succeeds once
/// `retryAfterMs` has passed, and nothing was read or changed by the refused one.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRateLimitDetails {
    pub retry_after_ms: i64,
}

impl Serialize for DashboardRateLimitDetails {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("retryable", &true)?;
        map.serialize_entry("retryAfterMs", &self.retry_after_ms)?;
        map.serialize_entry("limit", &120)?;
        map.serialize_entry("windowMs", &60000)?;
        map.end()
    }
}

impl DashboardRateLimitDetails {
    pub const RETRYABLE: bool = true;
    pub const LIMIT: i64 = 120;
    pub const WINDOW_MS: i64 = 60000;
}

orrery_schema::string_enum! {
    /// `standalone`: this daemon answers for itself. `hub`: it also reads enrolled members.
    pub enum DashboardSessionDataRole {
        Standalone = "standalone",
        Hub = "hub",
    }
}

/// What the caller's grants reach: every run or the ones it started, of which workflows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSessionDataScope {
    pub runs: DashboardSessionDataScopeRuns,
    /// `*`, or the workflow ids the scope names, at most {@link PROJECTION_MAX_PAGE_SIZE} of them.
    pub workflows: DashboardSessionDataScopeWorkflows,
    /// Whether `workflows` is the whole list. `*` is always complete.
    pub workflows_completeness: DashboardSessionDataScopeWorkflowsCompleteness,
}

orrery_schema::string_enum! {
    pub enum DashboardSessionDataScopeRuns {
        Owned = "owned",
        All = "all",
    }
}

/// `*`, or the workflow ids the scope names, at most {@link PROJECTION_MAX_PAGE_SIZE} of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DashboardSessionDataScopeWorkflows {
    /// "*"
    All,
    List(Vec<String>),
}

impl Serialize for DashboardSessionDataScopeWorkflows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => "*".serialize(serializer),
            Self::List(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for DashboardSessionDataScopeWorkflows {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value == "*" {
            return Ok(Self::All);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("DashboardSessionDataScopeWorkflows"))
    }
}

orrery_schema::string_enum! {
    /// Whether `workflows` is the whole list. `*` is always complete.
    pub enum DashboardSessionDataScopeWorkflowsCompleteness {
        Complete = "complete",
        Truncated = "truncated",
    }
}

/// How each part of the overview stands for this caller, before it reads one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSessionDataSections {
    pub runs: DashboardSectionState,
    pub attention: DashboardSectionState,
    pub sessions: DashboardSectionState,
    pub agents: DashboardSectionState,
    pub host: DashboardSectionState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardRunCountsCounts {
    pub running: i64,
    pub waiting: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub blocked: i64,
    pub held: i64,
    pub stale: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAgentHealthHealth {
    pub unknown: i64,
    pub ok: i64,
    pub degraded: i64,
    pub down: i64,
}

/// The daemon machine's resource snapshot, as `operator.hostResources` projects it, with one
/// difference: it never carries workstream counts. Run counts are the `runs` part's, and a
/// snapshot's caller-scoped summary is published under a fence that belongs to that method's own
/// reply. Each metric keeps the snapshot's own status, so an unsupported one is never a zero.
pub type DashboardHost = HostResourceSnapshot;

/// Every run the caller can see, by display status: child runs included, dry runs left out, as
/// `runs.list` counts them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardOverviewDataRuns {
    Ok(DashboardOverviewDataRunsOk),
    Forbidden(DashboardOverviewDataRunsForbidden),
    Unavailable(DashboardOverviewDataRunsUnavailable),
    NotMeasured(DashboardOverviewDataRunsNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardOverviewDataRuns {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardOverviewDataRuns", "state", &value)),
        }
    }
}

impl DashboardOverviewDataRuns {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardOverviewDataRunsOk> for DashboardOverviewDataRuns {
    fn from(value: DashboardOverviewDataRunsOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardOverviewDataRunsForbidden> for DashboardOverviewDataRuns {
    fn from(value: DashboardOverviewDataRunsForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardOverviewDataRunsUnavailable> for DashboardOverviewDataRuns {
    fn from(value: DashboardOverviewDataRunsUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardOverviewDataRunsNotMeasured> for DashboardOverviewDataRuns {
    fn from(value: DashboardOverviewDataRunsNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataRunsOk {
    pub value: DashboardRunCounts,
}

impl Serialize for DashboardOverviewDataRunsOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardOverviewDataRunsOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataRunsForbidden {}

impl Serialize for DashboardOverviewDataRunsForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardOverviewDataRunsForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataRunsUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardOverviewDataRunsUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardOverviewDataRunsUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataRunsNotMeasured {}

impl Serialize for DashboardOverviewDataRunsNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardOverviewDataRunsNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardOverviewDataAttention {
    Ok(DashboardOverviewDataAttentionOk),
    Forbidden(DashboardOverviewDataAttentionForbidden),
    Unavailable(DashboardOverviewDataAttentionUnavailable),
    NotMeasured(DashboardOverviewDataAttentionNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardOverviewDataAttention {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardOverviewDataAttention", "state", &value)),
        }
    }
}

impl DashboardOverviewDataAttention {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardOverviewDataAttentionOk> for DashboardOverviewDataAttention {
    fn from(value: DashboardOverviewDataAttentionOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardOverviewDataAttentionForbidden> for DashboardOverviewDataAttention {
    fn from(value: DashboardOverviewDataAttentionForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardOverviewDataAttentionUnavailable> for DashboardOverviewDataAttention {
    fn from(value: DashboardOverviewDataAttentionUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardOverviewDataAttentionNotMeasured> for DashboardOverviewDataAttention {
    fn from(value: DashboardOverviewDataAttentionNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataAttentionOk {
    pub value: DashboardAttentionSummary,
}

impl Serialize for DashboardOverviewDataAttentionOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardOverviewDataAttentionOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataAttentionForbidden {}

impl Serialize for DashboardOverviewDataAttentionForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardOverviewDataAttentionForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataAttentionUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardOverviewDataAttentionUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardOverviewDataAttentionUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataAttentionNotMeasured {}

impl Serialize for DashboardOverviewDataAttentionNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardOverviewDataAttentionNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardOverviewDataSessions {
    Ok(DashboardOverviewDataSessionsOk),
    Forbidden(DashboardOverviewDataSessionsForbidden),
    Unavailable(DashboardOverviewDataSessionsUnavailable),
    NotMeasured(DashboardOverviewDataSessionsNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardOverviewDataSessions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardOverviewDataSessions", "state", &value)),
        }
    }
}

impl DashboardOverviewDataSessions {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardOverviewDataSessionsOk> for DashboardOverviewDataSessions {
    fn from(value: DashboardOverviewDataSessionsOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardOverviewDataSessionsForbidden> for DashboardOverviewDataSessions {
    fn from(value: DashboardOverviewDataSessionsForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardOverviewDataSessionsUnavailable> for DashboardOverviewDataSessions {
    fn from(value: DashboardOverviewDataSessionsUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardOverviewDataSessionsNotMeasured> for DashboardOverviewDataSessions {
    fn from(value: DashboardOverviewDataSessionsNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataSessionsOk {
    pub value: DashboardSessionSlots,
}

impl Serialize for DashboardOverviewDataSessionsOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardOverviewDataSessionsOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataSessionsForbidden {}

impl Serialize for DashboardOverviewDataSessionsForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardOverviewDataSessionsForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataSessionsUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardOverviewDataSessionsUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardOverviewDataSessionsUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataSessionsNotMeasured {}

impl Serialize for DashboardOverviewDataSessionsNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardOverviewDataSessionsNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardOverviewDataAgents {
    Ok(DashboardOverviewDataAgentsOk),
    Forbidden(DashboardOverviewDataAgentsForbidden),
    Unavailable(DashboardOverviewDataAgentsUnavailable),
    NotMeasured(DashboardOverviewDataAgentsNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardOverviewDataAgents {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardOverviewDataAgents", "state", &value)),
        }
    }
}

impl DashboardOverviewDataAgents {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardOverviewDataAgentsOk> for DashboardOverviewDataAgents {
    fn from(value: DashboardOverviewDataAgentsOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardOverviewDataAgentsForbidden> for DashboardOverviewDataAgents {
    fn from(value: DashboardOverviewDataAgentsForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardOverviewDataAgentsUnavailable> for DashboardOverviewDataAgents {
    fn from(value: DashboardOverviewDataAgentsUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardOverviewDataAgentsNotMeasured> for DashboardOverviewDataAgents {
    fn from(value: DashboardOverviewDataAgentsNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataAgentsOk {
    pub value: DashboardAgentHealth,
}

impl Serialize for DashboardOverviewDataAgentsOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardOverviewDataAgentsOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataAgentsForbidden {}

impl Serialize for DashboardOverviewDataAgentsForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardOverviewDataAgentsForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataAgentsUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardOverviewDataAgentsUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardOverviewDataAgentsUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataAgentsNotMeasured {}

impl Serialize for DashboardOverviewDataAgentsNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardOverviewDataAgentsNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum DashboardOverviewDataHost {
    Ok(DashboardOverviewDataHostOk),
    Forbidden(DashboardOverviewDataHostForbidden),
    Unavailable(DashboardOverviewDataHostUnavailable),
    NotMeasured(DashboardOverviewDataHostNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardOverviewDataHost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardOverviewDataHost", "state", &value)),
        }
    }
}

impl DashboardOverviewDataHost {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardOverviewDataHostOk> for DashboardOverviewDataHost {
    fn from(value: DashboardOverviewDataHostOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardOverviewDataHostForbidden> for DashboardOverviewDataHost {
    fn from(value: DashboardOverviewDataHostForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardOverviewDataHostUnavailable> for DashboardOverviewDataHost {
    fn from(value: DashboardOverviewDataHostUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardOverviewDataHostNotMeasured> for DashboardOverviewDataHost {
    fn from(value: DashboardOverviewDataHostNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct DashboardOverviewDataHostOk {
    pub value: HostResourceSnapshot,
}

impl Serialize for DashboardOverviewDataHostOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardOverviewDataHostOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataHostForbidden {}

impl Serialize for DashboardOverviewDataHostForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardOverviewDataHostForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataHostUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardOverviewDataHostUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardOverviewDataHostUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewDataHostNotMeasured {}

impl Serialize for DashboardOverviewDataHostNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardOverviewDataHostNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

/// Where the run is now. Absent for a finished run, and when nothing about it is known.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunCurrentStep {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<DashboardAgentRef>,
    /// What the run is parked on, as the engine names it. Absent while it is not parked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<String>,
}

/// A delegated run: the daemon that started it here, by its workspace, and the run and step it
/// was started for over there. Those ids are another daemon's; none of them is a row here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRunDelegatedBy {
    pub workspace_id: String,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
}

impl DashboardRunDelegatedBy {
    /// The fields without a default. The others have theirs.
    pub fn new(workspace_id: String, run_id: String) -> Self {
        Self {
            workspace_id,
            run_id,
            step_run_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardRunsDataRuns {
    Ok(DashboardRunsDataRunsOk),
    Forbidden(DashboardRunsDataRunsForbidden),
    Unavailable(DashboardRunsDataRunsUnavailable),
    NotMeasured(DashboardRunsDataRunsNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardRunsDataRuns {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardRunsDataRuns", "state", &value)),
        }
    }
}

impl DashboardRunsDataRuns {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardRunsDataRunsOk> for DashboardRunsDataRuns {
    fn from(value: DashboardRunsDataRunsOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardRunsDataRunsForbidden> for DashboardRunsDataRuns {
    fn from(value: DashboardRunsDataRunsForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardRunsDataRunsUnavailable> for DashboardRunsDataRuns {
    fn from(value: DashboardRunsDataRunsUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardRunsDataRunsNotMeasured> for DashboardRunsDataRuns {
    fn from(value: DashboardRunsDataRunsNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunsDataRunsOk {
    pub value: DashboardRunsPage,
}

impl Serialize for DashboardRunsDataRunsOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardRunsDataRunsOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardRunsDataRunsForbidden {}

impl Serialize for DashboardRunsDataRunsForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardRunsDataRunsForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunsDataRunsUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardRunsDataRunsUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardRunsDataRunsUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardRunsDataRunsNotMeasured {}

impl Serialize for DashboardRunsDataRunsNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardRunsDataRunsNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardAttentionDataAttention {
    Ok(DashboardAttentionDataAttentionOk),
    Forbidden(DashboardAttentionDataAttentionForbidden),
    Unavailable(DashboardAttentionDataAttentionUnavailable),
    NotMeasured(DashboardAttentionDataAttentionNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardAttentionDataAttention {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardAttentionDataAttention", "state", &value)),
        }
    }
}

impl DashboardAttentionDataAttention {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardAttentionDataAttentionOk> for DashboardAttentionDataAttention {
    fn from(value: DashboardAttentionDataAttentionOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardAttentionDataAttentionForbidden> for DashboardAttentionDataAttention {
    fn from(value: DashboardAttentionDataAttentionForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardAttentionDataAttentionUnavailable> for DashboardAttentionDataAttention {
    fn from(value: DashboardAttentionDataAttentionUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardAttentionDataAttentionNotMeasured> for DashboardAttentionDataAttention {
    fn from(value: DashboardAttentionDataAttentionNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAttentionDataAttentionOk {
    pub value: DashboardAttentionPage,
}

impl Serialize for DashboardAttentionDataAttentionOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardAttentionDataAttentionOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardAttentionDataAttentionForbidden {}

impl Serialize for DashboardAttentionDataAttentionForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardAttentionDataAttentionForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAttentionDataAttentionUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardAttentionDataAttentionUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardAttentionDataAttentionUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardAttentionDataAttentionNotMeasured {}

impl Serialize for DashboardAttentionDataAttentionNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardAttentionDataAttentionNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardRunDataRun {
    Ok(DashboardRunDataRunOk),
    Forbidden(DashboardRunDataRunForbidden),
    Unavailable(DashboardRunDataRunUnavailable),
    NotMeasured(DashboardRunDataRunNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardRunDataRun {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardRunDataRun", "state", &value)),
        }
    }
}

impl DashboardRunDataRun {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardRunDataRunOk> for DashboardRunDataRun {
    fn from(value: DashboardRunDataRunOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardRunDataRunForbidden> for DashboardRunDataRun {
    fn from(value: DashboardRunDataRunForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardRunDataRunUnavailable> for DashboardRunDataRun {
    fn from(value: DashboardRunDataRunUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardRunDataRunNotMeasured> for DashboardRunDataRun {
    fn from(value: DashboardRunDataRunNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunDataRunOk {
    pub value: DashboardRun,
}

impl Serialize for DashboardRunDataRunOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardRunDataRunOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardRunDataRunForbidden {}

impl Serialize for DashboardRunDataRunForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardRunDataRunForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunDataRunUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardRunDataRunUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardRunDataRunUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardRunDataRunNotMeasured {}

impl Serialize for DashboardRunDataRunNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardRunDataRunNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardRunDataAttention {
    Ok(DashboardRunDataAttentionOk),
    Forbidden(DashboardRunDataAttentionForbidden),
    Unavailable(DashboardRunDataAttentionUnavailable),
    NotMeasured(DashboardRunDataAttentionNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardRunDataAttention {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardRunDataAttention", "state", &value)),
        }
    }
}

impl DashboardRunDataAttention {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardRunDataAttentionOk> for DashboardRunDataAttention {
    fn from(value: DashboardRunDataAttentionOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardRunDataAttentionForbidden> for DashboardRunDataAttention {
    fn from(value: DashboardRunDataAttentionForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardRunDataAttentionUnavailable> for DashboardRunDataAttention {
    fn from(value: DashboardRunDataAttentionUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardRunDataAttentionNotMeasured> for DashboardRunDataAttention {
    fn from(value: DashboardRunDataAttentionNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunDataAttentionOk {
    pub value: DashboardAttentionList,
}

impl Serialize for DashboardRunDataAttentionOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardRunDataAttentionOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardRunDataAttentionForbidden {}

impl Serialize for DashboardRunDataAttentionForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardRunDataAttentionForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunDataAttentionUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardRunDataAttentionUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardRunDataAttentionUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardRunDataAttentionNotMeasured {}

impl Serialize for DashboardRunDataAttentionNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardRunDataAttentionNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardFilesDataFiles {
    Ok(DashboardFilesDataFilesOk),
    Forbidden(DashboardFilesDataFilesForbidden),
    Unavailable(DashboardFilesDataFilesUnavailable),
    NotMeasured(DashboardFilesDataFilesNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardFilesDataFiles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardFilesDataFiles", "state", &value)),
        }
    }
}

impl DashboardFilesDataFiles {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardFilesDataFilesOk> for DashboardFilesDataFiles {
    fn from(value: DashboardFilesDataFilesOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardFilesDataFilesForbidden> for DashboardFilesDataFiles {
    fn from(value: DashboardFilesDataFilesForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardFilesDataFilesUnavailable> for DashboardFilesDataFiles {
    fn from(value: DashboardFilesDataFilesUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardFilesDataFilesNotMeasured> for DashboardFilesDataFiles {
    fn from(value: DashboardFilesDataFilesNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardFilesDataFilesOk {
    pub value: DashboardFileList,
}

impl Serialize for DashboardFilesDataFilesOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardFilesDataFilesOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardFilesDataFilesForbidden {}

impl Serialize for DashboardFilesDataFilesForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardFilesDataFilesForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardFilesDataFilesUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardFilesDataFilesUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardFilesDataFilesUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardFilesDataFilesNotMeasured {}

impl Serialize for DashboardFilesDataFilesNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardFilesDataFilesNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

/// Sessions open on this agent, and its own cap when one is configured.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAgentSessions {
    pub in_use: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap: Option<i64>,
}

impl DashboardAgentSessions {
    /// The fields without a default. The others have theirs.
    pub fn new(in_use: i64) -> Self {
        Self { in_use, cap: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardAgentsDataAgents {
    Ok(DashboardAgentsDataAgentsOk),
    Forbidden(DashboardAgentsDataAgentsForbidden),
    Unavailable(DashboardAgentsDataAgentsUnavailable),
    NotMeasured(DashboardAgentsDataAgentsNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardAgentsDataAgents {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardAgentsDataAgents", "state", &value)),
        }
    }
}

impl DashboardAgentsDataAgents {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardAgentsDataAgentsOk> for DashboardAgentsDataAgents {
    fn from(value: DashboardAgentsDataAgentsOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardAgentsDataAgentsForbidden> for DashboardAgentsDataAgents {
    fn from(value: DashboardAgentsDataAgentsForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardAgentsDataAgentsUnavailable> for DashboardAgentsDataAgents {
    fn from(value: DashboardAgentsDataAgentsUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardAgentsDataAgentsNotMeasured> for DashboardAgentsDataAgents {
    fn from(value: DashboardAgentsDataAgentsNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataAgentsOk {
    pub value: DashboardAgentsDataAgentsOkValue,
}

impl Serialize for DashboardAgentsDataAgentsOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardAgentsDataAgentsOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAgentsDataAgentsOkValue {
    pub items: Vec<DashboardAgent>,
    pub completeness: ListCompleteness,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataAgentsForbidden {}

impl Serialize for DashboardAgentsDataAgentsForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardAgentsDataAgentsForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataAgentsUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardAgentsDataAgentsUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardAgentsDataAgentsUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataAgentsNotMeasured {}

impl Serialize for DashboardAgentsDataAgentsNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardAgentsDataAgentsNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardAgentsDataSessions {
    Ok(DashboardAgentsDataSessionsOk),
    Forbidden(DashboardAgentsDataSessionsForbidden),
    Unavailable(DashboardAgentsDataSessionsUnavailable),
    NotMeasured(DashboardAgentsDataSessionsNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardAgentsDataSessions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardAgentsDataSessions", "state", &value)),
        }
    }
}

impl DashboardAgentsDataSessions {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardAgentsDataSessionsOk> for DashboardAgentsDataSessions {
    fn from(value: DashboardAgentsDataSessionsOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardAgentsDataSessionsForbidden> for DashboardAgentsDataSessions {
    fn from(value: DashboardAgentsDataSessionsForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardAgentsDataSessionsUnavailable> for DashboardAgentsDataSessions {
    fn from(value: DashboardAgentsDataSessionsUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardAgentsDataSessionsNotMeasured> for DashboardAgentsDataSessions {
    fn from(value: DashboardAgentsDataSessionsNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataSessionsOk {
    pub value: DashboardSessionSlots,
}

impl Serialize for DashboardAgentsDataSessionsOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardAgentsDataSessionsOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataSessionsForbidden {}

impl Serialize for DashboardAgentsDataSessionsForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardAgentsDataSessionsForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataSessionsUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardAgentsDataSessionsUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardAgentsDataSessionsUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataSessionsNotMeasured {}

impl Serialize for DashboardAgentsDataSessionsNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardAgentsDataSessionsNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DashboardAgentsDataLiveSessions {
    Ok(DashboardAgentsDataLiveSessionsOk),
    Forbidden(DashboardAgentsDataLiveSessionsForbidden),
    Unavailable(DashboardAgentsDataLiveSessionsUnavailable),
    NotMeasured(DashboardAgentsDataLiveSessionsNotMeasured),
}

impl<'de> Deserialize<'de> for DashboardAgentsDataLiveSessions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            Some("not-measured") => types::read(value).map(Self::NotMeasured),
            _ => Err(types::unknown_tag("DashboardAgentsDataLiveSessions", "state", &value)),
        }
    }
}

impl DashboardAgentsDataLiveSessions {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::NotMeasured(_) => "not-measured",
        }
    }
}

impl From<DashboardAgentsDataLiveSessionsOk> for DashboardAgentsDataLiveSessions {
    fn from(value: DashboardAgentsDataLiveSessionsOk) -> Self {
        Self::Ok(value)
    }
}

impl From<DashboardAgentsDataLiveSessionsForbidden> for DashboardAgentsDataLiveSessions {
    fn from(value: DashboardAgentsDataLiveSessionsForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<DashboardAgentsDataLiveSessionsUnavailable> for DashboardAgentsDataLiveSessions {
    fn from(value: DashboardAgentsDataLiveSessionsUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

impl From<DashboardAgentsDataLiveSessionsNotMeasured> for DashboardAgentsDataLiveSessions {
    fn from(value: DashboardAgentsDataLiveSessionsNotMeasured) -> Self {
        Self::NotMeasured(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataLiveSessionsOk {
    pub value: DashboardAgentsDataLiveSessionsOkValue,
}

impl Serialize for DashboardAgentsDataLiveSessionsOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}

impl DashboardAgentsDataLiveSessionsOk {
    pub const STATE: &'static str = "ok";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardAgentsDataLiveSessionsOkValue {
    pub items: Vec<DashboardLiveSession>,
    pub completeness: ListCompleteness,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataLiveSessionsForbidden {}

impl Serialize for DashboardAgentsDataLiveSessionsForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        map.end()
    }
}

impl DashboardAgentsDataLiveSessionsForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataLiveSessionsUnavailable {
    pub reason: DashboardUnavailableReason,
}

impl Serialize for DashboardAgentsDataLiveSessionsUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl DashboardAgentsDataLiveSessionsUnavailable {
    pub const STATE: &'static str = "unavailable";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsDataLiveSessionsNotMeasured {}

impl Serialize for DashboardAgentsDataLiveSessionsNotMeasured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-measured")?;
        map.end()
    }
}

impl DashboardAgentsDataLiveSessionsNotMeasured {
    pub const STATE: &'static str = "not-measured";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardSessionPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardSessionPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardSessionPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewFullPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardOverviewFullPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardOverviewFullPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardOverviewUnchangedPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardOverviewUnchangedPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardOverviewUnchangedPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunsFullPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardRunsFullPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardRunsFullPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunsUnchangedPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardRunsUnchangedPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardRunsUnchangedPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunFullPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardRunFullPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardRunFullPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardRunUnchangedPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardRunUnchangedPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardRunUnchangedPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAttentionFullPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardAttentionFullPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardAttentionFullPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAttentionUnchangedPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardAttentionUnchangedPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardAttentionUnchangedPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsFullPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardAgentsFullPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardAgentsFullPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardAgentsUnchangedPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardAgentsUnchangedPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardAgentsUnchangedPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardFilesFullPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardFilesFullPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardFilesFullPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardFilesUnchangedPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardFilesUnchangedPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardFilesUnchangedPacketSchema {
    pub const MAJOR: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DashboardFleetPacketSchema {
    pub minor: i64,
}

impl Serialize for DashboardFleetPacketSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("major", &1)?;
        map.serialize_entry("minor", &self.minor)?;
        map.end()
    }
}

impl DashboardFleetPacketSchema {
    pub const MAJOR: i64 = 1;
}

pub type DashboardFilesParams = DashboardRunParams;

orrery_schema::string_enum! {
    pub enum DashboardInvalidatedParamsCollection {
        Overview = "overview",
        Runs = "runs",
        Attention = "attention",
        Agents = "agents",
        Fleet = "fleet",
        Session = "session",
    }
}

orrery_schema::string_enum! {
    pub enum DashboardInvalidatedParamsReason {
        Changed = "changed",
        GrantChanged = "grant-changed",
        Overflow = "overflow",
    }
}

orrery_schema::string_enum! {
    pub enum DashboardWatchLimitDetailsLimit {
        Session = "session",
        Credential = "credential",
        Daemon = "daemon",
    }
}

/// `DashboardContextSchema`
pub static DASHBOARD_CONTEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 956);
/// `DashboardSectionStateSchema`
pub static DASHBOARD_SECTION_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 957);
/// `DashboardUnavailableReasonSchema`
pub static DASHBOARD_UNAVAILABLE_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 958);
/// `protocol`
pub static PROTOCOL_SCHEMA: Schema = Schema::at(&super::GRAPH, 960);
/// `DashboardSessionDataSchema`
pub static DASHBOARD_SESSION_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 967);
/// `DashboardRunCountsSchema`
pub static DASHBOARD_RUN_COUNTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 969);
/// `DashboardAttentionSummarySchema`
pub static DASHBOARD_ATTENTION_SUMMARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 970);
/// `DashboardSessionSlotsSchema`
pub static DASHBOARD_SESSION_SLOTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 971);
/// `DashboardAgentHealthSchema`
pub static DASHBOARD_AGENT_HEALTH_SCHEMA: Schema = Schema::at(&super::GRAPH, 973);
/// `DashboardHostSchema`
pub static DASHBOARD_HOST_SCHEMA: Schema = Schema::at(&super::GRAPH, 974);
/// `DashboardDaemonSchema`
pub static DASHBOARD_DAEMON_SCHEMA: Schema = Schema::at(&super::GRAPH, 977);
/// `DashboardOverviewDataSchema`
pub static DASHBOARD_OVERVIEW_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 993);
/// `DashboardAgentRefSchema`
pub static DASHBOARD_AGENT_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 994);
/// `listCompleteness`
pub static LIST_COMPLETENESS_SCHEMA: Schema = Schema::at(&super::GRAPH, 995);
/// `DashboardRunStepSchema`
pub static DASHBOARD_RUN_STEP_SCHEMA: Schema = Schema::at(&super::GRAPH, 1000);
/// `DashboardRunSchema`
pub static DASHBOARD_RUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1006);
/// `DashboardRunsPageSchema`
pub static DASHBOARD_RUNS_PAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1008);
/// `DashboardRunsDataSchema`
pub static DASHBOARD_RUNS_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1011);
/// `DashboardAttentionItemSchema`
pub static DASHBOARD_ATTENTION_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 1012);
/// `DashboardAttentionRowSchema`
pub static DASHBOARD_ATTENTION_ROW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1013);
/// `DashboardAttentionPageSchema`
pub static DASHBOARD_ATTENTION_PAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1015);
/// `DashboardAttentionDataSchema`
pub static DASHBOARD_ATTENTION_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1018);
/// `DashboardAttentionListSchema`
pub static DASHBOARD_ATTENTION_LIST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1019);
/// `DashboardRunDataSchema`
pub static DASHBOARD_RUN_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1024);
/// `DashboardFilesDataSchema`
pub static DASHBOARD_FILES_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1027);
/// `DashboardAgentSchema`
pub static DASHBOARD_AGENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1030);
/// `DashboardLiveSessionSchema`
pub static DASHBOARD_LIVE_SESSION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1031);
/// `DashboardAgentsDataSchema`
pub static DASHBOARD_AGENTS_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1040);
/// `DashboardMemberStateSchema`
pub static DASHBOARD_MEMBER_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1041);
/// `DashboardMemberReasonSchema`
pub static DASHBOARD_MEMBER_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 1042);
/// `DashboardMemberLinkSchema`
pub static DASHBOARD_MEMBER_LINK_SCHEMA: Schema = Schema::at(&super::GRAPH, 1043);
/// `DashboardMemberOverviewSchema`
pub static DASHBOARD_MEMBER_OVERVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1044);
/// `memberName`
pub static MEMBER_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1045);
/// `DashboardFleetMemberSchema`
pub static DASHBOARD_FLEET_MEMBER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1049);
/// `DashboardFleetDataSchema`
pub static DASHBOARD_FLEET_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1053);
/// `DashboardUnchangedDataSchema`
pub static DASHBOARD_UNCHANGED_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1054);
/// `DashboardRelayStateSchema`
pub static DASHBOARD_RELAY_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1055);
/// `DashboardRelayedMemberSchema`
pub static DASHBOARD_RELAYED_MEMBER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1056);
/// `DashboardSessionPacketSchema`
pub static DASHBOARD_SESSION_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1059);
/// `DashboardOverviewFullPacketSchema`
pub static DASHBOARD_OVERVIEW_FULL_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1061);
/// `DashboardOverviewUnchangedPacketSchema`
pub static DASHBOARD_OVERVIEW_UNCHANGED_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1062);
/// `DashboardRunsFullPacketSchema`
pub static DASHBOARD_RUNS_FULL_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1065);
/// `DashboardRunsUnchangedPacketSchema`
pub static DASHBOARD_RUNS_UNCHANGED_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1066);
/// `DashboardRunFullPacketSchema`
pub static DASHBOARD_RUN_FULL_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1068);
/// `DashboardRunUnchangedPacketSchema`
pub static DASHBOARD_RUN_UNCHANGED_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1069);
/// `DashboardAttentionFullPacketSchema`
pub static DASHBOARD_ATTENTION_FULL_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1071);
/// `DashboardAttentionUnchangedPacketSchema`
pub static DASHBOARD_ATTENTION_UNCHANGED_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1072);
/// `DashboardAgentsFullPacketSchema`
pub static DASHBOARD_AGENTS_FULL_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1074);
/// `DashboardAgentsUnchangedPacketSchema`
pub static DASHBOARD_AGENTS_UNCHANGED_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1075);
/// `DashboardFilesFullPacketSchema`
pub static DASHBOARD_FILES_FULL_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1077);
/// `DashboardFilesUnchangedPacketSchema`
pub static DASHBOARD_FILES_UNCHANGED_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1078);
/// `DashboardFleetPacketSchema`
pub static DASHBOARD_FLEET_PACKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1080);
/// `since`
pub static SINCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1081);
/// `daemon`
pub static DAEMON_SCHEMA: Schema = Schema::at(&super::GRAPH, 1082);
/// `limit`
pub static LIMIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1083);
/// `DashboardSessionParamsSchema`
pub static DASHBOARD_SESSION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1084);
/// `DashboardOverviewParamsSchema`
pub static DASHBOARD_OVERVIEW_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1085);
/// `DashboardRunsParamsSchema`
pub static DASHBOARD_RUNS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1087);
/// `DashboardRunParamsSchema`
pub static DASHBOARD_RUN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1088);
/// `DashboardAttentionParamsSchema`
pub static DASHBOARD_ATTENTION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1089);
/// `DashboardAgentsParamsSchema`
pub static DASHBOARD_AGENTS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1090);
/// `DashboardFleetParamsSchema`
pub static DASHBOARD_FLEET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1091);
/// `DashboardFilesParamsSchema`
pub static DASHBOARD_FILES_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1092);
/// `DashboardInvalidatedParamsSchema`
pub static DASHBOARD_INVALIDATED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1095);
/// `DashboardWatchParamsSchema`
pub static DASHBOARD_WATCH_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1096);
/// `DashboardWatchResultSchema`
pub static DASHBOARD_WATCH_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1098);
/// `DashboardWatchLimitDetailsSchema`
pub static DASHBOARD_WATCH_LIMIT_DETAILS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1100);
/// `DashboardRateLimitDetailsSchema`
pub static DASHBOARD_RATE_LIMIT_DETAILS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1103);
orrery_schema::parsed!(DashboardContext, DASHBOARD_CONTEXT_SCHEMA);
orrery_schema::parsed!(Protocol, PROTOCOL_SCHEMA);
orrery_schema::parsed!(DashboardSessionData, DASHBOARD_SESSION_DATA_SCHEMA);
orrery_schema::parsed!(DashboardRunCounts, DASHBOARD_RUN_COUNTS_SCHEMA);
orrery_schema::parsed!(DashboardAttentionSummary, DASHBOARD_ATTENTION_SUMMARY_SCHEMA);
orrery_schema::parsed!(DashboardSessionSlots, DASHBOARD_SESSION_SLOTS_SCHEMA);
orrery_schema::parsed!(DashboardAgentHealth, DASHBOARD_AGENT_HEALTH_SCHEMA);
orrery_schema::parsed!(DashboardDaemon, DASHBOARD_DAEMON_SCHEMA);
orrery_schema::parsed!(DashboardOverviewData, DASHBOARD_OVERVIEW_DATA_SCHEMA);
orrery_schema::parsed!(DashboardAgentRef, DASHBOARD_AGENT_REF_SCHEMA);
orrery_schema::parsed!(DashboardRunStep, DASHBOARD_RUN_STEP_SCHEMA);
orrery_schema::parsed!(DashboardRun, DASHBOARD_RUN_SCHEMA);
orrery_schema::parsed!(DashboardRunsPage, DASHBOARD_RUNS_PAGE_SCHEMA);
orrery_schema::parsed!(DashboardRunsData, DASHBOARD_RUNS_DATA_SCHEMA);
orrery_schema::parsed!(DashboardAttentionItem, DASHBOARD_ATTENTION_ITEM_SCHEMA);
orrery_schema::parsed!(DashboardAttentionRow, DASHBOARD_ATTENTION_ROW_SCHEMA);
orrery_schema::parsed!(DashboardAttentionPage, DASHBOARD_ATTENTION_PAGE_SCHEMA);
orrery_schema::parsed!(DashboardAttentionData, DASHBOARD_ATTENTION_DATA_SCHEMA);
orrery_schema::parsed!(DashboardAttentionList, DASHBOARD_ATTENTION_LIST_SCHEMA);
orrery_schema::parsed!(DashboardRunData, DASHBOARD_RUN_DATA_SCHEMA);
orrery_schema::parsed!(DashboardFilesData, DASHBOARD_FILES_DATA_SCHEMA);
orrery_schema::parsed!(DashboardAgent, DASHBOARD_AGENT_SCHEMA);
orrery_schema::parsed!(DashboardLiveSession, DASHBOARD_LIVE_SESSION_SCHEMA);
orrery_schema::parsed!(DashboardAgentsData, DASHBOARD_AGENTS_DATA_SCHEMA);
orrery_schema::parsed!(DashboardMemberOverview, DASHBOARD_MEMBER_OVERVIEW_SCHEMA);
orrery_schema::parsed!(DashboardFleetMember, DASHBOARD_FLEET_MEMBER_SCHEMA);
orrery_schema::parsed!(DashboardFleetData, DASHBOARD_FLEET_DATA_SCHEMA);
orrery_schema::parsed!(DashboardUnchangedData, DASHBOARD_UNCHANGED_DATA_SCHEMA);
orrery_schema::parsed!(DashboardRelayedMember, DASHBOARD_RELAYED_MEMBER_SCHEMA);
orrery_schema::parsed!(DashboardSessionPacket, DASHBOARD_SESSION_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardOverviewFullPacket, DASHBOARD_OVERVIEW_FULL_PACKET_SCHEMA);
orrery_schema::parsed!(
    DashboardOverviewUnchangedPacket,
    DASHBOARD_OVERVIEW_UNCHANGED_PACKET_SCHEMA
);
orrery_schema::parsed!(DashboardRunsFullPacket, DASHBOARD_RUNS_FULL_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardRunsUnchangedPacket, DASHBOARD_RUNS_UNCHANGED_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardRunFullPacket, DASHBOARD_RUN_FULL_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardRunUnchangedPacket, DASHBOARD_RUN_UNCHANGED_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardAttentionFullPacket, DASHBOARD_ATTENTION_FULL_PACKET_SCHEMA);
orrery_schema::parsed!(
    DashboardAttentionUnchangedPacket,
    DASHBOARD_ATTENTION_UNCHANGED_PACKET_SCHEMA
);
orrery_schema::parsed!(DashboardAgentsFullPacket, DASHBOARD_AGENTS_FULL_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardAgentsUnchangedPacket, DASHBOARD_AGENTS_UNCHANGED_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardFilesFullPacket, DASHBOARD_FILES_FULL_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardFilesUnchangedPacket, DASHBOARD_FILES_UNCHANGED_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardFleetPacket, DASHBOARD_FLEET_PACKET_SCHEMA);
orrery_schema::parsed!(DashboardSessionParams, DASHBOARD_SESSION_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardOverviewParams, DASHBOARD_OVERVIEW_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardRunsParams, DASHBOARD_RUNS_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardRunParams, DASHBOARD_RUN_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardAttentionParams, DASHBOARD_ATTENTION_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardAgentsParams, DASHBOARD_AGENTS_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardFleetParams, DASHBOARD_FLEET_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardInvalidatedParams, DASHBOARD_INVALIDATED_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardWatchParams, DASHBOARD_WATCH_PARAMS_SCHEMA);
orrery_schema::parsed!(DashboardWatchResult, DASHBOARD_WATCH_RESULT_SCHEMA);
orrery_schema::parsed!(DashboardWatchLimitDetails, DASHBOARD_WATCH_LIMIT_DETAILS_SCHEMA);
orrery_schema::parsed!(DashboardRateLimitDetails, DASHBOARD_RATE_LIMIT_DETAILS_SCHEMA);
