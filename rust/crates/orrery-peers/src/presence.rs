//! Live presence for `orrery serve` (#2254; experimental flag `peer-collaboration`): what an open
//! participant is doing now, derived only from state this daemon owns, never guessed from history or
//! from what an agent says. The definitions are `PeerPresence`'s:
//!
//! - The run's lease decides first, read from the lease store: another live process holds it →
//!   `unknown` (that process drives the run; this one cannot see its sessions); nobody holds it, or
//!   its holder lapsed → `disconnected`.
//! - This daemon holds it: the step's session as the peer seam holds it, at the participant's
//!   current generation. A turn the step sent and that has not ended → `busy`, or `listening` while
//!   that generation's blocking `inbox_wait` waits in this process; the session held between turns →
//!   `idle`; no session held for it here (before its session opens, between attempts) →
//!   `disconnected`.
//! - A participant this daemon does not drive by its own step: a bridged one (a remote daemon's
//!   step, #376) and a principal one (a coordinator thread, which reads by pull, #1890) are
//!   `unknown`.
//!
//! `terminal` (a closed participant) is the service's, before any of this is asked.

use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{LocalBoxFuture, Result};
use orrery_core::peers::step_run_of;
use orrery_model::{PeerParticipant, PeerParticipantState, PeerPresence};
use orrery_run::orchestrator::PeerRunHolder;

use crate::service::{PeerPresenceFacts, PresenceSource};

/// What this process's step holds for a participant (`PeerStepSeam::held_presence`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldPresence {
    Busy,
    Idle,
}

pub struct LivePeerPresenceOptions {
    /// Who holds the run's lease now (`Orchestrator::peer_run_holder`).
    pub holder: Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<PeerRunHolder>>>,
    pub held: Rc<dyn Fn(&PeerParticipant) -> Option<HeldPresence>>,
}

/// The presence source `create_peer_runtime` gives its service.
pub fn live_peer_presence(options: LivePeerPresenceOptions) -> PresenceSource {
    let options = Rc::new(options);
    Rc::new(move |participant: Arc<PeerParticipant>, facts: PeerPresenceFacts| {
        let options = options.clone();
        Box::pin(async move {
            if participant.state == PeerParticipantState::Closed {
                return Ok(PeerPresence::Terminal);
            }
            let Some(run_id) = step_run_of(&participant).filter(|_| participant.bridged.is_none()) else {
                return Ok(PeerPresence::Unknown);
            };
            Ok(match (options.holder)(run_id.to_owned()).await? {
                PeerRunHolder::Elsewhere => PeerPresence::Unknown,
                PeerRunHolder::None => PeerPresence::Disconnected,
                PeerRunHolder::Here => match (options.held)(&participant) {
                    None => PeerPresence::Disconnected,
                    Some(HeldPresence::Idle) => PeerPresence::Idle,
                    Some(HeldPresence::Busy) if facts.waiting => PeerPresence::Listening,
                    Some(HeldPresence::Busy) => PeerPresence::Busy,
                },
            })
        })
    })
}
