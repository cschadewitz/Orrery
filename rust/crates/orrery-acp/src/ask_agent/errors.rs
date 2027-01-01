//! How asking an agent one question fails: a fixed code, and never the agent's own text.
//!
//! From packages/agents/src/ask-agent/errors.ts.

use std::error::Error as StdError;
use std::fmt;

use orrery_base::{ErrorCode, OrreryError};
use orrery_codex::codex_app_server_client::CodexRpcError;
use orrery_contracts::acp::RequestError;
use orrery_model::evals::Cost;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentAskFailure {
    NotSignedIn,
    NotOnAPlan,
    Unsupported,
    StartFailed,
    Cancelled,
    Busy,
    UsedATool,
    Refused,
    Truncated,
    NoAnswer,
    UsageLimit,
    AgentFailed,
}

impl AgentAskFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSignedIn => "not-signed-in",
            Self::NotOnAPlan => "not-on-a-plan",
            Self::Unsupported => "unsupported",
            Self::StartFailed => "start-failed",
            Self::Cancelled => "cancelled",
            Self::Busy => "busy",
            Self::UsedATool => "used-a-tool",
            Self::Refused => "refused",
            Self::Truncated => "truncated",
            Self::NoAnswer => "no-answer",
            Self::UsageLimit => "usage-limit",
            Self::AgentFailed => "agent-failed",
        }
    }

    fn meaning(self) -> &'static str {
        match self {
            Self::NotSignedIn => "the agent is not signed in on this machine",
            Self::NotOnAPlan => "the agent did not say that it is signed in with a plan",
            Self::Unsupported => "the agent cannot be asked a question as configured",
            Self::StartFailed => "the agent did not start",
            Self::Cancelled => "the question was cancelled",
            Self::Busy => "another question is still being answered",
            Self::UsedATool => "the agent used a tool instead of only answering; its answer was dropped",
            Self::Refused => "the model refused to answer",
            Self::Truncated => "the answer was cut off at the model's length limit",
            Self::NoAnswer => "the agent ended its turn without an answer",
            Self::UsageLimit => "the agent's plan or rate limit was reached",
            Self::AgentFailed => "the agent failed while answering",
        }
    }
}

/// `cause` is what the route failed with, for a log; `code` is what a caller decides by.
#[derive(Clone, Debug)]
pub struct AgentAskFailed {
    pub code: AgentAskFailure,
    pub agent_id: String,
    /// What the agent had said the question cost, when it said so before it failed.
    pub cost: Option<Cost>,
    pub cause: Option<OrreryError>,
}

impl AgentAskFailed {
    pub fn new(code: AgentAskFailure, agent_id: &str) -> Self {
        Self {
            code,
            agent_id: agent_id.to_owned(),
            cost: None,
            cause: None,
        }
    }
}

impl fmt::Display for AgentAskFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "agent {}: {}", self.agent_id, self.code.meaning())
    }
}

impl StdError for AgentAskFailed {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.cause.as_ref().map(|cause| cause as _)
    }
}

impl From<AgentAskFailed> for OrreryError {
    fn from(failed: AgentAskFailed) -> Self {
        OrreryError::foreign(failed)
    }
}

fn known_reason(reason: &str) -> Option<AgentAskFailure> {
    match reason {
        "claude-not-logged-in" | "codex-login-required" => Some(AgentAskFailure::NotSignedIn),
        "usage-limit" | "rate-limit" | "codex-usage-limit" | "codex-rate-limit" => Some(AgentAskFailure::UsageLimit),
        _ => None,
    }
}

/// Whether `reason`, an error's `details.reason`, is one by which a route says that its agent cannot be
/// used now, whoever asks (#2471): `AGENT_UNAVAILABLE_REASONS`.
pub fn agent_unavailable(reason: &str) -> bool {
    known_reason(reason).is_some()
}

/// ACP's `auth_required`.
const ACP_AUTH_REQUIRED: i64 = -32000;

/// The code of an error answer, whichever protocol it came over: the TypeScript looks at any error's own
/// `code`.
fn rpc_code(acp: Option<&RequestError>, codex: Option<&CodexRpcError>) -> Option<i64> {
    acp.map(|error| error.code).or_else(|| Some(codex?.code))
}

/// What the failure is called when it says nothing more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskStep {
    Start,
    Answer,
}

/// What a route's error means to the caller.
pub fn ask_failure(agent_id: &str, error: OrreryError, step: AskStep) -> AgentAskFailed {
    if let Some(failed) = error.downcast_ref::<AgentAskFailed>() {
        return failed.clone();
    }
    AgentAskFailed {
        code: meaning_of(&error, step),
        agent_id: agent_id.to_owned(),
        cost: None,
        cause: Some(error),
    }
}

fn meaning_of(error: &OrreryError, step: AskStep) -> AgentAskFailure {
    let mut code = match step {
        AskStep::Start => AgentAskFailure::StartFailed,
        AskStep::Answer => AgentAskFailure::AgentFailed,
    };
    let mut next: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(error) = next {
        let orrery = error.downcast_ref::<OrreryError>();
        if let Some(error) = orrery.filter(|error| error.is_orrery()) {
            let reason = error.detail("reason").and_then(|reason| reason.as_str());
            if let Some(known) = reason.and_then(known_reason) {
                return known;
            }
            match error.code() {
                ErrorCode::Cancelled => return AgentAskFailure::Cancelled,
                ErrorCode::NotSupported | ErrorCode::ConfigInvalid | ErrorCode::AgentModelNotFound => {
                    code = AgentAskFailure::Unsupported;
                }
                _ => {}
            }
        } else {
            let code = match orrery {
                Some(error) => rpc_code(error.downcast_ref(), error.downcast_ref()),
                None => rpc_code(error.downcast_ref(), error.downcast_ref()),
            };
            if code == Some(ACP_AUTH_REQUIRED) {
                return AgentAskFailure::NotSignedIn;
            }
        }
        next = error.source();
    }
    code
}
