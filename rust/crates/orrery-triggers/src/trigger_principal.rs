//! The trigger principal (#449; experimental flag `feedback-triggers`, #1852): the restricted
//! identity a binding's runs are admitted as. Design: docs/feedback-triggers.md, "Enrollment".
//!
//! Enrollment issues one credential per binding, for the principal
//! `feedback-trigger.<bindingId>`, with exactly four permissions (`runs.start`, `runs.read`,
//! `artifacts.read`, `runs.control`), the binding's one workflow, and run scope `owned`. A
//! restricted scope never holds a workspace-wide permission, so it can never answer an input,
//! grant a permission, write config or touch a plan. Its token is not kept anywhere: the daemon
//! admits as it in process, by credential id, and nothing outside the daemon ever presents it.
//!
//! The same credential carries the binding's token grant (`feedbackSecrets`, #2152): one entry for
//! its source secret (`feedback-source`) and one for its publish secret (`feedback-publisher`), each
//! exactly as the secret catalog pins it at enrollment. That grant is what the daemon's token reads
//! check (`orrery_auth::feedback_secret`), per read, against the catalog as it is then: a secret
//! re-pinned or moved since enrollment is refused until the binding is enrolled again. A credential
//! naming any other token use is not this grant (`principal-revoked`). A credential issued before
//! #2152 names none: it still admits, and every token read for it is refused
//! (`source-secret-unavailable`). Only a new enrollment issues a credential (disable, unenroll,
//! enroll); `orrery triggers enroll --update` re-verifies the profile and keeps the credential it
//! has, so it adds no grant.
//!
//! Every admission re-reads the binding and then the credential
//! ([`resolve_current_trigger_principal`]). A binding that is gone, disabled, suspended or at another
//! revision than the batch was sealed under refuses with `binding-not-current`, so unenrollment and
//! every change to a binding end its authority whatever a caller loaded earlier. A credential that is
//! revoked, expired, unknown or unreadable, or whose record no longer matches the grant issued here
//! (a hand-edited file widening it), refuses with `principal-revoked`: admission fails closed and the
//! binding suspends until a person acts. Rotating the credential (`orrery auth rotate`) revokes the
//! one the binding names, so it refuses the same way until re-enrolled.
//!
//! From packages/daemon/src/triggers/trigger-principal.ts. Issuing, revoking and reconciling these
//! credentials is the `orrery triggers` command's; the daemon only checks them.

use std::collections::HashSet;

use orrery_auth::credentials::CredentialStore;
use orrery_auth::principal::{FeedbackSecretGrant, FeedbackSecretPurpose, Grant, Permission, Principal, RunScope};
use orrery_base::Result;
use orrery_model::{FeedbackBinding, FeedbackBindingState};
use orrery_store::FileFeedbackBindingStore;

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

/// The permissions a trigger principal holds: no more, no fewer.
pub const TRIGGER_PRINCIPAL_PERMISSIONS: [Permission; 4] = [
    Permission::RunsStart,
    Permission::RunsRead,
    Permission::ArtifactsRead,
    Permission::RunsControl,
];

const PRINCIPAL_PREFIX: &str = "feedback-trigger.";

/// The principal name for a binding. Credential principal names allow no `:`.
pub fn trigger_principal_name(binding_id: &str) -> String {
    format!("{PRINCIPAL_PREFIX}{binding_id}")
}

/// The binding id a trigger principal is named for ([`trigger_principal_name`]).
pub(crate) fn binding_id_of(principal_id: &str) -> &str {
    principal_id.strip_prefix(PRINCIPAL_PREFIX).unwrap_or_default()
}

/// Whether a token grant stays within `binding`'s own two uses: each entry its source secret for
/// `feedback-source` or its publish secret for `feedback-publisher`, at most one of each. None at
/// all is within it (a credential from before the grant existed reads no token).
pub fn trigger_token_grant_within(grant: Option<&FeedbackSecretGrant>, binding: &FeedbackBinding) -> bool {
    let mut uses = HashSet::new();
    grant.into_iter().flatten().all(|entry| {
        let own = match entry.purpose {
            FeedbackSecretPurpose::Source => &binding.source_secret,
            FeedbackSecretPurpose::Publisher => &binding.publish_secret,
        };
        entry.secret == *own && uses.insert(entry.purpose)
    })
}

/// Why a binding has no principal to admit as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerPrincipalRefusal {
    PrincipalRevoked,
    BindingNotCurrent,
}

impl TriggerPrincipalRefusal {
    pub const fn as_str(self) -> &'static str {
        match self {
            TriggerPrincipalRefusal::PrincipalRevoked => "principal-revoked",
            TriggerPrincipalRefusal::BindingNotCurrent => "binding-not-current",
        }
    }
}

/// The credential check alone: the principal `binding` names, re-read now. Anything but the exact
/// grant issued for this binding is `None` (`principal-revoked`), a token grant naming any use but
/// the binding's own two included. It trusts `binding` as given; admission uses
/// [`resolve_current_trigger_principal`], which re-reads the binding first.
pub fn resolve_trigger_principal(credentials: &CredentialStore, binding: &FeedbackBinding) -> Option<Principal> {
    let named = binding.principal.as_ref()?;
    if named.id != trigger_principal_name(&binding.binding_id) {
        return None;
    }
    let principal = credentials.current(&named.credential_id).ok()?;
    let scope = &principal.scope;
    let one_workflow = matches!(&scope.workflows, Grant::Only(ids) if *ids == [binding.workflow_id.as_str()]);
    let exact = principal.id == named.id
        && principal.permissions.len() == TRIGGER_PRINCIPAL_PERMISSIONS.len()
        && TRIGGER_PRINCIPAL_PERMISSIONS
            .iter()
            .all(|permission| principal.permissions.contains(permission))
        && scope.runs == RunScope::Owned
        && one_workflow
        && scope.plans.is_none()
        && principal.secrets.is_none()
        && principal.capabilities.is_none()
        && principal.disclosures.is_none()
        && trigger_token_grant_within(principal.feedback_secrets.as_ref(), binding);
    exact.then_some(principal)
}

/// The binding as the store has it now, and the principal it admits as.
#[derive(Clone, Debug, PartialEq)]
pub struct CurrentTriggerPrincipal {
    pub principal: Principal,
    pub binding: FeedbackBinding,
}

/// The principal to admit a batch sealed under `binding_id` at `revision` as, with the binding
/// re-read from the store now: it must still exist, be enabled and be at that revision, and the
/// credential it names must be the exact grant issued for it. A binding the store cannot read is an
/// error. Reads only.
pub async fn resolve_current_trigger_principal(
    credentials: &CredentialStore,
    bindings: &FileFeedbackBindingStore,
    binding_id: &str,
    revision: i64,
) -> Result<std::result::Result<CurrentTriggerPrincipal, TriggerPrincipalRefusal>> {
    let current = |binding: &FeedbackBinding| {
        binding.binding_id == binding_id
            && binding.revision == revision
            && binding.state == FeedbackBindingState::Enabled
    };
    let Some(binding) = bindings.get(binding_id).await?.filter(current) else {
        return Ok(Err(TriggerPrincipalRefusal::BindingNotCurrent));
    };
    Ok(match resolve_trigger_principal(credentials, &binding) {
        Some(principal) => Ok(CurrentTriggerPrincipal { principal, binding }),
        None => Err(TriggerPrincipalRefusal::PrincipalRevoked),
    })
}
