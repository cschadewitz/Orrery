//! Linked daemons (#1898, protocol 2.89; incubating flag `coordinator`): the remote daemons this
//! daemon's coordinator reaches, as `coordinator.daemons.list` and the coordinator's `list_daemons`
//! tool report them.
//!
//! A linked daemon is an id in `coordinator.linkedDaemons`: a `remotes[]` entry enrolled for the
//! coordinator (`orrery remote enroll <id> --coordinator`, or Settings), whose own daemon issued this
//! workspace's coordinator a `coordinator` preset credential over the pinned ssh (#1897). It is never
//! a peer-collaboration peer, and nothing here adds authority: every read it answers is checked there
//! against that credential, by the remote's own guard.
//!
//! Each probe makes one connection and asks two things on it, in order, refusing at the first
//! check that fails and asking nothing after it:
//!
//! 1. Before ssh starts, and so before any credential is sent: the id is a configured remote that
//!    can be dialled as configured; no enrollment of it is under way; its coordinator record is on
//!    file, readable and its own; the configured route is the enrolled one; this workspace is the one
//!    it was enrolled for (`coordinator-<this workspace id>`); the daemon there has not answered as
//!    another workspace since that enrollment; the credential has not expired; and the credential the
//!    record names is on file, in its own generation file, and is that credential.
//! 2. The tunnel is pinned-only and expects the enrolled host keys, so no byte, the bearer least of
//!    all, reaches a host whose key is not the enrolled one. On one connection (so what `hello` proved
//!    holds for the call after it): `hello` must speak a protocol this daemon reaches and name the
//!    enrolled workspace, and `operator.discover` must name the same workspace and the enrolled
//!    principal, with exactly the `coordinator` preset's reads and no method beyond them
//!    (`check_coordinator_authority`, as enrollment proves it). A daemon that names another workspace
//!    is remembered as such and not dialled again until it is enrolled again.
//!
//! Reuse is bound. A probe is reused (while younger than `fresh_ms`, or while it is still running)
//! only by a list whose local checks, run first every time, find the same binding in force: the id
//! still in `coordinator.linkedDaemons`, the same `remotes[]` entry, enrollment record, workspace and
//! credential, and a credential not yet expired. When a probe ends the local checks run again, and a
//! probe whose binding is no longer the one in force is discarded, never shown; a daemon no longer
//! linked by then has no row at all. `last_heard_at` is likewise kept per binding.
//!
//! The binding is checked again on the connection too: once the tunnel is open, and before each
//! authenticated call on it, the local checks run again and must find the binding the probe was made
//! under. If they do not (the daemon was unlinked, or its route, enrollment, credential or this
//! workspace changed while the connection was being set up), the probe stops there and the
//! credential it holds is not sent.
//!
//! Fail closed. A row is `reachable` only after a probe in which every check passed; a lost
//! connection, a timeout, a refusal or an answer that does not parse makes it unreachable with no
//! tools, keeping only when it was last heard. Nothing is guessed from an earlier answer.
//!
//! Remote content is data. Of what a daemon answers, only validated ids (its target), its protocol
//! numbers and a version-shaped `orrery_version` are kept; its tools are this daemon's own registry
//! names, chosen by the methods and collections it advertises; a refusal is reported by this daemon's
//! own words and, at most, the remote's error code. No text a remote wrote reaches the model.
//!
//! Owned links (#1899, ADR 0014). A link belongs to the principal on this daemon who enrolled it, as
//! the coordinator enrollment record names them (`enrolled_by`, recorded from the enrolling call's
//! authenticated principal). Every list row, probe and session is asked for one principal (the
//! coordinator thread's owner, or the caller of `coordinator.daemons.list`), and the local checks
//! refuse, before anything is sent, a link that principal did not enroll: one another person enrolled
//! (`not-enrolled`), or one whose record names nobody, as every record written before #1899 does
//! (`enrollment-unreadable`: its owner is unverified, so it is never guessed; enrolling it again names
//! one). The owner is part of the binding, so it is checked again before every call a probe or a session
//! sends, and a link enrolled again by someone else mid-call sends nothing more.
//!
//! Routed calls (#1899). `session` is how the coordinator's gateway makes a call on a linked daemon,
//! and it never answers from a probe: every session runs the local checks now, opens its own pinned
//! connection, and asks `hello` and discovery on it with every check above (the same `ask`), before
//! the gateway may make any call on that connection. The binding is checked again before each of the
//! gateway's calls, as before the probe's own, so a call is never sent under a link, route, enrollment,
//! credential or workspace other than the one the session was opened under. Whether a call was sent
//! is tracked: a session that fails after a call was sent says so (`LinkedSessionFailure::sent`), so a
//! change can be recorded `unknown` rather than guessed. Every call is made with the coordinator
//! credential, and the daemon there authorizes it with its own guard, as any call.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexSet;
use orrery_base::{Clock, Json, JsonObject, LocalBoxFuture, OrreryError, Promise, Result, iso_from_ms, json};
use orrery_delegation::enrollment::{
    Enrollment, check_coordinator_authority, credential_id_of, enrollment_file, enrollment_in_progress,
    read_enrollment, read_issued_token, route_of, tailnet_dial,
};
use orrery_delegation::purposes::EnrollmentPurpose;
use orrery_delegation::remote::{remote_files, remote_profile};
use orrery_delegation::remote_client::{
    OneConnection, RemoteClientOptions, RemoteDaemonClient, RemoteFault, RemoteUnreachable,
};
use orrery_js::{date, json, regexp, string};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::remote_access::{RemoteTunnel, SshTunnel, SshTunnelOptions, TunnelRefusal};
use orrery_protocol::{
    CLIENT_PROTOCOL_WINDOW, ConnectionProfile, CoordinatorDaemonView, CoordinatorDaemonViewProblem,
    CoordinatorDaemonViewProblemReason, CoordinatorDaemonViewProtocol, HelloResult, LINKED_DAEMON_VERSION,
    LinkedDaemonViewLink, OPERATOR_TOOLS, OperatorDiscovery, OperatorOperation, OperatorTarget, OperatorToolAudience,
    OperatorToolEffect, daemon_relation, discovered_operations, format_protocol_version, hello_offer,
};
use orrery_schema::Parse;
use sha2::{Digest, Sha256};

use crate::gateway::within_coordinator_reads;

/// The enrollment that links a daemon.
const PURPOSE: EnrollmentPurpose = EnrollmentPurpose::Coordinator;

/// This daemon's workspace id, as the store holds it now.
pub type WorkspaceId = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<String>>>;

/// `coordinator.linkedDaemons` and the `remotes[]` in force.
#[derive(Clone, Default)]
pub struct LinkedDaemonsConfig {
    pub linked: Vec<String>,
    pub remotes: Vec<Rc<RemoteDaemonSpec>>,
}

pub type LinkedDaemonTunnelOf = Rc<dyn Fn(&RemoteDaemonSpec, &Enrollment) -> Rc<dyn RemoteTunnel>>;

#[derive(Clone)]
pub struct LinkedDaemonsOptions {
    pub config_dir: String,
    /// Read at each probe.
    pub config: Rc<dyn Fn() -> LinkedDaemonsConfig>,
    /// This daemon's workspace id: a linked daemon's credential answers for `coordinator-<it>`.
    pub workspace_id: WorkspaceId,
    /// Per-call limit on the linked daemon's answers. Default 10 s.
    pub timeout_ms: u64,
    /// A probe this young answers again, so a burst of lists makes one connection. Default 10 s.
    pub fresh_ms: i64,
    /// Test seam: the tunnel for a remote (pinned-only, expecting the enrolled keys).
    pub tunnel: Option<LinkedDaemonTunnelOf>,
    pub clock: Rc<dyn Clock>,
}

impl LinkedDaemonsOptions {
    pub fn new(
        config_dir: impl Into<String>,
        config: Rc<dyn Fn() -> LinkedDaemonsConfig>,
        workspace_id: WorkspaceId,
    ) -> Self {
        LinkedDaemonsOptions {
            config_dir: config_dir.into(),
            config,
            workspace_id,
            timeout_ms: 10_000,
            fresh_ms: 10_000,
            tunnel: None,
            clock: orrery_base::system_clock(),
        }
    }
}

/// Asked synchronously just before a call is sent: the caller's own authority as it stands then.
/// When it fails, nothing is sent and the call fails with its error.
pub type BeforeSend = Box<dyn FnOnce() -> Result<()>>;

/// The calls of a verified connection.
#[async_trait(?Send)]
pub trait LinkedSessionCalls {
    /// One call on this connection with the coordinator credential. The binding is checked again
    /// first; when it changed nothing is sent and this fails with a [`LinkedSessionFailure`] with
    /// `sent: false`. Fails with a [`RemoteFault`] when the daemon answered with a refusal and with
    /// [`RemoteUnreachable`] when it did not answer (the call may have been made).
    ///
    /// `before_send` is asked after every other check, synchronously, with nothing awaited between
    /// it and the send.
    async fn call(&self, method: &str, params: Json, before_send: Option<BeforeSend>) -> Result<Json>;

    /// The start requests this connection carries; `None` but for an app relay's (#1903).
    fn starts(&self) -> Option<&dyn LinkedStarts> {
        None
    }
}

/// A start request an app relay carries: for this thread and action, of the approved
/// `start_workflow` command, which is checked against the request's schema before it is sent.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedStart {
    pub thread: String,
    pub action: String,
    pub target: OperatorTarget,
    pub command: Json,
}

/// An app relay's only (#1903): ask the person, in the app, to start a workflow on that computer
/// (`COORDINATOR_RELAY_START`). A dialled link has none: its credential is read-only and nothing asks
/// a person there.
#[async_trait(?Send)]
pub trait LinkedStarts {
    /// Answers the app's `CoordinatorRelayStartAnswer` unparsed; fails as `call` does.
    async fn start(&self, request: LinkedStart) -> Result<Json>;
}

/// A verified connection to one linked daemon (#1899): what `hello` and discovery said on it, after
/// every check, and `call` for the gateway's calls on that same connection. Only valid inside the
/// `session` callback.
#[derive(Clone)]
pub struct LinkedDaemonSession {
    pub id: String,
    /// This daemon's name for it: `remotes[].name`, or its id.
    pub name: String,
    /// The store it serves, from its discovery on this connection.
    pub target: OperatorTarget,
    /// Its methods, from `hello` on this connection.
    pub methods: Vec<String>,
    /// What the coordinator credential may do there, from discovery on this connection.
    pub discovery: OperatorDiscovery,
    /// The coordinator's read tools it offers now ([`linked_daemon_tools`]).
    pub tools: Vec<String>,
    pub calls: Rc<dyn LinkedSessionCalls>,
}

/// Why a linked daemon could not be used.
pub type LinkedDaemonProblem = CoordinatorDaemonViewProblemReason;

/// A routed call (#1899) that did not get an answer it could use: refused before anything was sent
/// (`sent: false`), or lost after a call was sent on the session (`sent: true`: the remote may have
/// acted on it). The message is this daemon's own words. `last_heard_at` is when the daemon last
/// answered every check under the binding in force, when it ever has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedSessionFailure {
    pub reason: LinkedDaemonProblem,
    pub message: String,
    pub sent: bool,
    pub last_heard_at: Option<String>,
}

impl LinkedSessionFailure {
    /// Refused before anything was sent.
    pub(crate) fn unsent(reason: LinkedDaemonProblem, message: impl Into<String>) -> OrreryError {
        OrreryError::foreign(LinkedSessionFailure {
            reason,
            message: message.into(),
            sent: false,
            last_heard_at: None,
        })
    }
}

impl fmt::Display for LinkedSessionFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LinkedSessionFailure {}

/// What the session callback failed with, carried through `ask` untouched.
#[derive(Clone, Debug)]
pub(crate) struct InSession(pub OrreryError);

impl fmt::Display for InSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("in session")
    }
}

impl std::error::Error for InSession {}

/// A refusal or failure, in this daemon's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub reason: LinkedDaemonProblem,
    pub message: String,
}

impl Refused {
    pub fn error(reason: LinkedDaemonProblem, message: impl Into<String>) -> OrreryError {
        OrreryError::foreign(Refused {
            reason,
            message: message.into(),
        })
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

pub(crate) fn clip(text: &str, max: isize) -> String {
    string::slice(text, 0, Some(max))
}

pub(crate) fn problem(reason: LinkedDaemonProblem, message: &str) -> CoordinatorDaemonViewProblem {
    CoordinatorDaemonViewProblem {
        reason,
        message: clip(message, 500),
    }
}

/// What one probe found.
#[derive(Clone)]
struct Probe {
    at: i64,
    reachable: bool,
    target: Option<OperatorTarget>,
    protocol: Option<CoordinatorDaemonViewProtocol>,
    orrery_version: Option<String>,
    tools: Vec<String>,
    credential_expires_at: Option<String>,
    problem: Option<CoordinatorDaemonViewProblem>,
}

/// A remote's error code, only when it is code-shaped.
fn code_of(fault: &RemoteFault) -> &str {
    if regexp!("^[A-Z_]{1,64}$").test(&fault.code) {
        &fault.code
    } else {
        "an error"
    }
}

/// Who a linked daemon is expected to be, and as whom it reads the coordinator credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedDaemon {
    pub workspace_id: String,
    pub principal_id: String,
}

/// What `hello` and discovery proved.
#[derive(Clone)]
pub struct Handshake {
    pub hello: HelloResult,
    pub discovery: OperatorDiscovery,
}

/// `hello`, then discovery, on one connection (`call`), each checked before anything more is asked: a
/// protocol this daemon reaches, the expected workspace (else `other_workspace`'s refusal), the
/// expected principal, and exactly the `coordinator` preset's reads (`check_coordinator_authority`).
/// Fails with [`Refused`] in this daemon's words. Shared by dialled links and the app relay (#1903).
pub async fn coordinator_handshake(
    id: &str,
    call: impl AsyncFn(&str, Json) -> Result<Json>,
    expected: &ExpectedDaemon,
    other_workspace: impl Fn() -> OrreryError,
) -> Result<Handshake> {
    let mut offer = JsonObject::new();
    offer.insert("client".to_owned(), "orrery-daemon/coordinator".into());
    if let Json::Object(versions) = json::to_value(&hello_offer(&CLIENT_PROTOCOL_WINDOW)) {
        offer.extend(versions);
    }
    let Ok(hello) = HelloResult::parse(&call("hello", Json::Object(offer)).await?) else {
        return Err(Refused::error(
            LinkedDaemonProblem::Protocol,
            format!("The daemon on {id} did not answer hello as an Orrery daemon does."),
        ));
    };
    if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() {
        return Err(Refused::error(
            LinkedDaemonProblem::Protocol,
            format!(
                "The daemon on {id} speaks protocol {}, which this daemon cannot reach.",
                format_protocol_version(&hello.protocol)
            ),
        ));
    }
    if hello.identity.as_ref().map(|identity| &identity.workspace_id) != Some(&expected.workspace_id) {
        return Err(other_workspace());
    }
    let Ok(discovery) = OperatorDiscovery::parse(&call("operator.discover", json!({})).await?) else {
        return Err(Refused::error(
            LinkedDaemonProblem::Protocol,
            format!("The daemon on {id} did not answer discovery as an Orrery daemon does."),
        ));
    };
    if discovery.target.workspace_id != expected.workspace_id {
        return Err(other_workspace());
    }
    if discovery.principal_id != expected.principal_id {
        return Err(Refused::error(
            LinkedDaemonProblem::AuthorityChanged,
            format!(
                "The daemon on {id} reads the coordinator credential as another principal. Nothing more was asked."
            ),
        ));
    }
    if let Some(problem) = check_coordinator_authority(&hello, &discovery, &expected.principal_id) {
        return Err(Refused::error(
            LinkedDaemonProblem::AuthorityChanged,
            format!(
                "The coordinator credential for {id} is not exactly the coordinator preset there now: {problem}. Nothing more was asked."
            ),
        ));
    }
    Ok(Handshake { hello, discovery })
}

/// What a failed exchange with a linked daemon means, in this daemon's words: a [`Refused`], or
/// `error` itself.
pub fn link_failure(id: &str, error: OrreryError) -> OrreryError {
    if error.downcast_ref::<Refused>().is_some() {
        return error;
    }
    if let Some(fault) = error.downcast_ref::<RemoteFault>() {
        let code = code_of(fault);
        return if fault.code.starts_with("AUTH_") {
            Refused::error(
                LinkedDaemonProblem::Refused,
                format!(
                    "The daemon on {id} refused the coordinator credential ({code}). Enroll it again for the coordinator."
                ),
            )
        } else if fault.code == "PROTOCOL_METHOD" || fault.code == "NOT_SUPPORTED" {
            Refused::error(
                LinkedDaemonProblem::Protocol,
                format!("The daemon on {id} does not answer what the coordinator reads ({code})."),
            )
        } else {
            Refused::error(
                LinkedDaemonProblem::Unreachable,
                format!("The daemon on {id} answered {code}."),
            )
        };
    }
    if error.downcast_ref::<RemoteUnreachable>().is_some() {
        return Refused::error(
            LinkedDaemonProblem::Unreachable,
            format!("The connection to {id} was lost or timed out; nothing it said is used."),
        );
    }
    error
}

/// Registry reads a linked daemon never offers the coordinator: the keyed-command lookup (#474,
/// held feature/mobile-companion), and the agent-designed view reads (#1974). Command receipts reach a
/// linked coordinator only once that access is reviewed for linked daemons; the operator and mobile
/// receipt paths are unchanged.
const LINKED_UNOFFERED_TOOLS: &[&str] = &[
    "get_command_status",
    // Agent-designed views (#1974): views on a linked daemon are not built, so none of their reads
    // is offered there, whatever that daemon's credential may read.
    "get_ui_catalog",
    "validate_ui_view",
    "list_ui_views",
    "get_ui_view",
    "get_ui_feedback",
];

/// The coordinator's read tools a linked daemon offers: those whose method its `hello.methods` lists
/// and this credential's discovery permits, whose collection it serves, and whose grants are within
/// the coordinator's reads as this release defines them. Never `list_daemons`: a linked daemon cannot
/// lead the coordinator to a third one, and never a tool in `LINKED_UNOFFERED_TOOLS`.
pub fn linked_daemon_tools(methods: Option<&[String]>, discovery: &OperatorDiscovery) -> Vec<String> {
    let listed = methods.unwrap_or_default();
    let permitted = discovered_operations(discovery);
    let names = |list: &[String], method: &str| list.iter().any(|name| name == method);
    OPERATOR_TOOLS
        .iter()
        .filter(|tool| {
            tool.effect == OperatorToolEffect::Read
                && matches!(
                    tool.audience,
                    OperatorToolAudience::All | OperatorToolAudience::Coordinator
                )
                && tool.operation != OperatorOperation::Daemons
                && !LINKED_UNOFFERED_TOOLS.contains(&tool.name)
                && within_coordinator_reads(tool)
                && names(listed, tool.method())
                && names(permitted, tool.method())
                && tool
                    .collection
                    .is_none_or(|collection| names(&discovery.collections, collection.as_str()))
        })
        .map(|tool| tool.name.to_owned())
        .collect()
}

/// Everything a probe was made under, as checked locally just before it: the `remotes[]` entry (so
/// its route), the coordinator enrollment record (route, host keys, workspace, principal, credential
/// id, enrollment time, credential file and expiry), this workspace's id and a fingerprint of the
/// credential on file. A probe answers only for the binding it was made under.
fn binding_of(remote: &RemoteDaemonSpec, record: &Enrollment, workspace_id: &str, token: &str) -> String {
    json::stringify(&json!({
        "remote": remote,
        "record": record,
        "workspaceId": workspace_id,
        "credential": hex::encode(Sha256::digest(token)),
    }))
}

/// The local checks passed: what a probe is made with, and the binding it answers for.
struct Checked {
    /// The principal the checks were made for: the link's verified owner.
    owner: String,
    remote: Rc<RemoteDaemonSpec>,
    record: Enrollment,
    token: String,
    profile: ConnectionProfile,
    binding: String,
}

/// What the local checks find now.
enum Current {
    /// `coordinator.linkedDaemons` no longer names the id.
    Unlinked,
    /// The refusal to show instead.
    Refused(Probe),
    Checked(Rc<Checked>),
}

/// What `hello` and discovery proved on a routed call's connection.
struct Verified {
    protocol: CoordinatorDaemonViewProtocol,
    discovery: OperatorDiscovery,
    methods: Vec<String>,
    tools: Vec<String>,
}

struct Links {
    options: LinkedDaemonsOptions,
    /// Each daemon's last probe, with the binding it was made under: reused only under that binding.
    probes: RefCell<HashMap<String, (String, Probe)>>,
    /// When each daemon last answered every check, under which binding: shown only under that one.
    heard: RefCell<HashMap<String, (String, i64)>>,
    /// The probe running for each daemon, and its binding: shared only by a list under that binding.
    in_flight: RefCell<HashMap<String, Rc<Running>>>,
    /// Enrollments whose daemon answered as another workspace: `<id>` to the enrollment's credential
    /// id and time. Not dialled again while the record is that one.
    other_workspace: RefCell<HashMap<String, String>>,
    runs: Cell<u64>,
}

struct Running {
    /// Which run this is, so one that ended never takes out a later one.
    serial: u64,
    binding: String,
    probe: Promise<Probe>,
}

/// The linked daemons. Clones are the same ones.
#[derive(Clone)]
pub struct LinkedDaemons(Rc<Links>);

impl LinkedDaemons {
    pub fn new(options: LinkedDaemonsOptions) -> Self {
        LinkedDaemons(Rc::new(Links {
            options,
            probes: RefCell::default(),
            heard: RefCell::default(),
            in_flight: RefCell::default(),
            other_workspace: RefCell::default(),
            runs: Cell::default(),
        }))
    }

    /// Every configured linked daemon, as `owner` may use it: probed now (or within `fresh_ms`), in
    /// configuration order. A link `owner` did not enroll (or whose owner is unverified) is refused
    /// locally and never probed for them. An id no longer in `coordinator.linkedDaemons` when its row
    /// is decided has no row.
    pub async fn list(&self, owner: &str) -> Vec<CoordinatorDaemonView> {
        let rows: Vec<_> = self
            .ids()
            .into_iter()
            .map(|id| {
                let (links, owner) = (self.0.clone(), owner.to_owned());
                Promise::spawn(async move { links.row(&id, &owner).await })
            })
            .collect();
        let mut found = Vec::new();
        for row in rows {
            found.extend(row.await);
        }
        found
    }

    /// The ids `coordinator.linkedDaemons` names now, each once, in configuration order.
    pub fn ids(&self) -> Vec<String> {
        let linked: IndexSet<String> = (self.0.options.config)().linked.into_iter().collect();
        linked.into_iter().collect()
    }

    /// Who may use the link to `id` (#1899), as its coordinator enrollment record says now: the
    /// principal who enrolled it, or `None` when no record names one (none on file, unreadable, or
    /// written before link owners were recorded). Synchronous and read-only; it sends nothing.
    /// `session` and `list` check the same again, with every other local check, before anything is
    /// sent.
    pub fn enrolled_by(&self, id: &str) -> Option<String> {
        let record = read_enrollment(&enrollment_file(&self.0.options.config_dir, id, PURPOSE), PURPOSE).ok()??;
        (record.profile == id).then_some(record.enrolled_by)?
    }

    /// A routed call's connection (#1899): the local checks now, then a pinned connection of its own
    /// on which `hello` and discovery pass every check, then `work` with that connection. Never a
    /// probe's answer, fresh or running: what the gateway acts on was checked on the connection it
    /// uses. Fails with [`LinkedSessionFailure`] when the daemon is not linked, is refused or cannot
    /// be reached, or when the connection is lost (`sent` says whether one of `work`'s calls had been
    /// sent); fails as `work` did otherwise (a [`RemoteFault`] its call got, say).
    pub async fn session<T>(
        &self,
        id: &str,
        owner: &str,
        work: impl AsyncFnOnce(LinkedDaemonSession) -> Result<T>,
    ) -> Result<T> {
        let links = &self.0;
        let checked = match links.current(id, owner).await {
            Current::Unlinked => {
                return Err(LinkedSessionFailure::unsent(
                    LinkedDaemonProblem::NotConfigured,
                    format!("coordinator.linkedDaemons does not name {id}."),
                ));
            }
            Current::Refused(probe) => {
                let CoordinatorDaemonViewProblem { reason, message } = probe
                    .problem
                    .unwrap_or_else(|| problem(LinkedDaemonProblem::Unreachable, ""));
                return Err(LinkedSessionFailure::unsent(reason, message));
            }
            Current::Checked(checked) => checked,
        };
        let sent = Rc::new(Cell::new(false));
        let asked = links
            .ask(&checked, async |found, connection| {
                // Every check passed on this connection: heard now, under this binding.
                links.hear(id, &checked.binding, links.now());
                let Verified {
                    discovery,
                    methods,
                    tools,
                    ..
                } = found;
                work(LinkedDaemonSession {
                    id: id.to_owned(),
                    name: clip(checked.remote.name.as_deref().unwrap_or(id), 200),
                    target: discovery.target.clone(),
                    methods,
                    discovery,
                    tools,
                    calls: Rc::new(DialledCalls {
                        connection,
                        sent: sent.clone(),
                    }),
                })
                .await
            })
            .await;
        asked.map_err(|error| {
            let heard = || links.heard_at(id, &checked.binding).map(iso_from_ms);
            if error.downcast_ref::<LinkedSessionFailure>().is_some() {
                error
            } else if let Some(refused) = error.downcast_ref::<Refused>() {
                OrreryError::foreign(LinkedSessionFailure {
                    reason: refused.reason,
                    message: clip(&refused.message, 500),
                    sent: sent.get(),
                    last_heard_at: heard(),
                })
            } else if error.downcast_ref::<RemoteUnreachable>().is_some() && !sent.get() {
                OrreryError::foreign(LinkedSessionFailure {
                    reason: LinkedDaemonProblem::Unreachable,
                    message: format!(
                        "The connection to {id} was lost or timed out before the call was sent; nothing was sent."
                    ),
                    sent: false,
                    last_heard_at: heard(),
                })
            } else {
                error
            }
        })
    }
}

/// The calls of a routed session on its dialled, verified connection.
struct DialledCalls {
    connection: Rc<Connection>,
    sent: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl LinkedSessionCalls for DialledCalls {
    async fn call(&self, method: &str, params: Json, before_send: Option<BeforeSend>) -> Result<Json> {
        // The binding is checked before it sends; past it, the call is on the wire.
        self.connection.bound().await?;
        if let Some(before_send) = before_send {
            before_send()?;
        }
        self.sent.set(true);
        self.connection.one.call(method, params).await
    }
}

/// One pinned connection, made under `checked`.
struct Connection {
    links: Rc<Links>,
    checked: Rc<Checked>,
    one: OneConnection,
}

impl Connection {
    /// Refuses unless the binding the connection was made under is still in force.
    async fn bound(&self) -> Result<()> {
        self.links.still_bound(&self.checked).await
    }
}

impl Links {
    fn now(&self) -> i64 {
        self.options.clock.now()
    }

    fn hear(&self, id: &str, binding: &str, at: i64) {
        self.heard.borrow_mut().insert(id.to_owned(), (binding.to_owned(), at));
    }

    /// When the daemon last answered every check under `binding`, if it ever has.
    fn heard_at(&self, id: &str, binding: &str) -> Option<i64> {
        self.heard
            .borrow()
            .get(id)
            .filter(|(under, _)| under == binding)
            .map(|(_, at)| *at)
    }

    /// Whether `coordinator.linkedDaemons` names the id now.
    fn is_linked(&self, id: &str) -> bool {
        (self.options.config)().linked.iter().any(|linked| linked == id)
    }

    /// The id's `remotes[]` entry as configured now.
    fn remote_of(&self, id: &str) -> Option<Rc<RemoteDaemonSpec>> {
        (self.options.config)()
            .remotes
            .into_iter()
            .find(|remote| remote.id == id)
    }

    fn view(
        &self,
        id: &str,
        remote: Option<&RemoteDaemonSpec>,
        probe: Probe,
        binding: Option<&str>,
    ) -> CoordinatorDaemonView {
        let name = remote.and_then(|remote| remote.name.as_deref()).unwrap_or(id);
        CoordinatorDaemonView {
            id: id.to_owned(),
            name: clip(name, 200),
            link: LinkedDaemonViewLink::Dial,
            reachable: probe.reachable,
            last_heard_at: binding.and_then(|binding| self.heard_at(id, binding)).map(iso_from_ms),
            checked_at: Some(iso_from_ms(probe.at)),
            target: probe.target,
            protocol: probe.protocol,
            orrery_version: probe.orrery_version,
            credential_expires_at: probe.credential_expires_at,
            tools: if probe.reachable { probe.tools } else { Vec::new() },
            problem: probe.problem,
        }
    }

    /// A probe that went no further than the local checks.
    fn refusal(&self, reason: LinkedDaemonProblem, message: &str, expiry: Option<String>) -> Probe {
        Probe {
            at: self.now(),
            reachable: false,
            target: None,
            protocol: None,
            orrery_version: None,
            tools: Vec::new(),
            credential_expires_at: expiry.filter(|expiry| !expiry.is_empty()),
            problem: Some(problem(reason, message)),
        }
    }

    /// The local checks, now: the binding in force, the refusal to show instead, or `Unlinked` when
    /// `coordinator.linkedDaemons` no longer names the id (it has no row then).
    async fn current(&self, id: &str, owner: &str) -> Current {
        if !self.is_linked(id) {
            return Current::Unlinked;
        }
        let remote = self.remote_of(id);
        match self.check_locally(id, remote, owner).await {
            Ok(checked) => Current::Checked(Rc::new(checked)),
            Err(error) => Current::Refused(match error.downcast_ref::<Refused>() {
                Some(refused) => self.refusal(refused.reason, &refused.message, None),
                None => self.refusal(
                    LinkedDaemonProblem::Unreachable,
                    &format!("Linked daemon {id} could not be read."),
                    None,
                ),
            }),
        }
    }

    /// One row. The local checks run first, every time, so a probe is only ever reused (fresh, or
    /// already running) under the binding they find in force now, and never once its credential has
    /// expired. When a probe ends, the checks run again: a probe whose binding is no longer the one in
    /// force is discarded, never shown, and one probe is made under the new binding; should that one
    /// be overtaken too, the row is unreachable and says so. A daemon unlinked meanwhile has no row.
    async fn row(self: &Rc<Self>, id: &str, owner: &str) -> Option<CoordinatorDaemonView> {
        let mut attempt = 0;
        loop {
            let checked = match self.current(id, owner).await {
                Current::Unlinked => return None,
                Current::Refused(probe) => return Some(self.view(id, self.remote_of(id).as_deref(), probe, None)),
                Current::Checked(checked) => checked,
            };
            let binding = &checked.binding;
            let last = self.probes.borrow().get(id).cloned();
            if let Some((under, probe)) = last
                && under == *binding
                && self.fresh(&probe, &checked.record)
            {
                return Some(self.view(id, Some(&checked.remote), probe, Some(binding)));
            }
            let probe = self.probe(id, &checked).await;
            let after = match self.current(id, owner).await {
                Current::Unlinked => return None,
                Current::Refused(probe) => return Some(self.view(id, self.remote_of(id).as_deref(), probe, None)),
                Current::Checked(after) => after,
            };
            if after.binding == *binding {
                return Some(self.view(id, Some(&after.remote), probe, Some(binding)));
            }
            if attempt >= 1 {
                let overtaken = self.refusal(
                    LinkedDaemonProblem::Unreachable,
                    &format!(
                        "The configuration, enrollment or credential of {id} changed while it was being read; nothing it said is used."
                    ),
                    after.record.expires_at.clone(),
                );
                return Some(self.view(id, Some(&after.remote), overtaken, Some(&after.binding)));
            }
            attempt += 1;
        }
    }

    /// A probe is reused while it is younger than `fresh_ms` and its credential has not expired.
    fn fresh(&self, probe: &Probe, record: &Enrollment) -> bool {
        let now = self.now();
        if now - probe.at >= self.options.fresh_ms {
            return false;
        }
        record
            .expires_at
            .as_deref()
            .is_none_or(|expiry| date::parse(expiry).is_some_and(|expiry| expiry > now))
    }

    /// The probe running under this binding, or a new one; a probe under another binding is not shared.
    fn probe(self: &Rc<Self>, id: &str, checked: &Rc<Checked>) -> Promise<Probe> {
        if let Some(running) = self.in_flight.borrow().get(id)
            && running.binding == checked.binding
        {
            return running.probe.clone();
        }
        let serial = self.runs.get();
        self.runs.set(serial + 1);
        let (links, owned_id, under) = (self.clone(), id.to_owned(), checked.clone());
        let probe = Promise::spawn(async move {
            let probe = links.run(&owned_id, &under).await;
            links
                .probes
                .borrow_mut()
                .insert(owned_id.clone(), (under.binding.clone(), probe.clone()));
            if probe.reachable {
                links.hear(&owned_id, &under.binding, probe.at);
            }
            let mut in_flight = links.in_flight.borrow_mut();
            if in_flight.get(&owned_id).is_some_and(|running| running.serial == serial) {
                in_flight.remove(&owned_id);
            }
            drop(in_flight);
            probe
        });
        let running = Rc::new(Running {
            serial,
            binding: checked.binding.clone(),
            probe: probe.clone(),
        });
        self.in_flight.borrow_mut().insert(id.to_owned(), running);
        probe
    }

    async fn run(self: &Rc<Self>, id: &str, checked: &Rc<Checked>) -> Probe {
        let expiry = checked.record.expires_at.clone();
        match self.ask(checked, async |found, _| Ok(found)).await {
            Ok(found) => {
                let version = found.discovery.orrery_version;
                Probe {
                    at: self.now(),
                    reachable: true,
                    target: Some(found.discovery.target),
                    protocol: Some(found.protocol),
                    orrery_version: LINKED_DAEMON_VERSION.test(&version).then_some(version),
                    tools: found.tools,
                    credential_expires_at: expiry.filter(|expiry| !expiry.is_empty()),
                    problem: None,
                }
            }
            Err(error) => match error.downcast_ref::<Refused>() {
                Some(refused) => self.refusal(refused.reason, &refused.message, expiry),
                None => self.refusal(
                    LinkedDaemonProblem::Unreachable,
                    &format!("Linked daemon {id} could not be read."),
                    expiry,
                ),
            },
        }
    }

    /// Every check that needs nothing from the network: refused here, nothing is sent anywhere.
    async fn check_locally(&self, id: &str, remote: Option<Rc<RemoteDaemonSpec>>, owner: &str) -> Result<Checked> {
        use LinkedDaemonProblem as Problem;
        let enroll =
            format!("Run `orrery remote enroll {id} --coordinator`, or enroll it for the coordinator in Settings.");
        let refuse = |reason, message: String| Err(Refused::error(reason, message));
        let Some(remote) = remote else {
            return refuse(
                Problem::NotConfigured,
                format!("coordinator.linkedDaemons names {id}, which remotes[] no longer has."),
            );
        };
        let profile = match remote_profile(&remote) {
            Ok(profile) => profile,
            Err(error) if error.is_orrery() => return refuse(Problem::ProfileInvalid, error.message().to_owned()),
            Err(_) => {
                return refuse(
                    Problem::ProfileInvalid,
                    format!("remotes[{id}] cannot be dialled as configured."),
                );
            }
        };
        let file = enrollment_file(&self.options.config_dir, id, PURPOSE);
        // The remote's one enrollment lock stands beside its delegation record, whatever the purpose.
        let locked = enrollment_file(&self.options.config_dir, id, EnrollmentPurpose::Delegation);
        if enrollment_in_progress(&locked) {
            return refuse(
                Problem::NotEnrolled,
                format!("Remote {id} is being enrolled for the coordinator now; nothing was sent."),
            );
        }
        let Ok(record) = read_enrollment(&file, PURPOSE) else {
            return refuse(
                Problem::EnrollmentUnreadable,
                format!("The coordinator enrollment of remote {id} cannot be read. {enroll}"),
            );
        };
        let Some(record) = record else {
            return refuse(
                Problem::NotEnrolled,
                format!("Remote {id} is not enrolled for the coordinator. {enroll}"),
            );
        };
        if record.profile != id {
            return refuse(
                Problem::EnrollmentUnreadable,
                format!("The coordinator enrollment on file for {id} is another remote's. {enroll}"),
            );
        }
        // The link's owner (#1899, ADR 0014): only threads of the person who enrolled it may use it. A
        // record that names nobody has no verified owner and is used by no one; it is never guessed.
        let Some(enrolled_by) = &record.enrolled_by else {
            return refuse(
                Problem::EnrollmentUnreadable,
                format!(
                    "The coordinator enrollment of remote {id} does not record who enrolled it, so no coordinator thread may use it. Nothing was sent. {enroll}"
                ),
            );
        };
        if enrolled_by != owner {
            return refuse(
                Problem::NotEnrolled,
                format!(
                    "Remote {id} was enrolled for the coordinator by another person; only that person's coordinator threads may use it. Nothing was sent."
                ),
            );
        }
        if route_of(&profile) != record.route {
            return refuse(
                Problem::RouteChanged,
                format!(
                    "Remote {id} is configured to a different address, port, jump host or server than it was enrolled over. Nothing was sent. {enroll}"
                ),
            );
        }
        let Ok(workspace_id) = (self.options.workspace_id)().await else {
            return refuse(
                Problem::WorkspaceChanged,
                format!("This workspace's id cannot be read, so nothing was sent to {id}."),
            );
        };
        if record.principal_id != format!("coordinator-{workspace_id}") {
            return refuse(
                Problem::WorkspaceChanged,
                format!(
                    "Remote {id} was enrolled for another workspace's coordinator ({}). Nothing was sent. {enroll}",
                    record.principal_id
                ),
            );
        }
        if self.other_workspace.borrow().get(id) == Some(&enrollment_mark(&record)) {
            return refuse(
                Problem::WorkspaceChanged,
                format!(
                    "The daemon on {id} answered as a workspace other than the enrolled one, so it is not contacted again. {enroll}"
                ),
            );
        }
        if let Some(expires_at) = &record.expires_at
            && date::parse(expires_at).is_some_and(|end| end <= self.now())
        {
            return refuse(
                Problem::CredentialExpired,
                format!("The coordinator credential for {id} expired at {expires_at}. Nothing was sent. {enroll}"),
            );
        }
        let token = read_issued_token(&file, &record).filter(|token| credential_id_of(token) == record.credential_id);
        let Some(token) = token else {
            return refuse(
                Problem::CredentialMissing,
                format!(
                    "The coordinator credential enrolled for {id} is not on file as enrolled. Nothing was sent. {enroll}"
                ),
            );
        };
        Ok(Checked {
            owner: owner.to_owned(),
            binding: binding_of(&remote, &record, &workspace_id, &token),
            remote,
            record,
            token,
            profile,
        })
    }

    /// Refuses unless the local checks, run now for the same principal, find the daemon still linked
    /// under this binding (which holds the record, so the link's owner).
    async fn still_bound(&self, checked: &Checked) -> Result<()> {
        let id = &checked.remote.id;
        match self.current(id, &checked.owner).await {
            Current::Checked(now) if now.binding == checked.binding => Ok(()),
            _ => Err(Refused::error(
                LinkedDaemonProblem::Unreachable,
                format!(
                    "The link, configuration, enrollment or credential of {id} changed while it was being reached; the credential was not sent."
                ),
            )),
        }
    }

    /// On one pinned connection: `hello`, then discovery, each checked before anything more is asked,
    /// then `work`. Once the tunnel is open, and before each call (so before the credential is sent),
    /// the binding the probe was made under must still be in force; if not, nothing is sent.
    async fn ask<T>(
        self: &Rc<Self>,
        checked: &Rc<Checked>,
        work: impl AsyncFnOnce(Verified, Rc<Connection>) -> Result<T>,
    ) -> Result<T> {
        let tunnel = match &self.options.tunnel {
            Some(tunnel) => tunnel(&checked.remote, &checked.record),
            None => self.pinned_tunnel(checked),
        };
        let streams = tunnel.clone();
        let client = RemoteDaemonClient::new(RemoteClientOptions {
            connect: Rc::new(move || streams.connect()),
            token: checked.token.clone(),
            timeout_ms: Some(self.options.timeout_ms),
        });
        let asked = self.ask_through(checked, &tunnel, &client, work).await;
        client.close();
        tunnel.close().await;
        asked.map_err(|error| match error.downcast_ref::<InSession>() {
            Some(InSession(inner)) => inner.clone(),
            None => link_failure(&checked.remote.id, error),
        })
    }

    /// A tunnel that connects only to a host whose keys are the enrolled ones.
    fn pinned_tunnel(&self, checked: &Checked) -> Rc<dyn RemoteTunnel> {
        let files = remote_files(&self.options.config_dir, &checked.remote);
        let mut options = SshTunnelOptions::new(checked.profile.clone(), files.known_hosts_file);
        options.pinned_only = true;
        options.expect_keys = Some(checked.record.keys.clone());
        tailnet_dial(&mut options);
        Rc::new(SshTunnel::new(options))
    }

    async fn ask_through<T>(
        self: &Rc<Self>,
        checked: &Rc<Checked>,
        tunnel: &Rc<dyn RemoteTunnel>,
        client: &RemoteDaemonClient,
        work: impl AsyncFnOnce(Verified, Rc<Connection>) -> Result<T>,
    ) -> Result<T> {
        let (id, record) = (&checked.remote.id, &checked.record);
        if let Err(error) = tunnel.open().await {
            let refusal = error.downcast_ref::<TunnelRefusal>();
            let code = refusal.map_or_else(String::new, |refusal| format!(" ({})", refusal.0.as_str()));
            return Err(Refused::error(
                LinkedDaemonProblem::Unreachable,
                format!("SSH to {id} failed{code}; nothing was sent."),
            ));
        }
        self.still_bound(checked).await?;
        let connection = Rc::new(Connection {
            links: self.clone(),
            checked: checked.clone(),
            one: client.one_connection(),
        });
        let expected = ExpectedDaemon {
            workspace_id: record.workspace_id.clone(),
            principal_id: record.principal_id.clone(),
        };
        let call = async |method: &str, params: Json| {
            connection.bound().await?;
            connection.one.call(method, params).await
        };
        let Handshake { hello, discovery } =
            coordinator_handshake(id, call, &expected, || self.changed_workspace(id, record)).await?;
        let found = Verified {
            protocol: CoordinatorDaemonViewProtocol {
                major: hello.protocol.major,
                minor: hello.protocol.minor,
            },
            tools: linked_daemon_tools(hello.methods.as_deref(), &discovery),
            methods: hello.methods.unwrap_or_default(),
            discovery,
        };
        // A routed call's own calls are on this verified connection: the binding is asked again before
        // each one.
        work(found, connection).await.map_err(|error| {
            if error.downcast_ref::<Refused>().is_some() {
                error
            } else {
                OrreryError::foreign(InSession(error))
            }
        })
    }

    /// The daemon there is another workspace: refused now, and not dialled again under this enrollment.
    fn changed_workspace(&self, id: &str, record: &Enrollment) -> OrreryError {
        self.other_workspace
            .borrow_mut()
            .insert(id.to_owned(), enrollment_mark(record));
        Refused::error(
            LinkedDaemonProblem::WorkspaceChanged,
            format!(
                "The daemon on {id} did not name the workspace it was enrolled as. Nothing more was asked, and it is not contacted again until it is enrolled again for the coordinator."
            ),
        )
    }
}

/// The enrollment a daemon answered as another workspace under.
fn enrollment_mark(record: &Enrollment) -> String {
    format!("{}@{}", record.credential_id, record.enrolled_at)
}
