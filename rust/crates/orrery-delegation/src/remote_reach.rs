//! A connection to an enrolled remote for reading a delegated run's files (#2543, incubating flag
//! `remote-files`), outside the session that ran the step. From packages/daemon/src/delegation/remote-reach.ts.
//!
//! It goes where a session goes and nowhere else: over the enrolled route, to the enrolled host keys, with the
//! enrolled credential (`factory::remote_reach`). The daemon that answers must name the workspace and the
//! principal the run was admitted under before anything about the run is asked of it, on the very connection
//! that then carries the question, and again on each connection made after a lost one.
//!
//! Each use has a tunnel of its own, closed with it. What goes wrong is told as one of a few sentences for the
//! person who asked for a file. They name the remote as this daemon's configuration does, and nothing of its
//! address, of this machine's files, or of what the remote answered.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, json, spawn};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::remote_access::RemoteTunnel;
use orrery_protocol::{CLIENT_PROTOCOL_WINDOW, HelloResult, OperatorDiscovery, daemon_relation};
use orrery_schema::Parse as _;

use crate::bring_binary::{cannot_send_files, files_refused};
use crate::daemon_session::{DelegationTransport, sends_files};
use crate::enrollment::hello_params;
use crate::remote_client::{RemoteClientOptions, RemoteDaemonClient, RemoteFault, RemoteUnreachable};
use crate::remote_file::{ConnectionCall, RemoteFileInvalid, RemoteFileStalled};

/// A remote as [`reach_remote`] needs it: ready to be opened, everything local about it checked.
pub struct ReadyRemote {
    pub token: String,
    pub tunnel: Rc<dyn RemoteTunnel>,
    pub transport: Rc<dyn DelegationTransport>,
    /// The workspace and principal it is enrolled as now.
    pub workspace_id: String,
    pub principal_id: String,
}

#[derive(Clone)]
pub struct ReachOptions {
    /// The configuration's remotes, read at each use.
    pub remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
    /// Checks what is on file for a remote and makes its tunnel; an error when it may not be reached.
    pub ready: Rc<dyn Fn(&RemoteDaemonSpec) -> Result<ReadyRemote>>,
}

/// Whom to reach, and as whom: what the step's record says.
#[derive(Clone, Copy)]
pub struct ReachTarget<'a> {
    pub profile: &'a str,
    pub workspace_id: &'a str,
    pub principal_id: &'a str,
}

pub struct Reached {
    pub name: String,
    pub call: ConnectionCall,
    /// Whether a lost connection is not made again.
    pub lost: Rc<dyn Fn() -> bool>,
}

fn refused(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, message)
}

/// The remote's name for a person: what the configuration calls it now, else the id the step has.
pub fn remote_name_of(remotes: &[RemoteDaemonSpec], profile: &str) -> String {
    let remote = remotes.iter().find(|remote| remote.id == profile);
    let name = remote.and_then(|remote| remote.name.as_deref());
    name.unwrap_or(profile).to_owned()
}

fn enroll_again(name: &str, profile: &str) -> OrreryError {
    refused(format!(
        "This daemon cannot reach {name} as it was enrolled: its enrollment, its credential or its SSH login there is not valid any more. Run `orrery remote enroll {profile}` where this daemon runs to see this step's files."
    ))
}

/// What a person is told of a call to `name` that failed.
pub fn told_of_remote(error: OrreryError, name: &str, profile: &str) -> OrreryError {
    if error.is_orrery() {
        return error;
    }
    if let Some(fault) = RemoteFault::of(&error) {
        if matches!(fault.code.as_str(), "AUTH_INVALID" | "AUTH_REQUIRED") {
            return enroll_again(name, profile);
        }
        let why = files_refused(&error, name, profile);
        return refused(why.unwrap_or_else(|| format!("{name} cannot read the files this step worked on.")));
    }
    if RemoteUnreachable::of(&error).is_some() || RemoteFileStalled::of(&error).is_some() {
        let message = format!(
            "{name} did not answer, so this step's files cannot be shown now. Try again when it can be reached."
        );
        return OrreryError::new(ErrorCode::AgentTransport, message);
    }
    let what = match RemoteFileInvalid::of(&error) {
        Some(_) => "something else than the file it described",
        None => "an answer that is none",
    };
    let message = format!("{name} sent {what}, so this step's file cannot be shown.");
    OrreryError::new(ErrorCode::AgentProtocol, message)
}

/// A tunnel and the client over it. Closed also when whoever uses them is dropped.
struct Opened {
    client: RemoteDaemonClient,
    transport: Rc<dyn DelegationTransport>,
    closed: Cell<bool>,
}

impl Opened {
    async fn close(self) {
        self.closed.set(true);
        self.client.close();
        let _ = self.transport.close().await;
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if self.closed.get() {
            return;
        }
        self.client.close();
        let transport = self.transport.clone();
        spawn(async move { transport.close().await });
    }
}

/// Runs `use` with calls to the remote `target` names, once it is shown to be that one.
pub async fn reach_remote<T>(
    options: &ReachOptions,
    target: ReachTarget<'_>,
    r#use: impl AsyncFnOnce(Reached) -> Result<T>,
) -> Result<T> {
    let profile = target.profile;
    let remotes = (options.remotes)();
    let name = remote_name_of(&remotes, profile);
    let Some(remote) = remotes.iter().find(|remote| remote.id == profile) else {
        return Err(refused(format!(
            "{name}, which ran this step, is not in this daemon's configuration any more, so its files cannot be shown."
        )));
    };
    let Ok(ready) = (options.ready)(remote) else {
        return Err(enroll_again(&name, profile));
    };
    let connects = ready.transport.clone();
    let opened = Opened {
        client: RemoteDaemonClient::new(RemoteClientOptions {
            connect: Rc::new(move || connects.connect()),
            token: ready.token.clone(),
            timeout_ms: None,
        }),
        transport: ready.transport.clone(),
        closed: Cell::new(false),
    };
    let used = use_remote(&ready, &opened, target, &name, r#use).await;
    opened.close().await;
    used.map_err(|error| told_of_remote(error, &name, profile))
}

async fn use_remote<T>(
    ready: &ReadyRemote,
    opened: &Opened,
    target: ReachTarget<'_>,
    name: &str,
    r#use: impl AsyncFnOnce(Reached) -> Result<T>,
) -> Result<T> {
    let must_be_theirs = {
        let (workspace, principal) = (target.workspace_id.to_owned(), target.principal_id.to_owned());
        let name = name.to_owned();
        move |workspace_id: &str, principal_id: &str| {
            if workspace_id == workspace && principal_id == principal {
                return Ok(());
            }
            Err(refused(format!(
                "This daemon is enrolled with another workspace or principal on {name} than when this step ran there, so it cannot read the step's files."
            )))
        }
    };
    must_be_theirs(&ready.workspace_id, &ready.principal_id)?;
    ready
        .tunnel
        .open()
        .await
        .map_err(|error| match opened.transport.failed() {
            Some(_) => enroll_again(name, target.profile),
            None => OrreryError::foreign(RemoteUnreachable::new("ssh", error)),
        })?;
    let must_be_theirs = Rc::new(must_be_theirs);
    let called = name.to_owned();
    let reached_once = Rc::new(Cell::new(false));
    let reaches = reached_once.clone();
    let is_theirs = Rc::new(move |call: ConnectionCall| -> LocalBoxFuture<'static, Result<()>> {
        let (must_be_theirs, name, reached) = (must_be_theirs.clone(), called.clone(), reaches.clone());
        Box::pin(async move {
            let hello = call("hello", hello_params("orrery-daemon/files"), Default::default());
            let hello = HelloResult::parse(&hello.await?)?;
            if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() || !sends_files(&hello) {
                return Err(refused(cannot_send_files(&name)));
            }
            let discovery = call("operator.discover", json!({}), Default::default());
            let discovery = OperatorDiscovery::parse(&discovery.await?)?;
            must_be_theirs(&discovery.target.workspace_id, &discovery.principal_id)?;
            reached.set(true);
            Ok(())
        })
    });
    let transport = opened.transport.clone();
    r#use(Reached {
        name: name.to_owned(),
        call: opened.client.proven_connections(is_theirs),
        // One that was never reached is not waited for: the person is told at once.
        lost: Rc::new(move || !reached_once.get() || transport.failed().is_some()),
    })
    .await
}
