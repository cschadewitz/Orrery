//! The agents: their health, a ping, and whether a command is on this machine.

use std::rc::Rc;

use orrery_auth::method::ConfigurationAccess;
use orrery_auth::{MethodContext, MethodTable};
use orrery_base::Result;
use orrery_protocol::ProtocolFault;
use orrery_protocol::generated::agents::AgentsListParams;
use orrery_reads::agent_detect::{DetectEnvironment, detect_agent_commands};
use orrery_reads::agent_model::AgentModel;

use super::row;
use crate::generated::methods::AGENT_METHODS;

/// `agentMethods` of daemon/src/methods.ts.
pub fn add(table: &mut MethodTable, model: &Rc<AgentModel>) {
    // Its pool fields (#1237) are configuration and this daemon's load on each remote, which
    // `agents.read` alone does not cover: they are built only for a caller that also holds
    // `config.read`, checked against its current credential through the guard's
    // `configuration_authority`. A context without that authority sees none (fails closed).
    row!(table, in AGENT_METHODS,
        model,
        "agents.list",
        |agents, AgentsListParams {}, ctx| {
            let pools = may_read_configuration(&ctx).await?;
            agents.agents_list(pools).await
        }
    );
    // Handshake with one agent from this process, record it, push `agent.changed`.
    row!(table, in AGENT_METHODS, model, "agents.ping", |agents, params, _ctx| {
        agents.ping(&params).await
    });
    // Whether a preset's or a configured agent's command resolves on this machine, looked at and
    // never run (#1370). Only ids the daemon knows; no caller-chosen path.
    row!(table, in AGENT_METHODS, model, "agents.detect", |agents, params, _ctx| {
        let env = DetectEnvironment::of_process();
        detect_agent_commands(&params, |id| agents.detectable(id), &env, orrery_js::date::now).await
    });
}

/// Whether the caller may read configuration now: false on a refusal, or with no guard to ask.
async fn may_read_configuration(ctx: &MethodContext) -> Result<bool> {
    let Some(authority) = &ctx.configuration_authority else {
        return Ok(false);
    };
    let Err(error) = authority(ConfigurationAccess::READ).await else {
        return Ok(true);
    };
    let refused = ProtocolFault::of(&error)
        .is_some_and(|fault| matches!(fault.code.as_str(), "AUTH_FORBIDDEN" | "AUTH_REQUIRED" | "AUTH_INVALID"));
    if refused { Ok(false) } else { Err(error) }
}
