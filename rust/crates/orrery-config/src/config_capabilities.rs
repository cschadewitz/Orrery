//! The capability set each agent gets at its own scope (#335), for `config.get` (the active
//! configuration) and a `config.set` validation (a candidate), so the app can preview what an
//! edit changes before it is saved and applied. Static: no skill content is read and no host
//! is contacted. Only identities and sources leave here, never a definition.

use orrery_base::Json;
use orrery_protocol::ConfigEffectiveCapabilities;

use crate::config_model::or_empty;
use crate::schemas::parse_config;
use crate::stand_in::resolve_capabilities;

/// `None` when the value is not a valid configuration: there is no set to report.
pub fn effective_capabilities(raw: Option<&Json>) -> Option<ConfigEffectiveCapabilities> {
    let config = parse_config(or_empty(raw)).ok()?;
    let agents = config
        .agents
        .iter()
        .map(|agent| {
            (
                agent.id.clone(),
                resolve_capabilities(config.capabilities.as_ref(), agent),
            )
        })
        .collect();
    Some(ConfigEffectiveCapabilities { agents })
}
