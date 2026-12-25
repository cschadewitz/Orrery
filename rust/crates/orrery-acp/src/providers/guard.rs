//! Provider guards: what one agent product needs beyond the generic ACP session (#709-#711).
//!
//! A guard recognises its agent from the configured spec, checks the launch before anything
//! starts (and may adjust the session options, never the spec), and wraps the opened session.
//! Each provider lives in its own module beside this one and is listed once in `providers`;
//! nothing provider-specific goes into `acp_session`. A guard that refuses fails with an
//! `OrreryError` and the agent is not started.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_model::AgentSpec;

#[async_trait(?Send)]
pub trait ProviderGuard {
    /// Stable name, for logs and the support matrix.
    fn id(&self) -> &str;

    /// True for an agent spec this guard is responsible for. At most one guard may match.
    fn matches(&self, agent: &AgentSpec) -> bool;

    /// Check the launch and return the options to open with. Runs before the agent is spawned.
    async fn prepare(&self, options: OpenSessionOptions) -> Result<OpenSessionOptions>;

    /// Wrap the opened session. Failing closes nothing for you: close the session first.
    fn guard(&self, session: Rc<dyn AgentSession>) -> Result<Rc<dyn AgentSession>>;
}
