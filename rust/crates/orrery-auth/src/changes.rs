//! The change sources: what a client that listens needs of the engine, the interfaces of
//! daemon/src/subscriptions.ts. The fan-out itself is orrery-server's subscriptions.rs.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result, Subscription};
use orrery_model::{MutationActor, OrreryEvent, OrreryEventPayload as Payload};
use orrery_protocol::subscriptions::NotificationMethod;

/// What a subscription needs of the engine: the live feed, and the log to replay from. Its own trait
/// rather than `Orchestrator` so a test can drive it with an event store and the daemon keeps one
/// narrow seam onto the engine.
#[async_trait(?Send)]
pub trait SubscriptionSource {
    /// Live events: of one run, or of every run.
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>, run_id: Option<&str>) -> Subscription;

    /// One page of a run's log. A resume asks for everything after its cursor, which on a long log is
    /// a short read near the end rather than the whole file (#208) - the reconnect after a blip is the
    /// common case and it is the one that must not re-read a run.
    async fn events_range(&self, run_id: &str, after: Option<i64>) -> Result<Vec<OrreryEvent>>;
}

/// Sends one frame: its method, and its params without the subscription's id.
pub type Announce = Rc<dyn Fn(NotificationMethod, Json)>;

/// `XChangeSource`: something outside the run logs that a store-wide subscriber hears about, such as
/// agent health or the configuration. It has no cursor and nothing to replay: the current answer is
/// one read away. A model's own `on_change`, with what its frames say.
pub type ChangeFeed = Rc<dyn Fn(Announce) -> Subscription>;

/// One `peers.changed`: which root run's scope moved, and the journal sequence behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeersChange {
    pub run_id: String,
    pub seq: i64,
    /// Only an open participant's presence may have changed, with nothing written (#2254, 2.166): the
    /// frame says `reason: "presence"`, and `seq` may repeat an earlier frame's.
    pub presence: bool,
}

/// What a subscription needs to push `peers.changed`.
#[async_trait(?Send)]
pub trait PeersChangeSource {
    fn on_change(&self, listener: Rc<dyn Fn(&PeersChange)>) -> Subscription;

    /// The root of the run tree `run_id` is in, or `None` when the run is unknown. A run-scoped
    /// subscription on a child run uses it to hear its own tree's changes (#377 review).
    async fn root_of(&self, _run_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
}

/// An event as a public reader receives it (#365): a top-level `actor` and a journal `decision.actor`
/// keep their principal id only. Appends write it that way; readers that disclose events apply it
/// again, because logs written before #365 still hold credential ids on disk.
pub fn public_event(event: &OrreryEvent) -> OrreryEvent {
    let mut event = event.clone();
    let actor: Option<&mut MutationActor> = match &mut event.payload {
        Payload::RunCreated(payload) => payload.actor.as_mut(),
        Payload::RunCancelled(payload) => payload.actor.as_mut(),
        Payload::StepFilesRestoreStarted(payload) => payload.actor.as_mut(),
        Payload::StepEffectReviewed(payload) => payload.actor.as_mut(),
        Payload::HumanAnswered(payload) => payload.actor.as_mut(),
        Payload::ContinuationRecorded(payload) => payload.decision.as_mut().map(|decision| &mut decision.actor),
        Payload::RevisionRecorded(payload) => payload.decision.as_mut().map(|decision| &mut decision.actor),
        _ => None,
    };
    if let Some(actor) = actor {
        actor.credential_id = None;
    }
    event
}
