//! Secret references for a Claude Agent SDK session (#1126), read and delivered the way the ACP route does
//! it (#336, #704): the same plan ([`plan_session_secrets`]), the same use check ([`check_secret_use`]),
//! and the session's [`AgentSecretDelivery`] deciding what reaches Claude.
//!
//! The SDK route spawns `claude` itself rather than through `AgentHost::spawn_agent`, so the reading the
//! host would do at spawn happens here, immediately before Orrery starts the person's `claude` for this
//! session, and only on Orrery's own machine. The agent's MCP servers are planned with it: Orrery runs
//! them itself (#1125), and a value reaches a server only in the variable its own `env` names. A value
//! reaches Claude only in a variable the agent's own `env` names, every variable a secret on this host is
//! read from is withheld from what Claude inherits, and the values are returned so the caller redacts
//! them from logs, errors and the run's events.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::secrets::{AgentSecretDelivery, AuthorizeSecretUse};
use orrery_contracts::agents::{AgentHost, HostSpec};
use orrery_guards::secrets::{EnvSecretDelivery, check_secret_use, fill_mcp_secrets, plan_session_secrets};
use orrery_hosts::local_host::read_local_secret;
use orrery_mcp::mcp_relay::RelayedMcpServer;
use orrery_model::secrets::literal_env;
use orrery_model::{AgentSpec, SecretsConfig};

/// What a session's `claude` is given from secret references.
#[derive(Clone, Default)]
pub struct ClaudeSdkSecrets {
    /// The agent variables filled from a secret, by name.
    pub env: IndexMap<String, String>,
    /// Variables Claude must not inherit from the daemon.
    pub withheld: Vec<String>,
    /// Every value read, for redaction. Never logged or shown.
    pub values: Vec<String>,
    /// The agent's MCP servers with their secret-backed variables filled, for Orrery to run.
    pub mcp_servers: Vec<RelayedMcpServer>,
}

/// Plan, check and read the secrets the agent's `env` refers to. Reads nothing it may not use.
pub async fn claude_sdk_secrets(
    host: &dyn AgentHost,
    agent: &AgentSpec,
    secrets: Option<&SecretsConfig>,
    authorize: Option<&AuthorizeSecretUse>,
    delivery: Option<Rc<dyn AgentSecretDelivery>>,
) -> Result<ClaudeSdkSecrets> {
    // The agent's env and its MCP servers' env: Orrery runs the servers itself (#1125), so each
    // reference there has a consumer and is checked and read like the agent's own.
    let plan = plan_session_secrets(host, agent, secrets)?;
    check_secret_use(&plan, host.id(), host.spec(), &agent.id, authorize).await?;
    let delivery = delivery.unwrap_or_else(|| Rc::new(EnvSecretDelivery));
    let asked = delivery.spawn_options(&plan);
    let deliveries = asked.secrets.unwrap_or_default();
    if !deliveries.is_empty() && delivery.kind() != EnvSecretDelivery.kind() {
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {} has driver: claude-agent-sdk, which delivers secrets only as environment variables; this \
                 session's secret delivery is '{}'.",
                agent.id,
                delivery.kind()
            ),
        )
        .with_details(json!({ "agentId": agent.id, "delivery": delivery.kind() })));
    }
    // The factory runs this route on Orrery's own machine only; checked again here, before any read.
    if !deliveries.is_empty() && !matches!(host.spec(), HostSpec::Local(_)) {
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {} has driver: claude-agent-sdk, whose secrets are read only on Orrery's own machine.",
                agent.id
            ),
        )
        .with_details(json!({ "agentId": agent.id, "host": host.id() })));
    }
    let mut read = ClaudeSdkSecrets {
        withheld: asked.withheld_env.unwrap_or_default(),
        ..Default::default()
    };
    let mut by_id = IndexMap::new();
    for delivery in &deliveries {
        let value = read_local_secret(&delivery.id, &delivery.source, host.id()).await?;
        read.values.push(value.clone());
        for name in &delivery.env {
            read.env.insert(name.clone(), value.clone());
        }
        by_id.insert(delivery.id.clone(), value);
    }
    read.mcp_servers = fill_mcp_secrets(&plan, &by_id)
        .into_iter()
        .map(|server| RelayedMcpServer {
            env: literal_env(&server.env).into_iter().collect(),
            name: server.name,
            command: server.command,
            args: server.args,
        })
        .collect();
    Ok(read)
}
