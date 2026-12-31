//! Candidate-local references are validated identically for raw, patch and structured writes.

use std::collections::HashSet;

use orrery_model::OrreryConfig;
use orrery_protocol::ConfigValidationError;

pub fn config_reference_errors(config: &OrreryConfig) -> Vec<ConfigValidationError> {
    let mut errors = Vec::new();
    let mut error = |path: String, message: &str| {
        errors.push(ConfigValidationError {
            path,
            message: message.to_owned(),
        });
    };
    let mut hosts = HashSet::new();
    let mut agents = HashSet::new();
    for (index, host) in config.hosts.iter().enumerate() {
        if !hosts.insert(host.id()) {
            error(format!("hosts[{index}].id"), "Host ID is already configured.");
        }
    }
    for (index, agent) in config.agents.iter().enumerate() {
        if !agents.insert(agent.id.as_str()) {
            error(format!("agents[{index}].id"), "Agent ID is already configured.");
        }
        if !hosts.contains(agent.host_id.as_str()) {
            error(
                format!("agents[{index}].hostId"),
                "Selected host is not configured; retain the referenced host or explicitly update this agent.",
            );
        }
        // Model availability is session-dependent. The runtime validates offered models,
        // using configured declarations only when the session has no model option.
    }
    for (role, id) in &config.roles {
        if !agents.contains(id.as_str()) {
            error(
                format!("roles.{role}"),
                "Selected agent is not configured; retain the referenced agent or explicitly update this role.",
            );
        }
    }
    if !hosts.contains(config.workspace.host_id()) {
        error(
            "workspace.hostId".to_owned(),
            "Selected workspace host is not configured.",
        );
    }
    errors
}
