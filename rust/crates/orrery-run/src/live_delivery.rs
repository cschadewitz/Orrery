//! What the live delivery into a running turn (#1854) looks like from outside: the types and the
//! interface of packages/engine/src/peers/live-delivery.ts. orrery-peers implements it; the step
//! executor opens turns on it and [`LiveSessions`](crate::live_sessions::LiveSessions) sends a
//! person's guidance through it.

use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, LocalBoxFuture, Promise, Result};
use orrery_contracts::agents::AgentSession;
use orrery_model::{AgentSessionControlledRoute, RunActor};

/// The route a control came by when it is not a client's own `runs.controlSession` (#1887):
/// recorded in the run's log beside the actor.
pub type LiveControlRoute = AgentSessionControlledRoute;

/// Who is sending into the running turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveSource {
    Peer,
    Operator(OperatorGuidance),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorGuidance {
    pub principal_id: String,
    pub text: String,
    /// Who approved the words and the route they came by (#1888), kept with them while they wait
    /// for the step's next prompt, so the run's log can say of each whether it went with that
    /// prompt or was dropped. Never the words.
    pub actor: Option<RunActor>,
    pub route: Option<LiveControlRoute>,
}

/// A person's guidance held for the step's next prompt (#1888): the framed text that prompt sends,
/// and who approved it and how it came, for the run's log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedGuidance {
    pub text: String,
    pub actor: Option<RunActor>,
    pub route: Option<LiveControlRoute>,
}

/// A steer that went nowhere: nothing was sent and nothing is held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveRefusal {
    /// `NOT_SUPPORTED`, `PEER_LIMIT`, `RUN_STATE` or `PEER_UNSUPPORTED`.
    pub code: ErrorCode,
    /// The live delivery's own words.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveOutcome {
    Steered {
        /// The peer messages the turn took; empty for an operator's words.
        message_ids: Vec<String>,
        /// Set when the session could not say whether the words reached the turn (`unknown`).
        uncertain: Option<String>,
    },
    QueuedForCheckpoint {
        reason: String,
        message_ids: Vec<String>,
        /// An operator's words held by the delivery (`take_queued`), not by the session (#1888):
        /// the step's next prompt takes them, or the step's let-go drops them, and either is told
        /// in the run's log.
        held_here: bool,
    },
    Refused(LiveRefusal),
}

impl LiveOutcome {
    /// `outcome.outcome`.
    pub fn as_str(&self) -> &'static str {
        match self {
            LiveOutcome::Steered { .. } => "steered",
            LiveOutcome::QueuedForCheckpoint { .. } => "queued-for-checkpoint",
            LiveOutcome::Refused(_) => "refused",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveSourceKind {
    Peer,
    Operator,
}

/// One attempt, for the audit trail. Never the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAuditEntry {
    pub step_run_id: String,
    pub node_id: String,
    pub source: LiveSourceKind,
    pub principal_id: Option<String>,
    pub participant_id: Option<String>,
    pub turn_id: Option<String>,
    /// `steered`, `queued-for-checkpoint` or `refused`.
    pub outcome: &'static str,
    pub reason: Option<String>,
    pub message_ids: Vec<String>,
    /// Of `message_ids`, those handed over before by a claim that may have reached the agent.
    pub redeliveries: Option<usize>,
    /// UTF-8 bytes handed to the session (0 when nothing was).
    pub bytes: usize,
}

/// Ends a turn. It waits for any steer in flight to settle, so the checkpoint that follows sees
/// every message the turn did not take.
pub type EndLiveTurn = Box<dyn FnOnce() -> LocalBoxFuture<'static, ()>>;

pub trait LiveDelivery {
    /// The step's session runs a turn (the executor calls this as it sends the prompt). Peer steer
    /// requests that arrive while it runs are tried as they arrive.
    fn turn(
        &self,
        session: Rc<dyn AgentSession>,
        turn_id: &str,
        on_steered: Option<Rc<dyn Fn(&LiveAuditEntry)>>,
    ) -> EndLiveTurn;
    /// Try to reach the running turn now. The share of the steering bounds is taken before this
    /// returns.
    fn deliver(&self, source: LiveSource, signal: Option<AbortSignal>) -> Promise<Result<LiveOutcome>>;
    /// Operator guidance queued here for the next prompt (a session with no native steer). Taken
    /// once.
    fn take_queued(&self) -> Vec<QueuedGuidance>;
    /// Put back guidance a prompt took but never handed to the session (a `prompt.pre` block, a
    /// failure before the send), ahead of anything queued since, so the step's let-go tells it
    /// dropped.
    fn requeue(&self, items: Vec<QueuedGuidance>);
    /// Steers taken this visit (`steered` and uncertain). A person's guidance held for the next
    /// prompt is not a steer, though it holds a share of the same bounds.
    fn steers(&self) -> usize;
}
