//! The daemon at the other end, as a session calls it: every call bounded, every failure typed.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortSignal, Clock, ErrorCode, Json, OrreryError, Result, json};
use orrery_schema::Parse;

use super::{DelegationRefusalReason as Reason, DelegationTransport, delegation_refusal};
use crate::remote_client::{CallOptions, OneConnection, RemoteDaemonClient, RemoteFault, RemoteUnreachable};

/// What a call is bounded by: the turn's signal, and the time the turn has left.
#[derive(Clone)]
pub(super) struct Bound {
    pub deadline: i64,
    pub signal: Option<AbortSignal>,
}

impl Bound {
    pub fn aborted(&self) -> bool {
        self.signal.as_ref().is_some_and(AbortSignal::aborted)
    }

    /// Waits, or until the signal aborts. One that has already aborted does not cut the wait short, so a loop
    /// that goes on after a cancel still lets everything else run.
    pub async fn sleep(&self, ms: i64) {
        let slept = sleep(ms);
        match self.signal.as_ref().filter(|signal| !signal.aborted()) {
            Some(signal) => drop(signal.race(slept).await),
            None => slept.await,
        }
    }
}

pub(super) async fn sleep(ms: i64) {
    tokio::time::sleep(Duration::from_millis(ms.max(0) as u64)).await;
}

/// One connection for everything that is said to a remote (#2606): once it is lost, nothing more is sent.
pub(super) struct Single {
    connection: OneConnection,
    lost: Cell<bool>,
}

pub(super) struct Remote {
    pub client: RemoteDaemonClient,
    /// Set where what one call proved of the daemon must hold for every later one.
    pub single: Option<Single>,
    pub transport: Rc<dyn DelegationTransport>,
    pub clock: Rc<dyn Clock>,
    pub profile: String,
    pub name: String,
    pub call_timeout_ms: i64,
    pub poll_ms: i64,
}

/// The remote refused only because one of its stores was held by other work past its short lock budget, as
/// concurrent admissions from several parents do on a busy machine. Nothing was decided: the same idempotent
/// call may be sent again.
pub(super) fn busy(fault: &RemoteFault) -> bool {
    fault.code == "STORE_LOCK_TIMEOUT"
}

impl Remote {
    /// This remote, with every call on one connection of its own.
    pub fn on_one_connection(self) -> Self {
        let connection = self.client.one_connection();
        Remote {
            single: Some(Single {
                connection,
                lost: Cell::new(false),
            }),
            ..self
        }
    }

    pub async fn call(&self, method: &str, params: Json, within: CallOptions) -> Result<Json> {
        let Some(single) = &self.single else {
            return self.client.call(method, params, within).await;
        };
        if single.lost.get() {
            let gone = OrreryError::plain("the connection ended");
            return Err(OrreryError::foreign(RemoteUnreachable::new(method, gone)));
        }
        let answer = single.connection.call_with(method, params, within).await;
        if answer
            .as_ref()
            .is_err_and(|error| RemoteUnreachable::of(error).is_some())
        {
            single.lost.set(true);
        }
        answer
    }

    /// Whether nothing more can be sent: a cancel is then no longer waited for.
    pub fn lost(&self) -> bool {
        self.single.as_ref().is_some_and(|single| single.lost.get())
    }

    pub fn refusal(&self, reason: Reason, message: impl AsRef<str>, more: Json) -> OrreryError {
        delegation_refusal(&self.profile, reason, message, more)
    }

    /// One call, its answer read as a `T`.
    pub async fn ask<T: Parse>(&self, method: &str, params: Json, within: CallOptions) -> Result<T> {
        Ok(T::parse(&self.call(method, params, within).await?)?)
    }

    /// A read that may be repeated: retried across a lost connection until the deadline.
    pub async fn read<T: Parse>(&self, method: &str, params: Json, bound: &Bound) -> Result<T> {
        for attempt in 0.. {
            match self.call(method, params.clone(), self.within(bound)).await {
                Ok(answer) => return Ok(T::parse(&answer)?),
                Err(error) => {
                    if RemoteFault::of(&error).is_some()
                        || self.transport.failed().is_some()
                        || self.clock.now() > bound.deadline
                        || bound.aborted()
                    {
                        return Err(self.fault(error));
                    }
                }
            }
            bound.sleep(self.backoff(attempt)).await;
        }
        unreachable!("an attempt ends the loop")
    }

    /// How long to wait after a failed attempt, counted from 0.
    pub fn backoff(&self, attempt: u32) -> i64 {
        (self.poll_ms << attempt.min(5)).min(30_000)
    }

    /// A call's limits: the turn's signal, and no longer than the turn has left.
    pub fn within(&self, bound: &Bound) -> CallOptions {
        self.within_at_most(bound, self.call_timeout_ms)
    }

    pub fn within_at_most(&self, bound: &Bound, cap: i64) -> CallOptions {
        let left = bound.deadline.saturating_sub(self.clock.now());
        CallOptions {
            timeout_ms: Some(left.min(cap).max(1_000) as u64),
            signal: bound.signal.clone(),
        }
    }

    /// The typed failure a step records for a failed call.
    pub fn fault(&self, error: OrreryError) -> OrreryError {
        if error.is_orrery() {
            return error;
        }
        if let Some(fault) = RemoteFault::of(&error) {
            return self.refused(fault);
        }
        if let Some(permanent) = self.transport.failed() {
            let message = "The SSH connection to the remote daemon cannot be used.";
            return self.refusal(permanent, message, Json::Null);
        }
        let method = RemoteUnreachable::of(&error).map_or("call", |unreachable| &unreachable.method);
        let message = format!("No answer from the remote daemon ({method}).");
        OrreryError::new(ErrorCode::AgentTransport, message).with_details(json!({ "profile": self.profile }))
    }

    fn refused(&self, fault: &RemoteFault) -> OrreryError {
        let code = fault.code.as_str();
        let git_ref = fault.detail("gitRef").filter(|git_ref| git_ref.is_string());
        let (reason, message) = match code {
            "AUTH_REQUIRED" | "AUTH_INVALID" | "AUTH_FORBIDDEN" => (
                Reason::Auth,
                format!(
                    "The remote daemon refused this daemon's credential ({code}). Issue a new one there and replace the credential file."
                ),
            ),
            "PROTOCOL_VERSION" => (
                Reason::Protocol,
                format!("The remote daemon refused the protocol: {fault}"),
            ),
            "NOT_SUPPORTED" if let Some(git_ref) = git_ref => {
                let message = format!("The remote daemon cannot work from that git ref: {fault}");
                let more = json!({ "remoteCode": code, "gitRef": git_ref });
                return self.refusal(Reason::GitRef, message, more);
            }
            "WORKFLOW_NOT_FOUND" | "WORKFLOW_INPUT_INVALID" | "WORKFLOW_INVALID" => (
                Reason::Workflow,
                format!("The remote daemon refused the workflow: {fault}"),
            ),
            _ => {
                let message = format!("The remote daemon refused {}: {fault}", fault.method);
                return OrreryError::new(ErrorCode::AgentProtocol, message)
                    .with_details(json!({ "profile": self.profile, "remoteCode": code }));
            }
        };
        self.refusal(reason, message, json!({ "remoteCode": code }))
    }
}
