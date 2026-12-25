//! The provider guards Orrery applies, one per agent product, and the session factory wrapper.

pub mod cline;
pub mod copilot_cli;
mod copilot_windows;
mod grants;
mod guard;
mod launch;
pub mod open_code;

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::OpenSession;
use orrery_model::AgentSpec;

use cline::ClineGuard;
use copilot_cli::CopilotCliGuard;
use open_code::OpenCodeGuard;

pub(crate) use grants::current_value;
pub use guard::ProviderGuard;
pub use launch::{Environment, FileDigest, sha256_file};

/// Every provider guard. Add a provider's guard here, one line, in its own module.
pub fn provider_guards() -> Vec<Rc<dyn ProviderGuard>> {
    vec![
        Rc::new(CopilotCliGuard::default()),
        Rc::new(OpenCodeGuard::default()),
        Rc::new(ClineGuard::default()),
    ]
}

/// The guard responsible for this agent, if any. Two matching guards is a configuration error.
pub fn provider_guard_for(
    agent: &AgentSpec,
    guards: &[Rc<dyn ProviderGuard>],
) -> Result<Option<Rc<dyn ProviderGuard>>> {
    let matching: Vec<_> = guards.iter().filter(|guard| guard.matches(agent)).collect();
    if matching.len() > 1 {
        let ids: Vec<_> = matching.iter().map(|guard| guard.id()).collect();
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!(
                "Agent '{}' matches more than one provider ({}).",
                agent.id,
                ids.join(", ")
            ),
        )
        .with_details(json!({ "agentId": agent.id })));
    }
    Ok(matching.first().map(|guard| Rc::clone(guard)))
}

/// `open` with the matching provider's checks around it. Agents no guard recognises open
/// exactly as before.
pub fn with_provider_guards(open: OpenSession) -> OpenSession {
    with_guards(open, provider_guards())
}

/// [`with_provider_guards`], with `guards` for [`provider_guards`].
pub fn with_guards(open: OpenSession, guards: Vec<Rc<dyn ProviderGuard>>) -> OpenSession {
    let guards: Rc<[Rc<dyn ProviderGuard>]> = guards.into();
    Rc::new(move |mut options| {
        let (open, guards) = (Rc::clone(&open), Rc::clone(&guards));
        Box::pin(async move {
            let Some(guard) = provider_guard_for(&options.agent, &guards)? else {
                return open(options).await;
            };
            // A guarded agent's pinned behaviour is what its provider vouches for, and questions were
            // not part of it (#1133): it is not offered form elicitation, and refuses it as before.
            options.ask_elicitation = None;
            let prepared = guard.prepare(options).await?;
            guard.guard(open(prepared).await?)
        })
    })
}
