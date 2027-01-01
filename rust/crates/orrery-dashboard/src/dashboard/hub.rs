//! The dashboard hub (#2012, docs/adr/0015-daemon-dashboard.md): a daemon whose configuration lists
//! `dashboard.members` reads each member's `dashboard.overview` and answers `dashboard.fleet` from
//! what it last read.
//!
//! Every read of a member goes through the link plumbing delegation and the coordinator share
//! (`orrery_delegation::links`): the member's `dashboard` enrollment, then one connection on which
//! the member proves it is the enrolled workspace before the credential is sent, and its authority is
//! checked before anything is read ([`MemberLinks`]). The hub holds no credential and builds no
//! client of its own. On its own schedule it only ever asks a member for `dashboard.overview`, by
//! that fixed name. When a caller names the member on one of the row reads (`daemon`, protocol
//! 2.97), [`DashboardHub::relay`] asks it for that one read, again by a fixed name
//! ([`HubRelayedKind::method`]): no method name a caller sent is ever passed on, and nothing is
//! written.
//!
//! The rules it keeps, which are the app's Machines surface's (`packages/app/src/main/fleet.ts`,
//! #882) on the daemon side:
//!
//! - **In memory only.** A member's last overview is held while this daemon runs, and a restart
//!   starts every member at `never`. It is bound to the workspace and the credential the link
//!   verified when it was read: a link enrolled again, or bound to another workspace, drops it
//!   before anything is read with the new one.
//! - **The last answer is kept, and says how old it is.** A member that stops answering is
//!   `stale` with the overview it last gave and when; one never read is `never`. Neither is zero
//!   work: the hub adds up nothing.
//! - **What only a person can fix drops what was held.** A refused credential (`refused`), a
//!   daemon that is not the enrolled one (`identity-changed`) and one that serves no dashboard
//!   (`unsupported`) drop the held overview at once.
//! - **Generations.** Each read of a member carries the member's generation, and a reply is kept
//!   only while that is still the member's current one. A read past its deadline moves it on, so
//!   a late reply from an old connection is dropped.
//! - **Bounded.** At most [`HUB_CONCURRENCY`] members are read at once, each call has
//!   [`HUB_CALL_DEADLINE_MS`] and a whole read [`HUB_READ_DEADLINE_MS`]. A member is read
//!   every [`HUB_WATCHED_POLL_MS`] while someone watches the fleet ([`DashboardHub::watch`]:
//!   an open `dashboard.watch` that can hear it, counted) and every [`HUB_IDLE_POLL_MS`]
//!   otherwise; at most [`HUB_RELAY_CONCURRENCY`] relayed reads run at once; after a failure it is
//!   tried again after 2 seconds, doubling to [`HUB_BACKOFF_MAX_MS`]. A read past its deadline is
//!   answered `timed-out` at once and cancelled (its streams destroyed), but it keeps its slot until
//!   it has settled, so each bound counts the work actually out, not the callers still waiting. A
//!   poll and a relay that need a member's transport at once open one between them. An overview
//!   larger than [`HUB_MEMBER_OVERVIEW_BYTES`] is not held, so 16 members always fit one packet.
//! - **Nothing of a failure but a fixed word.** The error behind a state is never kept, logged or
//!   sent: not its message, a host name, an address or a credential id.
//! - **Changes are told, not what changed.** [`DashboardHub::on_change`] hears a member's id when
//!   its state, reason, release or held overview moved; what a caller may hear of that is the
//!   invalidations' business (invalidations.rs).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use futures_util::future::{Either, FutureExt as _, Shared, join_all, select};
use indexmap::{IndexMap, IndexSet};
use orrery_auth::MethodContext;
use orrery_base::{
    ErrorCode, Json, JsonObject, Listeners, LocalBoxFuture, OrreryError, Promise, Resolver, Result, Subscription,
    caught, iso_from_ms, json,
};
use orrery_delegation::remote_client::{RemoteFault, RemoteUnreachable};
use orrery_js::json::{stringify, to_value};
use orrery_js::{date, string};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::dashboard::{is_dashboard_unchanged, parse_dashboard_packet};
use orrery_protocol::host_resources::takes_host_reader;
use orrery_protocol::remote_access::{Connection, TunnelRefusal, TunnelRefusalCode};
use orrery_protocol::*;
use orrery_schema::ZodError;
use serde::{Serialize, Serializer};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::facade::{DashboardFleetSource, WatchedHub};
use crate::timers::{Monotonic, set_timeout};

/// How often a member is read while someone watches the fleet.
pub const HUB_WATCHED_POLL_MS: i64 = 5_000;
/// How often a member is read otherwise.
pub const HUB_IDLE_POLL_MS: i64 = 60_000;
/// Relayed reads (`daemon` on a row read) running at once, over every member. One more answers `busy`.
pub const HUB_RELAY_CONCURRENCY: usize = 4;
/// Each call to a member: the proof, `hello`, `operator.discover`, `dashboard.overview`.
pub const HUB_CALL_DEADLINE_MS: i64 = 5_000;
/// One whole read of a member, from opening its link to holding its overview.
pub const HUB_READ_DEADLINE_MS: i64 = 4 * HUB_CALL_DEADLINE_MS;
/// The first retry after a failure, doubled on each one after it up to [`HUB_BACKOFF_MAX_MS`].
pub const HUB_BACKOFF_MIN_MS: i64 = 2_000;
pub const HUB_BACKOFF_MAX_MS: i64 = 60_000;
/// Members read at once.
pub const HUB_CONCURRENCY: usize = 4;
/// The largest overview held for one member: an even share of one packet.
pub const HUB_MEMBER_OVERVIEW_BYTES: i64 = PROJECTION_PACKET_BYTES / DASHBOARD_FLEET_MAX_MEMBERS;
/// A `current` member whose last answer is older than this is shown `stale` (`late`): the slowest
/// poll and one whole read, so it never happens while reads are on time.
pub const HUB_LATE_AFTER_MS: i64 = HUB_IDLE_POLL_MS + HUB_READ_DEADLINE_MS;
/// How long one read of the saved member list answers for, so an open page costs one read at most.
pub const HUB_CONFIGURED_FOR_MS: i64 = 5_000;

/// The only reads a hub relays to a member, each by the fixed name of its method, and the packet kind
/// each answers. A relay names one of these; it never carries a method name a caller sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HubRelayedKind {
    Runs,
    Run,
    Attention,
    Agents,
    /// The list of a run's files (#2547), and never their bytes: a relay carries one packet.
    Files,
}

impl HubRelayedKind {
    pub const ALL: [Self; 5] = [Self::Runs, Self::Run, Self::Attention, Self::Agents, Self::Files];

    pub fn method(self) -> &'static str {
        match self {
            Self::Runs => DASHBOARD_RUNS_METHOD,
            Self::Run => DASHBOARD_RUN_METHOD,
            Self::Attention => DASHBOARD_ATTENTION_METHOD,
            Self::Agents => DASHBOARD_AGENTS_METHOD,
            Self::Files => DASHBOARD_FILES_METHOD,
        }
    }

    fn packet(self) -> DashboardPacketKind {
        match self {
            Self::Runs => DashboardPacketKind::Runs,
            Self::Run => DashboardPacketKind::Run,
            Self::Attention => DashboardPacketKind::Attention,
            Self::Agents => DashboardPacketKind::Agents,
            Self::Files => DashboardPacketKind::Files,
        }
    }

    pub fn as_str(self) -> &'static str {
        self.packet().as_str()
    }
}

/// What one relayed read came to. Nothing of a failure but a fixed word.
#[derive(Clone, Debug, PartialEq)]
pub enum HubRelayOutcome {
    /// A full packet of the kind asked for.
    Answered(Rc<Json>),
    /// The member answered `RUN_NOT_FOUND`: a run it does not have, or does not show the hub.
    NotFound,
    Failed(DashboardMemberReason),
}

/// A member's last overview: its own `asOf`, and its data as the overview packet has it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetOverview {
    pub as_of: String,
    /// Opaque: compared for equality only.
    pub revision: String,
    #[serde(serialize_with = "shared")]
    pub data: Rc<Json>,
}

fn shared<S: Serializer>(data: &Rc<Json>, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    data.serialize(serializer)
}

/// One member of the hub (`DashboardFleetMember`), its overview still the JSON the member sent.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetMember {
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
    pub overview: Option<FleetOverview>,
}

impl FleetMember {
    /// The fields every member has.
    pub fn new(id: String, link: DashboardMemberLink, state: DashboardMemberState) -> Self {
        FleetMember {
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

// ---------------------------------------------------------------- links

/// Opens one stream to the member's daemon.
pub use orrery_delegation::remote_client::StreamConnect;

/// Streams to the member's daemon, and the link's end.
#[async_trait(?Send)]
pub trait HubTransport {
    fn connect(&self) -> Result<Box<dyn Connection>>;
    async fn close(&self);
}

/// Finds a member's enrolled link: `enrolledLink` for the `dashboard` purpose. Refused here, nothing
/// was sent: not enrolled, another route, an expired or missing credential.
pub trait MemberLinks {
    fn link(&self, remote: &RemoteDaemonSpec, now: i64) -> Result<Rc<dyn MemberLink>>;
}

/// A member's enrolled link, which does not hand out its credential.
#[async_trait(?Send)]
pub trait MemberLink {
    /// The workspace the enrollment verified.
    fn workspace_id(&self) -> &str;
    /// The workspace and credential the enrollment verified, compared for equality.
    fn binding(&self) -> String;
    /// Which tunnel the link needs: the same route, pins and credential reuse an open one.
    fn transport_key(&self) -> String;
    /// Opens the link's pinned tunnel.
    async fn dial(&self) -> Result<Rc<dyn HubTransport>>;
    /// One proved connection (`withLinkedDaemon`): the member proves it is the enrolled workspace
    /// before the credential is sent, its authority is checked, and only then is it asked `method`, if
    /// its `hello` lists it. Fails with a delegation refusal, a [`RemoteFault`] or a
    /// [`RemoteUnreachable`].
    async fn ask(
        &self,
        connect: StreamConnect,
        method: &'static str,
        params: MemberParams<'_>,
        by: &AskOptions,
    ) -> Result<Asked>;
}

/// What a member is asked with, by the methods that its `hello.hostReadingMethods` lists (#1819).
pub type MemberParams<'a> = &'a dyn Fn(Option<&[String]>) -> Json;

/// How a member is asked.
pub struct AskOptions {
    /// This daemon's name in the member's session list.
    pub client: String,
    /// The limit of each call.
    pub timeout_ms: i64,
}

/// What one proved connection gave.
pub struct Asked {
    /// The member's `hello.orreryVersion`.
    pub release: String,
    /// The member's answer. `None`: its `hello` does not list the method, so it was not asked.
    pub answer: Option<Json>,
}

/// The clocks the hub reads and the timers it sets.
pub trait HubClock {
    /// Wall time in milliseconds, for `lastHeardAt`.
    fn now(&self) -> i64;
    /// Monotonic milliseconds, for intervals and ages.
    fn monotonic(&self) -> f64;
    /// Runs `run` once after `ms`. Ending the subscription first stops it.
    fn set_timeout(&self, run: Box<dyn FnOnce()>, ms: f64) -> Subscription;
}

struct SystemClock(Monotonic);

impl HubClock for SystemClock {
    fn now(&self) -> i64 {
        date::now()
    }
    fn monotonic(&self) -> f64 {
        self.0.now()
    }
    fn set_timeout(&self, run: Box<dyn FnOnce()>, ms: f64) -> Subscription {
        let timer = set_timeout(run, ms);
        Subscription::new(move || drop(timer))
    }
}

/// What one read of a member came to.
#[derive(Clone, Debug, PartialEq)]
pub enum MemberReadOutcome {
    Overview {
        overview: FleetOverview,
        release: String,
    },
    Unchanged {
        release: String,
    },
    /// Nothing new, and nothing that says what was held is wrong: kept, and `stale`.
    Transient(DashboardMemberReason),
    Refused(DashboardMemberReason),
    IdentityChanged(DashboardMemberReason),
    Unsupported {
        reason: DashboardMemberReason,
        release: Option<String>,
    },
}

/// Reads the member ids that the saved configuration lists now.
pub type ConfiguredMembers = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Vec<String>>>>;

pub struct DashboardHubOptions {
    /// The configured remotes, read at each read so a route changed since enrollment is refused.
    pub remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
    /// The ids of the members, in the configuration's order. At most [`DASHBOARD_FLEET_MAX_MEMBERS`].
    pub members: Vec<String>,
    /// The member ids the saved configuration lists now, so the fleet can say a restart is pending
    /// (#2331). Never what is read: that is `members`. Left out, or failing, nothing is said.
    pub configured: Option<ConfiguredMembers>,
    /// How a member's link is found, opened and used.
    pub links: Rc<dyn MemberLinks>,
    pub clock: Rc<dyn HubClock>,
    pub concurrency: usize,
    pub call_deadline_ms: i64,
    pub read_deadline_ms: i64,
    /// This daemon's name in the member's session list.
    pub client: String,
}

impl DashboardHubOptions {
    pub fn new(
        remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
        members: Vec<String>,
        links: Rc<dyn MemberLinks>,
    ) -> Self {
        DashboardHubOptions {
            remotes,
            members,
            configured: None,
            links,
            clock: Rc::new(SystemClock(Monotonic::start())),
            concurrency: HUB_CONCURRENCY,
            call_deadline_ms: HUB_CALL_DEADLINE_MS,
            read_deadline_ms: HUB_READ_DEADLINE_MS,
            client: "orrery-daemon/dashboard-hub".to_owned(),
        }
    }
}

struct Held {
    overview: FleetOverview,
    /// What the link verified when it was read: a link that names another drops it.
    binding: String,
    heard_at: i64,
    heard_mono: f64,
}

struct OpenTransport {
    key: String,
    transport: Rc<dyn HubTransport>,
}

struct Dialing {
    key: String,
    /// Which dial it is, so only that one clears it.
    dial: u64,
    opened: Promise<Result<Rc<dyn HubTransport>>>,
}

struct Standing {
    state: DashboardMemberState,
    reason: Option<DashboardMemberReason>,
}

struct Member {
    id: String,
    state: RefCell<MemberState>,
}

struct MemberState {
    generation: u64,
    failures: i32,
    reading: bool,
    queued: bool,
    timer: Option<Subscription>,
    /// When the last read began.
    started_mono: Option<f64>,
    held: Option<Held>,
    standing: Standing,
    release: Option<String>,
    transport: Option<OpenTransport>,
    /// A transport being opened, so a poll and a relay that need one at once open one.
    dialing: Option<Dialing>,
}

impl Member {
    fn new(id: String) -> Rc<Self> {
        let state = MemberState {
            generation: 0,
            failures: 0,
            reading: false,
            queued: false,
            timer: None,
            started_mono: None,
            held: None,
            standing: Standing {
                state: DashboardMemberState::Never,
                reason: Some(DashboardMemberReason::NotReadYet),
            },
            release: None,
            transport: None,
            dialing: None,
        };
        Rc::new(Member {
            id,
            state: RefCell::new(state),
        })
    }

    /// What a change of a member is counted by: everything `fleet()` shows of it but its times.
    fn standing(&self) -> Json {
        let state = self.state.borrow();
        let revision = state.held.as_ref().map(|held| &held.overview.revision);
        json!([state.standing.state, state.standing.reason, state.release, revision])
    }

    fn close_transport(&self) -> impl Future<Output = ()> + use<> {
        let open = self.state.borrow_mut().transport.take();
        async move {
            if let Some(open) = open {
                open.transport.close().await;
            }
        }
    }
}

fn link_kind(remote: Option<&RemoteDaemonSpec>) -> DashboardMemberLink {
    match remote {
        Some(remote) if remote.tailnet.is_some() => DashboardMemberLink::Tailnet,
        _ => DashboardMemberLink::Ssh,
    }
}

/// Tunnel refusals only a person can fix, as delegation counts them.
fn is_permanent(code: TunnelRefusalCode) -> bool {
    use TunnelRefusalCode as Code;
    matches!(
        code,
        Code::SshMissing | Code::HostKeyChanged | Code::HostKeyMissing | Code::PinWriteFailed | Code::AuthFailed
    )
}

/// What a failed read means for the member, as a fixed word. Reads the refusal's code and details
/// only, never its message.
pub fn classify_member_failure(error: &OrreryError) -> MemberReadOutcome {
    use DashboardMemberReason as Reason;
    use MemberReadOutcome::{IdentityChanged, Refused, Transient};
    let unsupported = |reason| MemberReadOutcome::Unsupported { reason, release: None };
    if error.is(ErrorCode::DelegationRefused) {
        let detail = |name: &str| error.detail(name).and_then(Json::as_str);
        return match detail("reason") {
            Some("not-enrolled" | "profile-invalid") => Refused(Reason::NotEnrolled),
            Some("credential-missing") if error.detail("expired") == Some(&Json::Bool(true)) => {
                Refused(Reason::Expired)
            }
            Some("credential-missing") => Refused(Reason::NotEnrolled),
            Some("auth") => Refused(Reason::CredentialRefused),
            Some("scope-changed") => match detail("changed") {
                Some("workspace") => IdentityChanged(Reason::WorkspaceChanged),
                Some("principal") => IdentityChanged(Reason::PrincipalChanged),
                _ => Refused(Reason::ScopeChanged),
            },
            // A member that will answer later, and one that cannot answer at all.
            Some("workspace-unconfirmed") if error.detail("status").and_then(Json::as_f64) == Some(429.0) => {
                Transient(Reason::Busy)
            }
            Some("workspace-unconfirmed") => unsupported(Reason::NoDashboard),
            Some("protocol") => unsupported(Reason::Protocol),
            Some("enrollment-in-progress") => Transient(Reason::Enrolling),
            Some("tunnel") => Transient(Reason::TunnelRefused),
            _ => Transient(Reason::Failed),
        };
    }
    if let Some(TunnelRefusal(code)) = error.downcast_ref() {
        return Transient(if is_permanent(*code) {
            Reason::TunnelRefused
        } else {
            Reason::Unreachable
        });
    }
    if let Some(unreachable) = RemoteUnreachable::of(error) {
        return Transient(if unreachable.cause.message() == "timed out" {
            Reason::TimedOut
        } else {
            Reason::Unreachable
        });
    }
    if let Some(fault) = RemoteFault::of(error) {
        return match fault.code.as_str() {
            code if code.starts_with("AUTH_") => Refused(Reason::CredentialRefused),
            "RATE_LIMITED" => Transient(Reason::Busy),
            _ => Transient(Reason::Failed),
        };
    }
    if error.downcast_ref::<ZodError>().is_some() {
        return Transient(Reason::InvalidAnswer);
    }
    Transient(Reason::Failed)
}

/// Why a read gave nothing.
#[derive(Clone)]
enum ReadFailure {
    /// It passed its deadline.
    Deadline,
    Error(OrreryError),
}

// ---------------------------------------------------------------- cancelling

/// What one read past its deadline can be stopped by: every stream it opened over the member's
/// transport is destroyed, and it opens no more, so each call it still has out fails at once. The
/// transport itself is the member's, shared with other reads, and is left to them.
#[derive(Default)]
struct Cancel {
    streams: RefCell<Vec<Weak<Leg>>>,
    cancelled: Cell<bool>,
}

impl Cancel {
    /// `connect`, with each stream it opens kept so `cancel` can end it.
    fn wrap(self: &Rc<Self>, transport: Rc<dyn HubTransport>, method: &'static str) -> StreamConnect {
        let cancel = self.clone();
        Rc::new(move || {
            if cancel.cancelled.get() {
                let cause = OrreryError::plain("cancelled");
                return Err(OrreryError::foreign(RemoteUnreachable::new(method, cause)));
            }
            let leg = Rc::new(Leg {
                stream: RefCell::new(Some(transport.connect()?)),
                wakers: RefCell::default(),
            });
            let mut streams = cancel.streams.borrow_mut();
            streams.retain(|stream| stream.strong_count() > 0);
            streams.push(Rc::downgrade(&leg));
            Ok(Box::new(CancelStream(leg)))
        })
    }

    fn cancel(&self) {
        self.cancelled.set(true);
        for leg in self.streams.take() {
            if let Some(leg) = leg.upgrade() {
                leg.destroy();
            }
        }
    }
}

/// One stream of a read, which the read's [`Cancel`] can end.
struct Leg {
    /// `None` once destroyed.
    stream: RefCell<Option<Box<dyn Connection>>>,
    /// Who waits to read, and who waits to write.
    wakers: RefCell<[Option<Waker>; 2]>,
}

impl Leg {
    fn destroy(&self) {
        drop(self.stream.take());
        for waker in self.wakers.take().into_iter().flatten() {
            waker.wake();
        }
    }

    fn poll<T>(
        &self,
        cx: &mut Context<'_>,
        side: usize,
        poll: impl FnOnce(Pin<&mut dyn Connection>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let mut stream = self.stream.borrow_mut();
        let Some(stream) = stream.as_mut() else {
            return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
        };
        let polled = poll(Pin::new(&mut **stream), cx);
        if polled.is_pending() {
            self.wakers.borrow_mut()[side] = Some(cx.waker().clone());
        }
        polled
    }
}

struct CancelStream(Rc<Leg>);

const READING: usize = 0;
const WRITING: usize = 1;

impl AsyncRead for CancelStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        self.0.poll(cx, READING, |stream, cx| stream.poll_read(cx, buf))
    }
}

impl AsyncWrite for CancelStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.0.poll(cx, WRITING, |stream, cx| stream.poll_write(cx, buf))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.poll(cx, WRITING, |stream, cx| stream.poll_flush(cx))
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.poll(cx, WRITING, |stream, cx| stream.poll_shutdown(cx))
    }
}

// ---------------------------------------------------------------- the hub

/// Reads every member on its own schedule and holds what each last answered. `start` begins
/// reading; `fleet` is the members as they stand now; `close` stops everything.
#[derive(Clone)]
pub struct DashboardHub(Rc<Hub>);

/// One read of the saved member list. `None`: the configuration could not be read.
struct Saved {
    /// When it began.
    at: f64,
    ids: Shared<LocalBoxFuture<'static, Option<Rc<IndexSet<String>>>>>,
}

struct Hub {
    members: Vec<Rc<Member>>,
    configured: Option<ConfiguredMembers>,
    /// The last read of the saved member list.
    saved: RefCell<Option<Saved>>,
    remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
    links: Rc<dyn MemberLinks>,
    clock: Rc<dyn HubClock>,
    concurrency: usize,
    ask: AskOptions,
    read_deadline_ms: i64,
    queue: RefCell<VecDeque<Rc<Member>>>,
    /// Polls holding a slot: each from when it starts until its work has settled, deadline or not.
    running: Cell<usize>,
    /// Relays holding a slot, counted the same way.
    relaying: Cell<usize>,
    /// The work still out, cancelled when the hub closes.
    outstanding: RefCell<Vec<Rc<Cancel>>>,
    /// Open watches that can hear the fleet.
    watchers: Cell<usize>,
    listeners: Listeners<String>,
    dials: Cell<u64>,
    closed: Cell<bool>,
    started: Cell<bool>,
    /// Reads begun, for tests that count them.
    reads: Cell<usize>,
}

impl DashboardHub {
    pub fn new(options: DashboardHubOptions) -> Result<Self> {
        let ids: IndexSet<String> = options.members.into_iter().collect();
        if ids.len() as i64 > DASHBOARD_FLEET_MAX_MEMBERS {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                format!("dashboard.members lists more than {DASHBOARD_FLEET_MAX_MEMBERS} members"),
            ));
        }
        Ok(DashboardHub(Rc::new(Hub {
            members: ids.into_iter().map(Member::new).collect(),
            configured: options.configured,
            saved: RefCell::default(),
            remotes: options.remotes,
            links: options.links,
            clock: options.clock,
            concurrency: options.concurrency.max(1),
            ask: AskOptions {
                client: options.client,
                timeout_ms: options.call_deadline_ms,
            },
            read_deadline_ms: options.read_deadline_ms,
            queue: RefCell::default(),
            running: Cell::new(0),
            relaying: Cell::new(0),
            outstanding: RefCell::default(),
            watchers: Cell::new(0),
            listeners: Listeners::new(),
            dials: Cell::new(0),
            closed: Cell::new(false),
            started: Cell::new(false),
            reads: Cell::new(0),
        })))
    }

    /// Whether no read is running or waiting for a slot.
    pub fn idle(&self) -> bool {
        self.0.running.get() == 0 && self.0.queue.borrow().is_empty()
    }

    /// Polls holding a slot now, including any whose caller already heard its deadline.
    pub fn polls_running(&self) -> usize {
        self.0.running.get()
    }

    /// Relays holding a slot now, including any whose caller already heard its deadline.
    pub fn relays_running(&self) -> usize {
        self.0.relaying.get()
    }

    /// Reads begun.
    pub fn reads(&self) -> usize {
        self.0.reads.get()
    }

    /// The member ids, in order.
    pub fn ids(&self) -> Vec<String> {
        self.0.members.iter().map(|member| member.id.clone()).collect()
    }

    /// The saved configuration's member ids, each once, when they are not the ones this hub reads (the
    /// same ids in the same order), else `None`. Read at most once every [`HUB_CONFIGURED_FOR_MS`]; a
    /// configuration that cannot be read now says nothing.
    pub async fn configured(&self) -> Option<Vec<String>> {
        let read = self.0.configured.as_ref()?;
        let now = self.0.clock.monotonic();
        let ids = {
            let mut saved = self.0.saved.borrow_mut();
            let held = saved
                .take()
                .filter(|saved| now - saved.at < HUB_CONFIGURED_FOR_MS as f64);
            let saved = saved.insert(held.unwrap_or_else(|| {
                let read = read.clone();
                let ids = async move { Some(Rc::new(read().await.ok()?.into_iter().collect())) };
                Saved {
                    at: now,
                    ids: ids.boxed_local().shared(),
                }
            }));
            saved.ids.clone()
        };
        let listed = ids.await?;
        let same = listed.iter().eq(self.0.members.iter().map(|member| &member.id));
        (!same).then(|| listed.iter().cloned().collect())
    }

    /// Begin reading every member, the first read of each at once (within the concurrency bound).
    pub fn start(&self) {
        if self.0.started.get() || self.0.closed.get() {
            return;
        }
        self.0.started.set(true);
        for member in &self.0.members {
            self.0.schedule(member, 0.0);
        }
    }

    /// Someone started watching the fleet: read members at the watched interval until every watch
    /// has been released. Answers the release. With the first watch, a member waiting out the idle
    /// interval is read once the watched one has passed since its last read began; one backing off
    /// after a failure keeps its backoff. When the last is released, each member's next wait is the
    /// idle one.
    pub fn watch(&self) -> Subscription {
        let hub = &self.0;
        hub.watchers.set(hub.watchers.get() + 1);
        if hub.watchers.get() == 1 && !hub.closed.get() && hub.started.get() {
            let now = hub.clock.monotonic();
            for member in &hub.members {
                let started = {
                    let state = member.state.borrow();
                    let waiting = !state.reading && !state.queued && state.failures == 0;
                    state.started_mono.filter(|_| waiting)
                };
                if let Some(started) = started {
                    hub.schedule(member, (started + HUB_WATCHED_POLL_MS as f64 - now).max(0.0));
                }
            }
        }
        let hub = hub.clone();
        Subscription::new(move || hub.watchers.set(hub.watchers.get() - 1))
    }

    /// Watches open now.
    pub fn watching(&self) -> usize {
        self.0.watchers.get()
    }

    /// Hear the id of a member whose state, reason, release or held overview changed. Not called for
    /// what only the clock changes (a `current` member turning `late`). Answers the unsubscribe.
    pub fn on_change(&self, listener: Rc<dyn Fn(&str)>) -> Subscription {
        self.0.listeners.subscribe(move |id| listener(id))
    }

    /// Whether `id` is a member this hub reads.
    pub fn has(&self, id: &str) -> bool {
        self.0.members.iter().any(|member| member.id == id)
    }

    /// Make one read of member `id` now and answer what it gave: `kind` names the method, and
    /// `params` are what the caller's read named, already parsed by the facade. The member is asked
    /// over its enrolled link exactly as a poll asks it, with the same proof and authority checks,
    /// and its answer must be a full packet of that kind about the workspace the link proved.
    /// Nothing it answers is held, and the fleet's state is not changed: the polls own that.
    pub async fn relay(&self, id: &str, kind: HubRelayedKind, params: Json) -> Result<HubRelayOutcome> {
        let hub = &self.0;
        let Some(member) = hub.members.iter().find(|candidate| candidate.id == id) else {
            let message = "The hub relays only its fixed reads, to its own members";
            return Err(OrreryError::new(ErrorCode::Internal, message));
        };
        if hub.closed.get() {
            return Ok(HubRelayOutcome::Failed(DashboardMemberReason::Unreachable));
        }
        if hub.relaying.get() >= HUB_RELAY_CONCURRENCY {
            return Ok(HubRelayOutcome::Failed(DashboardMemberReason::Busy));
        }
        // The slot is the work's, not the caller's: held until the read has settled, so a caller that
        // heard its deadline leaves no read out beyond the bound.
        hub.relaying.set(hub.relaying.get() + 1);
        let read = {
            let (hub, member) = (hub.clone(), member.clone());
            move |cancel| async move {
                let outcome = caught(hub.relay_once(&member, kind, params, cancel)).await;
                hub.relaying.set(hub.relaying.get() - 1);
                outcome
            }
        };
        let work = hub.deadlined(read);
        Ok(match work.result.await {
            Ok(outcome) => outcome,
            Err(ReadFailure::Deadline) => HubRelayOutcome::Failed(DashboardMemberReason::TimedOut),
            Err(ReadFailure::Error(error)) => match RemoteFault::of(&error) {
                Some(fault) if fault.code == "RUN_NOT_FOUND" => HubRelayOutcome::NotFound,
                _ => HubRelayOutcome::Failed(match classify_member_failure(&error) {
                    MemberReadOutcome::Transient(reason)
                    | MemberReadOutcome::Refused(reason)
                    | MemberReadOutcome::IdentityChanged(reason)
                    | MemberReadOutcome::Unsupported { reason, .. } => reason,
                    _ => DashboardMemberReason::Failed,
                }),
            },
        })
    }

    /// Every member as it stands now, in the configuration's order. Nothing here is a caller's view.
    pub fn fleet(&self) -> Vec<FleetMember> {
        use DashboardMemberState as State;
        let now = self.0.clock.monotonic();
        let remotes: IndexMap<String, RemoteDaemonSpec> = (self.0.remotes)()
            .into_iter()
            .map(|remote| (remote.id.clone(), remote))
            .collect();
        let shown = |member: &Rc<Member>| {
            let remote = remotes.get(&member.id);
            let member_state = member.state.borrow();
            let Standing { mut state, mut reason } = member_state.standing;
            let name = remote.and_then(|remote| remote.name.as_deref());
            let mut shown = FleetMember::new(member.id.clone(), link_kind(remote), state);
            shown.name = name
                .filter(|name| !name.is_empty())
                .map(|name| string::slice(name, 0, Some(80)));
            let held = member_state.held.as_ref();
            if state == State::Current && held.is_some_and(|held| now - held.heard_mono > HUB_LATE_AFTER_MS as f64) {
                state = State::Stale;
                reason = Some(DashboardMemberReason::Late);
            }
            if let (State::Current | State::Stale, Some(held)) = (state, held) {
                shown.state = state;
                if state != State::Current {
                    shown.reason = Some(reason.unwrap_or(DashboardMemberReason::Failed));
                }
                shown.last_heard_at = Some(iso_from_ms(held.heard_at));
                shown.release.clone_from(&member_state.release);
                shown.overview = Some(held.overview.clone());
                return shown;
            }
            shown.state = match state {
                State::Current | State::Stale => State::Never,
                other => other,
            };
            shown.reason = Some(reason.unwrap_or(DashboardMemberReason::NotReadYet));
            if shown.state == State::Unsupported {
                shown.release.clone_from(&member_state.release);
            }
            shown
        };
        self.0.members.iter().map(shown).collect()
    }

    /// Stop reading, drop every reply still in flight, and close every link.
    pub async fn close(&self) {
        let hub = &self.0;
        if hub.closed.replace(true) {
            return;
        }
        let mut closing = Vec::new();
        for member in &hub.members {
            let timer = {
                let mut state = member.state.borrow_mut();
                state.generation += 1;
                state.held = None;
                state.timer.take()
            };
            drop(timer);
            closing.push(member.close_transport());
        }
        hub.queue.borrow_mut().clear();
        let outstanding = hub.outstanding.borrow().clone();
        for cancel in outstanding {
            cancel.cancel();
        }
        join_all(closing).await;
    }
}

/// What a caller waits for, and when the work itself is over.
struct Deadlined<T> {
    /// The work's own answer, or [`ReadFailure::Deadline`] as soon as the deadline passes.
    result: Pin<Box<dyn Future<Output = std::result::Result<T, ReadFailure>>>>,
    settled: Promise<()>,
}

impl Hub {
    /// Runs `work` against the read deadline. `result` is what the caller waits for: the work's own
    /// answer, or a `Deadline` as soon as the deadline passes, when the work is cancelled.
    /// `settled` resolves only once the work itself is over, whichever came first: whoever holds a
    /// slot for it releases that slot there and not before.
    fn deadlined<T: Clone + 'static, W>(self: &Rc<Self>, work: impl FnOnce(Rc<Cancel>) -> W) -> Deadlined<T>
    where
        W: Future<Output = Result<T>> + 'static,
    {
        let cancel = Rc::new(Cancel::default());
        self.outstanding.borrow_mut().push(cancel.clone());
        let (settled, over) = Promise::with_resolver();
        let running = {
            let (hub, cancel, work) = (self.clone(), cancel.clone(), work(cancel.clone()));
            Promise::spawn(async move {
                // A bug that a member's answer brings out costs that read, not the slot it holds.
                let answer = caught(work).await;
                hub.outstanding.borrow_mut().retain(|other| !Rc::ptr_eq(other, &cancel));
                over.resolve(());
                answer
            })
        };
        let (deadline, passed): (Promise<()>, Resolver<()>) = Promise::with_resolver();
        let work = running.clone();
        let timer = self.clock.set_timeout(
            Box::new(move || {
                // Whichever came first is the answer, though its caller has not heard it yet.
                if !work.is_settled() {
                    passed.resolve(());
                    cancel.cancel();
                }
            }),
            self.read_deadline_ms as f64,
        );
        let result = Box::pin(async move {
            // The deadline first: what it cancelled may have failed by now too.
            let first = select(deadline, running).await;
            timer.end();
            match first {
                Either::Left(((), _)) => Err(ReadFailure::Deadline),
                Either::Right((answer, _)) => answer.map_err(ReadFailure::Error),
            }
        });
        Deadlined { result, settled }
    }

    fn schedule(self: &Rc<Self>, member: &Rc<Member>, ms: f64) {
        if self.closed.get() {
            return;
        }
        let replaced = member.state.borrow_mut().timer.take();
        drop(replaced);
        let (hub, due) = (Rc::downgrade(self), member.clone());
        let timer = self.clock.set_timeout(
            Box::new(move || {
                let timer = due.state.borrow_mut().timer.take();
                drop(timer);
                let Some(hub) = hub.upgrade() else { return };
                {
                    let mut state = due.state.borrow_mut();
                    if hub.closed.get() || state.reading || state.queued {
                        return;
                    }
                    state.queued = true;
                }
                hub.queue.borrow_mut().push_back(due);
                hub.pump();
            }),
            ms,
        );
        member.state.borrow_mut().timer = Some(timer);
    }

    fn pump(self: &Rc<Self>) {
        while !self.closed.get() && self.running.get() < self.concurrency {
            let Some(member) = self.queue.borrow_mut().pop_front() else {
                return;
            };
            member.state.borrow_mut().queued = false;
            self.running.set(self.running.get() + 1);
            let reading = self.begin(member);
            let hub = self.clone();
            orrery_base::spawn(async move {
                reading.await;
                hub.running.set(hub.running.get() - 1);
                hub.pump();
            });
        }
    }

    /// One read of `member`: begun now, over when its future is.
    fn begin(self: &Rc<Self>, member: Rc<Member>) -> impl Future<Output = ()> + use<> {
        // Counted from before the read: a held overview dropped for another binding is a change too.
        let before = member.standing();
        let generation = {
            let mut state = member.state.borrow_mut();
            state.reading = true;
            state.started_mono = Some(self.clock.monotonic());
            state.generation += 1;
            state.generation
        };
        self.reads.set(self.reads.get() + 1);
        // The poll's slot (`pump`) is held until `settled`: past its deadline the read is cancelled,
        // and the next member waits until it is over rather than running beside it.
        let work = {
            let (hub, member) = (self.clone(), member.clone());
            self.deadlined(move |cancel| async move { hub.read_once(&member, generation, cancel).await })
        };
        let hub = self.clone();
        async move {
            let outcome = match work.result.await {
                Ok(outcome) => outcome,
                Err(ReadFailure::Error(error)) => classify_member_failure(&error),
                Err(ReadFailure::Deadline) => {
                    // A read past its deadline is over: whatever it still brings back is from an old
                    // generation.
                    member.state.borrow_mut().generation += 1;
                    member.close_transport().await;
                    MemberReadOutcome::Transient(DashboardMemberReason::TimedOut)
                }
            };
            member.state.borrow_mut().reading = false;
            if hub.closed.get() {
                return work.settled.await;
            }
            let failed = !matches!(
                outcome,
                MemberReadOutcome::Overview { .. } | MemberReadOutcome::Unchanged { .. }
            );
            apply(&member, outcome);
            if member.standing() != before {
                hub.listeners.emit(&member.id);
            }
            let failures = {
                let mut state = member.state.borrow_mut();
                state.failures = if failed { state.failures.saturating_add(1) } else { 0 };
                state.failures
            };
            hub.schedule(
                &member,
                if failed {
                    (HUB_BACKOFF_MIN_MS as f64 * 2_f64.powi(failures - 1)).min(HUB_BACKOFF_MAX_MS as f64)
                } else {
                    hub.interval() as f64
                },
            );
            work.settled.await;
        }
    }

    fn interval(&self) -> i64 {
        if self.watchers.get() > 0 {
            HUB_WATCHED_POLL_MS
        } else {
            HUB_IDLE_POLL_MS
        }
    }

    fn remote(&self, id: &str) -> Option<RemoteDaemonSpec> {
        (self.remotes)().into_iter().find(|candidate| candidate.id == id)
    }

    /// One read of one member, through its enrolled link. Fails with what [`classify_member_failure`]
    /// reads.
    async fn read_once(
        self: &Rc<Self>,
        member: &Rc<Member>,
        generation: u64,
        cancel: Rc<Cancel>,
    ) -> Result<MemberReadOutcome> {
        let Some(remote) = self.remote(&member.id) else {
            return Ok(MemberReadOutcome::Refused(DashboardMemberReason::NotEnrolled));
        };
        // Refused here, nothing was sent: not enrolled, another route, an expired or missing
        // credential.
        let link = self.links.link(&remote, self.clock.now())?;
        let binding = link.binding();
        // What was held was read over another enrollment: it is not this link's to show.
        let since = {
            let held = &mut member.state.borrow_mut().held;
            held.take_if(|held| held.binding != binding);
            held.as_ref().map(|held| held.overview.revision.clone())
        };
        let transport = self.transport_for(member, &link).await?;
        let connect = cancel.wrap(transport, DASHBOARD_OVERVIEW_METHOD);
        let params = |host_reading_methods: Option<&[String]>| {
            let mut params = JsonObject::new();
            if let Some(since) = &since {
                params.insert("since".to_owned(), since.as_str().into());
            }
            // A member that does not list the method refuses the parameter (#1819).
            if takes_host_reader(host_reading_methods, DASHBOARD_OVERVIEW_METHOD) {
                params.insert("protocol".to_owned(), to_value(&PROTOCOL_VERSION));
            }
            Json::Object(params)
        };
        let asked = link.ask(connect, DASHBOARD_OVERVIEW_METHOD, &params, &self.ask).await;
        let current = || member.state.borrow().generation == generation;
        let outcome = match asked {
            Ok(asked) => overview_of(asked, link.workspace_id()),
            Err(error) => {
                // A connection that failed may be a tunnel that failed: open a fresh one next time.
                use DashboardMemberReason::{TimedOut, Unreachable};
                let outcome = classify_member_failure(&error);
                if current() && matches!(outcome, MemberReadOutcome::Transient(Unreachable | TimedOut)) {
                    member.close_transport().await;
                }
                return Err(error);
            }
        };
        // Kept only while this is still the member's read: a superseded one changes nothing.
        if !current() || self.closed.get() {
            return Ok(outcome);
        }
        let mut state = member.state.borrow_mut();
        let (heard_at, heard_mono) = (self.clock.now(), self.clock.monotonic());
        match (&outcome, &mut state.held) {
            (MemberReadOutcome::Overview { overview, .. }, held) => {
                *held = Some(Held {
                    overview: overview.clone(),
                    binding,
                    heard_at,
                    heard_mono,
                });
            }
            (MemberReadOutcome::Unchanged { .. }, Some(held)) => {
                held.heard_at = heard_at;
                held.heard_mono = heard_mono;
            }
            _ => {}
        }
        Ok(outcome)
    }

    /// One relayed read of `member`, through its enrolled link. Fails with what
    /// [`classify_member_failure`] reads.
    async fn relay_once(
        self: &Rc<Self>,
        member: &Rc<Member>,
        kind: HubRelayedKind,
        params: Json,
        cancel: Rc<Cancel>,
    ) -> Result<HubRelayOutcome> {
        let failed = |reason| Ok(HubRelayOutcome::Failed(reason));
        let Some(remote) = self.remote(&member.id) else {
            return failed(DashboardMemberReason::NotEnrolled);
        };
        let link = self.links.link(&remote, self.clock.now())?;
        let transport = self.transport_for(member, &link).await?;
        let connect = cancel.wrap(transport, kind.method());
        let asked = link.ask(connect, kind.method(), &|_| params.clone(), &self.ask).await?;
        let Some(answer) = asked.answer else {
            return failed(DashboardMemberReason::NoDashboard);
        };
        if stringify(&answer).len() as i64 > PROJECTION_PACKET_BYTES {
            return failed(DashboardMemberReason::InvalidAnswer);
        }
        // Asked without `since`, so an `unchanged` answer is not one this read can use.
        let packet = match parse_dashboard_packet(&answer, Some(kind.packet())) {
            Ok(packet) if !is_dashboard_unchanged(&packet) => packet,
            _ => return failed(DashboardMemberReason::InvalidAnswer),
        };
        // A member answers for itself: a packet about anything else, or relayed on, is not its own.
        if packet["context"]["workspaceId"] != *link.workspace_id() {
            return failed(DashboardMemberReason::WorkspaceChanged);
        }
        if packet.get("member").is_some() {
            return failed(DashboardMemberReason::InvalidAnswer);
        }
        Ok(HubRelayOutcome::Answered(Rc::new(packet)))
    }

    /// The member's transport for `link`: the open one, the one being opened, or a new one. The claim
    /// is made before anything is awaited, so a poll and a relay that ask at once open one between
    /// them: whichever comes second finds `dialing` already set and waits on the same dial.
    async fn transport_for(
        self: &Rc<Self>,
        member: &Rc<Member>,
        link: &Rc<dyn MemberLink>,
    ) -> Result<Rc<dyn HubTransport>> {
        let key = link.transport_key();
        let opened = {
            let mut state = member.state.borrow_mut();
            if let Some(open) = state.transport.as_ref().filter(|open| open.key == key) {
                return Ok(open.transport.clone());
            }
            match state.dialing.as_ref().filter(|dialing| dialing.key == key) {
                // Another read is opening this same transport: share it rather than open a second.
                Some(dialing) => dialing.opened.clone(),
                None => {
                    let dial = self.dials.get() + 1;
                    self.dials.set(dial);
                    let (hub, of, link) = (self.clone(), member.clone(), link.clone());
                    let held = key.clone();
                    let opened =
                        Promise::spawn(async move { caught(hub.open_transport(&of, &link, held, dial)).await });
                    state.dialing = Some(Dialing {
                        key,
                        dial,
                        opened: opened.clone(),
                    });
                    opened
                }
            }
        };
        opened.await
    }

    /// Opens the transport `dial` claimed, in place of whatever the member had open.
    async fn open_transport(
        &self,
        member: &Member,
        link: &Rc<dyn MemberLink>,
        key: String,
        dial: u64,
    ) -> Result<Rc<dyn HubTransport>> {
        member.close_transport().await;
        let transport = link.dial().await;
        member
            .state
            .borrow_mut()
            .dialing
            .take_if(|dialing| dialing.dial == dial);
        let transport = transport?;
        if self.closed.get() {
            transport.close().await;
            let cause = OrreryError::plain("closed");
            let unreachable = RemoteUnreachable::new(DASHBOARD_OVERVIEW_METHOD, cause);
            return Err(OrreryError::foreign(unreachable));
        }
        // A transport for another key was opened meanwhile: this one replaces it.
        member.close_transport().await;
        member.state.borrow_mut().transport = Some(OpenTransport {
            key,
            transport: transport.clone(),
        });
        Ok(transport)
    }
}

/// What a member's answer to `dashboard.overview` is, over a link that proved `workspace_id`.
fn overview_of(asked: Asked, workspace_id: &str) -> MemberReadOutcome {
    let invalid = MemberReadOutcome::Transient(DashboardMemberReason::InvalidAnswer);
    let mut release = string::slice(&asked.release, 0, Some(100));
    if release.is_empty() {
        release = "unknown".to_owned();
    }
    let Some(answer) = asked.answer else {
        return MemberReadOutcome::Unsupported {
            reason: DashboardMemberReason::NoDashboard,
            release: Some(release),
        };
    };
    if stringify(&answer).len() as i64 > HUB_MEMBER_OVERVIEW_BYTES {
        return invalid;
    }
    let Ok(mut packet) = parse_dashboard_packet(&answer, Some(DashboardPacketKind::Overview)) else {
        return invalid;
    };
    // The packet must be about the workspace the link proved; anything else is not this member.
    if packet["context"]["workspaceId"] != *workspace_id {
        return MemberReadOutcome::IdentityChanged(DashboardMemberReason::WorkspaceChanged);
    }
    if is_dashboard_unchanged(&packet) {
        return MemberReadOutcome::Unchanged { release };
    }
    let text = |value: &Json| value.as_str().unwrap_or_default().to_owned();
    MemberReadOutcome::Overview {
        release,
        overview: FleetOverview {
            as_of: text(&packet["asOf"]),
            revision: text(&packet["revision"]),
            data: Rc::new(packet["data"].take()),
        },
    }
}

fn apply(member: &Rc<Member>, outcome: MemberReadOutcome) {
    use DashboardMemberState as State;
    let mut state = member.state.borrow_mut();
    let standing = |state, reason| Standing { state, reason };
    match outcome {
        MemberReadOutcome::Overview { release, .. } => {
            // Its binding was set by `read_once` for this generation's link.
            state.release = Some(release);
            state.standing = standing(State::Current, None);
        }
        MemberReadOutcome::Unchanged { release } => {
            state.release = Some(release);
            state.standing = if state.held.is_some() {
                standing(State::Current, None)
            } else {
                standing(State::Never, Some(DashboardMemberReason::InvalidAnswer))
            };
        }
        MemberReadOutcome::Transient(reason) => {
            let held = state.held.is_some();
            state.standing = standing(if held { State::Stale } else { State::Never }, Some(reason));
        }
        MemberReadOutcome::Unsupported { reason, release } => {
            state.held = None;
            state.release = release;
            state.standing = standing(State::Unsupported, Some(reason));
        }
        MemberReadOutcome::Refused(reason) => {
            state.held = None;
            state.release = None;
            state.standing = standing(State::Refused, Some(reason));
        }
        MemberReadOutcome::IdentityChanged(reason) => {
            state.held = None;
            state.release = None;
            state.standing = standing(State::IdentityChanged, Some(reason));
            drop(state);
            orrery_base::spawn(member.close_transport());
        }
    }
}

impl WatchedHub for DashboardHub {
    fn ids(&self) -> Vec<String> {
        self.ids()
    }
    fn fleet(&self) -> Vec<FleetMember> {
        self.fleet()
    }
    fn on_change(&self, listener: Rc<dyn Fn(&str)>) -> Subscription {
        self.on_change(listener)
    }
    fn watch(&self) -> Subscription {
        self.watch()
    }
}

/// A hub as the facade reads it, with who may name a member.
pub struct HubFleet {
    pub hub: DashboardHub,
    /// Whether a call may name a member at all: one on a known transport.
    pub relays: Rc<dyn Fn(&MethodContext) -> bool>,
}

#[async_trait(?Send)]
impl DashboardFleetSource for HubFleet {
    fn fleet(&self) -> Vec<FleetMember> {
        self.hub.fleet()
    }
    async fn configured(&self) -> Option<Vec<String>> {
        self.hub.configured().await
    }
    fn has(&self, id: &str) -> bool {
        self.hub.has(id)
    }
    async fn relay(&self, id: &str, kind: HubRelayedKind, params: Json) -> Result<HubRelayOutcome> {
        self.hub.relay(id, kind, params).await
    }
    fn relays(&self, invocation: &MethodContext) -> bool {
        (self.relays)(invocation)
    }
}
