//! The grant a feedback trigger's trusted `prepare` or `verify` step gives its command step (#449;
//! experimental flag `feedback-triggers`, #1852), in place of an allow rule in the agent's policy.
//! Design: docs/feedback-triggers.md, "Profile digest".
//!
//! The grant is scoped to one execution: the session runs the command only in the run it names
//! and only for exactly its argv (`TrustedCommandGrant` in orrery-contracts), and `confirm` re-reads
//! the binding just before the command runs. It holds only while the binding the run was admitted
//! under still exists, is enabled, is at the revision the batch was sealed under, and still names
//! this argv as its `prepare` or one of its `verify` vectors. Anything else refuses the command,
//! so a disable, an unenrollment or any change to the binding stops the commands of runs it
//! admitted earlier. Nothing is written anywhere, so nothing outlives the run.

use std::rc::Rc;

use orrery_base::{LocalBoxFuture, Result};
use orrery_model::{FeedbackBinding, FeedbackBindingState};

/// The binding a run was admitted under, as its sealed batch records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackAdmittedBinding {
    pub binding_id: String,
    pub binding_revision: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackCommandRole {
    Prepare,
    Verify,
}

impl FeedbackCommandRole {
    pub fn as_str(self) -> &'static str {
        match self {
            FeedbackCommandRole::Prepare => "prepare",
            FeedbackCommandRole::Verify => "verify",
        }
    }
}

/// Why `argv` may not run as `role` for a run admitted under `admitted`, or `None` when it may.
/// `binding` is the binding as it reads now.
pub fn feedback_trusted_command_problem(
    admitted: &FeedbackAdmittedBinding,
    binding: Option<&FeedbackBinding>,
    role: FeedbackCommandRole,
    argv: &[String],
) -> Option<String> {
    let FeedbackAdmittedBinding {
        binding_id,
        binding_revision,
    } = admitted;
    let Some(binding) = binding.filter(|binding| binding.binding_id == *binding_id) else {
        return Some(format!("binding {binding_id} is gone"));
    };
    if binding.revision != *binding_revision {
        let now = binding.revision;
        return Some(format!(
            "binding {binding_id} is at revision {now}, not {binding_revision}"
        ));
    }
    if binding.state != FeedbackBindingState::Enabled {
        return Some(format!("binding {binding_id} is {}", binding.state));
    }
    let vectors = match role {
        FeedbackCommandRole::Prepare => binding.prepare.as_slice(),
        FeedbackCommandRole::Verify => &binding.verify,
    };
    if !vectors.iter().any(|vector| vector == argv) {
        return Some(format!("binding {binding_id} has no such {} command", role.as_str()));
    }
    None
}

/// Reads the binding as it is now.
pub type FeedbackBindingReader = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Option<FeedbackBinding>>>>;

/// The grant for the `trusted` option of a command step: `confirm` re-reads the binding and checks it
/// with `feedback_trusted_command_problem`. A read that fails refuses.
#[derive(Clone)]
pub struct FeedbackTrustedCommand {
    pub source: String,
    admitted: FeedbackAdmittedBinding,
    role: FeedbackCommandRole,
    argv: Vec<String>,
    read_binding: FeedbackBindingReader,
}

impl FeedbackTrustedCommand {
    pub fn new(
        admitted: FeedbackAdmittedBinding,
        role: FeedbackCommandRole,
        argv: Vec<String>,
        read_binding: FeedbackBindingReader,
    ) -> Self {
        FeedbackTrustedCommand {
            source: format!("feedback-trigger:{}@{}", admitted.binding_id, admitted.binding_revision),
            admitted,
            role,
            argv,
            read_binding,
        }
    }

    pub async fn confirm(&self) -> Result<bool> {
        let binding = (self.read_binding)().await?;
        let problem = feedback_trusted_command_problem(&self.admitted, binding.as_ref(), self.role, &self.argv);
        Ok(problem.is_none())
    }
}

#[cfg(test)]
mod tests;
