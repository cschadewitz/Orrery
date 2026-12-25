//! What linked daemons use of packages/daemon/src/delegation/{enrollment,purposes,remote-client,index}.ts
//! and packages/protocol/src/remote-access.ts, under the names it has there. HOSTS ports those into
//! `orrery-delegation`; when they are there, each stand-in here goes and its name is imported instead.

use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::operations::operation;
use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{Json, JsonObject, OrreryError, Result};
use orrery_delegation::generated::{EnrolledRoute, EnrolledRouteJump};
use orrery_js::string;
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::{
    CLIENT_PROTOCOL_WINDOW, ConnectionProfile, HelloResult, OperatorDiscovery, OperatorScopeRuns,
    OperatorScopeWorkflows, ProtocolError, daemon_relation, format_protocol_version,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::gateway::COORDINATOR_ACTION_PERMISSIONS;
use crate::pending::discovered_operations;

/// The remote daemon answered, and refused. `code` is its wire code (`AUTH_INVALID`, `RUN_STATE`, …).
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteFault {
    pub method: String,
    pub code: String,
    pub details: Option<JsonObject>,
    message: String,
}

impl RemoteFault {
    pub fn new(method: impl Into<String>, error: &ProtocolError) -> Self {
        let method = method.into();
        RemoteFault {
            message: format!("{method}: {}: {}", error.code, error.message),
            method,
            code: error.code.clone(),
            details: error.details.clone().map(|details| details.into_iter().collect()),
        }
    }
}

impl fmt::Display for RemoteFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RemoteFault {}

/// No answer: the stream could not be opened, broke, or the call timed out. Nothing says whether the
/// daemon acted on the request, so only an idempotent call may be repeated.
#[derive(Clone, Debug)]
pub struct RemoteUnreachable {
    pub method: String,
    pub cause: OrreryError,
}

impl RemoteUnreachable {
    pub fn new(method: impl Into<String>, cause: OrreryError) -> Self {
        RemoteUnreachable {
            method: method.into(),
            cause,
        }
    }
}

impl fmt::Display for RemoteUnreachable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: no answer from the remote daemon", self.method)
    }
}

impl std::error::Error for RemoteUnreachable {}

/// A coordinator enrollment record, `<id>.coordinator.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEnrollment {
    pub profile: String,
    pub route: EnrolledRoute,
    /// The server's (and jump host's) pinned keys, as they were after the enrolling connect.
    pub keys: String,
    pub workspace_id: String,
    pub principal_id: String,
    /// The id half of the enrolled credential (`orca1.<id>.<secret>`). Never the secret.
    pub credential_id: String,
    pub enrolled_at: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub issued: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// When the issued credential expires on the remote, as the remote stated it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// The principal on this daemon who enrolled the link (#1899), as the enrolling call
    /// authenticated it. ADR 0014: only that person's coordinator threads may use the link. A record
    /// without it has no verified owner, and no thread may use it until it is enrolled again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enrolled_by: Option<String>,
}

/// The coordinator purpose's enrollment record file for a remote: `enrollmentFile(…, "coordinator")`.
pub fn enrollment_file(config_dir: &str, remote_id: &str) -> String {
    orrery_base::node_path::resolve(&[config_dir, "auth", "remotes", &format!("{remote_id}.coordinator.json")])
}

/// Whether an enrollment of the remote is under way: its record's lock is held or a journal is open.
pub fn enrollment_in_progress(_file: &str) -> bool {
    todo!("HOSTS: delegation/enrollment.ts enrollmentInProgress")
}

/// `readEnrollment(file, "coordinator")`: `None` when the remote was never enrolled for the
/// coordinator. Unreadable refuses.
pub fn read_enrollment(_file: &str) -> Result<Option<CoordinatorEnrollment>> {
    todo!("HOSTS: delegation/enrollment.ts readEnrollment")
}

/// The credential the record names, in its own generation file.
pub fn read_issued_token(_file: &str, _record: &CoordinatorEnrollment) -> Option<String> {
    todo!("HOSTS: delegation/enrollment.ts readIssuedToken")
}

/// The credential id of an Orrery token.
pub fn credential_id_of(token: &str) -> &str {
    token.split('.').nth(1).unwrap_or("")
}

/// The remote as a connection profile, or why it cannot be dialled as configured.
pub fn remote_profile(_remote: &RemoteDaemonSpec) -> Result<ConnectionProfile> {
    todo!("HOSTS: delegation/index.ts remoteProfile")
}

/// A profile's route, as enrollment records and sessions compare it.
pub fn route_of(profile: &ConnectionProfile) -> EnrolledRoute {
    EnrolledRoute {
        destination: profile.destination.clone(),
        ssh_port: profile.ssh_port,
        jump: profile.jump.as_ref().map(|jump| EnrolledRouteJump {
            destination: jump.destination.clone(),
            ssh_port: jump.ssh_port,
        }),
        remote_port: Some(profile.remote_port),
        server_command: profile.server_command.clone(),
        server_config: profile.server_config.clone(),
        tailnet: profile.tailnet.as_ref().map(|tailnet| tailnet.node.clone()),
    }
}

/// A byte stream to the daemon's loopback port, through the tunnel.
pub trait TunnelStream: AsyncRead + AsyncWrite + Unpin {}

impl<T: AsyncRead + AsyncWrite + Unpin> TunnelStream for T {}

/// What a probe needs of a tunnel: the shared `SshTunnel`'s surface, or a test's stand-in.
#[async_trait(?Send)]
pub trait LinkedDaemonTunnel {
    async fn open(&self) -> Result<()>;
    fn connect(&self) -> Result<Box<dyn TunnelStream>>;
    async fn close(&self) -> Result<()>;
}

/// A pinned-only ssh tunnel that expects the enrolled keys.
pub fn ssh_tunnel(
    _config_dir: &str,
    _remote: &RemoteDaemonSpec,
    _profile: &ConnectionProfile,
    _expect_keys: &str,
) -> Rc<dyn LinkedDaemonTunnel> {
    todo!("HOSTS: protocol remote-access.ts SshTunnel, with delegation's remoteFiles and tailnetDial")
}

/// The code of an ssh refusal (`TunnelRefusal`), when `error` is one.
pub fn tunnel_refusal_code(_error: &OrreryError) -> Option<String> {
    None
}

/// JSON-RPC to another Orrery daemon over the streams of its tunnel.
pub struct RemoteDaemonClient {
    pub tunnel: Rc<dyn LinkedDaemonTunnel>,
    /// The bearer credential the remote daemon issued for this daemon.
    pub token: String,
    /// Per-call limit.
    pub timeout_ms: i64,
}

impl RemoteDaemonClient {
    /// `onOneConnection`: calls that all travel on one new connection, closed when it is dropped
    /// (#363). A call after that connection broke fails with [`RemoteUnreachable`] without sending
    /// anything, so a check made by an earlier call is about the daemon a later call reaches.
    pub fn one_connection(&self) -> OneConnection {
        todo!("HOSTS: delegation/remote-client.ts onOneConnection")
    }
}

/// The calls made on one connection.
pub struct OneConnection(());

impl OneConnection {
    pub async fn call(&self, _method: &str, _params: Json) -> Result<Json> {
        let () = self.0;
        todo!("HOSTS: delegation/remote-client.ts send")
    }
}

/// The methods a credential holding exactly the `coordinator` preset may call: those whose every
/// grant it holds.
fn coordinator_preset_covers(method: &str, preset: &[Permission]) -> bool {
    operation(method).is_some_and(|spec| {
        spec.permission
            .iter()
            .chain(spec.additional_permissions)
            .all(|permission| preset.contains(permission))
    })
}

/// What a coordinator credential proved it may do on the remote (#1897), checked against the
/// `coordinator` preset as this release defines it: this daemon's principal, every workflow and
/// run, the remote's own reading of its permissions exactly the preset's, and no method it may call
/// that the preset does not cover here. A method this release does not know is not covered: an
/// answer this daemon cannot judge is refused, never assumed narrow. Applied to every remote the
/// linked-daemon reach calls (#1898), before each authenticated call, as enrollment applied it at
/// issue.
pub fn check_coordinator_authority(
    hello: &HelloResult,
    discovery: &OperatorDiscovery,
    principal: &str,
) -> Option<String> {
    if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() {
        return Some(format!(
            "it speaks protocol {}, which this daemon cannot reach",
            format_protocol_version(&hello.protocol)
        ));
    }
    if discovery.principal_id != principal {
        return Some(format!("the credential answers for {}", discovery.principal_id));
    }
    let scope = &discovery.scope;
    if scope.workflows != OperatorScopeWorkflows::All || scope.runs != OperatorScopeRuns::All {
        return Some("the credential is not scoped to every workflow and run, as the coordinator preset is".to_owned());
    }
    let preset = PresetName::Coordinator.permissions();
    let mut expected: Vec<&str> = preset.iter().map(|permission| permission.as_str()).collect();
    expected.sort_by(|a, b| string::compare(a, b));
    let mut read: Vec<&str> = scope.permissions.iter().map(String::as_str).collect();
    read.sort_by(|a, b| string::compare(a, b));
    read.dedup();
    // Named first: a write grant is what the remote must never hand the coordinator yet.
    let writes: Vec<&str> = read
        .iter()
        .copied()
        .filter(|permission| {
            COORDINATOR_ACTION_PERMISSIONS
                .iter()
                .any(|action| action.as_str() == *permission)
        })
        .collect();
    if !writes.is_empty() {
        return Some(format!(
            "the daemon there reads the credential as granting {}, and a coordinator credential is read-only until the remote can check an approved action itself",
            writes.join(", ")
        ));
    }
    if read != expected {
        let read = if read.is_empty() {
            "nothing".to_owned()
        } else {
            read.join(", ")
        };
        return Some(format!(
            "the daemon there reads the credential as granting {read}, not the coordinator preset ({})",
            expected.join(", ")
        ));
    }
    let operations = discovered_operations(discovery);
    let mut beyond: Vec<&str> = operations
        .iter()
        .map(String::as_str)
        .filter(|method| !coordinator_preset_covers(method, &preset))
        .collect();
    if !beyond.is_empty() {
        beyond.sort_by(|a, b| string::compare(a, b));
        return Some(format!(
            "the credential may call {} there, beyond the coordinator preset",
            beyond.join(", ")
        ));
    }
    if !operations.iter().any(|method| method == "runs.list") {
        return Some("the credential may not read runs there".to_owned());
    }
    None
}
