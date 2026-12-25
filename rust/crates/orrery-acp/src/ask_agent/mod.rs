//! Asking an installed agent one question on its own sign-in ([`asker`]).
//!
//! From packages/agents/src/ask-agent/.

mod agent;
mod errors;

pub use agent::{AgentAskAccount, AgentAskRoute, AskedSession, ask_route, ask_route_runs_on, askable_agent};
pub use errors::{AgentAskFailed, AgentAskFailure, AskStep, ask_failure};
