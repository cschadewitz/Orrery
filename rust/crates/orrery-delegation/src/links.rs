//! An enrolled link to another daemon, for a purpose (#2011): what a reader on this daemon needs before it
//! may send that remote the purpose's credential, and the checks made on every connection before the
//! credential is sent and before anything is read. From packages/daemon/src/delegation/links.ts.
//!
//! Delegation sessions make these same checks inline (the delegating session factory). This is the
//! purpose-generic form, for a reader that is not a delegation: the dashboard hub reading a member
//! (#2012), and the coordinator's linked daemons (#1898). Neither builds its own.
//!
//! [`enrolled_link`] runs entirely before any connection. It refuses, with nothing sent, a remote that is
//! not enrolled for the purpose, whose record cannot be read or is another remote's, whose configured
//! route is no longer the enrolled one, whose credential on file is not the enrolled one, or whose
//! credential has expired. [`link_tunnel`] then opens ssh only to the pinned hosts and only with the
//! enrolled keys. So the credential goes nowhere but the machine that was enrolled.
//!
//! [`linked_daemon`] is the only way from a link to a call that carries the credential, and it makes two
//! checks on every connection, in this order:
//!
//! 1. **The workspace, before the credential is sent.** The pinned host key says which machine answered,
//!    not which workspace the daemon on its port serves. So the first request on the connection carries no
//!    credential: it asks the daemon to prove that it is the enrolled workspace and holds the enrolled
//!    credential's record (`orrery_auth::link_proof`). A daemon that serves another workspace, that does
//!    not hold the record, or that cannot answer the proof (an earlier release, or one without the flag) is
//!    refused there. The credential was not sent to it and never is on that connection.
//! 2. **The authority, before any read.** `verify_linked_daemon` is the first credentialed exchange: the
//!    daemon must speak a protocol this one reads, name the enrolled workspace (`operator.discover`, and
//!    `hello.identity` when it gives one), answer for the enrolled principal, and grant the credential what
//!    the purpose may hold and no more: for the dashboard, nothing but reads, as enrollment checked. A
//!    credential widened on the member after enrollment is refused on the next connection, before anything
//!    is read with it.
//!
//! Each `scope-changed` refusal says in `details.changed` what changed: `workspace` or `principal`
//! (another daemon answers on the link) or `authority` (the member widened the credential), so a reader can
//! tell a different daemon from a different grant without reading the message.
//!
//! A link does not hand out its credential: [`EnrolledLink`] shows no token, and the calls of a
//! [`LinkedDaemon`] exist only once both checks have passed on its connection.

use std::fmt;

use orrery_auth::link_proof::LinkProofOutcome;
use orrery_base::{Json, OrreryError, Result, json, node_path};
use orrery_core::features::{feature_enabled, feature_turn_on};
use orrery_js::{date, regexp, string};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::remote_access::{ConnectionProfile, SshTunnel, SshTunnelOptions};
use orrery_protocol::{
    CLIENT_PROTOCOL_WINDOW, HelloResult, OperatorDiscovery, daemon_relation, format_protocol_version,
};
use orrery_schema::Parse;
use orrery_sys::fs::sync as fs;
use orrery_sys::os::PLATFORM;

use crate::daemon_session::{DelegationRefusalReason as Reason, delegation_refusal};
use crate::enrollment::{
    Enrollment, credential_id_of, enrollment_file, enrollment_in_progress, hello_params, read_enrollment, route_of,
    tailnet_dial,
};
use crate::purposes::{DEFAULT_PURPOSE, EnrollmentPurpose, PurposeProof, purpose_flag_off, purpose_spec};
use crate::remote_client::{
    CallOptions, ConnectionAsk, OneConnection, RemoteClientOptions, RemoteDaemonClient, RemoteFault, StreamConnect,
};

/// A remote's files for one purpose. The pins and the lock are the remote's, shared.
#[derive(Clone, Debug)]
pub struct PurposeFiles {
    pub known_hosts_file: String,
    /// The purpose's own record.
    pub enrollment_file: String,
    /// The delegation record's path, whose `.lock` is the remote's one enrollment lock.
    pub lock_base: String,
}

pub fn purpose_files(config_dir: &str, remote_id: &str, purpose: EnrollmentPurpose) -> PurposeFiles {
    let known_hosts = format!("{remote_id}.known_hosts");
    PurposeFiles {
        known_hosts_file: node_path::resolve(&[config_dir, "auth", "remotes", &known_hosts]),
        enrollment_file: enrollment_file(config_dir, remote_id, purpose),
        lock_base: enrollment_file(config_dir, remote_id, DEFAULT_PURPOSE),
    }
}

/// Made only by [`enrolled_link`].
#[derive(Clone)]
pub struct EnrolledLink {
    pub purpose: EnrollmentPurpose,
    pub remote: RemoteDaemonSpec,
    pub profile: ConnectionProfile,
    pub files: PurposeFiles,
    pub enrollment: Enrollment,
    /// The enrolled credential. Private, so a reader cannot send it anywhere itself: only
    /// [`linked_daemon`] reads it, and only onto a connection whose daemon proved it is the enrolled
    /// workspace. Never logged.
    credential: String,
}

impl fmt::Debug for EnrolledLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrolledLink")
            .field("purpose", &self.purpose)
            .field("remote", &self.remote.id)
            .field("enrollment", &self.enrollment)
            .finish_non_exhaustive()
    }
}

/// A remote and a purpose, for messages about enrolling it.
#[derive(Clone, Copy)]
struct Link<'a> {
    id: &'a str,
    purpose: EnrollmentPurpose,
}

impl Link<'_> {
    fn how_to_enroll(self) -> String {
        if self.purpose == DEFAULT_PURPOSE {
            format!("orrery remote enroll {}", self.id)
        } else {
            format!("orrery remote enroll {} --{}", self.id, self.purpose)
        }
    }

    fn refuse(self, reason: Reason, message: impl AsRef<str>) -> OrreryError {
        self.refuse_with(reason, message, json!({}))
    }

    fn refuse_with(self, reason: Reason, message: impl AsRef<str>, more: Json) -> OrreryError {
        let mut details = json!({});
        if self.purpose != DEFAULT_PURPOSE {
            details["purpose"] = json!(self.purpose);
        }
        if let (Some(details), Json::Object(more)) = (details.as_object_mut(), more) {
            details.extend(more);
        }
        delegation_refusal(self.id, reason, message, details)
    }
}

impl EnrolledLink {
    fn named(&self) -> Link<'_> {
        Link {
            id: &self.remote.id,
            purpose: self.purpose,
        }
    }
}

/// The link to `remote` for `purpose`, or a refusal (`DELEGATION_REFUSED`) saying how to enroll it. Reads
/// only this daemon's own files: nothing is connected to and nothing is sent. `profile` is the remote's
/// connection profile, resolved by the caller so a remote the configuration cannot dial is refused there.
/// `now` is in milliseconds.
pub fn enrolled_link(
    config_dir: &str,
    remote: &RemoteDaemonSpec,
    profile: ConnectionProfile,
    purpose: EnrollmentPurpose,
    now: i64,
) -> Result<EnrolledLink> {
    let id = &remote.id;
    let noun = purpose_spec(purpose).noun;
    let named = Link { id, purpose };
    let how = named.how_to_enroll();
    // A purpose behind a flag is not read with the flag off, whatever is on file.
    if let Some(off) = purpose_flag_off(purpose, feature_enabled) {
        let needs = feature_turn_on(off);
        let message = format!("Reading remote {id} for {noun} needs {needs}. Nothing was sent.");
        return Err(named.refuse(Reason::NotEnrolled, message));
    }
    let files = purpose_files(config_dir, id, purpose);
    // An enrollment under way may replace the record or the pins: the caller reads again later.
    if enrollment_in_progress(&files.lock_base) {
        let message = format!(
            "Remote {id} is being enrolled ({}.lock). Nothing was sent; try again when it has finished.",
            files.lock_base
        );
        return Err(named.refuse(Reason::EnrollmentInProgress, message));
    }
    let enrollment = read_enrollment(&files.enrollment_file, purpose).map_err(|_| {
        let message = format!(
            "The enrollment record of remote {id} for {noun} ({}) cannot be read. Nothing was sent. Run `{how}` again.",
            files.enrollment_file
        );
        named.refuse(Reason::NotEnrolled, message)
    })?;
    let Some(enrollment) = enrollment.filter(|enrollment| enrollment.profile == *id) else {
        let message = format!(
            "Remote {id} is not enrolled for {noun}, so this daemon does not send it a credential. Run `{how}` once."
        );
        return Err(named.refuse(Reason::NotEnrolled, message));
    };
    if route_of(&profile) != enrollment.route {
        let message = format!(
            "Remote {id} is configured to a different address, port or jump host than it was enrolled over for {noun}. Nothing was sent. Run `{how}` to enroll the new route."
        );
        return Err(named.refuse(Reason::NotEnrolled, message));
    }
    if let Some(expires_at) = &enrollment.expires_at
        && date::parse(expires_at).is_none_or(|expires| expires <= now)
    {
        let message = format!(
            "The credential remote {id} issued for {noun} expired on {expires_at}. Nothing was sent. Run `{how}` to renew it."
        );
        return Err(named.refuse_with(Reason::CredentialMissing, message, json!({ "expired": true })));
    }
    // Every purpose but delegation holds only a credential its own enrollment issued, in the generation
    // file its record names. Delegation's may also be at the configured path, which its own session reads;
    // a reader of the delegation purpose through here takes the issued one.
    let missing = |detail: &str| {
        let message =
            format!("No usable credential for {noun} on remote {id} ({detail}). Nothing was sent. Run `{how}` again.");
        named.refuse(Reason::CredentialMissing, message)
    };
    let token_file = enrollment
        .token_file
        .as_ref()
        .ok_or_else(|| missing("its enrollment names no credential file"))?;
    let token_file = node_path::resolve(&[node_path::dirname(&files.enrollment_file), token_file]);
    let token = private_text(&token_file).map_err(missing)?;
    let token = string::trim(&token);
    if !is_orrery_token(token) {
        return Err(missing("it does not hold an Orrery token"));
    }
    if credential_id_of(token) != enrollment.credential_id {
        let message = format!(
            "The credential on file for {noun} on remote {id} is not the one it was enrolled with. Nothing was sent. Run `{how}` again."
        );
        return Err(named.refuse(Reason::NotEnrolled, message));
    }
    Ok(EnrolledLink {
        purpose,
        remote: remote.clone(),
        credential: token.to_owned(),
        profile,
        files,
        enrollment,
    })
}

/// A credential file's text, or why it is not usable.
pub(crate) fn private_text(file: &str) -> std::result::Result<String, &'static str> {
    let unreadable = "the file cannot be read";
    if PLATFORM != "win32" && fs::stat(file).map_err(|_| unreadable)?.mode & 0o077 != 0 {
        return Err("the file is readable by other users");
    }
    fs::read_text(file).map_err(|_| unreadable)
}

pub(crate) fn is_orrery_token(text: &str) -> bool {
    regexp!(r"^orca1\.[A-Za-z0-9_-]{12}\.[A-Za-z0-9_-]{43}$").test(text)
}

/// The tunnel a link's credential travels through: ssh only to hosts already pinned, and only while they
/// present the keys the enrollment recorded. The caller opens and closes it.
pub fn link_tunnel(link: &EnrolledLink) -> SshTunnel {
    SshTunnel::new(enrolled_tunnel(
        &link.profile,
        &link.files.known_hosts_file,
        &link.enrollment,
    ))
}

/// A tunnel that trusts nothing but the enrollment's pins and keys.
pub(crate) fn enrolled_tunnel(
    profile: &ConnectionProfile,
    known_hosts_file: &str,
    enrollment: &Enrollment,
) -> SshTunnelOptions {
    let mut options = SshTunnelOptions::new(profile.clone(), known_hosts_file.to_owned());
    options.pinned_only = true;
    options.expect_keys = Some(enrollment.keys.clone());
    tailnet_dial(&mut options);
    options
}

/// The first request on a connection to a linked daemon, and the only one before the credential: the
/// daemon must prove, without being sent the credential, that it is the enrolled workspace and holds the
/// enrolled credential's record. On a refusal the caller sends nothing else on the connection.
async fn confirm_linked_workspace(ask: ConnectionAsk<'_>, link: &EnrolledLink) -> Result<()> {
    let named = link.named();
    let id = named.id;
    let spec = purpose_spec(link.purpose);
    let noun = spec.noun;
    let outcome = ask.link_proof(&link.credential, &link.enrollment.workspace_id).await?;
    match outcome {
        LinkProofOutcome::Proven => Ok(()),
        LinkProofOutcome::Unanswered { status: 429 } => {
            let message = format!(
                "The daemon on {id} is answering no more workspace proofs for now (HTTP 429), so this daemon cannot yet tell it is the workspace enrolled for {noun}. The credential was not sent and nothing was read. Try again shortly."
            );
            Err(named.refuse_with(Reason::WorkspaceUnconfirmed, message, json!({ "status": 429 })))
        }
        LinkProofOutcome::Unanswered { status } => {
            let message = format!(
                "The daemon on {id} did not answer the workspace proof (HTTP {status}), so this daemon cannot tell it is the workspace enrolled for {noun}. The credential was not sent and nothing was read. Its Orrery may be older than this one, or run without the '{}' flag.",
                spec.flag.unwrap_or("daemon-dashboard")
            );
            Err(named.refuse_with(Reason::WorkspaceUnconfirmed, message, json!({ "status": status })))
        }
        LinkProofOutcome::Mismatch => {
            let message = format!(
                "The daemon on {id} did not prove it is the workspace enrolled for {noun}: it serves another workspace now, or does not hold the credential that was enrolled. The credential was not sent and nothing was read. If the change is intended, run `{}` again.",
                named.how_to_enroll()
            );
            Err(named.refuse_with(Reason::ScopeChanged, message, json!({ "changed": "workspace" })))
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LinkCheckOptions {
    /// This daemon's name in the remote's session list. `None` is `orrery-daemon/link`.
    pub client: Option<String>,
    /// The workflows the credential must be scoped to, for a purpose whose credentials are (delegation).
    /// Given, an issued credential must be scoped to exactly these; `None`, it is held to what the purpose
    /// needs at least.
    pub workflows: Option<Vec<String>>,
    /// The limit of each call. `None` is the client's own.
    pub timeout_ms: Option<u64>,
}

/// The first credentialed exchange on a connection to a linked daemon, before anything is read from it: the
/// daemon must speak a protocol this one reads, name the enrolled workspace (in its discovery, and in its
/// `hello` when that names one), answer for the enrolled principal, and grant the credential what the
/// purpose may hold and no more (`PurposeSpec::authority`, the check enrollment made). That last check is
/// made here on every connection, not only at enrollment: what the member grants the credential can change
/// after it was enrolled. The calls are one connection's, so what this proves holds for the reads that
/// follow on it. A refusal here means nothing else is asked of that daemon.
async fn verify_linked_daemon(
    connection: &OneConnection,
    link: &EnrolledLink,
    options: &LinkCheckOptions,
) -> Result<(HelloResult, OperatorDiscovery)> {
    let named = link.named();
    let id = named.id;
    let spec = purpose_spec(link.purpose);
    let noun = spec.noun;
    let how = named.how_to_enroll();
    let ask = async |method, params| {
        connection.call(method, params).await.map_err(|error| {
            // The remote refusing the bearer is an answer about the credential: revoked or expired there.
            match RemoteFault::of(&error).filter(|fault| fault.code.starts_with("AUTH_")) {
                Some(fault) => {
                    let message = format!(
                        "The daemon on {id} refused this daemon's credential for {noun} ({}). Run `{how}` to enroll again.",
                        fault.code
                    );
                    named.refuse(Reason::Auth, message)
                }
                None => error,
            }
        })
    };
    let changed = |what: &str| {
        let message = format!(
            "The daemon on {id} now names a different {what} than when it was enrolled for {noun}: this is not the daemon that was enrolled. Nothing was read from it. If the change is intended, run `{how}` again."
        );
        named.refuse_with(Reason::ScopeChanged, message, json!({ "changed": what }))
    };
    let client = options.client.as_deref().unwrap_or("orrery-daemon/link");
    let hello = HelloResult::parse(&ask("hello", hello_params(client)).await?)?;
    if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() {
        let speaks = format_protocol_version(&hello.protocol);
        let message = format!(
            "The daemon on {id} speaks protocol {speaks}, which this daemon cannot read. Update Orrery on one of them so both speak the same major version."
        );
        return Err(named.refuse_with(Reason::Protocol, message, json!({ "remoteProtocol": speaks })));
    }
    let enrolled = &link.enrollment;
    let identity = hello.identity.as_ref();
    if identity.is_some_and(|identity| identity.workspace_id != enrolled.workspace_id) {
        return Err(changed("workspace"));
    }
    let discovery = OperatorDiscovery::parse(&ask("operator.discover", json!({})).await?)?;
    if discovery.target.workspace_id != enrolled.workspace_id {
        return Err(changed("workspace"));
    }
    if discovery.principal_id != enrolled.principal_id {
        return Err(changed("principal"));
    }
    // What the credential may do there now, by the purpose's own rule. An issued credential is held to
    // exactly what enrollment asked for; one a person saved (delegation only), or a scoped one whose
    // workflows the caller did not name, to what the purpose needs at least.
    let exact = enrolled.issued && !(spec.scoped_to_workflows && options.workflows.is_none());
    let problem = (spec.authority)(&PurposeProof {
        hello: &hello,
        discovery: &discovery,
        workflows: options.workflows.as_deref().unwrap_or_default(),
        issued_to: exact.then_some(&enrolled.principal_id),
    });
    if let Some(problem) = problem {
        let message = format!(
            "The credential remote {id} issued for {noun} is no longer what {noun} may hold: {problem}. Nothing was read with it. Run `{how}` to have the remote issue a new one."
        );
        return Err(named.refuse_with(Reason::ScopeChanged, message, json!({ "changed": "authority" })));
    }
    Ok((hello, discovery))
}

/// A linked daemon that proved itself, on one connection. Dropping it closes the connection.
pub struct LinkedDaemon {
    pub hello: HelloResult,
    pub discovery: OperatorDiscovery,
    connection: OneConnection,
}

impl LinkedDaemon {
    /// A call with the link's credential, on the connection the daemon proved itself on. It fails without
    /// sending anything once that connection is gone, so both checks are about the daemon every read
    /// reaches.
    pub async fn call(&self, method: &str, params: Json) -> Result<Json> {
        self.connection.call(method, params).await
    }

    pub async fn call_with(&self, method: &str, params: Json, options: CallOptions) -> Result<Json> {
        self.connection.call_with(method, params, options).await
    }
}

/// The linked daemon, for calls that carry the link's credential, on one connection (`connect`, a stream of
/// the link's tunnel). This is the only way a link's credential is sent. On that connection, in order:
///
/// 1. the daemon proves, without the credential, that it is the enrolled workspace; refused, the credential
///    is never sent;
/// 2. the daemon answers for the enrolled workspace and principal, and grants the credential what the
///    purpose may hold and no more; refused, nothing is read.
///
/// A reader calls this again for a new connection, and both checks are made again.
pub async fn linked_daemon(
    link: &EnrolledLink,
    connect: StreamConnect,
    options: LinkCheckOptions,
) -> Result<LinkedDaemon> {
    let client = RemoteDaemonClient::new(RemoteClientOptions {
        connect,
        token: link.credential.clone(),
        timeout_ms: options.timeout_ms,
    });
    let connection = client
        .confirmed_connection(async |ask| confirm_linked_workspace(ask, link).await)
        .await?;
    let (hello, discovery) = verify_linked_daemon(&connection, link, &options).await?;
    Ok(LinkedDaemon {
        hello,
        discovery,
        connection,
    })
}
