//! The capability set each agent gets at its own scope (#335), for `config.get` (the active
//! configuration) and a `config.set` validation (a candidate), so the app can preview what an
//! edit changes before it is saved and applied. Static: no skill content is read and no host
//! is contacted. Only identities and sources leave here, never a definition.

use orrery_base::Json;
use orrery_model::AgentSpec;
use orrery_model::capabilities::{self, AgentCapabilities, ResolveCapabilitiesInput, resolve_capabilities};
use orrery_protocol::generated::config::{
    CapabilityIssue, ConfigAgentCapabilitiesMcpServers, ConfigAgentCapabilitiesSkills,
};
use orrery_protocol::{ConfigAgentCapabilities, ConfigEffectiveCapabilities};

use crate::config_model::or_empty;
use crate::schemas::parse_config;

/// `None` when the value is not a valid configuration: there is no set to report.
pub fn effective_capabilities(raw: Option<&Json>) -> Option<ConfigEffectiveCapabilities> {
    let config = parse_config(or_empty(raw)).ok()?;
    let capabilities = |agent: &AgentSpec| {
        let resolved = resolve_capabilities(ResolveCapabilitiesInput {
            catalog: config.capabilities.as_ref(),
            agent: AgentCapabilities {
                id: &agent.id,
                mcp_servers: &agent.mcp_servers,
                capabilities: agent.capabilities.as_ref(),
            },
            ..ResolveCapabilitiesInput::default()
        });
        let servers = resolved.manifest.mcp_servers.into_iter();
        let skills = resolved.manifest.skills.into_iter();
        ConfigAgentCapabilities {
            mcp_servers: servers
                .map(|server| ConfigAgentCapabilitiesMcpServers {
                    id: server.id,
                    source: server.source,
                    catalog: server.catalog,
                })
                .collect(),
            skills: skills
                .map(|skill| ConfigAgentCapabilitiesSkills {
                    id: skill.id,
                    source: skill.source,
                    version: skill.version,
                    digest: skill.digest,
                })
                .collect(),
            errors: issues(resolved.errors),
            warnings: issues(resolved.warnings),
        }
    };
    let agents = config.agents.iter();
    Some(ConfigEffectiveCapabilities {
        agents: agents.map(|agent| (agent.id.clone(), capabilities(agent))).collect(),
    })
}

fn issues(issues: Vec<capabilities::CapabilityIssue>) -> Vec<CapabilityIssue> {
    let view = |issue: capabilities::CapabilityIssue| CapabilityIssue {
        path: issue.path,
        message: issue.message,
    };
    issues.into_iter().map(view).collect()
}
