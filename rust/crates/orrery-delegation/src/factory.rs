//! The session factory that opens `type: orrery-daemon` agents on their remote daemon (#883). What
//! each session asked the remote to run is recorded in `receipts`; what a parent run left there when it ended
//! is settled by the daemon itself (`cleanup`). From packages/daemon/src/delegation/index.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{
    AbortSignal, ErrorCode, Json, LocalBoxFuture, OrreryError, Result, finish, json, silent_logger, system_clock,
};
use orrery_codex::codex_app_server::{CodexAppServerBoundary, codex_app_server_refused};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::peers::PeerService;
use orrery_guards::codex_exec_gate_session::{GatelessStart, codex_exec_gate_refused};
use orrery_guards::native_tool_hook_session::{HooklessOpen, native_tool_hook_refused};
use orrery_js::regexp;
use orrery_model::{AgentSpec, AgentType, RemoteDaemonSpec};
use orrery_protocol::remote_access::{
    Connection, ConnectionProfile, RemoteTunnel, SshTunnel, TunnelRefusal, TunnelRefusalCode, TunnelState,
};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use tokio::time::{Instant, sleep};

use crate::capacity::RemoteCapacity;
use crate::cleanup::DelegationActivity;
use crate::daemon_session::{
    DelegationRefusalReason as Reason, DelegationTransport, EnrollmentGate, OpenDaemonSession, delegation_refusal,
    open_daemon_session,
};
use crate::enrollment::{Enrollment, credential_id_of, enrollment_in_progress, read_enrollment, route_of};
use crate::links::enrolled_tunnel;
use crate::purposes::DEFAULT_PURPOSE;
use crate::receipts::DelegationReceipts;
use crate::remote::{
    RemoteFiles, delegation_binding, enrolled, enrolled_credential_file, read_remote_credential, remote_files,
    remote_profile,
};
use crate::remote_reach::{ReachOptions, ReadyRemote};

/// How often a session open looks whether an enrollment of its remote has finished.
const ENROLLMENT_POLL: Duration = Duration::from_millis(250);
const ENROLLMENT_WAIT_MS: u64 = 120_000;

/// A tunnel refusal that no retry gets past: a person has to change something first.
fn permanent(code: TunnelRefusalCode) -> bool {
    matches!(
        code,
        TunnelRefusalCode::SshMissing
            | TunnelRefusalCode::HostKeyChanged
            | TunnelRefusalCode::HostKeyMissing
            | TunnelRefusalCode::PinWriteFailed
            | TunnelRefusalCode::AuthFailed
    )
}

struct TunnelTransport {
    tunnel: Rc<dyn RemoteTunnel>,
    /// The tunnel was refused for good, which stays so whatever its state says later.
    refused: Cell<bool>,
}

/// An SSH tunnel as the session's transport.
pub fn tunnel_transport(tunnel: Rc<dyn RemoteTunnel>) -> Rc<dyn DelegationTransport> {
    Rc::new(TunnelTransport {
        tunnel,
        refused: Cell::new(false),
    })
}

#[async_trait(?Send)]
impl DelegationTransport for TunnelTransport {
    fn connect(&self) -> Result<Box<dyn Connection>> {
        self.tunnel.connect().inspect_err(|error| {
            if error.downcast_ref().is_some_and(|TunnelRefusal(code)| permanent(*code)) {
                self.refused.set(true);
            }
        })
    }

    fn failed(&self) -> Option<Reason> {
        if matches!(self.tunnel.state(), TunnelState::Failed { refusal } if permanent(refusal)) {
            self.refused.set(true);
        }
        self.refused.get().then_some(Reason::Tunnel)
    }

    async fn close(&self) -> Result<()> {
        self.tunnel.close().await;
        Ok(())
    }
}

/// Makes the tunnel for a profile.
pub type MakeTunnel = Rc<dyn Fn(&ConnectionProfile, &RemoteFiles, &Enrollment) -> Rc<dyn RemoteTunnel>>;

pub struct DelegationOptions {
    /// The config's remotes, read at each open so an applied config edit takes effect.
    pub remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
    pub config_dir: String,
    /// Where delegation receipts are kept: the store's `delegations/`.
    pub receipts_dir: String,
    /// Test seam: the tunnel for a profile (always pinned-only, expecting the enrolled keys).
    pub tunnel: Option<MakeTunnel>,
    /// Test seam: how often a running remote run is read.
    pub poll_ms: Option<i64>,
    /// How long a session open waits for an enrollment of its remote to finish. Default 2 min.
    pub enrollment_wait_ms: Option<u64>,
    /// This daemon's workspace id, stated as each delegated run's origin (#883).
    pub workspace_id: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<String>>>>,
    /// Told each remote's session cap at every open (#884), for the engine's slot queue.
    pub capacity: Option<Rc<RemoteCapacity>>,
    /// Told when a remote became reachable or unreachable, or refused a delegated step (#1947): the
    /// daemon's `remote.changed` lifecycle record. Fixed codes and ids only ([`RemoteChange`]). Its failure
    /// is its own: the session open goes on as it was.
    pub on_remote_changed: Option<Rc<dyn Fn(RemoteChange) -> Result<()>>>,
    /// This daemon's peer service (#376; experimental `peer-collaboration`), read at each open: a delegated
    /// step in a collaboration group bridges its remote run's participants into it.
    pub peers: Option<Rc<dyn Fn() -> Option<Rc<dyn PeerService>>>>,
    /// Told of each session opened (#2606): the clean-up leaves its parent run's work alone until it ends.
    pub activity: Option<Rc<DelegationActivity>>,
}

impl DelegationOptions {
    pub fn new(
        remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
        config_dir: impl Into<String>,
        receipts_dir: impl Into<String>,
    ) -> Self {
        DelegationOptions {
            remotes,
            config_dir: config_dir.into(),
            receipts_dir: receipts_dir.into(),
            tunnel: None,
            poll_ms: None,
            enrollment_wait_ms: None,
            workspace_id: None,
            capacity: None,
            on_remote_changed: None,
            peers: None,
            activity: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteState {
    Reachable,
    Unreachable,
    Refused,
}

impl RemoteState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reachable => "reachable",
            Self::Unreachable => "unreachable",
            Self::Refused => "refused",
        }
    }
}

/// A remote's state as a session open found it (#1947): `Reachable` once a session opened, `Unreachable`
/// when it could not be reached, `Refused` when a step was refused. Reachability is told only when it
/// changes; a refusal every time, with the run it refused. `reason_code` is Orrery's own fixed code (a
/// `DelegationRefusalReason`, a tunnel refusal code or `transport`), never a message, an address or anything
/// the remote said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteChange {
    pub remote_id: String,
    pub state: RemoteState,
    pub reason_code: Option<String>,
    /// The parent run whose step was refused; only with `Refused`.
    pub run_id: Option<String>,
}

/// What a failed session open says about its remote, or nothing (a cancel, a fault of this daemon's).
pub fn remote_change_of(remote_id: &str, error: &OrreryError, run_id: Option<&str>) -> Option<RemoteChange> {
    let code = |name: &str, fallback: &str| {
        let told = error.detail(name).and_then(Json::as_str);
        let fixed = told.filter(|told| regexp!("^[a-z][a-z0-9-]{0,63}$").test(told));
        Some(fixed.unwrap_or(fallback).to_owned())
    };
    let (state, reason_code, run_id) = if error.is(ErrorCode::DelegationRefused) {
        (RemoteState::Refused, code("reason", "refused"), run_id)
    } else if error.is(ErrorCode::AgentTransport) {
        (RemoteState::Unreachable, code("tunnel", "transport"), None)
    } else {
        return None;
    };
    Some(RemoteChange {
        remote_id: remote_id.to_owned(),
        state,
        reason_code,
        run_id: run_id.map(str::to_owned),
    })
}

/// The remote an earlier attempt of a delegation went to (#1237), from its receipt, for the engine's
/// `delegated_member`: a pool step that has one goes back there. A receipt that cannot be read is an error, as
/// everywhere else: never guess where a delegation went.
pub fn receipt_member(receipts_dir: &str) -> impl Fn(&str, &str) -> Result<Option<String>> + 'static {
    let receipts = DelegationReceipts::new(receipts_dir);
    move |run_id, delegation_id| Ok(receipts.read(run_id, delegation_id)?.map(|receipt| receipt.profile))
}

/// Wraps a session factory so `type: orrery-daemon` agents open a session on their remote daemon and every
/// other agent goes to `base` unchanged.
pub fn delegating_session_factory(base: Rc<dyn SessionFactory>, options: DelegationOptions) -> Rc<dyn SessionFactory> {
    Rc::new(DelegatingSessions {
        base,
        remotes: Rc::new(RemoteSessions {
            receipts: DelegationReceipts::new(&options.receipts_dir),
            options: Rc::new(options),
            reachable: RefCell::default(),
        }),
    })
}

struct DelegatingSessions {
    base: Rc<dyn SessionFactory>,
    remotes: Rc<RemoteSessions>,
}

struct RemoteSessions {
    receipts: DelegationReceipts,
    options: Rc<DelegationOptions>,
    /// Each remote's reachability as last told, so only a change is told again.
    reachable: RefCell<HashMap<String, RemoteState>>,
}

impl RemoteSessions {
    fn tell(&self, change: RemoteChange) {
        let Some(listener) = &self.options.on_remote_changed else {
            return;
        };
        if change.state != RemoteState::Refused {
            let told = self
                .reachable
                .borrow_mut()
                .insert(change.remote_id.clone(), change.state);
            if told == Some(change.state) {
                return;
            }
        }
        let _ = listener(change);
    }

    /// Opens a session, and tells what that said about its remote.
    async fn open(
        self: Rc<Self>,
        options: OpenSessionOptions,
        origin: Option<SessionOrigin>,
    ) -> Result<Rc<dyn AgentSession>> {
        let remote = match options.agent.pool {
            None => options.agent.profile.clone(),
            Some(_) => None,
        };
        let run_id = origin.as_ref().map(|origin| origin.run_id.clone());
        let opened = open_remote(self.receipts.clone(), self.options.clone(), options, origin).await;
        let change = remote.and_then(|remote_id| match &opened {
            Ok(_) => Some(RemoteChange {
                remote_id,
                state: RemoteState::Reachable,
                reason_code: None,
                run_id: None,
            }),
            Err(error) => remote_change_of(&remote_id, error, run_id.as_deref()),
        });
        if let Some(change) = change {
            self.tell(change);
        }
        opened
    }
}

#[async_trait(?Send)]
impl SessionFactory for DelegatingSessions {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        if options.agent.r#type != AgentType::OrreryDaemon {
            return self.base.open(options, origin).await;
        }
        finish(self.remotes.clone().open(options, origin)).await
    }
}

/// The delegation enrollment a session's binding was made from.
struct BoundEnrollment {
    file: String,
    profile: ConnectionProfile,
    agent: AgentSpec,
    /// The binding's digest of the enrollment.
    enrollment: String,
}

impl EnrollmentGate for BoundEnrollment {
    fn in_progress(&self) -> bool {
        enrollment_in_progress(&self.file)
    }

    fn current(&self) -> bool {
        matches!(
            read_enrollment(&self.file, DEFAULT_PURPOSE),
            Ok(Some(now)) if delegation_binding(&now, &self.profile, &self.agent, "-").enrollment == self.enrollment
        )
    }
}

/// A connection to an enrolled remote.
pub(crate) struct Connected {
    pub enrollment: Enrollment,
    pub token: String,
    pub tunnel: Rc<dyn RemoteTunnel>,
}

/// A remote's enrollment and the credential that was enrolled, checked before ssh starts. A refusal says what a
/// person has to do.
fn enrolled_remote(
    remote: &RemoteDaemonSpec,
    profile: &ConnectionProfile,
    files: &RemoteFiles,
) -> Result<(Enrollment, String)> {
    let id = &remote.id;
    let refuse = |reason, message: String| delegation_refusal(id, reason, message, json!({}));
    // The record first: it names the credential generation (an issued one's own file), so a re-enrollment
    // that has not committed yet never changes what this session sends.
    let enrollment = enrolled(remote, files)?;
    let token = read_remote_credential(remote, &enrolled_credential_file(files, &enrollment))?;
    // The bearer goes only where enrollment proved it belongs: this route, these keys, this credential. Each
    // is checked before ssh starts.
    if route_of(profile) != enrollment.route {
        let message = format!(
            "Remote {id} is configured to a different address, port or jump host than it was enrolled over. Nothing was sent. Run `orrery remote enroll {id}` to enroll the new route."
        );
        return Err(refuse(Reason::NotEnrolled, message));
    }
    if credential_id_of(&token) != enrollment.credential_id {
        let message = format!(
            "The credential for remote {id} is not the one it was enrolled with. Run `orrery remote enroll {id}` to enroll it."
        );
        return Err(refuse(Reason::NotEnrolled, message));
    }
    Ok((enrollment, token))
}

/// The tunnel to an enrolled remote: only its enrolled host keys are taken.
fn remote_tunnel(
    make: Option<&MakeTunnel>,
    profile: &ConnectionProfile,
    files: &RemoteFiles,
    enrollment: &Enrollment,
) -> Rc<dyn RemoteTunnel> {
    match make {
        Some(make) => make(profile, files, enrollment),
        None => Rc::new(SshTunnel::new(enrolled_tunnel(
            profile,
            &files.known_hosts_file,
            enrollment,
        ))),
    }
}

/// How `delegated_workspaces` reaches a delegated step's remote (#2543), with a session's own checks. `tunnel`
/// is a test seam, as in [`DelegationOptions`].
pub fn remote_reach(
    remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
    config_dir: impl Into<String>,
    tunnel: Option<MakeTunnel>,
) -> ReachOptions {
    let config_dir = config_dir.into();
    ReachOptions {
        remotes,
        ready: Rc::new(move |remote| {
            let profile = remote_profile(remote)?;
            let files = remote_files(&config_dir, remote);
            let (enrollment, token) = enrolled_remote(remote, &profile, &files)?;
            let tunnel = remote_tunnel(tunnel.as_ref(), &profile, &files, &enrollment);
            Ok(ReadyRemote {
                token,
                transport: tunnel_transport(tunnel.clone()),
                tunnel,
                workspace_id: enrollment.workspace_id,
                principal_id: enrollment.principal_id,
            })
        }),
    }
}

/// Connect to an enrolled remote: its record, the credential it names and a tunnel over its pinned keys.
/// Refuses before ssh starts when any of them is not what enrollment proved. `stop` gives up a tunnel
/// that is still being opened.
pub(crate) async fn connect_enrolled(
    remote: &RemoteDaemonSpec,
    profile: &ConnectionProfile,
    files: &RemoteFiles,
    tunnel: Option<&MakeTunnel>,
    stop: Option<&AbortSignal>,
) -> Result<Connected> {
    let id = &remote.id;
    let (enrollment, token) = enrolled_remote(remote, profile, files)?;
    let tunnel = remote_tunnel(tunnel, profile, files, &enrollment);
    let opened = match stop {
        Some(stop) => (stop.race(tunnel.open()).await).unwrap_or_else(|_| Err(OrreryError::plain("stopped"))),
        None => tunnel.open().await,
    };
    if let Err(error) = opened {
        tunnel.close().await;
        return Err(tunnel_not_opened(id, &error));
    }
    Ok(Connected {
        enrollment,
        token,
        tunnel,
    })
}

/// Opens one delegated session: the remote's profile, enrollment, credential, tunnel and session.
async fn open_remote(
    receipts: DelegationReceipts,
    options: Rc<DelegationOptions>,
    open: OpenSessionOptions,
    origin: Option<SessionOrigin>,
) -> Result<Rc<dyn AgentSession>> {
    let agent = open.agent;
    // Config refuses this combination; a spec built another way is refused before any dispatch.
    let refused = native_tool_hook_refused(&agent, HooklessOpen::RemoteDelegation)
        .or_else(|| codex_exec_gate_refused(&agent, GatelessStart::RemoteDelegation))
        .or_else(|| codex_app_server_refused(&agent, CodexAppServerBoundary::RemoteDelegation, None));
    if let Some(refused) = refused {
        return Err(refused);
    }
    if let Some(pool) = &agent.pool {
        // The engine opens a pool agent's session with the member its slot was granted on as `profile`
        // (#1237). A spec that still names its pool chose no member: never guess one.
        let message = format!(
            "Agent {} reached the delegating session with pool {pool} and no chosen member. Nothing was sent.",
            agent.id
        );
        return Err(delegation_refusal(pool, Reason::ProfileInvalid, message, json!({})));
    }
    let id = agent.profile.clone().unwrap_or_default();
    let refuse = |reason, message: String| delegation_refusal(&id, reason, message, json!({}));
    let run_id = origin.as_ref().map(|origin| origin.run_id.clone());
    let (generation_id, bound_remotes, picked) = match origin {
        Some(origin) => (
            origin.generation_id,
            origin.remotes,
            origin.pool.map(|_| origin.check_pick),
        ),
        None => (None, None, None),
    };
    // The remotes of the generation the parent run is bound to, not of whichever is current.
    let remotes = bound_remotes.unwrap_or_else(|| (options.remotes)());
    let Some(remote) = remotes.into_iter().find(|remote| remote.id == id) else {
        return Err(refuse(
            Reason::ProfileInvalid,
            format!("no remotes[] entry has id {id}"),
        ));
    };
    let profile = remote_profile(&remote)?;
    let files = remote_files(&options.config_dir, &remote);
    // An enrollment under way may replace the record: wait for it, so this session binds the generation it
    // leaves active.
    let wait = Duration::from_millis(options.enrollment_wait_ms.unwrap_or(ENROLLMENT_WAIT_MS));
    let since = Instant::now();
    while enrollment_in_progress(&files.enrollment_file) {
        if since.elapsed() > wait {
            let message = format!(
                "Remote {id} is being enrolled and that has not finished. Nothing was sent. If none is running, remove {}.lock.",
                files.enrollment_file
            );
            return Err(refuse(Reason::EnrollmentInProgress, message));
        }
        sleep(ENROLLMENT_POLL).await;
    }
    let connected = connect_enrolled(&remote, &profile, &files, options.tunnel.as_ref(), None).await?;
    let Connected {
        enrollment,
        token,
        tunnel,
    } = connected;
    // A workspace id that cannot be read leaves the origin out; the run is still delegated.
    let origin_workspace_id = match &options.workspace_id {
        Some(workspace_id) => workspace_id().await.ok().filter(|id| !id.is_empty()),
        None => None,
    };
    let generation_id = generation_id.as_deref().unwrap_or("unversioned");
    let binding = delegation_binding(&enrollment, &profile, &agent, generation_id);
    let gate = BoundEnrollment {
        file: files.enrollment_file,
        profile: profile.clone(),
        agent: agent.clone(),
        enrollment: binding.enrollment.clone(),
    };
    let remote_id = id.clone();
    let session = open_daemon_session(OpenDaemonSession {
        require_workflow: picked.is_some(),
        before_admit: picked.flatten(),
        agent,
        host: open.host,
        cwd: open.cwd,
        remote_name: profile.name,
        transport: tunnel_transport(tunnel),
        token,
        binding,
        receipts,
        // What a judge said of the call is this daemon's, and a remote's question carries none.
        ask_permission: open
            .ask_permission
            .map(|ask| Rc::new(move |request, invocation, _| ask(request, invocation, None)) as _),
        logger: open.logger.unwrap_or_else(silent_logger),
        clock: open.clock.unwrap_or_else(system_clock),
        poll_ms: options.poll_ms.filter(|ms| *ms != 0),
        call_timeout_ms: None,
        file_stall_ms: None,
        media_ms: None,
        origin_workspace_id,
        enrollment: Some(Rc::new(gate)),
        on_capacity: options.capacity.clone().map(|capacity| {
            let id = id.clone();
            Rc::new(move |max| capacity.learn(&id, max)) as _
        }),
        peers: options.peers.as_ref().and_then(|peers| peers()),
        bridge_finish_ms: None,
        profile: id,
    })
    .await?;
    if let Some(activity) = &options.activity {
        activity.opened(&remote_id, run_id, &session);
    }
    Ok(session)
}

/// Why ssh did not open the tunnel to a remote: refused for good, or worth another try.
fn tunnel_not_opened(id: &str, error: &OrreryError) -> OrreryError {
    let refusal = error.downcast_ref().map(|TunnelRefusal(code)| *code);
    let code = refusal.unwrap_or(TunnelRefusalCode::SshFailed);
    if permanent(code) {
        let message = format!("SSH to remote {id} was refused: {}", error.message());
        return delegation_refusal(id, Reason::Tunnel, message, json!({ "tunnel": code.as_str() }));
    }
    let message = format!("SSH to remote {id} failed: {}", error.message());
    OrreryError::new(ErrorCode::AgentTransport, message).with_details(json!({ "profile": id, "tunnel": code.as_str() }))
}
