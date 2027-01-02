//! The files of the remote run (#2543, incubating flag `remote-files`): which run an attempt followed, its
//! binary deliverables ([`crate::bring_binary`]), and the pictures and recordings of its agents
//! ([`crate::remote_media`]).

use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortSignal, ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::{TurnContext, TurnDeliverable};
use orrery_model::features::feature_enabled;
use orrery_protocol::ArtifactView;
use tokio::time::Instant;

use super::remote::Bound;
use super::{EnrolledPeer, Session, discover, greet};
use crate::bring_binary::{BringBinary, bring_binary};
use crate::remote_client::{CallOptions, RemoteFault, RemoteUnreachable, js_string};
use crate::remote_file::{ConnectionCall, RemoteFileInvalid, RemoteFileLimits, RemoteFileStalled};
use crate::remote_media::{RemoteMedia, RemoteMediaOptions};
use crate::step_runs::{StepRun, StepRuns};

/// How long a remote that stopped sending is waited for in the middle of a deliverable.
const FILE_STALL_MS: u64 = 5 * 60_000;

/// How long one picture's copy may take, and all left after the remote run ended.
#[derive(Clone, Copy, Debug)]
pub struct MediaMs {
    pub item: u64,
    pub after_end: u64,
}

impl Session {
    /// Which run this attempt follows, for reading its files later. The step goes on without it.
    pub(super) fn record_step_run(&self, turn: &TurnContext, remote_run_id: &str) {
        if !feature_enabled("remote-files") {
            return;
        }
        let profile = &self.remote.profile;
        let recorded = StepRuns::new(&self.receipts.dir).record(&StepRun {
            parent_run_id: turn.run_id.clone(),
            step_run_id: turn.step_run_id.clone(),
            profile: profile.clone(),
            remote_run_id: remote_run_id.to_owned(),
            workspace_id: self.binding.workspace_id.clone(),
            principal_id: self.binding.principal_id.clone(),
        });
        if let Err(error) = recorded {
            let fields = json!({
                "profile": profile, "stepRunId": turn.step_run_id, "error": js_string(&error),
            });
            self.logger
                .warn("the remote run of a delegated step was not recorded", fields);
        }
    }

    /// One binary deliverable: brought back, or the sentence that says why not.
    pub(super) async fn bring(
        &self,
        artifact: &ArtifactView,
        deliverable: &TurnDeliverable,
        bound: &Bound,
    ) -> Result<Option<String>> {
        let remote = &self.remote;
        let brought = bring_binary(BringBinary {
            call: self.proven()(),
            sends_files: self.takes.files,
            artifact,
            deliverable,
            fs: self.host.fs(),
            remote_name: &remote.name,
            profile: &remote.profile,
            limits: RemoteFileLimits {
                signal: Some(self.until_ending(bound.signal.as_ref())),
                deadline: Some(Instant::now() + self.time_left(bound.deadline)),
                stall_ms: self.file_stall_ms.unwrap_or(FILE_STALL_MS),
                call_ms: self.file_call_ms(),
                retry_ms: self.file_retry_ms(),
                lost: Some(self.file_lost()),
            },
        });
        let error = match brought.await {
            Ok(brought) => return Ok(brought),
            Err(error) => error,
        };
        if bound.aborted() {
            return Err(OrreryError::new(ErrorCode::Cancelled, "cancelled"));
        }
        let failed = |code, message: String| {
            let details = json!({ "profile": remote.profile, "artifactId": artifact.id });
            Err(OrreryError::new(code, message).with_details(details))
        };
        let (name, from) = (&artifact.name, &remote.name);
        if let Some(RemoteFileInvalid(what)) = RemoteFileInvalid::of(&error) {
            let message = format!("the remote daemon's copy of artifact {name} does not match its record ({what})");
            return failed(ErrorCode::AgentProtocol, message);
        }
        if RemoteFileStalled::of(&error).is_some() {
            if self.now() >= bound.deadline {
                let message = format!("artifact {name} did not come from {from} within the turn timeout");
                return failed(ErrorCode::StepTimeout, message);
            }
            let message = format!(
                "{from} stopped sending artifact {name}. The remote run is finished; a retry of this step brings its files over again."
            );
            return failed(ErrorCode::AgentTransport, message);
        }
        if RemoteFault::of(&error).is_some() || RemoteUnreachable::of(&error).is_some() {
            return Err(remote.fault(error));
        }
        if self.ending.signal().aborted() {
            return failed(ErrorCode::AgentTransport, format!("the session on {from} was closed"));
        }
        Err(error)
    }

    /// How the pictures and recordings `run_id`'s updates name are brought over.
    pub(super) fn media_of(&self, run_id: &str, signal: Option<&AbortSignal>) -> RemoteMedia {
        RemoteMedia::new(RemoteMediaOptions {
            proven: self.proven(),
            sends_files: self.takes.files,
            run_id: run_id.to_owned(),
            remote_name: self.remote.name.clone(),
            profile: self.remote.profile.clone(),
            signal: self.until_ending(signal),
            call_ms: self.file_call_ms(),
            retry_ms: self.file_retry_ms(),
            lost: self.file_lost(),
            item_ms: self.media_ms.map(|ms| ms.item),
            after_end_ms: self.media_ms.map(|ms| ms.after_end),
        })
    }

    /// Gives calls, for reading one file of the remote, that reach only the daemon this session was opened
    /// with: each connection is proven to be to it before it carries one. A file's bytes go into this run, so
    /// they never come from a daemon that took its place after a lost connection.
    fn proven(&self) -> Rc<dyn Fn() -> ConnectionCall> {
        let (remote, binding) = (self.remote.clone(), self.binding.clone());
        Rc::new(move || {
            let (proves, binding) = (remote.clone(), binding.clone());
            remote.client.proven_connections(Rc::new(move |send| {
                let (remote, binding) = (proves.clone(), binding.clone());
                Box::pin(async move {
                    let peer = EnrolledPeer::of(&binding);
                    let call = async |method: &str, params: Json| send(method, params, CallOptions::default()).await;
                    let proven = async {
                        greet(&remote, &peer, &call).await?;
                        discover(&remote, &peer, &call).await
                    };
                    proven.await.map(drop).map_err(|error| {
                        // A connection lost while it is proven is a lost connection, and the read tries another one.
                        let lost = RemoteUnreachable::of(&error).is_some();
                        if lost { error } else { remote.fault(error) }
                    })
                })
            }))
        })
    }

    /// What ends a file read from the remote: `signal`, and this session's end.
    fn until_ending(&self, signal: Option<&AbortSignal>) -> AbortSignal {
        let ending = self.ending.signal();
        match signal {
            Some(signal) => AbortSignal::any([signal, &ending]),
            None => ending,
        }
    }

    fn time_left(&self, deadline: i64) -> Duration {
        Duration::from_millis(deadline.saturating_sub(self.now()).max(0).unsigned_abs())
    }

    fn file_call_ms(&self) -> u64 {
        self.remote.call_timeout_ms.max(0).unsigned_abs()
    }

    fn file_retry_ms(&self) -> u64 {
        self.remote.poll_ms.max(0).unsigned_abs()
    }

    /// Whether the connection to the remote can never be made again.
    fn file_lost(&self) -> Rc<dyn Fn() -> bool> {
        let transport = self.remote.transport.clone();
        Rc::new(move || transport.failed().is_some())
    }
}
