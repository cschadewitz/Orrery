//! The dashboard's read facade (#2004, #2005, docs/adr/0015-daemon-dashboard.md): the handlers
//! behind `dashboard.session`, `dashboard.overview`, `dashboard.runs`, `dashboard.run`,
//! `dashboard.attention` and `dashboard.agents`, which answer one packet of the dashboard contract
//! (`orrery_protocol::dashboard`) each. `dashboard.files` (#2547) is a seventh, with `remote-files` on
//! too; what its rows are made of is in `files.rs`.
//!
//! The facade owns no data and makes no authorization decision about a run. Every part of a packet
//! comes from one of the caller's own guarded reads ([`DASHBOARD_FACADE_READS`]), called again
//! through the guarded method table as that caller: the operation grant, the scope filter and the
//! recount of a filtered list are the guard's, exactly as they are when the caller makes the read
//! directly. So a number here is never larger than the one the caller could already read.
//!
//! What the facade adds:
//!
//! - **Per-part grants.** Every method is `permission: null` in the operation inventory, like
//!   `operator.page`. Each part checks its own grant here, before its read is attempted: a caller
//!   without it gets `forbidden` for that part and the other parts as they are, and no denial is
//!   written to the audit log for a read that was never made.
//! - **An allowlist.** From each read it keeps only the fields named here (a total, a count, a
//!   health state), and the packet is validated with the contract's own schema before it leaves.
//!   Nothing a run carries (a variable, a prompt, output, an artifact, an error's text) is read
//!   into a packet, and a failed read becomes a fixed word. `dashboard.files` names a run's files,
//!   for a caller with `artifacts.read`, and holds nothing of what is in them. Rows are not built here: the facade
//!   makes the reads and `orrery_reads::read_projections` turns what they returned into rows, with
//!   its own allowlist of what it reads of each.
//! - **Pages.** A page is the caller's own `runs.list` page, in that read's order and under its
//!   cursor. The cursor a caller holds is that one sealed with a key made at boot and bound to
//!   the caller's authority and the page's filter, so a cursor from before a restart, from
//!   another caller or for another filter answers `restartRequired` and no row. A page stops at
//!   `limit` rows or at the packet's byte limit, whichever comes first, and says `truncated`.
//! - **One not-found.** `dashboard.run` (and `dashboard.files`) reads the run through the caller's own `runs.get`. A run
//!   the guard hides, a run that does not exist and a dry run answer the same `RUN_NOT_FOUND`.
//! - **A read limit.** Each credential (or browser session, once one is bound) may make 120
//!   reads a minute across these methods; past it the call is the typed, retryable
//!   `RATE_LIMITED` refusal, decided before any read is made (rate_limit.rs).
//! - **A revision.** Opaque, keyed per boot, over the values a packet counts and every discrete
//!   state it carries: each part's state, and for the host part each metric's status and reason
//!   ([`host_standing`]). `since` equal to it answers `{ unchanged: true }`, so a held host
//!   sample that ages across a freshness boundary moves it with no new sample. Ages and clocks
//!   are left out: they move on every read. A row packet's revision is over its rows and part
//!   states and nothing else: a row holds statuses and instants, never an age, so a status the
//!   clock alone changes (`stale`, `expired`) moves it and the clock otherwise does not.
//!
//! The methods are mounted only while the experimental `daemon-dashboard` flag is on (the server
//! makes a [`DashboardFacadeSource`] then, and `methods_for` mounts what it finds), and only on a
//! daemon that authenticates callers by credential and knows its own identity.
//!
//! A packet is JSON here, and so is each part of one: a part's shape is the contract's, and the
//! contract's schema is what every packet passes on its way out.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::{join_all, join4};
use hmac::{Hmac, KeyInit as _, Mac as _};
use indexmap::IndexMap;
use orrery_auth::errors::{auth_forbidden, auth_required, code_of, run_not_found};
use orrery_auth::principal::{Grant, Permission, Principal, PrincipalKind, holds, is_unrestricted};
use orrery_auth::{Method, MethodContext, MethodTable};
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, Subscription, iso_from_ms, json};
use orrery_js::json::{self, stringify, to_value};
use orrery_js::{buffer, date};
use orrery_protocol::host_resources::{
    HOST_RESOURCE_LIMITS, HostResourceSnapshot, ResourceCompletion, compose_resource_snapshot,
    host_resources_for_reader,
};
use orrery_protocol::*;
use orrery_reads::read_projections::{
    AgentHosts, InputFacts, RowBudget, RunDetailFacts, RunFacts, agent_row, attention_failure, attention_input,
    compare_inputs, live_sessions, run_detail, run_row,
};
use orrery_reads::run_media::RunMediaList;
use orrery_schema::Schema;
use serde::Serialize;
use sha2::Sha256;
use subtle::ConstantTimeEq as _;

use super::files::{RunFileReads, run_files};
use super::hub::{FleetMember, HubRelayOutcome, HubRelayedKind};
use super::invalidations::{WatchFleetSource, grants_of};
use super::rate_limit::ReadLimiter;
use crate::generated::dashboard_facade::{
    AGENT_STATES_SCHEMA, AgentStates, AgentsListed, HelloFacts, INPUTS_WAITING_SCHEMA, InputsListed, RunsListed,
    RunsTotal,
};

/// The reads the facade makes as the caller, and the only ones: the seam refuses any other name,
/// so a later handler cannot reach a method this list does not carry.
pub const DASHBOARD_FACADE_READS: [&str; 8] = [
    HELLO_METHOD,
    RUNS_LIST_METHOD,
    RUNS_GET_METHOD,
    INPUTS_LIST_METHOD,
    AGENTS_LIST_METHOD,
    OPERATOR_HOST_RESOURCES_METHOD,
    ARTIFACTS_LIST_METHOD,
    FILES_STAT_METHOD,
];

/// The newest `limit` pictures and recordings a run's log names.
pub type ListRunMedia = Rc<dyn Fn(String, usize) -> LocalBoxFuture<'static, Result<RunMediaList>>>;

/// The workspace and this daemon boot, as `hello` reports them.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardIdentity {
    pub workspace_id: String,
    pub instance_id: String,
}

/// `hub` when this daemon reads enrolled members (#2012), else `standalone`.
pub use orrery_protocol::DashboardSessionDataRole as DashboardRole;

/// What the server gives the facade. Present only with the `daemon-dashboard` flag on.
pub struct DashboardFacadeSource {
    pub identity: DashboardIdentity,
    pub role: DashboardRole,
    /// The members this daemon reads, for `dashboard.fleet` (#2012). Present only on a hub: a
    /// standalone daemon has no such method.
    pub fleet: Option<Rc<dyn DashboardFleetSource>>,
    /// The media of a run, for `dashboard.files` (#2547). Present only with the `remote-files` flag on:
    /// without it the daemon has no such method. It asks no one's leave, so it is called only for a run
    /// the caller's own `runs.get` answered.
    pub run_media: Option<ListRunMedia>,
    /// When this boot began serving, in milliseconds.
    pub started_at: i64,
    /// The daemon drives no run (`--read-only`).
    pub read_only: bool,
    /// Whether new work is refused while what is running finishes.
    pub draining: Rc<dyn Fn() -> Result<bool>>,
    pub calls: Rc<dyn DashboardCalls>,
    /// The wall clock, for `asOf`, in milliseconds.
    pub now: Rc<dyn Fn() -> i64>,
    /// A monotonic clock in milliseconds, for how old a held host snapshot is and for the read limit.
    pub monotonic_ms: Rc<dyn Fn() -> f64>,
}

/// The caller of a facade method, and what it may read.
#[async_trait(?Send)]
pub trait DashboardCalls {
    /// The caller as its credential stands now. Fails with the transport's own refusal for a caller
    /// that is not a current credential of the principal that was bound to the call.
    fn current(&self, invocation: &MethodContext) -> Result<Principal>;
    /// Whether this daemon answers `method` at all.
    fn answers(&self, method: &str) -> bool;
    /// One of the caller's own reads, through the guarded method table, as the caller: the same
    /// operation check, scope filter and recount a direct call gets.
    async fn read(&self, method: &'static str, params: Json, invocation: &MethodContext) -> Result<Json>;
    /// Whose read limit a call counts against, when that is not the credential itself: a browser
    /// session names itself here, so two sessions made from one credential each have their own.
    /// `None`: the credential's.
    fn limit_key(&self, _invocation: &MethodContext) -> Option<String> {
        None
    }
    /// Whether the caller is the dashboard's own page. It reads a host source or a missing figure it does
    /// not know, so it is sent the host part as it is; any other caller is sent the one its `protocol`
    /// reads (#1819).
    fn is_page(&self, _invocation: &MethodContext) -> bool {
        false
    }
}

/// What a hub gives the facade (hub.rs): every member as it stands, for no caller in particular.
#[async_trait(?Send)]
pub trait DashboardFleetSource {
    fn fleet(&self) -> Vec<FleetMember>;
    /// The saved configuration's member ids, only while they are not the ones read (#2331).
    async fn configured(&self) -> Option<Vec<String>> {
        None
    }
    /// Whether `id` is a member this hub reads.
    fn has(&self, id: &str) -> bool;
    /// One read of member `id` now, by the fixed method `kind` names (`DashboardHub::relay`).
    async fn relay(&self, id: &str, kind: HubRelayedKind, params: Json) -> Result<HubRelayOutcome>;
    /// Whether this call may name a member at all: a caller on a known transport, a browser
    /// session's rpc route included (#2013). Each is then held to the same clamps in `relayed`.
    fn relays(&self, invocation: &MethodContext) -> bool;
}

/// The parts of the overview, and the grant each needs (`DASHBOARD_SECTION_GRANTS`). `None` is any
/// signed-in principal: session slots are what `hello` already tells every caller.
const SECTIONS: [(&str, Option<Permission>); 5] = [
    ("runs", Some(Permission::RunsRead)),
    ("attention", Some(Permission::RunsRead)),
    ("sessions", None),
    ("agents", Some(Permission::AgentsRead)),
    ("host", Some(Permission::HostTelemetryRead)),
];

/// The parts of each row packet, and the grant each needs (`DASHBOARD_PART_GRANTS`).
fn part_grants(kind: HubRelayedKind) -> &'static [(&'static str, Option<Permission>)] {
    match kind {
        HubRelayedKind::Runs => &[("runs", Some(Permission::RunsRead))],
        HubRelayedKind::Run => &[
            ("run", Some(Permission::RunsRead)),
            ("attention", Some(Permission::RunsRead)),
        ],
        HubRelayedKind::Attention => &[("attention", Some(Permission::RunsRead))],
        HubRelayedKind::Agents => &[
            ("agents", Some(Permission::AgentsRead)),
            ("sessions", None),
            ("liveSessions", Some(Permission::RunsRead)),
        ],
        HubRelayedKind::Files => &[("files", Some(Permission::ArtifactsRead))],
    }
}

/// Whether `principal` holds `grant`, when one is needed.
fn granted(principal: &Principal, grant: Option<Permission>) -> bool {
    grant.is_none_or(|grant| holds(principal, grant))
}

// ---------------------------------------------------------------- parts

fn ok(value: &impl Serialize) -> Json {
    json!({ "state": "ok", "value": to_value(value) })
}
fn forbidden() -> Json {
    json!({ "state": "forbidden" })
}
fn unavailable(reason: DashboardUnavailableReason) -> Json {
    json!({ "state": "unavailable", "reason": reason })
}
fn is_ok(part: &Json) -> bool {
    part["state"] == "ok"
}

/// Retryable by its code: the store, a lease or a list's visibility moved while it was read.
const BUSY: &[&str] = &["RUN_STATE", "RUN_LEASED"];

/// A failed read as a part's state. A credential that stopped being one fails the whole call, as
/// it fails any other; a grant that went away is `forbidden`; everything else is a fixed word,
/// never the error's text.
fn failed_with(error: OrreryError, busy: &[&str]) -> Result<Json> {
    let code = code_of(&error);
    match code.as_str() {
        "AUTH_REQUIRED" | "AUTH_INVALID" => Err(error),
        "AUTH_FORBIDDEN" => Ok(forbidden()),
        code if busy.contains(&code) => Ok(unavailable(DashboardUnavailableReason::Busy)),
        _ => Ok(unavailable(DashboardUnavailableReason::Failed)),
    }
}
fn failed(error: OrreryError) -> Result<Json> {
    failed_with(error, BUSY)
}

fn broken() -> OrreryError {
    OrreryError::new(ErrorCode::Internal, "The dashboard packet did not fit its contract")
}

/// `daemon` on a daemon that relays no such read: one refusal, whatever the reason.
fn not_relayed() -> OrreryError {
    let mut details = JsonObject::new();
    details.insert("reason".to_owned(), "not-relayed".into());
    let message = "This daemon does not read that member for this caller";
    OrreryError::new(ErrorCode::NotSupported, message).with_details(details)
}

// ---------------------------------------------------------------- members

/// One member as `principal` may see it, still carrying the hub's copy of the member's revision,
/// which no caller is shown (`Facade::fleet` replaces it). Members are read with the hub's own
/// credential on each, which sees everything there, so only a caller whose scope here is
/// unrestricted sees any of it, and then each part of a member's overview only under the grant
/// that part needs here.
pub fn member_as_seen(principal: &Principal, mut member: FleetMember) -> FleetMember {
    if !is_unrestricted(&principal.scope) {
        return FleetMember {
            reason: Some(DashboardMemberReason::ScopeRestricted),
            ..FleetMember::new(member.id, member.link, DashboardMemberState::Forbidden)
        };
    }
    if let Some(overview) = &mut member.overview {
        let data = Rc::make_mut(&mut overview.data);
        for (name, grant) in SECTIONS {
            if !granted(principal, grant) {
                data[name] = forbidden();
            }
        }
    }
    member
}

/// An overview's data as its revision counts it: a host snapshot by its standing, the rest as it is.
fn counted_overview(data: &Json) -> Json {
    let mut counted = data.clone();
    if is_ok(&data["host"]) {
        counted["host"] = host_standing(&data["host"]["value"]);
    }
    counted
}

/// What a caller would see change of a member it sees as `seen` ([`member_as_seen`]): its state,
/// why, its release, and each part of its overview and that part's state, counted as
/// `dashboard.overview` counts its own (a host snapshot by its standing). No times and no revision
/// of the member's own. The fleet revision and the fleet invalidations both count this, so neither
/// moves for a part the caller may not read.
pub fn member_standing(seen: &FleetMember) -> Json {
    let data = seen.overview.as_ref().map(|overview| counted_overview(&overview.data));
    json!([seen.id, seen.state, seen.reason, seen.release, data])
}

/// A hub as the invalidations read it (`fleet_watch_source`).
pub trait WatchedHub {
    fn ids(&self) -> Vec<String>;
    fn fleet(&self) -> Vec<FleetMember>;
    fn on_change(&self, listener: Rc<dyn Fn(&str)>) -> Subscription;
    fn watch(&self) -> Subscription;
}

/// A hub as the invalidations read it (invalidations.rs): what a watcher sees of a member is
/// [`member_standing`] of [`member_as_seen`], the same value the fleet revision counts.
pub fn fleet_watch_source(hub: Rc<dyn WatchedHub>) -> Rc<dyn WatchFleetSource> {
    Rc::new(FleetWatch(hub))
}

struct FleetWatch(Rc<dyn WatchedHub>);

impl WatchFleetSource for FleetWatch {
    fn on_change(&self, listener: Rc<dyn Fn(&str)>) -> Subscription {
        self.0.on_change(listener)
    }
    fn ids(&self) -> Vec<String> {
        self.0.ids()
    }
    fn seen(&self, principal: &Principal, id: &str) -> Result<String> {
        let member = self.0.fleet().into_iter().find(|candidate| candidate.id == id);
        Ok(member.map_or_else(String::new, |member| {
            stringify(&member_standing(&member_as_seen(principal, member)))
        }))
    }
    fn watch(&self) -> Subscription {
        self.0.watch()
    }
}

/// Every `hostId` beside an `agentId` in `value`, left out: a host is told only with `agents.read`.
fn without_hosts(value: &Json) -> Json {
    match value {
        Json::Array(items) => items.iter().map(without_hosts).collect(),
        Json::Object(object) => {
            let is_agent = object.contains_key("agentId");
            let kept = object.iter().filter(|(key, _)| !(is_agent && *key == "hostId"));
            Json::Object(kept.map(|(key, inner)| (key.clone(), without_hosts(inner))).collect())
        }
        other => other.clone(),
    }
}

/// A member's files as its hub lists them: without what goes into an address, which is the member's
/// own and names nothing here. A relay carries packets, so the hub has no bytes to answer it with.
fn without_addresses(mut part: Json) -> Json {
    if is_ok(&part)
        && let Some(items) = part["value"]["items"].as_array_mut()
    {
        for row in items.iter_mut().filter_map(Json::as_object_mut) {
            for its_own in ["file", "preview", "revision"] {
                row.remove(its_own);
            }
        }
    }
    part
}

/// Running and waiting runs `dashboard.agents` lists to look for steps in progress on an agent.
const LIVE_RUNS_LISTED: i64 = PROJECTION_MAX_PAGE_SIZE;
/// Of those, how many it reads whole. Each is one `runs.get`, a replay of that run's log, so the
/// part is bounded by this and says `truncated` past it rather than replaying a busy store.
const LIVE_RUNS_READ: usize = 25;

/// Where an attention page continues: after an open ask, or in the failed runs after a `runs.list`
/// cursor.
enum AttentionPlace {
    Waits { requested_at: String, id: String },
    Failures(Option<String>),
}

impl AttentionPlace {
    fn to_json(&self) -> Json {
        match self {
            Self::Waits { requested_at, id } => json!({ "w": [requested_at, id] }),
            Self::Failures(after) => json!({ "f": after }),
        }
    }

    fn read(value: &Json) -> Option<Self> {
        let place = value.as_object()?;
        if let Some([Json::String(requested_at), Json::String(id)]) =
            place.get("w").and_then(Json::as_array).map(Vec::as_slice)
        {
            return Some(Self::Waits {
                requested_at: requested_at.clone(),
                id: id.clone(),
            });
        }
        match place.get("f")? {
            Json::String(after) => Some(Self::Failures(Some(after.clone()))),
            Json::Null => Some(Self::Failures(None)),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- the host part

struct HeldSnapshot {
    authority: String,
    snapshot: HostResourceSnapshot,
    at: f64,
}

/// The host part. `operator.hostResources` takes one collection per refresh interval for the whole
/// daemon and keeps no result, so a dashboard that reads the overview more often than that (or
/// beside another client) would see the part flap between a snapshot and `busy`. The facade
/// therefore holds the last snapshot each credential read here, serves it within the refresh
/// interval without asking again, and falls back to it when the read is busy, until the snapshot's
/// own expiry. A held snapshot is only ever returned to the credential that read it, with the
/// authority it had then, and is aged honestly: every metric's age grows and an expired one turns
/// stale, so it never looks fresher than it is.
#[derive(Default)]
struct HostPart {
    held: RefCell<IndexMap<String, Rc<HeldSnapshot>>>,
}

/// Credentials whose last snapshot is held. Bounded, oldest out first.
const HELD: usize = 64;

impl HostPart {
    async fn read(
        &self,
        source: &DashboardFacadeSource,
        principal: &Principal,
        invocation: &MethodContext,
    ) -> Result<Json> {
        let key = principal.credential_id.clone().unwrap_or_default();
        let authority = grants_of(principal);
        let mut held = self.held.borrow().get(&key).cloned();
        if held.as_ref().is_some_and(|held| held.authority != authority) {
            self.held.borrow_mut().shift_remove(&key);
            held = None;
        }
        let elapsed = |held: &HeldSnapshot| ((source.monotonic_ms)() - held.at).max(0.0);
        if let Some(held) = &held
            && elapsed(held) < HOST_RESOURCE_LIMITS.refresh_ms as f64
        {
            return Ok(aged(&held.snapshot, elapsed(held)));
        }
        let asked = json!({ "target": source.identity, "protocol": PROTOCOL_VERSION });
        let read = source
            .calls
            .read(OPERATOR_HOST_RESOURCES_METHOD, asked, invocation)
            .await;
        match read.and_then(without_workstream_counts) {
            Ok(snapshot) => {
                let part = ok(&snapshot);
                let mut all = self.held.borrow_mut();
                all.shift_remove(&key);
                all.insert(
                    key,
                    Rc::new(HeldSnapshot {
                        authority,
                        snapshot,
                        at: (source.monotonic_ms)(),
                    }),
                );
                let excess = all.len().saturating_sub(HELD);
                all.drain(..excess);
                Ok(part)
            }
            Err(error) => {
                // "Retry later" from the read model is NOT_SUPPORTED: rate limited, busy or timed out.
                let state = failed_with(error, &["RUN_STATE", "RUN_LEASED", "NOT_SUPPORTED"])?;
                if state["state"] == "forbidden" {
                    self.held.borrow_mut().shift_remove(&key);
                }
                let expires = HOST_RESOURCE_LIMITS.expires_after_ms as f64;
                Ok(match held {
                    Some(held) if state["reason"] == "busy" && elapsed(&held) < expires => {
                        aged(&held.snapshot, elapsed(&held))
                    }
                    _ => state,
                })
            }
        }
    }
}

fn aged(snapshot: &HostResourceSnapshot, elapsed_ms: f64) -> Json {
    let collected = date::parse(&snapshot.collected_at).map(|at| iso_from_ms(at + elapsed_ms.floor() as i64));
    let value = collected.and_then(|collected_at| {
        let completion = ResourceCompletion {
            collected_at,
            host_elapsed_ms: elapsed_ms,
            summary_elapsed_ms: elapsed_ms,
        };
        let composed = compose_resource_snapshot(snapshot, &snapshot.workstreams, &completion).ok()?;
        DASHBOARD_HOST_SCHEMA.safe_parse(&to_value(&composed)).ok()
    });
    match value {
        Some(value) => ok(&value),
        None => unavailable(DashboardUnavailableReason::Failed),
    }
}

/// The host `part` in the shape that `reader` reads. `None`: it is sent as it is.
fn host_for_reader(part: &Json, reader: Option<&ProtocolVersion>) -> Option<Json> {
    let host = part.get("value").filter(|_| part["state"] == "ok")?;
    let snapshot: HostResourceSnapshot = match json::from_value(host.clone()) {
        Ok(snapshot) => snapshot,
        // Every part was checked against the snapshot's schema when it was read.
        Err(_) => return Some(unavailable(DashboardUnavailableReason::Failed)),
    };
    let own = host_resources_for_reader(snapshot.clone(), reader);
    (own != snapshot).then(|| ok(&own))
}

/// `member` with its host part in the shape a caller that names no protocol reads.
fn member_for_earlier_reader(mut member: FleetMember) -> FleetMember {
    if let Some(overview) = &mut member.overview
        && let Some(host) = host_for_reader(&overview.data["host"], None)
    {
        Rc::make_mut(&mut overview.data)["host"] = host;
    }
    member
}

/// The caller's snapshot as the dashboard carries it: the closed shape `operator.hostResources`
/// answers in, without workstream counts. A snapshot's caller-scoped summary is published under a
/// fence that belongs to that method's own reply, which a packet built here does not pass through;
/// run counts are the `runs` part's. The warnings do not depend on the summary.
fn without_workstream_counts(mut raw: Json) -> Result<HostResourceSnapshot> {
    if raw
        .get("workstreams")
        .is_some_and(|metric| metric.get("value").is_some())
    {
        raw["workstreams"] =
            json!({ "status": "unavailable", "source": "runtime-ownership", "reason": "scope-unverified" });
    }
    let snapshot = DASHBOARD_HOST_SCHEMA.safe_parse(&raw).map_err(|_| broken())?;
    json::from_value(snapshot).map_err(|_| broken())
}

/// The daemon-wide session slots as a part: open, queued, and the cap when one is configured.
fn slots_of(facts: &HelloFacts) -> Json {
    match &facts.session_slots {
        None => unavailable(DashboardUnavailableReason::NoSource),
        Some(slots) => ok(&DashboardSessionSlots {
            in_use: slots.in_use,
            cap: slots.max_agent_sessions,
            queued: slots.queued,
        }),
    }
}

/// What the revision holds of a host snapshot: which sample it is, and every discrete state a
/// reader renders from it. That is each metric's status and reason (`available` turning `stale` is
/// a change though the sample is the same one), whether the snapshot as a whole is past its own
/// expiry, what it could measure and what it warns about. No `ageMs`, `observedAt` or
/// `collectedAt`: those move on every read of a held sample, and a reader that shows an age
/// advances it by the time between two packets' `asOf`.
fn host_standing(host: &Json) -> Json {
    let stands = |metric: &Json| json!([metric["status"], metric["reason"]]);
    let number = |name: &str| host[name].as_f64().unwrap_or(f64::NAN);
    let metrics = [
        "bootId",
        "cpu",
        "cpuLimit",
        "memory",
        "memoryLimit",
        "swap",
        "swapActivity",
        "workstreams",
    ];
    let rows = |name: &str| host[name].as_array().cloned().unwrap_or_default();
    json!([
        host["hostId"],
        host["sequence"],
        host["capabilities"],
        number("ageMs") >= number("expiresAfterMs"),
        metrics.iter().map(|name| stands(&host[*name])).collect::<Json>(),
        rows("storage")
            .iter()
            .map(|disk| json!([disk["role"], stands(&disk["measurement"])]))
            .collect::<Json>(),
        rows("warnings")
            .iter()
            .map(|warning| json!([warning["code"], warning["metric"]]))
            .collect::<Json>(),
    ])
}

// ---------------------------------------------------------------- the methods

/// Every `dashboard.*` method, over `source`.
pub fn dashboard_methods(source: DashboardFacadeSource) -> MethodTable {
    let facade = Rc::new(Facade {
        key: orrery_sys::crypto::random_bytes(),
        host: HostPart::default(),
        limiter: ReadLimiter::new(source.monotonic_ms.clone()),
        source,
    });
    let mut table = MethodTable::new();
    /// Adds one method, whose handler gets the facade, its params and the call's context.
    macro_rules! method {
        ($name:expr, $schema:ident, |$facade:ident, $params:ident: $type:ty, $call:ident| $answer:expr) => {{
            let held = facade.clone();
            let method = Method::new(&$schema, move |$params: $type, $call| {
                let $facade = held.clone();
                async move { $answer.await }
            });
            table.insert($name.to_owned(), method);
        }};
    }
    if facade.source.fleet.is_some() {
        method!(
            DASHBOARD_FLEET_METHOD,
            DASHBOARD_FLEET_PARAMS_SCHEMA,
            |facade, _params: Json, call| facade.fleet(&call)
        );
    }
    if facade.source.run_media.is_some() {
        method!(
            DASHBOARD_FILES_METHOD,
            DASHBOARD_FILES_PARAMS_SCHEMA,
            |facade, params: DashboardFilesParams, call| facade.files(&params, &call)
        );
    }
    method!(
        DASHBOARD_SESSION_METHOD,
        DASHBOARD_SESSION_PARAMS_SCHEMA,
        |facade, _params: Json, call| facade.session(&call)
    );
    method!(
        DASHBOARD_OVERVIEW_METHOD,
        DASHBOARD_OVERVIEW_PARAMS_SCHEMA,
        |facade, params: DashboardOverviewParams, call| facade.overview(&params, &call)
    );
    method!(
        DASHBOARD_RUNS_METHOD,
        DASHBOARD_RUNS_PARAMS_SCHEMA,
        |facade, params: DashboardRunsParams, call| facade.runs(&params, &call)
    );
    method!(
        DASHBOARD_RUN_METHOD,
        DASHBOARD_RUN_PARAMS_SCHEMA,
        |facade, params: DashboardRunParams, call| facade.run(&params, &call)
    );
    method!(
        DASHBOARD_ATTENTION_METHOD,
        DASHBOARD_ATTENTION_PARAMS_SCHEMA,
        |facade, params: DashboardAttentionParams, call| facade.attention(&params, &call)
    );
    method!(
        DASHBOARD_AGENTS_METHOD,
        DASHBOARD_AGENTS_PARAMS_SCHEMA,
        |facade, params: DashboardAgentsParams, call| facade.agents(&params, &call)
    );
    table
}

struct Facade {
    source: DashboardFacadeSource,
    key: [u8; 32],
    host: HostPart,
    limiter: ReadLimiter,
}

/// One relayed read: what is asked of which member, and how its answer becomes this caller's.
struct Relayed<'a, V> {
    kind: HubRelayedKind,
    id: &'a str,
    asked: Json,
    since: Option<&'a str>,
    sent: JsonObject,
    run_id: Option<&'a str>,
    /// What a caller must hold here for the member to be asked at all.
    needs: &'a [Permission],
    /// Makes the member's parts this caller's: the hosts it may be told, the hub's own cursors.
    view: V,
}

/// Where a relayed page goes on.
struct MemberCursor {
    cursor: Option<String>,
    restart: bool,
}

/// The status filter of a `dashboard.runs` read, each status once and in order.
fn filter_of(params: &DashboardRunsParams) -> Option<Vec<&'static str>> {
    let status = params.status.as_ref()?;
    let once: BTreeSet<&'static str> = status.iter().map(|status| status.as_str()).collect();
    Some(once.into_iter().collect())
}

impl Facade {
    /// Opaque and per boot: equal revisions mean equal counted values, and nothing else can be read
    /// from one.
    fn revision_of(&self, kind: &str, context: &DashboardContext, counted: &Json) -> String {
        self.sign(&stringify(&json!([kind, context, counted])))
    }

    fn sign(&self, text: &str) -> String {
        let mac = Hmac::<Sha256>::new_from_slice(&self.key);
        let mut mac = mac.unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
        mac.update(text.as_bytes());
        buffer::to_base64url(&mac.finalize().into_bytes())
    }

    /// The caller, who must be a credential: the packet names it and the reads are made as it.
    fn caller(&self, invocation: &MethodContext) -> Result<Principal> {
        let principal = self.source.calls.current(invocation)?;
        let named = principal.credential_id.as_ref().is_some_and(|id| !id.is_empty());
        if principal.kind != PrincipalKind::Credential || !named {
            return Err(auth_required());
        }
        Ok(principal)
    }

    /// The caller, with one read spent from its limit; past the limit, the typed refusal and no read.
    fn admitted(&self, invocation: &MethodContext) -> Result<Principal> {
        let principal = self.caller(invocation)?;
        let key = self.source.calls.limit_key(invocation).unwrap_or_else(|| {
            let id = principal.credential_id.as_deref().unwrap_or_default();
            format!("credential:{id}")
        });
        let Some(retry_after_ms) = self.limiter.take(&key) else {
            return Ok(principal);
        };
        let details = match to_value(&DashboardRateLimitDetails { retry_after_ms }) {
            Json::Object(details) => details,
            _ => JsonObject::new(),
        };
        let message = "too many dashboard reads; try again shortly";
        Err(ProtocolFault::new(ProtocolOnlyErrorCode::RateLimited, message)
            .with_details(details)
            .into())
    }

    fn context_of(&self, principal: &Principal) -> DashboardContext {
        DashboardContext {
            workspace_id: self.source.identity.workspace_id.clone(),
            instance_id: self.source.identity.instance_id.clone(),
            principal_id: principal.id.clone(),
        }
    }

    /// The same credential with the same authority as when the packet was begun, or the call fails.
    fn unchanged(&self, invocation: &MethodContext, principal: &Principal) -> Result<()> {
        if grants_of(&self.caller(invocation)?) == grants_of(principal) {
            Ok(())
        } else {
            Err(auth_forbidden())
        }
    }

    async fn read<T: orrery_schema::Parse>(
        &self,
        method: &'static str,
        params: Json,
        invocation: &MethodContext,
    ) -> Result<T> {
        Ok(T::parse(&self.source.calls.read(method, params, invocation).await?)?)
    }

    async fn hello(&self, invocation: &MethodContext) -> Result<HelloFacts> {
        let params = json!({ "client": "orrery-dashboard", "protocol": PROTOCOL_VERSION });
        self.read(HELLO_METHOD, params, invocation).await
    }

    /// One part: its grant first, then whether anything answers its reads, then the reads.
    async fn guarded<T: Serialize>(
        &self,
        principal: &Principal,
        grant: Option<Permission>,
        methods: &[&str],
        read: impl Future<Output = Result<T>>,
    ) -> Result<Json> {
        if !granted(principal, grant) {
            return Ok(forbidden());
        }
        if !methods.iter().all(|method| self.source.calls.answers(method)) {
            return Ok(unavailable(DashboardUnavailableReason::NoSource));
        }
        match read.await {
            Ok(value) => Ok(ok(&value)),
            Err(error) => failed(error),
        }
    }

    /// `packet` as its schema has it, within the byte limit.
    fn sealed(packet: &Json, schema: &Schema) -> Result<Json> {
        let parsed = schema.safe_parse(packet).map_err(|_| broken())?;
        if stringify(&parsed).len() as i64 > PROJECTION_PACKET_BYTES {
            return Err(broken());
        }
        Ok(parsed)
    }

    fn envelope(&self, kind: &str, context: &DashboardContext, revision: &str, data: Json) -> Json {
        json!({
            "schema": { "major": DASHBOARD_SCHEMA_MAJOR, "minor": DASHBOARD_SCHEMA_MINOR },
            "kind": kind,
            "context": context,
            "asOf": iso_from_ms((self.source.now)()),
            "revision": revision,
            "data": data,
        })
    }

    async fn session(&self, invocation: &MethodContext) -> Result<Json> {
        let principal = self.admitted(invocation)?;
        let facts = self.hello(invocation).await?;
        let answers = |method| self.source.calls.answers(method);
        let mut sections = JsonObject::new();
        for (name, grant) in SECTIONS {
            let supplied = match name {
                "runs" => answers(RUNS_LIST_METHOD),
                "attention" => answers(INPUTS_LIST_METHOD),
                "sessions" => facts.session_slots.is_some(),
                "agents" => answers(AGENTS_LIST_METHOD),
                _ => answers(OPERATOR_HOST_RESOURCES_METHOD),
            };
            let state = match (granted(&principal, grant), supplied) {
                (false, _) => DashboardSectionState::Forbidden,
                (true, true) => DashboardSectionState::Ok,
                (true, false) => DashboardSectionState::Unavailable,
            };
            sections.insert(name.to_owned(), to_value(&state));
        }
        let page = PROJECTION_MAX_PAGE_SIZE as usize;
        let (workflows, complete) = match &principal.scope.workflows {
            Grant::All => (json!("*"), true),
            Grant::Only(ids) => (json!(ids.iter().take(page).collect::<Vec<_>>()), ids.len() <= page),
        };
        let mut data = json!({
            "protocol": facts.protocol,
            "mode": "read-only",
            "role": self.source.role,
            "scope": {
                "runs": principal.scope.runs,
                "workflows": workflows,
                "workflowsCompleteness": if complete { "complete" } else { "truncated" },
            },
            "sections": sections,
            "limits": ProjectionLimits::default(),
        });
        if self.source.run_media.is_some() {
            data["files"] = true.into();
        }
        if let Some(expires_at) = &principal.expires_at {
            let at = date::parse(expires_at).ok_or_else(broken)?;
            data["credentialExpiresAt"] = iso_from_ms(at).into();
        }
        let context = self.context_of(&principal);
        self.unchanged(invocation, &principal)?;
        let revision = self.revision_of("session", &context, &data);
        let packet = self.envelope("session", &context, &revision, data);
        Self::sealed(&packet, &DASHBOARD_SESSION_PACKET_SCHEMA)
    }

    async fn overview(&self, params: &DashboardOverviewParams, invocation: &MethodContext) -> Result<Json> {
        let principal = self.admitted(invocation)?;
        let facts = self.hello(invocation).await?;
        let runs = self.guarded(&principal, Some(Permission::RunsRead), &[RUNS_LIST_METHOD], async {
            // One guarded `runs.list` per status, for its total alone: the same filter, scope and
            // recount as the caller's own list, and the counts a list filtered by status will show.
            // Eight separate reads, not one snapshot: a run that changes status between two of them
            // is counted under both or neither, and the next packet corrects it. `total` is the sum
            // of the eight as read, so it agrees with them and may be off by the same run.
            let totals = join_all(DISPLAY_STATUSES.iter().map(async |status| {
                let params = json!({ "status": [status], "limit": 1 });
                let read: RunsTotal = self.read(RUNS_LIST_METHOD, params, invocation).await?;
                Ok::<_, OrreryError>((*status, read.total))
            }));
            let counts: IndexMap<&str, i64> = totals.await.into_iter().collect::<Result<_>>()?;
            let total: i64 = counts.values().sum();
            Ok(json!({ "counts": counts, "total": total }))
        });
        let attention = self.guarded(&principal, Some(Permission::RunsRead), &[INPUTS_LIST_METHOD], async {
            let listed = self
                .source
                .calls
                .read(INPUTS_LIST_METHOD, json!({}), invocation)
                .await?;
            INPUTS_WAITING_SCHEMA.parse(&listed)
        });
        let agents = self.guarded(&principal, Some(Permission::AgentsRead), &[AGENTS_LIST_METHOD], async {
            let listed = self
                .source
                .calls
                .read(AGENTS_LIST_METHOD, json!({}), invocation)
                .await?;
            let listed: AgentStates = AGENT_STATES_SCHEMA.read(&listed)?;
            let mut health: IndexMap<&str, i64> = AGENT_HEALTH_STATES.iter().map(|state| (*state, 0)).collect();
            for agent in &listed.agents {
                *health.entry(agent.state.as_str()).or_default() += 1;
            }
            Ok(json!({ "health": health, "total": listed.agents.len() }))
        });
        let machine = async {
            if !holds(&principal, Permission::HostTelemetryRead) {
                return Ok(forbidden());
            }
            if !self.source.calls.answers(OPERATOR_HOST_RESOURCES_METHOD) {
                return Ok(unavailable(DashboardUnavailableReason::NoSource));
            }
            let measured = self.host.read(&self.source, &principal, invocation).await?;
            let own = match self.source.calls.is_page(invocation) {
                true => None,
                false => host_for_reader(&measured, params.protocol.as_ref()),
            };
            Ok::<_, OrreryError>(own.unwrap_or(measured))
        };
        let (runs, attention, agents, machine) = join4(runs, attention, agents, machine).await;
        let data = json!({
            "daemon": {
                "release": facts.orrery_version,
                "protocol": facts.protocol,
                "startedAt": iso_from_ms(self.source.started_at),
                "readOnly": self.source.read_only,
                "draining": (self.source.draining)()?,
            },
            "runs": runs?,
            "attention": attention?,
            "sessions": slots_of(&facts),
            "agents": agents?,
            "host": machine?,
        });
        let context = self.context_of(&principal);
        // A snapshot's ages and clock move on every read. Its collection, each metric's freshness
        // state, what it could measure and what it warns about are what a reader would see change.
        let revision = self.revision_of("overview", &context, &counted_overview(&data));
        self.unchanged(invocation, &principal)?;
        if params.since.as_ref() == Some(&revision) {
            let packet = self.envelope("overview", &context, &revision, json!({ "unchanged": true }));
            return Self::sealed(&packet, &DASHBOARD_OVERVIEW_UNCHANGED_PACKET_SCHEMA);
        }
        let packet = self.envelope("overview", &context, &revision, data);
        Self::sealed(&packet, &DASHBOARD_OVERVIEW_FULL_PACKET_SCHEMA)
    }

    // ------------------------------------------------------------------------------------------
    // Rows (#2005): runs, one run, what waits on a person, agents.

    /// What a cursor is good for: one kind of page, one caller with the authority it has now, one
    /// filter. Keyed per boot, so no cursor outlives the daemon that handed it out.
    fn binding_of(&self, kind: HubRelayedKind, principal: &Principal, filter: &Json) -> String {
        self.sign(&stringify(&json!([
            "cursor",
            kind.as_str(),
            grants_of(principal),
            filter
        ])))
    }

    /// The read's own place in its order, sealed: opaque to the caller and of no use to another.
    fn seal(&self, binding: &str, place: &Json) -> String {
        let body = buffer::to_base64url(stringify(&json!([binding, place])).as_bytes());
        let signature = self.sign(&format!("cursor.{body}"));
        format!("{body}.{signature}")
    }

    /// The place a cursor names, or `None` for one this boot did not seal for this binding.
    fn open(&self, binding: &str, cursor: &str) -> Option<Json> {
        let (body, signature) = cursor.split_once('.')?;
        let expected = self.sign(&format!("cursor.{body}"));
        if !bool::from(expected.as_bytes().ct_eq(signature.as_bytes())) {
            return None;
        }
        let text = String::from_utf8(buffer::from_base64(body)).ok()?;
        match json::parse(&text).ok()? {
            Json::Array(mut parts) if parts.len() == 2 && parts[0] == binding => parts.pop(),
            _ => None,
        }
    }

    /// Which host each agent runs on, from the caller's own `agents.list`, for a caller who may
    /// read it. Any other caller's rows name the agent and no host.
    async fn hosts_of(&self, principal: &Principal, invocation: &MethodContext) -> Result<AgentHosts> {
        if !holds(principal, Permission::AgentsRead) || !self.source.calls.answers(AGENTS_LIST_METHOD) {
            return Ok(AgentHosts::new());
        }
        match self
            .read::<AgentsListed>(AGENTS_LIST_METHOD, json!({}), invocation)
            .await
        {
            Ok(listed) => Ok(hosts_in(&listed)),
            // A credential that stopped being one fails the call; anything else costs only the hosts.
            Err(error) => failed(error).map(|_| AgentHosts::new()),
        }
    }

    /// One packet of `kind`: the revision over `data` and what it was asked for, then the last check
    /// of the caller.
    fn answer(
        &self,
        kind: HubRelayedKind,
        principal: &Principal,
        invocation: &MethodContext,
        asked: &Json,
        data: Json,
        since: Option<&str>,
    ) -> Result<Json> {
        let context = self.context_of(principal);
        let revision = self.revision_of(kind.as_str(), &context, &json!([asked, data]));
        self.unchanged(invocation, principal)?;
        let (full, same) = packet_schemas(kind);
        if since == Some(&revision) {
            let packet = self.envelope(kind.as_str(), &context, &revision, json!({ "unchanged": true }));
            return Self::sealed(&packet, same);
        }
        Self::sealed(&self.envelope(kind.as_str(), &context, &revision, data), full)
    }

    // ------------------------------------------------------------------------------------------
    // Relayed rows (#2012, protocol 2.97): one row read of one member, made by the hub now.

    /// One relayed read. The hub asks the member for the read `kind` names, by its fixed name, with
    /// `sent` and nothing else; `view` makes the member's parts this caller's (its grants here, the
    /// hosts it may be told, the hub's own cursors). The packet is the hub's: its context, its
    /// revision over what this caller sees, and `member` beside it.
    async fn relayed(
        &self,
        principal: &Principal,
        invocation: &MethodContext,
        request: Relayed<'_, impl FnOnce(JsonObject) -> JsonObject>,
    ) -> Result<Json> {
        let Relayed {
            kind,
            id,
            asked,
            since,
            sent,
            run_id,
            needs,
            view,
        } = request;
        // A call on no known transport, or a daemon that reads no members, names none: one refusal.
        let reader = self.source.fleet.as_ref().filter(|reader| reader.relays(invocation));
        let reader = reader.ok_or_else(not_relayed)?;
        let grants = part_grants(kind);
        let every = |state: &Json| -> JsonObject {
            let parts = grants.iter().map(|(part, _)| ((*part).to_owned(), state.clone()));
            parts.collect()
        };
        let mut member = DashboardRelayedMember::new(id.to_owned(), DashboardRelayState::Forbidden);
        let data = if is_unrestricted(&principal.scope) && needs.iter().all(|grant| holds(principal, *grant)) {
            if !reader.has(id) {
                return Err(not_relayed());
            }
            match reader.relay(id, kind, Json::Object(sent)).await? {
                HubRelayOutcome::NotFound => return Err(run_not_found(run_id.unwrap_or_default())),
                HubRelayOutcome::Failed(reason) => {
                    member.state = DashboardRelayState::Unavailable;
                    member.reason = Some(reason);
                    // The member's reason as the state of a part it could not supply.
                    every(&unavailable(match (kind, reason) {
                        (_, DashboardMemberReason::Busy) => DashboardUnavailableReason::Busy,
                        // A member without `dashboard.files` (an older one, or its `remote-files` is off)
                        // supplies none.
                        (HubRelayedKind::Files, DashboardMemberReason::NoDashboard) => {
                            DashboardUnavailableReason::NoSource
                        }
                        _ => DashboardUnavailableReason::Failed,
                    }))
                }
                HubRelayOutcome::Answered(packet) => {
                    member.state = DashboardRelayState::Current;
                    member.as_of = packet["asOf"].as_str().map(str::to_owned);
                    // Each part under its grant here, whatever the member answered for it.
                    let parts = grants.iter().map(|(part, grant)| {
                        let value = if granted(principal, *grant) {
                            let answered = packet["data"].get(*part).cloned();
                            answered.unwrap_or_else(|| unavailable(DashboardUnavailableReason::Failed))
                        } else {
                            forbidden()
                        };
                        ((*part).to_owned(), value)
                    });
                    view(parts.collect())
                }
            }
        } else {
            // Whatever the id: such a caller learns nothing of members, not even which exist, and nothing
            // of whether the member has what was asked for.
            member.reason = Some(DashboardMemberReason::ScopeRestricted);
            every(&forbidden())
        };
        let context = self.context_of(principal);
        // Over what this caller sees: the member, its state and why, and its parts. Not the member's
        // own revision, and no time.
        let counted = json!([id, asked, member.state, member.reason, data]);
        let revision = self.revision_of(&format!("{}@member", kind.as_str()), &context, &counted);
        self.unchanged(invocation, principal)?;
        let (full, same) = packet_schemas(kind);
        let is_same = since == Some(&revision) && member.state == DashboardRelayState::Current;
        let data = if is_same {
            json!({ "unchanged": true })
        } else {
            Json::Object(data)
        };
        let mut packet = self.envelope(kind.as_str(), &context, &revision, data);
        packet["member"] = to_value(&member);
        Self::sealed(&packet, if is_same { same } else { full })
    }

    /// A member's page, with its cursor sealed again as the hub's, for this caller, member and
    /// filter.
    fn page_of(&self, part: Json, binding: &str, restart: Option<Json>) -> Json {
        if !is_ok(&part) {
            return part;
        }
        if let Some(restart) = restart {
            return ok(&restart);
        }
        let next = &part["value"]["nextCursor"];
        if next.is_null() {
            return part;
        }
        let cursor = self.seal(binding, next);
        // A member's cursor too long to carry sealed again: the page cannot say where it goes on.
        if cursor.len() as i64 > PROJECTION_CURSOR_LENGTH {
            return unavailable(DashboardUnavailableReason::Failed);
        }
        let mut part = part;
        part["value"]["nextCursor"] = cursor.into();
        part
    }

    /// Where a relayed page goes on: the member's cursor, if `cursor` is one this hub sealed for it.
    fn member_cursor(&self, binding: &str, cursor: Option<&str>) -> MemberCursor {
        let opened = cursor.map(|cursor| self.open(binding, cursor));
        match opened {
            None => MemberCursor {
                cursor: None,
                restart: false,
            },
            Some(Some(Json::String(place))) => MemberCursor {
                cursor: Some(place),
                restart: false,
            },
            Some(_) => MemberCursor {
                cursor: None,
                restart: true,
            },
        }
    }

    async fn runs(&self, params: &DashboardRunsParams, invocation: &MethodContext) -> Result<Json> {
        let principal = self.admitted(invocation)?;
        let kind = HubRelayedKind::Runs;
        let filter = json!(filter_of(params));
        let asked = json!([filter, params.cursor, params.limit]);
        let since = params.since.as_deref();
        let mut sent = JsonObject::new();
        if !filter.is_null() {
            sent.insert("status".to_owned(), filter.clone());
        }
        let restart = json!({ "items": [], "nextCursor": null, "truncated": false, "restartRequired": true });
        if let Some(daemon) = &params.daemon {
            let binding = self.binding_of(kind, &principal, &json!(["member", daemon, filter]));
            let place = self.member_cursor(&binding, params.cursor.as_deref());
            if let Some(cursor) = place.cursor {
                sent.insert("cursor".to_owned(), cursor.into());
            }
            sent.insert("limit".to_owned(), params.limit.into());
            let view = |mut data: JsonObject| {
                let part = hosts_for(&principal, take_part(&mut data, "runs"));
                let page = self.page_of(part, &binding, place.restart.then_some(restart));
                JsonObject::from_iter([("runs".to_owned(), page)])
            };
            let request = Relayed {
                kind,
                id: daemon,
                asked,
                since,
                sent,
                run_id: None,
                needs: &[],
                view,
            };
            return self.relayed(&principal, invocation, request).await;
        }
        let binding = self.binding_of(kind, &principal, &filter);
        let page = self.guarded(&principal, Some(Permission::RunsRead), &[RUNS_LIST_METHOD], async {
            if let Some(cursor) = &params.cursor {
                let Some(Json::String(place)) = self.open(&binding, cursor) else {
                    return Ok(restart);
                };
                sent.insert("cursor".to_owned(), place.into());
            }
            sent.insert("limit".to_owned(), params.limit.into());
            sent.insert("operations".to_owned(), true.into());
            let hosts = self.hosts_of(&principal, invocation).await?;
            // The caller's own list: the guard's scope filter, this read's order, and this read's
            // cursor. `operations` adds each row's last event, which is its last activity.
            let listed: RunsListed = self.read(RUNS_LIST_METHOD, sent.into(), invocation).await?;
            let mut budget = RowBudget::new();
            let mut items: Vec<DashboardRun> = Vec::new();
            let mut next = listed.next_cursor;
            for (index, run) in listed.runs.iter().enumerate() {
                // A row without its last event left the filter while the page was read: left out.
                let Some(row) = run_row(run, &hosts)? else { continue };
                if !budget.take(&row) {
                    // The byte limit came first: the next page starts after the last row this one
                    // passed.
                    let last = index.checked_sub(1).map(|index| &listed.runs[index]);
                    let last = last.ok_or_else(broken)?;
                    next = Some(cursor_after(last));
                    break;
                }
                items.push(row);
            }
            Ok(json!({
                "items": items,
                "nextCursor": next.as_ref().map(|next| self.seal(&binding, &json!(next))),
                "truncated": next.is_some(),
                "restartRequired": false,
            }))
        });
        let data = json!({ "runs": page.await? });
        self.answer(kind, &principal, invocation, &asked, data, since)
    }

    async fn run(&self, params: &DashboardRunParams, invocation: &MethodContext) -> Result<Json> {
        let principal = self.admitted(invocation)?;
        let kind = HubRelayedKind::Run;
        let run_id = params.run_id.as_str();
        let since = params.since.as_deref();
        if let Some(daemon) = &params.daemon {
            // An attention row's host is the ask's own, which a caller with the grant is told.
            let view = |mut data: JsonObject| {
                let run = hosts_for(&principal, take_part(&mut data, "run"));
                data.insert("run".to_owned(), run);
                data
            };
            let request = Relayed {
                kind,
                id: daemon,
                asked: run_id.into(),
                since,
                sent: JsonObject::from_iter([("runId".to_owned(), run_id.into())]),
                run_id: Some(run_id),
                needs: &[],
                view,
            };
            return self.relayed(&principal, invocation, request).await;
        }
        let mut budget = RowBudget::new();
        let value = self.detail(&principal, invocation, run_id, &mut budget).await?;
        let waits = self.guarded(&principal, Some(Permission::RunsRead), &[INPUTS_LIST_METHOD], async {
            let params = json!({ "runId": run_id });
            let mut listed: InputsListed = self.read(INPUTS_LIST_METHOD, params, invocation).await?;
            listed.inputs.sort_by(by_waiting);
            let mut items = Vec::new();
            for input in &listed.inputs {
                let row = attention_input(input)?;
                if items.len() as i64 == PROJECTION_MAX_PAGE_SIZE || !budget.take(&row) {
                    return Ok(json!({ "items": items, "completeness": "truncated" }));
                }
                items.push(row);
            }
            Ok(json!({ "items": items, "completeness": "complete" }))
        });
        let data = json!({ "run": value, "attention": waits.await? });
        self.answer(kind, &principal, invocation, &run_id.into(), data, since)
    }

    async fn detail(
        &self,
        principal: &Principal,
        invocation: &MethodContext,
        run_id: &str,
        budget: &mut RowBudget,
    ) -> Result<Json> {
        // Its grant first: without it the answer is the same for every id, and no read is made.
        if !holds(principal, Permission::RunsRead) {
            return Ok(forbidden());
        }
        let hosts = self.hosts_of(principal, invocation).await?;
        if !self.source.calls.answers(RUNS_GET_METHOD) {
            return Ok(unavailable(DashboardUnavailableReason::NoSource));
        }
        let params = json!({ "runId": run_id, "operations": true });
        let read = self.read::<RunDetailFacts>(RUNS_GET_METHOD, params, invocation).await;
        let row = read.and_then(|read| {
            // A simulation is never work, and no list here shows one.
            if read.run.dry_run.is_some() {
                return Err(run_not_found(run_id));
            }
            run_detail(&read, &hosts, budget)
        });
        match row {
            // An event landed while the run was read: its position is not known. Asking again answers.
            Ok(None) => Ok(unavailable(DashboardUnavailableReason::Busy)),
            Ok(Some(row)) => Ok(ok(&row)),
            // One not-found, built here: the guard's for a hidden run and the store's for a missing
            // one differ in their details, and the caller must not be able to tell which it was.
            Err(error) if code_of(&error) == "RUN_NOT_FOUND" => Err(run_not_found(run_id)),
            Err(error) => failed(error),
        }
    }

    async fn attention(&self, params: &DashboardAttentionParams, invocation: &MethodContext) -> Result<Json> {
        let principal = self.admitted(invocation)?;
        let kind = HubRelayedKind::Attention;
        let asked = json!([params.cursor, params.limit]);
        let since = params.since.as_deref();
        let restart = |waiting: i64| {
            json!({
                "items": [],
                "waiting": waiting,
                "nextCursor": null,
                "truncated": false,
                "restartRequired": true,
            })
        };
        if let Some(daemon) = &params.daemon {
            let binding = self.binding_of(kind, &principal, &json!(["member", daemon]));
            let place = self.member_cursor(&binding, params.cursor.as_deref());
            let mut sent = JsonObject::new();
            if let Some(cursor) = place.cursor {
                sent.insert("cursor".to_owned(), cursor.into());
            }
            sent.insert("limit".to_owned(), params.limit.into());
            let view = |mut data: JsonObject| {
                let part = take_part(&mut data, "attention");
                let waiting = part["value"]["waiting"].as_i64().unwrap_or(0);
                let page = self.page_of(part, &binding, place.restart.then(|| restart(waiting)));
                JsonObject::from_iter([("attention".to_owned(), page)])
            };
            let request = Relayed {
                kind,
                id: daemon,
                asked,
                since,
                sent,
                run_id: None,
                needs: &[],
                view,
            };
            return self.relayed(&principal, invocation, request).await;
        }
        let binding = self.binding_of(kind, &principal, &Json::Null);
        let methods = [INPUTS_LIST_METHOD, RUNS_LIST_METHOD];
        let page = self.guarded(&principal, Some(Permission::RunsRead), &methods, async {
            // Every page reads the open asks: `waiting` is the daemon's count, on each of them.
            let mut listed: InputsListed = self.read(INPUTS_LIST_METHOD, json!({}), invocation).await?;
            let place = match &params.cursor {
                None => None,
                Some(cursor) => match self.open(&binding, cursor).as_ref().and_then(AttentionPlace::read) {
                    None => return Ok(restart(listed.waiting)),
                    place => place,
                },
            };
            let mut budget = RowBudget::new();
            let mut items: Vec<Json> = Vec::new();
            let mut next = None;
            let after = match place {
                Some(AttentionPlace::Failures(after)) => after,
                waits => {
                    // Open asks, longest waiting first. A place in that order survives an ask being
                    // answered or opened between two pages, which an offset would not.
                    listed.inputs.sort_by(by_waiting);
                    if let Some(AttentionPlace::Waits { requested_at, id }) = &waits {
                        let from = (requested_at.as_str(), id.as_str());
                        listed
                            .inputs
                            .retain(|input| compare_inputs(from, (&input.requested_at, &input.id)).is_lt());
                    }
                    for (index, input) in listed.inputs.iter().enumerate() {
                        let row = attention_input(input)?;
                        if items.len() as i64 == params.limit || !budget.take(&row) {
                            let last = index.checked_sub(1).map(|index| &listed.inputs[index]);
                            let last = last.ok_or_else(broken)?;
                            next = Some(AttentionPlace::Waits {
                                requested_at: last.requested_at.clone(),
                                id: last.id.clone(),
                            });
                            break;
                        }
                        items.push(to_value(&row));
                    }
                    None
                }
            };
            if next.is_none() {
                // Then failed runs, in the caller's own `runs.list` order and under its cursor.
                let room = params.limit - items.len() as i64;
                let mut asked = json!({ "status": ["failed"], "limit": room.max(1) });
                if let Some(after) = &after {
                    asked["cursor"] = after.as_str().into();
                }
                let failures: RunsListed = self.read(RUNS_LIST_METHOD, asked, invocation).await?;
                if room == 0 {
                    // The asks filled the page. Whether a failure follows is all this read was for.
                    if !failures.runs.is_empty() {
                        next = Some(AttentionPlace::Failures(after));
                    }
                } else {
                    next = failures.next_cursor.map(|next| AttentionPlace::Failures(Some(next)));
                    for (index, failure) in failures.runs.iter().enumerate() {
                        let row = attention_failure(failure)?;
                        if !budget.take(&row) {
                            let last = index.checked_sub(1).map(|index| &failures.runs[index]);
                            if last.is_none() && items.is_empty() {
                                return Err(broken());
                            }
                            next = Some(AttentionPlace::Failures(match last {
                                Some(last) => Some(cursor_after(last)),
                                None => after,
                            }));
                            break;
                        }
                        items.push(to_value(&row));
                    }
                }
            }
            Ok(json!({
                "items": items,
                "waiting": listed.waiting,
                "nextCursor": next.as_ref().map(|next| self.seal(&binding, &next.to_json())),
                "truncated": next.is_some(),
                "restartRequired": false,
            }))
        });
        let data = json!({ "attention": page.await? });
        self.answer(kind, &principal, invocation, &asked, data, since)
    }

    async fn agents(&self, params: &DashboardAgentsParams, invocation: &MethodContext) -> Result<Json> {
        let principal = self.admitted(invocation)?;
        let kind = HubRelayedKind::Agents;
        let since = params.since.as_deref();
        if let Some(daemon) = &params.daemon {
            let view = |mut data: JsonObject| {
                let live = hosts_for(&principal, take_part(&mut data, "liveSessions"));
                data.insert("liveSessions".to_owned(), live);
                data
            };
            let request = Relayed {
                kind,
                id: daemon,
                asked: Json::Null,
                since,
                sent: JsonObject::new(),
                run_id: None,
                needs: &[],
                view,
            };
            return self.relayed(&principal, invocation, request).await;
        }
        let mut budget = RowBudget::new();
        // One `agents.list` serves the agents part and the hosts the live sessions name.
        let mut hosts = AgentHosts::new();
        let configured = self.guarded(&principal, Some(Permission::AgentsRead), &[AGENTS_LIST_METHOD], async {
            let listed: AgentsListed = self.read(AGENTS_LIST_METHOD, json!({}), invocation).await?;
            hosts = hosts_in(&listed);
            let mut items = Vec::new();
            for agent in &listed.agents {
                let row = agent_row(agent, listed.session_slots.as_ref())?;
                if items.len() as i64 == PROJECTION_MAX_PAGE_SIZE || !budget.take(&row) {
                    return Ok(json!({ "items": items, "completeness": "truncated" }));
                }
                items.push(row);
            }
            Ok(json!({ "items": items, "completeness": "complete" }))
        });
        let configured = configured.await?;
        // The daemon-wide slots `hello` tells every caller: the overview's `sessions`, read again.
        let slots = if self.source.calls.answers(HELLO_METHOD) {
            match self.hello(invocation).await {
                Ok(facts) => slots_of(&facts),
                Err(error) => failed(error)?,
            }
        } else {
            unavailable(DashboardUnavailableReason::NoSource)
        };
        let methods = [RUNS_LIST_METHOD, RUNS_GET_METHOD];
        let live = self.guarded(&principal, Some(Permission::RunsRead), &methods, async {
            // The caller's own running and waiting runs. Only a run that opened an agent session can
            // have a step in progress on one, so only those are read whole, and at most
            // LIVE_RUNS_READ of them.
            let asked = json!({ "status": ["running", "waiting"], "limit": LIVE_RUNS_LISTED });
            let mut active: RunsListed = self.read(RUNS_LIST_METHOD, asked, invocation).await?;
            active.runs.retain(|candidate| candidate.agent_id.is_some());
            let mut items = Vec::new();
            let mut truncated = active.next_cursor.is_some() || active.runs.len() > LIVE_RUNS_READ;
            'reading: for candidate in active.runs.iter().take(LIVE_RUNS_READ) {
                let asked = json!({ "runId": candidate.id });
                let detail: RunDetailFacts = match self.read(RUNS_GET_METHOD, asked, invocation).await {
                    Ok(detail) => detail,
                    // Gone, or no longer the caller's, since it was listed: it serves nothing now.
                    Err(error) if code_of(&error) == "RUN_NOT_FOUND" => continue,
                    Err(error) => return Err(error),
                };
                for row in live_sessions(&detail, &hosts)? {
                    if items.len() as i64 == PROJECTION_MAX_PAGE_SIZE || !budget.take(&row) {
                        truncated = true;
                        break 'reading;
                    }
                    items.push(row);
                }
            }
            let completeness = if truncated { "truncated" } else { "complete" };
            Ok(json!({ "items": items, "completeness": completeness }))
        });
        let live = live.await?;
        let data = json!({ "agents": configured, "sessions": slots, "liveSessions": live });
        self.answer(kind, &principal, invocation, &Json::Null, data, since)
    }

    /// The files of one run (#2547), found as `run` finds it: its grant, then one not-found.
    async fn files(&self, params: &DashboardFilesParams, invocation: &MethodContext) -> Result<Json> {
        let principal = self.admitted(invocation)?;
        let kind = HubRelayedKind::Files;
        let run_id = params.run_id.as_str();
        let since = params.since.as_deref();
        if let Some(daemon) = &params.daemon {
            let view = |mut data: JsonObject| {
                let files = without_addresses(take_part(&mut data, "files"));
                JsonObject::from_iter([("files".to_owned(), files)])
            };
            let request = Relayed {
                kind,
                id: daemon,
                asked: run_id.into(),
                since,
                sent: JsonObject::from_iter([("runId".to_owned(), run_id.into())]),
                run_id: Some(run_id),
                // Both, as for this daemon's own runs: the run is found before its files are.
                needs: &[Permission::RunsRead, Permission::ArtifactsRead],
                view,
            };
            return self.relayed(&principal, invocation, request).await;
        }
        let mut missing = false;
        let methods = [RUNS_GET_METHOD, ARTIFACTS_LIST_METHOD, FILES_STAT_METHOD];
        let listed = self.guarded(&principal, Some(Permission::ArtifactsRead), &methods, async {
            let read = self.read::<RunDetailFacts>(RUNS_GET_METHOD, json!({ "runId": run_id }), invocation);
            let found = read
                .await
                .inspect_err(|error| missing = code_of(error) == "RUN_NOT_FOUND")?;
            missing = found.run.dry_run.is_some();
            if missing {
                return Ok(DashboardFileList {
                    items: Vec::new(),
                    completeness: DashboardFileListCompleteness::Complete,
                });
            }
            let steps = found.steps.iter();
            let nodes = steps.map(|step| (step.id.as_str(), step.node_id.as_str())).collect();
            let reads = CallersFiles {
                source: &self.source,
                invocation,
            };
            run_files(&found.run.id, &nodes, &reads, &mut RowBudget::new()).await
        });
        let listed = listed.await?;
        if missing {
            return Err(run_not_found(run_id));
        }
        let data = json!({ "files": listed });
        self.answer(kind, &principal, invocation, &run_id.into(), data, since)
    }

    // ------------------------------------------------------------------------------------------
    // The fleet (#2012): what this hub last read of each member, as this caller may see it.

    /// One member as `principal` may see it ([`member_as_seen`]), with a revision of its own.
    fn member_for(&self, principal: &Principal, context: &DashboardContext, member: FleetMember) -> FleetMember {
        let mut seen = member_as_seen(principal, member);
        if let Some(overview) = &mut seen.overview {
            // The member's own revision covers parts this caller may not read, so it is not passed on:
            // this one is over what the caller sees, counted as `dashboard.overview` counts its own
            // (each part and its state, a host snapshot by its standing, no ages or clocks).
            let counted = json!([seen.id, counted_overview(&overview.data)]);
            overview.revision = self.revision_of("fleet-member", context, &counted);
        }
        seen
    }

    async fn fleet(&self, invocation: &MethodContext) -> Result<Json> {
        let principal = self.admitted(invocation)?;
        let reader = self.source.fleet.as_ref().ok_or_else(broken)?;
        // Before the members are taken, so nothing is awaited between them and the reply. A caller that
        // may see no member is not told which ones a restart would add.
        let configured = match is_unrestricted(&principal.scope) {
            true => reader.configured().await,
            false => None,
        };
        let context = self.context_of(&principal);
        // A member's host part is held as this build reads it. The dashboard's own page is sent that; any
        // other caller has no way to say it reads the later sources, so it is sent the earlier shape (#1819).
        let page = self.source.calls.is_page(invocation);
        let members = reader.fleet().into_iter().map(|member| {
            let member = if page {
                member
            } else {
                member_for_earlier_reader(member)
            };
            self.member_for(&principal, &context, member)
        });
        let members: Vec<FleetMember> = members.collect();
        // Each member's state, why, its release, its overview's revision as this caller sees it (never
        // the member's own) and the state of each part: the discrete things this reader would see
        // change. Times are not in it.
        let counted = members.iter().map(|member| {
            let overview = member.overview.as_ref();
            let states = overview.map(|overview| SECTIONS.map(|(name, _)| overview.data[name]["state"].clone()));
            json!([
                member.id,
                member.state,
                member.reason,
                member.release,
                overview.map(|overview| &overview.revision),
                states,
            ])
        });
        let mut counted: Json = counted.collect();
        let mut data = json!({ "members": members });
        if let Some(configured) = configured {
            counted = json!([counted, configured]);
            data["configuredMembers"] = json!(configured);
        }
        let revision = self.revision_of("fleet", &context, &counted);
        self.unchanged(invocation, &principal)?;
        let packet = self.envelope("fleet", &context, &revision, data);
        Self::sealed(&packet, &DASHBOARD_FLEET_PACKET_SCHEMA)
    }
}

/// What a listing of files asks, as the caller of one call.
struct CallersFiles<'a> {
    source: &'a DashboardFacadeSource,
    invocation: &'a MethodContext,
}

#[async_trait(?Send)]
impl RunFileReads for CallersFiles<'_> {
    async fn read(&self, method: &'static str, params: Json) -> Result<Json> {
        self.source.calls.read(method, params, self.invocation).await
    }

    async fn media(&self, run_id: &str, limit: usize) -> Result<RunMediaList> {
        let list = self.source.run_media.as_ref().ok_or_else(broken)?;
        list(run_id.to_owned(), limit).await
    }
}

/// A row packet's schema, and the one of its `unchanged` answer.
fn packet_schemas(kind: HubRelayedKind) -> (&'static Schema, &'static Schema) {
    match kind {
        HubRelayedKind::Runs => (
            &DASHBOARD_RUNS_FULL_PACKET_SCHEMA,
            &DASHBOARD_RUNS_UNCHANGED_PACKET_SCHEMA,
        ),
        HubRelayedKind::Run => (
            &DASHBOARD_RUN_FULL_PACKET_SCHEMA,
            &DASHBOARD_RUN_UNCHANGED_PACKET_SCHEMA,
        ),
        HubRelayedKind::Attention => (
            &DASHBOARD_ATTENTION_FULL_PACKET_SCHEMA,
            &DASHBOARD_ATTENTION_UNCHANGED_PACKET_SCHEMA,
        ),
        HubRelayedKind::Agents => (
            &DASHBOARD_AGENTS_FULL_PACKET_SCHEMA,
            &DASHBOARD_AGENTS_UNCHANGED_PACKET_SCHEMA,
        ),
        HubRelayedKind::Files => (
            &DASHBOARD_FILES_FULL_PACKET_SCHEMA,
            &DASHBOARD_FILES_UNCHANGED_PACKET_SCHEMA,
        ),
    }
}

/// The `runs.list` cursor that goes on after `run`.
fn cursor_after(run: &RunFacts) -> String {
    runs_list_cursor(RunsListPlace {
        created_at: &run.created_at,
        id: &run.id,
    })
}

fn hosts_in(listed: &AgentsListed) -> AgentHosts {
    let hosts = listed.agents.iter();
    hosts.map(|agent| (agent.id.clone(), agent.host_id.clone())).collect()
}

/// `compareInputs` over what a list holds.
fn by_waiting(a: &InputFacts, b: &InputFacts) -> Ordering {
    compare_inputs((&a.requested_at, &a.id), (&b.requested_at, &b.id))
}

/// One part out of a member's parts, all of which `Facade::relayed` puts there.
fn take_part(data: &mut JsonObject, name: &str) -> Json {
    let part = data.get_mut(name).map(Json::take);
    part.unwrap_or_else(|| unavailable(DashboardUnavailableReason::Failed))
}

/// The hosts this caller may be told: with `agents.read` here, what the member said; otherwise none.
fn hosts_for(principal: &Principal, part: Json) -> Json {
    if is_ok(&part) && !holds(principal, Permission::AgentsRead) {
        return ok(&without_hosts(&part["value"]));
    }
    part
}
