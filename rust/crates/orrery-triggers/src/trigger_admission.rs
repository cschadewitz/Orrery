//! In-process admission for the feedback dispatcher (#452; experimental flag `feedback-triggers`,
//! #1852). Design: docs/feedback-triggers.md, "Dispatch through existing admission". From
//! packages/daemon/src/triggers/trigger-admission.ts.
//!
//! A batch's intent is admitted through the same retry-safe direct admission `runs.admit` uses,
//! as the binding's trigger principal, never as the daemon or an operator:
//!
//! - The expected scope is the binding's principal and the daemon's own workspace: an intent for
//!   another principal or workspace is refused before anything is asked.
//! - The binding is re-read from the bindings store, and then the principal, at every
//!   authorization step ([`resolve_current_trigger_principal`]): the binding must still exist, be
//!   enabled and be at the revision the batch was sealed under, and its credential must be the
//!   exact grant issued at enrollment. The binding a caller passed in is never the authority.
//! - The dispatcher's effect boundary ([`FeedbackDispatchBoundary::check`]: its lease and lane, the
//!   binding revision, the profile) is checked at the same steps, so a dispatcher that lost its
//!   lease, or a binding that changed after the intent was stored, admits nothing.
//! - The pull request's head branch and the batch's head are allowed for this one admission
//!   (`git_ref_allowance`) because the binding, not a caller, named them; the admission records the
//!   allowance, and its replay and recovery need the same one. The wire `runs.admit` path is
//!   unchanged.
//! - [`TriggerAdmission::lookup`] only reads: the admission under the key, or `None`.
//! - [`TriggerAuthorities::authority`] is the same authority for recovery (find, reconcile, fence):
//!   `Current` requires the binding enabled at the given revision on every check, `Read` only that
//!   the stored binding still names the exact grant.
//!
//! Answers, mapped for the dispatcher: an accepted admission; a final refusal (`GIT_REF_MOVED` is
//! `HeadMoved`, a different command under the key is `RetryConflict`, a fenced key or a known
//! refusal before the key was claimed is `AdmissionRefused`); an admission that needs reconciling;
//! or not known yet. An error is final only when nothing was claimed under the key, which is looked
//! up, and its code is a known refusal; otherwise it stays not known and the dispatcher asks again
//! under the same key.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::errors::{auth_forbidden, auth_invalid};
use orrery_auth::guard::Authorizer;
use orrery_auth::principal::{Permission, Principal, holds};
use orrery_base::{ErrorCode, Json, OrreryError, Result, Subscription};
use orrery_control::admission_retry::{AdmissionAuthorities, AdmissionRetryModel, PrincipalAdmissionAuthority};
use orrery_control::principals::LivePrincipal;
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::{RetryLookup, RetryOptions, RetryResult};
use orrery_model::submission::{
    DirectAdmissionAuthority, DirectAdmissionCommand, DirectAdmissionResult, GitRefAllowance, RunAdmissionVerifier,
    SubmissionAuthority,
};
use orrery_model::{FeedbackBinding, FeedbackDispatchIntent, MutationActor};
use orrery_protocol::errors::{ProtocolFault, ProtocolOnlyErrorCode};
use orrery_store::FileFeedbackBindingStore;

use crate::dispatcher::{
    FeedbackAdmissionAnswer, FeedbackAdmissionRefusal, FeedbackDispatchBoundary, feedback_boundary_refusal,
};
use crate::trigger_principal::{
    TriggerPrincipalRefusal, binding_id_of, resolve_current_trigger_principal, resolve_trigger_principal,
    trigger_principal_name,
};

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

/// The maintenance fence for reconciling, which can create the reserved run.
pub type NewAdmission = Rc<dyn Fn() -> Result<()>>;

/// The daemon's retry-safe admissions, as a trigger asks them.
#[async_trait(?Send)]
pub trait TriggerAdmissions {
    async fn admit_retry(
        &self,
        command: &DirectAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<RetryResult<DirectAdmissionResult>>;
    async fn find(&self, idempotency_key: &str, authorities: Rc<dyn AdmissionAuthorities>)
    -> Result<RetryLookup<Json>>;
    async fn reconcile(
        &self,
        operation_id: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
        new_admission: NewAdmission,
    ) -> Result<RetryResult<Json>>;
    async fn fence(
        &self,
        idempotency_key: &str,
        workflow_id: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
    ) -> Result<RetryLookup<Json>>;
}

#[async_trait(?Send)]
impl TriggerAdmissions for AdmissionRetryModel {
    async fn admit_retry(
        &self,
        command: &DirectAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<RetryResult<DirectAdmissionResult>> {
        AdmissionRetryModel::admit_retry(self, command, retry, authority).await
    }

    async fn find(
        &self,
        idempotency_key: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
    ) -> Result<RetryLookup<Json>> {
        AdmissionRetryModel::find(self, idempotency_key, &*authorities).await
    }

    async fn reconcile(
        &self,
        operation_id: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
        new_admission: NewAdmission,
    ) -> Result<RetryResult<Json>> {
        AdmissionRetryModel::reconcile(self, operation_id, &*authorities, &*new_admission, None).await
    }

    async fn fence(
        &self,
        idempotency_key: &str,
        workflow_id: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
    ) -> Result<RetryLookup<Json>> {
        AdmissionRetryModel::fence(self, idempotency_key, workflow_id, &*authorities).await
    }
}

/// A refusal that names no admission.
pub(crate) fn refused(reason: FeedbackAdmissionRefusal) -> FeedbackAdmissionAnswer {
    FeedbackAdmissionAnswer::Refused {
        reason,
        operation_id: None,
        admission_id: None,
    }
}

const NOT_KNOWN: FeedbackAdmissionAnswer = FeedbackAdmissionAnswer::Pending { operation_id: None };

/// The answer a resolved admission gives the dispatcher.
pub fn trigger_admission_answer(response: RetryResult<DirectAdmissionResult>) -> FeedbackAdmissionAnswer {
    let (operation_id, result) = match response {
        RetryResult::Resolved {
            operation_id, result, ..
        } => (operation_id, result),
        RetryResult::InProgress { operation_id, .. } => {
            return FeedbackAdmissionAnswer::Pending {
                operation_id: Some(operation_id),
            };
        }
    };
    let refused = |reason, operation_id, admission_id| FeedbackAdmissionAnswer::Refused {
        reason,
        operation_id: Some(operation_id),
        admission_id: Some(admission_id),
    };
    match result {
        DirectAdmissionResult::Accepted { admission_id, run_id } => FeedbackAdmissionAnswer::Accepted {
            operation_id,
            admission_id,
            run_id,
        },
        DirectAdmissionResult::Fenced { admission_id } => {
            refused(FeedbackAdmissionRefusal::AdmissionRefused, operation_id, admission_id)
        }
        // Recorded as final by admission: the ref no longer named the batch's head.
        DirectAdmissionResult::RecoverableFailure {
            admission_id, failure, ..
        } if failure.code == ErrorCode::GitRefMoved => {
            refused(FeedbackAdmissionRefusal::HeadMoved, operation_id, admission_id)
        }
        DirectAdmissionResult::RecoverableFailure {
            admission_id, run_id, ..
        } => FeedbackAdmissionAnswer::Reconcile {
            operation_id,
            admission_id,
            run_id,
        },
        DirectAdmissionResult::Prepared { .. } => FeedbackAdmissionAnswer::Pending {
            operation_id: Some(operation_id),
        },
    }
}

/// [`trigger_admission_answer`], of a receipt as the claims keep it.
pub(crate) fn recorded_answer(receipt: RetryResult<Json>) -> Result<FeedbackAdmissionAnswer> {
    let read = |result| from_value(result).map_err(OrreryError::foreign);
    Ok(trigger_admission_answer(receipt.try_map(read)?))
}

/// What an authority to find, reconcile or fence an admission must hold at every check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerAuthorityMode {
    /// The binding is enabled at the given revision: for anything that can finish a run.
    Current,
    /// The stored binding still names the grant: for a fence, which can only stop a run.
    Read,
}

/// Where a trigger's authority is read, at every check.
#[derive(Clone)]
pub struct TriggerAuthorities {
    /// The daemon's workspace: the only one a trigger admits into.
    pub workspace_id: String,
    pub credentials: Rc<CredentialStore>,
    /// The bindings as they stand; re-read at every authorization step.
    pub bindings: Rc<FileFeedbackBindingStore>,
    pub authorizer: Rc<Authorizer>,
}

/// Which stored binding an authority holds under.
#[derive(Clone)]
enum Expected {
    /// A lookup grants nothing: the binding need only still exist (enabled or not), and its
    /// credential still be the exact grant.
    Stored,
    At {
        binding_id: String,
        revision: i64,
    },
}

/// The dispatcher's boundary, checked while its admission call lasts.
#[derive(Clone)]
struct Admitting {
    boundary: FeedbackDispatchBoundary,
    open: Rc<Cell<bool>>,
}

impl Admitting {
    async fn check(&self) -> Result<()> {
        if !self.open.get() {
            return Ok(());
        }
        (self.boundary.check)()
            .await
            .map_err(|error| match feedback_boundary_refusal(&error) {
                Some(_) => error,
                None => auth_invalid(),
            })
    }
}

/// The trigger principal's authority to admit a run, with one ref allowed at one object. Set only
/// here, by trusted in-process composition, never from the wire.
pub struct TriggerDirectAuthority {
    own: PrincipalAdmissionAuthority,
    allowance: GitRefAllowance,
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for TriggerDirectAuthority {
    fn workspace_id(&self) -> &str {
        self.own.workspace_id()
    }

    fn actor(&self) -> &MutationActor {
        DirectAdmissionAuthority::actor(&self.own)
    }

    async fn authorize(&self, command: &DirectAdmissionCommand) -> Result<()> {
        self.own.authorize(command).await
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.own.on_run_admitted(run_id).await
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        self.own.verifier()
    }

    fn git_ref_allowance(&self) -> Option<&GitRefAllowance> {
        Some(&self.allowance)
    }
}

/// A trigger's authority for one intent.
#[derive(Clone)]
pub struct TriggerAuthority {
    pub direct: Rc<TriggerDirectAuthority>,
    /// What a check of the authority itself asks of the principal.
    permission: Permission,
}

#[async_trait(?Send)]
impl AdmissionAuthorities for TriggerAuthority {
    fn principal_id(&self) -> &str {
        &self.direct.own.actor.principal_id
    }

    fn workspace_id(&self) -> &str {
        &self.direct.own.workspace_id
    }

    async fn check(&self) -> Result<()> {
        match holds(&(self.direct.own.principal)().await?, self.permission) {
            true => Ok(()),
            false => Err(auth_forbidden()),
        }
    }

    async fn request(&self) -> Result<Rc<dyn SubmissionAuthority>> {
        let message = "a trigger submits no requests";
        Err(OrreryError::new(ErrorCode::NotSupported, message))
    }

    async fn direct(&self) -> Result<Rc<dyn DirectAdmissionAuthority>> {
        Ok(self.direct.clone())
    }
}

impl TriggerAuthorities {
    /// The scope checks no credential can widen: this daemon's workspace, the binding's repository
    /// and workflow.
    fn out_of_scope(&self, binding: &FeedbackBinding, intent: &FeedbackDispatchIntent) -> bool {
        binding.workspace_id != self.workspace_id
            || intent.lane.workspace_id != self.workspace_id
            || intent.lane.repository_id != binding.repository_id
            || intent.command.workflow_id != binding.workflow_id
    }

    /// The trigger principal of an intent, re-read now with its binding.
    async fn principal(&self, principal_id: &str, expected: &Expected) -> Result<Principal> {
        let now = match expected {
            Expected::Stored => {
                let stored = self.bindings.get(binding_id_of(principal_id)).await?;
                stored.and_then(|stored| resolve_trigger_principal(&self.credentials, &stored))
            }
            Expected::At { binding_id, revision } => {
                resolve_current_trigger_principal(&self.credentials, &self.bindings, binding_id, *revision)
                    .await?
                    .ok()
                    .map(|current| current.principal)
            }
        };
        now.filter(|principal| principal.id == principal_id)
            .ok_or_else(auth_invalid)
    }

    /// The authority to admit or look up `intent` as its binding's trigger principal, with the
    /// intent's ref and head allowed for it alone. Every check re-reads the binding and its
    /// credential, and checks `admitting` when given.
    fn acting(
        &self,
        intent: &FeedbackDispatchIntent,
        credential_id: &str,
        permission: Permission,
        expected: Expected,
        admitting: Option<Admitting>,
    ) -> Rc<TriggerAuthority> {
        let (own, principal_id) = (self.clone(), intent.principal_id.clone());
        let principal: LivePrincipal = Rc::new(move || {
            let (own, principal_id) = (own.clone(), principal_id.clone());
            let (expected, admitting) = (expected.clone(), admitting.clone());
            Box::pin(async move {
                if let Some(admitting) = admitting {
                    admitting.check().await?;
                }
                own.principal(&principal_id, &expected).await
            })
        });
        let direct = Rc::new(TriggerDirectAuthority {
            own: PrincipalAdmissionAuthority {
                workspace_id: self.workspace_id.clone(),
                actor: MutationActor {
                    credential_id: Some(credential_id.to_owned()),
                    ..MutationActor::new(intent.principal_id.clone())
                },
                principal,
                authorizer: self.authorizer.clone(),
            },
            allowance: GitRefAllowance {
                git_ref: intent.command.git_ref.clone(),
                object: intent.command.expected_git_ref_object.clone(),
            },
        });
        Rc::new(TriggerAuthority { direct, permission })
    }

    /// The authority to find, reconcile or fence `intent` with, or why there is none: the binding's
    /// trigger principal in the daemon's workspace, re-read from the bindings store at every check,
    /// with the intent's ref and head allowed for it alone.
    pub fn authority(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
        mode: TriggerAuthorityMode,
    ) -> std::result::Result<Rc<TriggerAuthority>, FeedbackAdmissionRefusal> {
        if self.out_of_scope(binding, intent) {
            return Err(FeedbackAdmissionRefusal::AdmissionRefused);
        }
        let own_name = intent.principal_id == trigger_principal_name(&binding.binding_id);
        let checked = resolve_trigger_principal(&self.credentials, binding)
            .filter(|principal| own_name && principal.id == intent.principal_id);
        let (Some(_), Some(named)) = (checked, &binding.principal) else {
            return Err(FeedbackAdmissionRefusal::PrincipalRevoked);
        };
        let expected = match mode {
            TriggerAuthorityMode::Read => Expected::Stored,
            TriggerAuthorityMode::Current => Expected::At {
                binding_id: binding.binding_id.clone(),
                revision: binding.revision,
            },
        };
        Ok(self.acting(intent, &named.credential_id, Permission::RunsStart, expected, None))
    }
}

/// The dispatcher's admission: `lookup` and `admit` of its host.
#[derive(Clone)]
pub struct TriggerAdmission {
    pub authorities: TriggerAuthorities,
    pub admissions: Rc<dyn TriggerAdmissions>,
}

impl TriggerAdmission {
    /// The admission already under `intent`'s key, or `None`. Reads only; never admits.
    pub async fn lookup(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        let own = &self.authorities;
        if own.out_of_scope(binding, intent) {
            return Ok(Some(refused(FeedbackAdmissionRefusal::AdmissionRefused)));
        }
        // A lookup reads as the principal whose key it is, under the binding as it stands now.
        let own_name = intent.principal_id == trigger_principal_name(&binding.binding_id);
        let named = binding
            .principal
            .as_ref()
            .filter(|named| own_name && !named.credential_id.is_empty() && named.id == intent.principal_id);
        let Some(named) = named else {
            return Ok(Some(refused(FeedbackAdmissionRefusal::PrincipalRevoked)));
        };
        let authority = own.acting(
            intent,
            &named.credential_id,
            Permission::RunsRead,
            Expected::Stored,
            None,
        );
        match self.admissions.find(&intent.idempotency_key, authority).await? {
            RetryLookup::Absent => Ok(None),
            RetryLookup::Found(receipt) => recorded_answer(receipt).map(Some),
        }
    }

    /// Admit a dispatch intent as its binding's trigger principal, within the dispatcher's boundary.
    pub async fn admit(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
        boundary: &FeedbackDispatchBoundary,
    ) -> Result<FeedbackAdmissionAnswer> {
        let own = &self.authorities;
        if own.out_of_scope(binding, intent) || binding.binding_id != boundary.binding_id {
            return Ok(refused(FeedbackAdmissionRefusal::AdmissionRefused));
        }
        let FeedbackDispatchBoundary {
            binding_id, revision, ..
        } = boundary;
        let checked = resolve_current_trigger_principal(&own.credentials, &own.bindings, binding_id, *revision).await?;
        let current = match checked {
            Ok(current) => current,
            // A binding that changed since the batch was sealed is not a revoked principal: nothing
            // is asked, and the dispatcher's next pass looks the key up and re-gates (superseding
            // the batch).
            Err(TriggerPrincipalRefusal::BindingNotCurrent) => return Ok(NOT_KNOWN),
            Err(TriggerPrincipalRefusal::PrincipalRevoked) => {
                return Ok(refused(FeedbackAdmissionRefusal::PrincipalRevoked));
            }
        };
        let named = current.binding.principal;
        let Some(named) = named.filter(|_| current.principal.id == intent.principal_id) else {
            return Ok(refused(FeedbackAdmissionRefusal::PrincipalRevoked));
        };
        // The dispatcher's boundary (its lease and its `dispatched` lane) guards the admission call
        // only. The same authority later attaches the accepted run's execution
        // (`AdmissionRetryModel`), after the dispatcher has recorded the receipt and moved the lane
        // to `running`, which the boundary would refuse: then only the binding (enabled, at the
        // sealed revision) and the exact grant are checked again, as recovery's `Current` authority
        // checks them (#1852, C10).
        let open = Rc::new(Cell::new(true));
        let admitting = Admitting {
            boundary: boundary.clone(),
            open: open.clone(),
        };
        let _call = Subscription::new(move || open.set(false));
        let expected = Expected::At {
            binding_id: binding_id.clone(),
            revision: *revision,
        };
        let credential_id = &named.credential_id;
        let authority = own.acting(intent, credential_id, Permission::RunsStart, expected, Some(admitting));
        let asked = &intent.command;
        let command = DirectAdmissionCommand {
            workflow_id: asked.workflow_id.clone(),
            expected_workflow_revision: Some(asked.expected_workflow_revision.clone()),
            git_ref: Some(asked.git_ref.clone()),
            expected_git_ref_object: Some(asked.expected_git_ref_object.clone()),
            vars: to_value(&asked.vars).as_object().cloned(),
            ..DirectAdmissionCommand::default()
        };
        let retry = RetryOptions::keyed(&*intent.idempotency_key);
        let admitted = self.admissions.admit_retry(&command, retry, authority.direct.clone());
        match admitted.await {
            Ok(response) => Ok(trigger_admission_answer(response)),
            Err(error) => self.refused_or_pending(&error, intent, authority).await,
        }
    }

    async fn refused_or_pending(
        &self,
        error: &OrreryError,
        intent: &FeedbackDispatchIntent,
        authority: Rc<TriggerAuthority>,
    ) -> Result<FeedbackAdmissionAnswer> {
        if error.is(ErrorCode::RetryConflict) {
            return Ok(refused(FeedbackAdmissionRefusal::RetryConflict));
        }
        // Final only if nothing is claimed under the key; a lookup that cannot answer is not known.
        match self.admissions.find(&intent.idempotency_key, authority).await {
            Err(_) => Ok(NOT_KNOWN),
            Ok(RetryLookup::Found(receipt)) => recorded_answer(receipt),
            // Without a final refusal (a store that failed, say) it may pass: the same key asks
            // again.
            Ok(RetryLookup::Absent) => Ok(final_refusal(error).map_or(NOT_KNOWN, refused)),
        }
    }
}

/// The refusals admission gives before it claims a key, that asking again would only repeat.
fn final_refusal(error: &OrreryError) -> Option<FeedbackAdmissionRefusal> {
    if let Some(fault) = ProtocolFault::of(error) {
        return match fault.code {
            ProtocolOnlyErrorCode::AuthInvalid
            | ProtocolOnlyErrorCode::AuthForbidden
            | ProtocolOnlyErrorCode::AuthRequired => Some(FeedbackAdmissionRefusal::PrincipalRevoked),
            _ => None,
        };
    }
    match error.code() {
        ErrorCode::GitRefMoved => Some(FeedbackAdmissionRefusal::HeadMoved),
        ErrorCode::WorkflowInvalid
        | ErrorCode::WorkflowInputInvalid
        | ErrorCode::WorkflowNotFound
        | ErrorCode::WorkflowVersionNotFound
        | ErrorCode::NotSupported
        | ErrorCode::ConfigInvalid
        | ErrorCode::RetryLimit => Some(FeedbackAdmissionRefusal::AdmissionRefused),
        _ => None,
    }
}
