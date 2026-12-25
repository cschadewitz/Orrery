//! Telling observers that a waiting question has gone, from
//! packages/daemon/src/live-input-notifications.ts. It is sent over the subscriptions that exist,
//! and is neither stored nor sent again.

use orrery_base::{Clock, Subscription, SystemClock};
use orrery_protocol::{InputInvalidatedParams, LiveDecisionTarget};
use orrery_run::live_input::LiveHumanInput;

use crate::live_target::target_to_wire;

/// What tells that a waiting question can no longer be answered.
pub trait LiveInputChangeSource {
    fn on_invalidated(&self, listener: Box<dyn Fn(&LiveDecisionTarget)>) -> Subscription;
}

impl LiveInputChangeSource for LiveHumanInput {
    fn on_invalidated(&self, listener: Box<dyn Fn(&LiveDecisionTarget)>) -> Subscription {
        LiveHumanInput::on_invalidated(self, move |target| listener(&target_to_wire(target)))
    }
}

/// The parameters of `INPUT_INVALIDATED`. `at` is now when it is left out.
pub fn live_input_invalidated(
    target: &LiveDecisionTarget,
    subscription_id: &str,
    at: Option<String>,
) -> InputInvalidatedParams {
    InputInvalidatedParams {
        subscription_id: subscription_id.to_owned(),
        run_id: target.run_id.clone(),
        target: target.clone(),
        at: at.unwrap_or_else(|| SystemClock.iso_now()),
    }
}
