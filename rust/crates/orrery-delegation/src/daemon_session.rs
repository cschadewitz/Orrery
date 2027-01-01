//! A daemon-backed `AgentSession` (#883): a step whose agent is `type: orrery-daemon` runs as a run of a
//! named workflow on another Orrery daemon, reached over the remote profile's SSH tunnel
//! (`orrery_protocol::remote_access`, #874), with the credential that daemon issued. From
//! packages/daemon/src/delegation/daemon-session.ts.
//!
//! - **Only to the enrolled daemon.** The session is opened over a tunnel that trusts only the host keys
//!   sealed at enrollment (`orrery remote enroll`), and refuses before any admission unless the daemon there
//!   names the enrolled workspace and principal; every admission is bound to them with `expectedScope`.
//! - **One logical delegation, one remote run at a time.** A step's delegation is named by its first attempt
//!   (`TurnContext::delegation_id`) and recorded in a durable receipt (`receipts`) before anything is sent.
//!   An engine retry or a restart of this daemon reads the receipt: it re-sends the same idempotency key
//!   while the answer is unknown, follows the admitted run, and submits replacement work only once the
//!   earlier run is verified ended without success, or verified never admitted.
//! - **Cancel never creates work.** Cancelled while an admission's answer is unknown, the session fences the
//!   key (`admissions.fence`: afterwards no admission under it can admit a run) or, if a run was already
//!   admitted, cancels it and reads it until it is seen ended. Until one of those is authoritative the
//!   receipt stays `cancel-pending`, and each later session to the remote, and the daemon's own clean-up
//!   (`cleanup`), takes it a step further; nothing in that state submits.
//! - **Progress follows the remote log** by cursor (`runs.events`): remote step milestones and the remote
//!   agents' own updates become this session's updates, and so the parent step's `agent.update` events.
//! - **Gates are forwarded.** An open input on the remote run (or its children) is asked through the parent's
//!   `ask_permission`, and the parent's answer is sent back with `inputs.answer`, again after a lost
//!   connection for as long as the remote still shows the question open (#2606).
//! - **Reattach, not resubmit.** A connection lost mid-run is retried until the turn's deadline; the session
//!   keeps the remote run id and its cursor, so it picks up where it was. A terminal event, once seen, stays
//!   latched until the run's authoritative result has been read.
//! - **Cancellation reaches the remote run** (`runs.cancel`), whether the parent cancelled the step or its
//!   turn timed out.
//! - **Artifacts come back** once the remote run succeeds: each of the step's deliverables is matched to an
//!   artifact of the run's own succeeded steps by name (else kind), checked against the remote's record of
//!   it (size and sha256), and written to the deliverable's path on the agent's host, where the step collects
//!   it like any agent's output. A binary one is read in pieces first (#2543, incubating `remote-files`;
//!   `bring_binary`).
//! - **Gates are answered only on the delegated run** or a descendant the remote's own run records tie to
//!   it, and every remote call is bounded by the turn's signal and deadline.
//! - **Collaboration is bridged** (#376; experimental `peer-collaboration`). A step in a collaboration group
//!   goes only to a remote whose `hello.admitFields` lists `collaboration` and that serves every
//!   `peers.bridge.*` method; its admission names the group (fixed in the receipt like `origin`), and each
//!   poll pumps the delegation bridge both ways over this connection: the remote run's participants mirrored
//!   into this scope under the step's binding, this scope's into the remote run's, and what waits for a
//!   mirror forwarded. Nothing about it is kept in memory that the journals do not also hold, so a reconnect,
//!   or a new session that recovers the step from its receipt, picks it up again. However the remote run ends
//!   (its own end, a cancel, the turn's time limit), one last pass runs and every mirror closes on both
//!   daemons (#2368).
//! - **Refusals are typed.** What a retry cannot fix fails `DELEGATION_REFUSED` with `details.reason`; a lost
//!   connection that outlives the turn is `AGENT_TRANSPORT`; a remote run that ends without success is
//!   `DELEGATED_RUN_FAILED`.
//!
//! `terminated` settles once every ssh process of the session's tunnel has exited, so the session's slot
//! (#873) comes back only then.

mod admission;
mod deliver;
mod files;
mod follow;
mod remote;
mod settle;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{
    AbortController, Clock, ErrorCode, Json, Listeners, Logger, OrreryError, Promise, Resolver, Result, Subscription,
    finish, json,
};
use orrery_contracts::acp::{ContentChunk, SessionUpdate, StopReason};
use orrery_contracts::agents::{
    AgentHost, AgentSession, AskPermission, ConfigOptionValue, PromptInput, PromptOptions, SessionConfigOption,
    SessionUpdateEvent, TurnContext, TurnResult, UpdateListener,
};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::peers::PeerService;
use orrery_js::json::to_value;
use orrery_model::features::feature_enabled;
use orrery_model::{AgentSpec, AgentUpdateSummary};
use orrery_protocol::remote_access::Connection;
use orrery_protocol::{
    CLIENT_PROTOCOL_WINDOW, FILE_METHODS, HelloResult, OpenInputView, OperatorDiscovery, PEERS_BRIDGE_METHODS,
    ViewError, daemon_relation, format_protocol_version,
};
use orrery_schema::Parse as _;
use orrery_sys::crypto::random_uuid;

pub use self::files::MediaMs;
use self::follow::BRIDGE_FINISH_MS;
use self::remote::{Bound, Remote};
use self::settle::Settler;
pub use self::settle::{SettleLeft, settle_left_delegations};
use crate::enrollment::hello_params;
use crate::peer_bridge::{PeerBridge, takes_collaboration, takes_field};
use crate::receipts::{
    DelegationBinding, DelegationReceipt, DelegationReceiptOutcome, DelegationReceiptState, DelegationReceipts,
    ReceiptConflict,
};
use crate::remote_client::{RemoteClientOptions, RemoteDaemonClient};
use crate::remote_media::{RelayedMedia, RemoteMedia};

/// The calls a delegation makes. A daemon that does not answer all of them cannot take one.
pub const DELEGATION_METHODS: &[&str] = &[
    "hello",
    "operator.discover",
    "runs.admit",
    "admissions.find",
    "admissions.fence",
    "admissions.get",
    "admissions.reconcile",
    "runs.get",
    "runs.events",
    "runs.cancel",
    "inputs.list",
    "inputs.answer",
    "artifacts.list",
    "artifacts.get",
];

/// Why a delegation was refused: `DELEGATION_REFUSED`'s `details.reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelegationRefusalReason {
    ProfileInvalid,
    CredentialMissing,
    NotEnrolled,
    Tunnel,
    Auth,
    Protocol,
    AdmissionClosed,
    Workflow,
    GitRef,
    ScopeChanged,
    /// A linked daemon could not prove which workspace it serves, so the credential was not sent (#2011).
    WorkspaceUnconfirmed,
    EnrollmentInProgress,
}

impl DelegationRefusalReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProfileInvalid => "profile-invalid",
            Self::CredentialMissing => "credential-missing",
            Self::NotEnrolled => "not-enrolled",
            Self::Tunnel => "tunnel",
            Self::Auth => "auth",
            Self::Protocol => "protocol",
            Self::AdmissionClosed => "admission-closed",
            Self::Workflow => "workflow",
            Self::GitRef => "git-ref",
            Self::ScopeChanged => "scope-changed",
            Self::WorkspaceUnconfirmed => "workspace-unconfirmed",
            Self::EnrollmentInProgress => "enrollment-in-progress",
        }
    }
}

/// `DELEGATION_REFUSED` for a remote. `more` is an object of further details.
pub fn delegation_refusal(
    profile: &str,
    reason: DelegationRefusalReason,
    message: impl AsRef<str>,
    more: Json,
) -> OrreryError {
    let mut details = json!({ "reason": reason.as_str(), "profile": profile });
    if let (Some(details), Json::Object(more)) = (details.as_object_mut(), more) {
        details.extend(more);
    }
    OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details)
}

/// What the session needs of the tunnel: streams to the daemon, and its end.
#[async_trait(?Send)]
pub trait DelegationTransport {
    fn connect(&self) -> Result<Box<dyn Connection>>;
    /// Whether the transport can never carry a stream again (a permanent tunnel refusal).
    fn failed(&self) -> Option<DelegationRefusalReason>;
    /// Ends every stream; settles once every process behind the transport has exited.
    async fn close(&self) -> Result<()>;
}

/// The remote's enrollment, as a session sees it (#883 part 4). New work is not submitted while an
/// enrollment is under way, nor once the record no longer is the one the session's binding was made from:
/// either could publish a generation that strands the receipt.
pub trait EnrollmentGate {
    /// An enrollment of this remote is running now.
    fn in_progress(&self) -> bool;
    /// The active record is still the one the binding names.
    fn current(&self) -> bool;
}

pub struct OpenDaemonSession {
    /// Check, before the session is returned, that the remote has the agent's workflow: set for a pool
    /// member picked for this open (#1237), so a member without it is refused while another can take the
    /// step. Never for a retry bound to its member: that recovers the run it already admitted there, even
    /// after the workflow has left the catalog.
    pub require_workflow: bool,
    /// Set for a pool member picked for this open (#1237): fails once that member has begun draining. A new
    /// reservation then stays `reserved` until this is asked, immediately before its first `runs.admit` is
    /// written (for a protected task, after the hello on the connection the admission goes on). If it fails,
    /// nothing was ever sent under the reservation: it is released, so no receipt binds the step to the
    /// member. Once an admission may have been sent the receipt is kept, and a replay of it is not asked
    /// again. Never for a bound retry.
    pub before_admit: Option<Rc<dyn Fn() -> Result<()>>>,
    pub agent: AgentSpec,
    /// The host the step's deliverables are collected on; artifacts are written there.
    pub host: Rc<dyn AgentHost>,
    pub cwd: String,
    /// The remote profile's id, for messages and refusal details.
    pub profile: String,
    /// A display name for the remote, in progress lines and forwarded questions.
    pub remote_name: String,
    pub transport: Rc<dyn DelegationTransport>,
    pub token: String,
    /// What enrollment proved the remote daemon names (its workspace and principal), with the enrollment and
    /// delegation configuration they were proven for: the session refuses any other daemon, and acts only on
    /// receipts made under this same binding.
    pub binding: DelegationBinding,
    /// Where this daemon records what it asked the remote to run.
    pub receipts: DelegationReceipts,
    pub ask_permission: Option<AskPermission>,
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
    /// How often the remote run is read while it runs. Default 1 s.
    pub poll_ms: Option<i64>,
    /// Per-call limit for remote calls. Default 30 s.
    pub call_timeout_ms: Option<i64>,
    /// How long a file being brought over may bring nothing new (#2543). Default 5 min.
    pub file_stall_ms: Option<u64>,
    /// How long one picture's copy may take, and all left after the remote run ended (#2543). Default 60 s each.
    pub media_ms: Option<MediaMs>,
    /// This daemon's workspace id. With it, each admission states its origin (this workspace, the parent run
    /// and the step) to a remote whose `hello.admitFields` lists `origin` (#883).
    pub origin_workspace_id: Option<String>,
    pub enrollment: Option<Rc<dyn EnrollmentGate>>,
    /// Told the remote's daemon-wide session cap from its `hello` (#884); `None` is none.
    pub on_capacity: Option<Rc<dyn Fn(Option<i64>)>>,
    /// This daemon's own peer service (#376; experimental `peer-collaboration`): with it, a turn whose step is
    /// in a collaboration group (`TurnContext::collaboration`) bridges the delegated run's participants into
    /// the step's scope on every poll. Without it such a turn is refused.
    pub peers: Option<Rc<dyn PeerService>>,
    /// How long the bridge of an ended run may hold back its turn's end. Default 10 s.
    pub bridge_finish_ms: Option<i64>,
}

/// The task a delegated turn sends, and whether it holds a value the parent run protects (#363).
struct DelegatedTask {
    text: String,
    sensitive: bool,
    /// The original protected values `text` holds (#363): the worker redacts each one.
    protected_values: Vec<String>,
}

/// The turn in flight: its remote run, and what its forwarded questions are bound to.
struct Turn {
    run_id: String,
    id: String,
    /// The turn's deadline: every call made for it is bounded by it.
    deadline: i64,
    cancelled: Cell<bool>,
    /// The cancel sent to the remote run: the run's terminal status once seen, else `None`.
    cancelling: RefCell<Option<Promise<Option<DelegationReceiptOutcome>>>>,
    /// The delegated run and the descendants it was verified to have.
    owned: RefCell<HashSet<String>>,
    abort: AbortController,
    /// A forwarded question the parent could not take (it parked or failed): ends the turn.
    failure: RefCell<Option<OrreryError>>,
    /// What the parent chose for each forwarded question, kept until the remote has taken it (#2606).
    answers: RefCell<HashMap<String, Rc<ForwardedAnswer>>>,
    /// The delegation bridge (#376), for a step in a collaboration group: pumped on every poll.
    bridge: Option<PeerBridge>,
    /// Brings the run's pictures and recordings over (#2543); `None` with `remote-files` off.
    media: Option<RemoteMedia>,
}

struct ForwardedAnswer {
    /// The question as the parent was asked it, with the live target it named then.
    input: OpenInputView,
    option_id: String,
    /// A call that carries it is under way.
    sending: Cell<bool>,
}

/// How a remote run ended.
struct Ended {
    /// Never `NeverAdmitted`.
    status: DelegationReceiptOutcome,
    error: Option<ViewError>,
}

/// What following a run came to.
enum Followed {
    Ended(Ended),
    Cancelled,
    TimedOut,
}

/// What the remote's `hello` says it takes.
#[derive(Clone, Copy)]
struct Takes {
    /// `admitFields` lists `origin`.
    origin: bool,
    /// `admitFields` lists `sensitiveVars` and `protectedValues` (#363).
    sensitive: bool,
    /// It lists `collaboration` in `admitFields` and serves every bridge method (#376).
    bridge: bool,
    /// It lists both `files.*` methods in `methods` (#2534).
    files: bool,
}

/// Whether a daemon sends files (#2534): only when its `hello` lists both methods.
pub fn sends_files(hello: &HelloResult) -> bool {
    FILE_METHODS.iter().all(|method| answers(hello, method))
}

/// Whether a daemon takes `runs.admit` `gitRef`: only when its `hello` lists the field in `admitFields`,
/// never on the strength of a protocol minor.
pub fn takes_git_ref(hello: &HelloResult) -> bool {
    takes_field(hello, "gitRef")
}

/// Whether a daemon takes a protected task (#363): only when its `hello` lists both `sensitiveVars` and
/// `protectedValues` in `admitFields`. A task holding a value the parent run protects goes only to one that
/// does, so the worker keeps the task encrypted and redacts each original value on its own surfaces; it is
/// never sent as an ordinary var. The admission re-confirms this on a fresh `hello` immediately before every
/// send (see `submit`).
pub fn takes_sensitive_vars(hello: &HelloResult) -> bool {
    takes_field(hello, "sensitiveVars") && takes_field(hello, "protectedValues")
}

/// Whether a daemon takes `runs.admit` `origin`: only when its `hello` lists the field in `admitFields`,
/// never on the strength of a protocol minor (another 2.6 need not have it).
pub fn records_origin(hello: &HelloResult) -> bool {
    takes_field(hello, "origin")
}

/// Whether a daemon can be bridged to (#376): its `hello` lists `collaboration` in `admitFields` and serves
/// every `peers.bridge.*` method. Never inferred from a protocol minor.
pub fn takes_bridge(hello: &HelloResult) -> bool {
    takes_collaboration(hello) && PEERS_BRIDGE_METHODS.iter().all(|method| answers(hello, method))
}

fn answers(hello: &HelloResult, method: &str) -> bool {
    hello.methods.iter().flatten().any(|answered| answered == method)
}

const CLIENT: &str = "orrery-daemon/delegation";

/// Open a session on a remote daemon: `hello` (the protocol must match, every delegation method must be
/// served, and the workspace must be the enrolled one), then `operator.discover` (the credential's principal
/// and the remote workspace must be the enrolled ones). Then any cancelled admission to this remote whose
/// fate is still unknown is looked up again. A session that cannot be opened closes the transport.
pub async fn open_daemon_session(options: OpenDaemonSession) -> Result<Rc<dyn AgentSession>> {
    finish(async move {
        let remote = connect_to(
            options.transport.clone(),
            options.token.clone(),
            options.clock.clone(),
            options.profile.clone(),
            options.remote_name.clone(),
            options.poll_ms,
            options.call_timeout_ms,
        );
        match enrolled_daemon(&remote, &options).await {
            Ok(takes) => {
                let session = DaemonSession(Rc::new(Session::new(remote, options, takes)));
                session.0.sweep().await;
                Ok(Rc::new(session) as Rc<dyn AgentSession>)
            }
            Err(error) => {
                // Said before the transport closes, which would forget why it failed.
                let refused = remote.fault(error);
                remote.client.close();
                let _ = remote.transport.close().await;
                Err(refused)
            }
        }
    })
    .await
}

/// The daemon behind `transport`, as it is called.
fn connect_to(
    transport: Rc<dyn DelegationTransport>,
    token: String,
    clock: Rc<dyn Clock>,
    profile: String,
    name: String,
    poll_ms: Option<i64>,
    call_timeout_ms: Option<i64>,
) -> Remote {
    let connect = {
        let transport = transport.clone();
        Rc::new(move || transport.connect())
    };
    let call_timeout_ms = call_timeout_ms.unwrap_or(30_000);
    Remote {
        client: RemoteDaemonClient::new(RemoteClientOptions {
            connect,
            token,
            timeout_ms: Some(call_timeout_ms.max(0) as u64),
        }),
        single: None,
        transport,
        clock,
        profile,
        name,
        call_timeout_ms,
        poll_ms: poll_ms.unwrap_or(1_000),
    }
}

/// What names the enrolled daemon a connection must prove to be.
struct EnrolledPeer<'a> {
    workspace_id: &'a str,
    principal_id: &'a str,
}

impl<'a> EnrolledPeer<'a> {
    fn of(binding: &'a DelegationBinding) -> Self {
        EnrolledPeer {
            workspace_id: &binding.workspace_id,
            principal_id: &binding.principal_id,
        }
    }
}

fn scope_changed(remote: &Remote, what: &str) -> OrreryError {
    let message = format!(
        "The daemon on {} now names a different {what} than when it was enrolled. Nothing was sent to run. If the change is intended, run `orrery remote enroll {}` again.",
        remote.name, remote.profile
    );
    remote.refusal(DelegationRefusalReason::ScopeChanged, message, Json::Null)
}

/// `hello`: the protocol must match, every delegation method be served, the workspace be the enrolled one.
async fn greet(
    remote: &Remote,
    peer: &EnrolledPeer<'_>,
    call: &impl AsyncFn(&str, Json) -> Result<Json>,
) -> Result<HelloResult> {
    use DelegationRefusalReason as Reason;
    let name = &remote.name;
    let hello = HelloResult::parse(&call("hello", hello_params(CLIENT)).await?)?;
    if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() {
        let speaks = format_protocol_version(&hello.protocol);
        let message = format!(
            "The daemon on {name} speaks protocol {speaks}, which this daemon cannot delegate to. Update Orrery on one of them so both speak the same major version."
        );
        return Err(remote.refusal(Reason::Protocol, message, json!({ "remoteProtocol": speaks })));
    }
    let missing: Vec<&str> = DELEGATION_METHODS
        .iter()
        .copied()
        .filter(|method| !answers(&hello, method))
        .collect();
    if !missing.is_empty() {
        let message = format!(
            "The daemon on {name} does not take delegated runs (it does not answer {}). It may be read-only, not in token mode, or an older Orrery.",
            missing.join(", ")
        );
        return Err(remote.refusal(Reason::AdmissionClosed, message, json!({ "missing": missing })));
    }
    let identity = hello.identity.as_ref();
    if identity.is_some_and(|identity| identity.workspace_id != peer.workspace_id) {
        return Err(scope_changed(remote, "workspace"));
    }
    Ok(hello)
}

/// `operator.discover`: the workspace and the credential's principal must be the enrolled ones.
async fn discover(
    remote: &Remote,
    peer: &EnrolledPeer<'_>,
    call: &impl AsyncFn(&str, Json) -> Result<Json>,
) -> Result<OperatorDiscovery> {
    let discovery = OperatorDiscovery::parse(&call("operator.discover", json!({})).await?)?;
    if discovery.target.workspace_id != peer.workspace_id {
        return Err(scope_changed(remote, "workspace"));
    }
    if discovery.principal_id != peer.principal_id {
        return Err(scope_changed(remote, "principal"));
    }
    Ok(discovery)
}

/// What the daemon at the other end takes, once it has shown itself to be the enrolled one and able to take
/// this agent's work.
async fn enrolled_daemon(remote: &Remote, options: &OpenDaemonSession) -> Result<Takes> {
    use DelegationRefusalReason as Reason;
    let name = &remote.name;
    let peer = EnrolledPeer::of(&options.binding);
    let call = async |method: &str, params: Json| remote.call(method, params, Default::default()).await;
    let hello = greet(remote, &peer, &call).await?;
    // A named ref is never dropped: a daemon that cannot take one would run the wrong code.
    if options.agent.git_ref.is_some() && !takes_git_ref(&hello) {
        let speaks = format_protocol_version(&hello.protocol);
        let message = format!(
            "The daemon on {name} speaks protocol {speaks}, and does not take the git ref this agent names (its hello does not list `gitRef` in admitFields). Update Orrery there, or remove gitRef."
        );
        return Err(remote.refusal(Reason::Protocol, message, json!({ "remoteProtocol": speaks })));
    }
    let discovery = discover(remote, &peer, &call).await?;
    // Only the enrolled daemon, proven above, may set the cap its sessions are counted against.
    if let Some(on_capacity) = &options.on_capacity {
        on_capacity(hello.session_slots.as_ref().and_then(|slots| slots.max_agent_sessions));
    }
    let may = |operation: &str| discovery.operations.iter().any(|allowed| allowed == operation);
    if !may("runs.admit") {
        let message = format!("The credential for {name} may not start runs there. Issue one with the client preset.");
        return Err(remote.refusal(Reason::Auth, message, json!({ "principal": discovery.principal_id })));
    }
    // A pool member (#1237) is asked for the agent's workflow now, while the step can still go to another
    // member; a profile: remote is refused at admission as ever. A credential that may not read workflows
    // there leaves it to admission.
    if options.require_workflow
        && let Some(workflow) = &options.agent.workflow
        && may("workflows.get")
    {
        let params = json!({ "id": workflow });
        remote.client.call("workflows.get", params, Default::default()).await?;
    }
    Ok(Takes {
        origin: records_origin(&hello),
        sensitive: takes_sensitive_vars(&hello),
        bridge: takes_bridge(&hello),
        files: sends_files(&hello),
    })
}

struct Session {
    id: String,
    acp_session_id: String,
    agent: AgentSpec,
    host: Rc<dyn AgentHost>,
    host_id: String,
    cwd: String,
    remote: Rc<Remote>,
    settler: Settler,
    binding: DelegationBinding,
    receipts: DelegationReceipts,
    ask_permission: Option<AskPermission>,
    logger: Rc<dyn Logger>,
    origin_workspace_id: Option<String>,
    enrollment: Option<Rc<dyn EnrollmentGate>>,
    before_admit: Option<Rc<dyn Fn() -> Result<()>>>,
    peers: Option<Rc<dyn PeerService>>,
    bridge_finish_ms: i64,
    file_stall_ms: Option<u64>,
    media_ms: Option<MediaMs>,
    takes: Takes,
    listeners: Listeners<SessionUpdateEvent>,
    closing: RefCell<Option<Promise<()>>>,
    /// Aborted once the session is closed: a file being brought over ends with it (#2543).
    ending: AbortController,
    closed: Resolver<()>,
    terminated: Resolver<Result<()>>,
    /// The turn in flight, for `cancel()`.
    current: RefCell<Option<Rc<Turn>>>,
}

/// A receipt, as the turn that holds it last wrote it.
struct Held<'a> {
    session: &'a Session,
    turn: &'a TurnContext,
    receipt: DelegationReceipt,
}

impl Held<'_> {
    /// Record a transition; one another session already made a newer decision on loses.
    fn record(&mut self, state: DelegationReceiptState, outcome: Option<DelegationReceiptOutcome>) -> Result<()> {
        let next = DelegationReceipt {
            state,
            outcome: outcome.or(self.receipt.outcome),
            ..self.receipt.clone()
        };
        match self.session.receipts.write(next) {
            Ok(written) => self.receipt = written,
            Err(error) if ReceiptConflict::is(&error) => {
                let fields = json!({
                    "profile": self.session.remote.profile, "runId": self.receipt.remote_run_id,
                });
                let logger = &self.session.logger;
                logger.warn("delegation receipt changed by another session", fields);
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// The remote run was seen ended: its bridge is finished, then the receipt settled.
    async fn settle(&mut self, outcome: DelegationReceiptOutcome) -> Result<()> {
        self.session.finish_bridge(self.turn, &self.receipt).await;
        self.record(DelegationReceiptState::Settled, Some(outcome))
    }

    /// After a cancel: settled once the run is seen ended, else the intent is kept for later.
    async fn after_cancel(&mut self, status: Option<DelegationReceiptOutcome>) -> Result<()> {
        if self.receipt.state != DelegationReceiptState::Admitted {
            return Ok(());
        }
        match status {
            Some(status) => self.settle(status).await,
            None => self.record(DelegationReceiptState::CancelPending, None),
        }
    }
}

impl Session {
    fn new(remote: Remote, options: OpenDaemonSession, takes: Takes) -> Self {
        let id = new_id_at(IdPrefix::AgentSession, options.clock.now().max(0) as u64);
        let remote = Rc::new(remote);
        Session {
            acp_session_id: format!("orrery-daemon:{}:{id}", options.profile),
            id,
            agent: options.agent,
            host_id: options.host.spec().id().to_owned(),
            host: options.host,
            cwd: options.cwd,
            settler: Settler {
                remote: remote.clone(),
                receipts: options.receipts.clone(),
                logger: options.logger.clone(),
            },
            remote,
            binding: options.binding,
            receipts: options.receipts,
            ask_permission: options.ask_permission,
            logger: options.logger,
            origin_workspace_id: options.origin_workspace_id,
            enrollment: options.enrollment,
            before_admit: options.before_admit,
            peers: options.peers,
            bridge_finish_ms: options.bridge_finish_ms.unwrap_or(BRIDGE_FINISH_MS),
            file_stall_ms: options.file_stall_ms,
            media_ms: options.media_ms,
            takes,
            listeners: Listeners::new(),
            closing: RefCell::default(),
            ending: AbortController::new(),
            closed: Promise::with_resolver().1,
            terminated: Promise::with_resolver().1,
            current: RefCell::default(),
        }
    }

    fn now(&self) -> i64 {
        self.remote.clock.now()
    }

    async fn prompt(self: &Rc<Self>, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let (profile, name) = (&self.remote.profile, &self.remote.name);
        let started = self.now();
        let ended = |reason| Ok(TurnResult::new(reason, self.now() - started));
        let Some(turn) = options.turn else {
            return Err(
                OrreryError::new(ErrorCode::NotSupported, "a delegated agent runs workflow steps only")
                    .with_details(json!({ "profile": profile })),
            );
        };
        let bound = Bound {
            deadline: started + options.timeout_ms.unwrap_or(self.agent.turn_timeout_ms),
            signal: options.signal,
        };
        if turn.follow_up > 0 {
            // The remote run already ended and delivered what it had; asking again would start a second
            // remote run for the same step. What is still missing stays missing.
            self.note(format!(
                "The remote run for this step already finished; {name} is not asked again."
            ));
            return Ok(TurnResult::new(StopReason::EndTurn, 0));
        }
        let task = DelegatedTask {
            text: match turn.task.is_empty() {
                true => text_of(input),
                false => turn.task.clone(),
            },
            sensitive: turn.sensitive,
            protected_values: turn.protected_values.clone().unwrap_or_default(),
        };
        self.check_turn(&turn, &task)?;
        let receipt = self.resolve(&turn, &task, &bound).await?;
        let Some(run_id) = receipt.remote_run_id.clone() else {
            return Err(OrreryError::plain("a delegation receipt to follow names no remote run"));
        };
        self.record_step_run(&turn, &run_id);
        if receipt.state == DelegationReceiptState::Settled {
            // This delegation's run already succeeded (an earlier attempt, or this daemon before a restart,
            // did not get to record the step): its artifacts are brought back again.
            self.note(format!(
                "The remote run {run_id} on {name} already succeeded; bringing its artifacts back."
            ));
            self.deliver(&run_id, &turn.deliverables, &bound).await?;
            return ended(StopReason::EndTurn);
        }
        let bridge = match (&receipt.collaboration, &turn.collaboration) {
            (Some(_), Some(collaboration)) => {
                let (remote, bound) = (self.remote.clone(), bound.clone());
                let within = Rc::new(move || remote.within(&bound));
                self.bridge_for(&turn, collaboration, &run_id, within, |end| end)
            }
            _ => None,
        };
        let current = Rc::new(Turn {
            id: random_uuid(),
            deadline: bound.deadline,
            cancelled: Cell::new(false),
            cancelling: RefCell::default(),
            owned: RefCell::new(HashSet::from([run_id.clone()])),
            abort: AbortController::new(),
            failure: RefCell::default(),
            answers: RefCell::default(),
            bridge,
            media: feature_enabled("remote-files").then(|| self.media_of(&run_id, bound.signal.as_ref())),
            run_id,
        });
        *self.current.borrow_mut() = Some(current.clone());
        // The parent's cancel withdraws its questions at once, not at the next poll.
        let _withdraws = bound.signal.as_ref().map(|signal| {
            let turn = current.clone();
            signal.on_abort(move |_| turn.abort.abort_default())
        });
        self.note(format!("Delegated to {name} as run {}.", current.run_id));
        let mut held = Held {
            session: self,
            turn: &turn,
            receipt,
        };
        let mut seen = self.see_through(&mut held, &current, &turn, &bound).await;
        // A turn that ended on its own cancel (a forwarded question the parent could not take).
        let cancelling = current.cancelling.borrow().clone();
        if seen.is_err()
            && let Some(cancelling) = cancelling
            && let Err(error) = held.after_cancel(cancelling.await).await
        {
            seen = Err(error);
        }
        if let Some(media) = &current.media {
            media.ended();
        }
        // Questions still being asked belong to this turn only.
        current.abort.abort_default();
        self.current.borrow_mut().take_if(|turn| Rc::ptr_eq(turn, &current));
        ended(seen?)
    }

    /// Refuses a turn this session cannot delegate, before any receipt is written: nothing is reserved, so
    /// nothing can be sent later.
    fn check_turn(&self, turn: &TurnContext, task: &DelegatedTask) -> Result<()> {
        let name = &self.remote.name;
        if task.sensitive && !self.takes.sensitive {
            let message = format!(
                "This step's task holds a value the run keeps protected, and the daemon on {name} cannot take it as a protected input (its hello does not list `sensitiveVars` and `protectedValues` in admitFields). Nothing was sent; update Orrery there."
            );
            return Err(self.refusal(DelegationRefusalReason::Protocol, message));
        }
        if turn.collaboration.is_none() {
            return Ok(());
        }
        // A step in a collaboration group goes only where it can be bridged.
        if self.peers.is_none() {
            let message = format!(
                "step {} is in a collaboration group, and this daemon has no peer service to bridge its delegated run into",
                turn.node_id
            );
            return Err(OrreryError::new(ErrorCode::PeerUnsupported, message)
                .with_details(json!({ "profile": self.remote.profile, "nodeId": turn.node_id })));
        }
        if !self.takes.bridge || self.origin_workspace_id.is_none() {
            let message = format!(
                "This step is in a collaboration group, and the daemon on {name} cannot bridge it (its hello does not list `collaboration` in admitFields with every peers.bridge method). Nothing was sent; update Orrery there, or turn peer-collaboration on there."
            );
            return Err(self.refusal(DelegationRefusalReason::Protocol, message));
        }
        Ok(())
    }

    /// Follow the admitted run to its end, record it, and bring its artifacts back.
    async fn see_through(
        self: &Rc<Self>,
        held: &mut Held<'_>,
        current: &Rc<Turn>,
        turn: &TurnContext,
        bound: &Bound,
    ) -> Result<StopReason> {
        let run_id = &current.run_id;
        let about = || json!({ "profile": self.remote.profile, "remoteRunId": run_id });
        match self.follow(current, bound).await? {
            Followed::Cancelled => {
                let cancelling = self.cancel_run(current, "cancelled by the delegating run");
                held.after_cancel(cancelling.await).await?;
                Ok(StopReason::Cancelled)
            }
            Followed::TimedOut => {
                let cancelling = self.cancel_run(current, "the delegating step timed out");
                held.after_cancel(cancelling.await).await?;
                let message = format!("the remote run {run_id} did not finish within the turn timeout");
                Err(OrreryError::new(ErrorCode::StepTimeout, message).with_details(about()))
            }
            Followed::Ended(Ended { status, error }) => {
                held.settle(status).await?;
                if let Some(media) = &current.media {
                    media.ended();
                }
                if status != DelegationReceiptOutcome::Succeeded {
                    let message = format!("the remote run {run_id} on {} {status}", self.remote.name);
                    let mut details = about();
                    details["outcome"] = json!(status);
                    if let Some(error) = error {
                        details["remoteError"] = to_value(&error);
                    }
                    return Err(OrreryError::new(ErrorCode::DelegatedRunFailed, message).with_details(details));
                }
                self.deliver(run_id, &turn.deliverables, bound).await?;
                Ok(StopReason::EndTurn)
            }
        }
    }

    fn refusal(&self, reason: DelegationRefusalReason, message: impl AsRef<str>) -> OrreryError {
        self.remote.refusal(reason, message, Json::Null)
    }

    // ------------------------------------------------------------------ updates

    fn note(&self, text: impl std::fmt::Display) {
        let summary = AgentUpdateSummary {
            text: Some(format!("{text}\n")),
            ..AgentUpdateSummary::new("agent_thought_chunk".into())
        };
        self.emit(summary, RelayedMedia::default());
    }

    fn emit(&self, summary: AgentUpdateSummary, media: RelayedMedia) {
        let chunk = ContentChunk::text(summary.text.clone().unwrap_or_default());
        self.listeners.emit(&SessionUpdateEvent {
            session_id: self.acp_session_id.clone(),
            raw: match summary.kind.as_str() {
                "agent_message_chunk" => SessionUpdate::AgentMessageChunk(chunk),
                _ => SessionUpdate::AgentThoughtChunk(chunk),
            },
            summary,
            media: media.media,
            media_omitted: media.media_omitted,
            at: self.now(),
        });
    }
}

fn text_of(input: PromptInput) -> String {
    match input {
        PromptInput::Text(text) => text,
        PromptInput::Blocks(blocks) => {
            let texts: Vec<&str> = blocks.iter().map(|block| block.as_text().unwrap_or_default()).collect();
            texts.join("\n")
        }
    }
}

struct DaemonSession(Rc<Session>);

#[async_trait(?Send)]
impl AgentSession for DaemonSession {
    fn id(&self) -> &str {
        &self.0.id
    }
    fn agent_id(&self) -> &str {
        &self.0.agent.id
    }
    fn host_id(&self) -> &str {
        &self.0.host_id
    }
    fn cwd(&self) -> &str {
        &self.0.cwd
    }
    fn acp_session_id(&self) -> &str {
        &self.0.acp_session_id
    }
    fn closed(&self) -> Promise<()> {
        self.0.closed.promise()
    }
    fn terminated(&self) -> Option<Promise<Result<()>>> {
        Some(self.0.terminated.promise())
    }

    /// The turn goes on to its end even if the caller stops waiting for it.
    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let session = self.0.clone();
        finish(async move { session.prompt(input, options).await }).await
    }

    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.0.listeners.subscribe(listener)
    }

    fn config_options(&self) -> Vec<SessionConfigOption> {
        Vec::new()
    }

    async fn set_config_option(&self, _: &str, _: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            "a delegated agent has no session options; the remote workflow chooses its agents",
        ))
    }

    async fn cancel(&self) -> Result<()> {
        let current = self.0.current.borrow().clone();
        if let Some(current) = current
            && !current.cancelled.replace(true)
        {
            self.0.cancel_run(&current, "cancelled by the delegating run").await;
        }
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        let session = &self.0;
        let begun = session.closing.borrow().clone();
        let closing = begun.unwrap_or_else(|| {
            session.ending.abort_default();
            session.remote.client.close();
            let own = session.clone();
            // The tunnel stops taking connections now, before anything the client's close wakes asks for one.
            let closing = Promise::start(async move {
                let exited = own.remote.transport.close().await;
                own.terminated.resolve(exited);
                own.closed.resolve(());
            });
            *session.closing.borrow_mut() = Some(closing.clone());
            closing
        });
        closing.await;
        Ok(())
    }
}
