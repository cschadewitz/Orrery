//! What a session, its host and its secret delivery say to one another (#336), from
//! packages/agents/src/secrets.ts. The planning and the checks are in `orrery-guards`.

use std::rc::Rc;

use orrery_base::{LocalBoxFuture, Result};

use super::host::SecretDelivery;
use super::model::AgentSpec;

/// What a use of a secret is for, when it is not delivery to an agent or MCP server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretPurpose {
    /// A judge connection's own use of a secret pinned to a destination (#701).
    ReviewJudge,
}

impl SecretPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            SecretPurpose::ReviewJudge => "review-judge",
        }
    }
}

/// One use of a secret a session is about to make: what a use check decides on (#336).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretUse {
    pub secret: String,
    /// `env` or `file`.
    pub provider: String,
    pub host_id: String,
    /// The host's execution endpoint as configured now (`secret_host_binding`): it changes when the
    /// same host id is pointed at another machine, user, port, ssh binary or shell, so a grant made
    /// for one endpoint never covers a replacement.
    pub host_binding: String,
    pub agent_id: String,
    /// `None` for delivery to an agent or MCP server. `ReviewJudge` (#701) for a judge connection's
    /// own use of a secret pinned to `destination`; a grant covers it only when it names the same
    /// purpose and destination.
    pub purpose: Option<SecretPurpose>,
    pub destination: Option<String>,
    /// With `purpose`: where the value is read (`secret_source_binding`). A judge grant names it.
    pub source_binding: Option<String>,
}

/// The server-verified use check (#336): resolves when whoever this session is for may use every
/// one of the uses now, and fails (with an `OrreryError`, which the session passes on) when not. It
/// is asked at every open, immediately before the host reads anything, so a revoked grant stops the
/// next session. A session given none delivers no secret at all.
pub type AuthorizeSecretUse = Rc<dyn Fn(Vec<SecretUse>) -> LocalBoxFuture<'static, Result<()>>>;

/// An MCP server's variable filled from a secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSecret {
    /// The server's place in the agent's `mcpServers`.
    pub server: usize,
    pub name: String,
    pub secret: String,
}

/// What a session asks its host to read and deliver when it starts the agent.
#[derive(Clone, Debug)]
pub struct SessionSecretPlan {
    /// The agent with literal env only, its MCP servers' references removed (`mcp_secrets` has them).
    pub agent: AgentSpec,
    /// One entry per secret: where it is read, and the agent variables it fills.
    pub deliveries: Vec<SecretDelivery>,
    /// MCP server env variables filled from a secret, by server index.
    pub mcp_secrets: Vec<McpSecret>,
    /// Variables the agent must not inherit: every `provider: env` source of a secret bound to this
    /// host, referenced by this agent or not.
    pub withheld_env: Vec<String>,
}

/// What `spawn_agent` is given so the host reads a plan's secrets and delivers them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretSpawnOptions {
    pub secrets: Option<Vec<SecretDelivery>>,
    pub withheld_env: Option<Vec<String>>,
}

/// How an agent is given the secrets its own `env` refers to (#704). The host always reads every
/// secret the plan names, since Orrery needs the values of those its MCP servers use and redacts all
/// of them; the strategy decides what of that reaches the agent process.
///
/// Orrery has one strategy today, `ENV_SECRET_DELIVERY`: each value is put in the agent's
/// environment, which is how every agent Orrery runs reads its keys. A key store or broker that
/// gives the agent a handle, and hands the value over only once the session is admitted, is a second
/// strategy behind this same interface; nothing else in a session depends on which one is in use.
pub trait AgentSecretDelivery {
    /// A short name for logs and errors, such as `env`.
    fn kind(&self) -> &str;
    fn spawn_options(&self, plan: &SessionSecretPlan) -> SecretSpawnOptions;
}
