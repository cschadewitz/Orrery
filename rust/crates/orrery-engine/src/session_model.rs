//! Applying a run's selected model to an agent session (#187). From packages/engine/src/session-model.ts.

use orrery_base::Result;
use orrery_contracts::agents::AgentSession;
use orrery_model::{AgentSpec, RunOverrides};

/// How a session came to run on a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppliedModel {
    Set,
    Current,
    Declared,
}

/// The model a run wants from this agent, or `None` when it selects none.
pub fn selected_model(_overrides: Option<&RunOverrides>, _agent: &AgentSpec) -> Option<String> {
    todo!("ENGINE: selectedModel")
}

/// The model the session is on now: the model option's value, or `None` when it has none.
pub fn current_model(_session: &dyn AgentSession) -> Option<String> {
    todo!("ENGINE: currentModel")
}

/// Make `session` run on `model`.
pub async fn apply_model(_session: &dyn AgentSession, _agent: &AgentSpec, _model: &str) -> Result<AppliedModel> {
    todo!("ENGINE: applyModel")
}
