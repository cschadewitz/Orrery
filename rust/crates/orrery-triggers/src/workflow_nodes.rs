//! The five nodes of the `address-feedback` workflow in a daemon's registry.
//!
//! In TypeScript `builtinExecutors` (packages/engine/src/executors/index.ts) registers them unbound,
//! so a workflow that names them validates everywhere. orrery-engine is below this crate, so whoever
//! makes the orchestrator calls [`register_feedback_nodes`] right after; the pipeline binds them
//! ([`bind_feedback_nodes`]) once the daemon runs the triggers.

use std::rc::Rc;

use orrery_run::step::NodeExecutorRegistry;

use crate::address_feedback::{AddressFeedbackSource, bind_address_feedback};
use crate::address_feedback_candidate::bind_address_feedback_candidate;

/// Register the load, report, commands, snapshot and candidate nodes with no source: they refuse to
/// run.
pub fn register_feedback_nodes(registry: &NodeExecutorRegistry) {
    bind(registry, None);
}

/// Give the five nodes the source of sealed batches they read.
pub fn bind_feedback_nodes(registry: &NodeExecutorRegistry, source: Rc<dyn AddressFeedbackSource>) {
    bind(registry, Some(source));
}

fn bind(registry: &NodeExecutorRegistry, source: Option<Rc<dyn AddressFeedbackSource>>) {
    bind_address_feedback(registry, source.clone());
    bind_address_feedback_candidate(registry, source);
}
