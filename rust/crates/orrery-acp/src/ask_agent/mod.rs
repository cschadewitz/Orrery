//! Asking an installed agent one question on its own sign-in ([`asker`]).
//!
//! From packages/agents/src/ask-agent/.

mod agent;
pub mod asker;
mod errors;
mod eval_judge;
mod routes;

pub use agent::{AgentAskAccount, AgentAskRoute, AskedSession, ask_route, ask_route_runs_on, askable_agent};
pub use asker::{
    AgentAnswer, AgentAsker, AgentAskerIdentity, AgentAskerOptions, AskOptions, BeforeSend, open_agent_asker,
    open_agent_asker_with,
};
pub use errors::{AgentAskFailed, AgentAskFailure, AskStep, agent_unavailable, ask_failure};
pub use eval_judge::{EvalJudgeAskOptions, eval_judge_ask};
pub use routes::{AgentAskUsage, AskReport, AskRouteOptions, AskRouteSeams, AskSession, OpenAsk};
