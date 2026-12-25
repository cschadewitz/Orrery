//! The operator's methods as packages/daemon/src/server.ts composes them: over the models, the guarded
//! run methods and the credentials as they are at each step.

use std::cell::OnceCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::continuation_admission::ContinuationEntry;
use orrery_auth::audit::{AuditSink, AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, Issued};
use orrery_auth::engine::EngineSource;
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::guard::{Authorizer, AuthorizerOptions, RequestMeta, bind_principal, principal_of};
use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_auth::principal::{Permission, Principal, holds};
use orrery_auth::resources::RunAccessKind;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_control::admission_retry::*;
use orrery_control::continuation_admission::{ContinuationAccess, ContinuationAdmissionModel};
use orrery_control::control::{AnswerCall, ControlModel};
use orrery_control::operator_commands::OperatorCommandModel;
use orrery_control::operator_mutations::*;
use orrery_control::principals::LivePrincipal;
use orrery_control::request_submission::{PrincipalSubmissionAuthority, RequestSubmissionModel};
use orrery_model::MutationActor;
use orrery_model::admission_retry::{RetryAuthority, RetryAuthorityFn, RetryOptions};
use orrery_model::continuation_admission::ContinuationCommand;
use orrery_model::submission::SubmissionAuthority;
use orrery_protocol::errors::{ProtocolFault, ProtocolOnlyErrorCode};
use orrery_protocol::generated::control::{
    INPUTS_ANSWER_PARAMS_SCHEMA, RUNS_CANCEL_PARAMS_SCHEMA, RUNS_RESUME_PARAMS_SCHEMA,
};
use orrery_protocol::generated::recovery::{RUNS_RECOVERY_PARAMS_SCHEMA, RUNS_REVIEW_EFFECT_PARAMS_SCHEMA};
use orrery_protocol::generated::{
    CONTINUATIONS_GET_PARAMS_SCHEMA, CONTINUATIONS_RECONCILE_PARAMS_SCHEMA, RUNS_CONTINUE_PARAMS_SCHEMA,
};
use orrery_protocol::{
    ContinuationsGetParams, InputsAnswerParams, OperatorTarget, RunsCancelParams, RunsRecoveryParams, RunsResumeParams,
    RunsReviewEffectParams,
};
use orrery_reads::read_model::ReadModel;
use orrery_run::orchestrator::OrchestratorControl;
use serde::Deserialize;

use super::people::People;

pub const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
pub const INSTANCE: &str = "22222222-2222-4222-8222-222222222222";

pub fn identity() -> OperatorTarget {
    OperatorTarget {
        workspace_id: WORKSPACE.to_owned(),
        instance_id: INSTANCE.to_owned(),
    }
}

/// `new Authorizer({ resolver: orchestratorResolver(orc), ownership, currentPrincipal })`.
pub fn authorizer(orchestrator: Rc<dyn OrchestratorControl>, people: &People) -> Rc<Authorizer> {
    audited(orchestrator, people, None)
}

fn audited(
    orchestrator: Rc<dyn OrchestratorControl>,
    people: &People,
    audit: Option<Rc<dyn AuditSink>>,
) -> Rc<Authorizer> {
    let resolver = EngineSource::new(orchestrator);
    let mut options = AuthorizerOptions::new(resolver, (*people.ownership).clone());
    let credentials = people.credentials.clone();
    options.current_principal = Some(Rc::new(move |principal| {
        current(&credentials, principal.credential_id.as_deref().unwrap_or_default())
    }));
    options.audit = audit;
    Authorizer::new(options)
}

fn current(credentials: &CredentialStore, credential_id: &str) -> Result<Principal> {
    credentials.current(credential_id).map_err(|_| auth_invalid())
}

/// The principal of a credential, looked up at each call.
pub fn live(credentials: &Rc<CredentialStore>, credential_id: &str) -> LivePrincipal {
    let (credentials, id) = (credentials.clone(), credential_id.to_owned());
    Rc::new(move || {
        let found = current(&credentials, &id);
        Box::pin(async move { found })
    })
}

struct Composition {
    credentials: Rc<CredentialStore>,
    authorizer: Rc<Authorizer>,
    legacy: MethodTable,
}

impl Composition {
    /// The invocation's credential as it is now, refused when it is not what the call was bound with.
    fn refreshed(&self, invocation: &MethodContext) -> Result<(Principal, RequestMeta)> {
        let binding = principal_of(invocation).ok_or_else(auth_required)?;
        let bound = &binding.principal;
        let credential_id = bound.credential_id.as_deref().ok_or_else(auth_required)?;
        let latest = current(&self.credentials, credential_id)?;
        let same = latest.id == bound.id && latest.scope == bound.scope && latest.permissions == bound.permissions;
        if !same {
            return Err(auth_forbidden());
        }
        Ok((latest, binding.meta.clone()))
    }
}

#[async_trait(?Send)]
impl OperatorMutationComposition for Composition {
    async fn current(&self, invocation: &MethodContext, method: &str) -> Result<MethodContext> {
        let (principal, meta) = self.refreshed(invocation)?;
        self.authorizer.check_operation(&principal, method, true, &meta)?;
        Ok(bind_principal(invocation, principal, meta))
    }

    async fn invoke_legacy(&self, method: &str, params: Json, invocation: MethodContext) -> Result<Json> {
        let (principal, meta) = self.refreshed(&invocation)?;
        let known = self.legacy.get(method);
        self.authorizer
            .check_operation(&principal, method, known.is_some(), &meta)?;
        let unavailable = || OrreryError::new(ErrorCode::NotSupported, "Operator action is unavailable");
        let method = known.ok_or_else(unavailable)?;
        let params = method.params.parse(&params)?;
        (method.handle)(params, bind_principal(&invocation, principal, meta)).await
    }
}

/// `inputs.answer`, `runs.cancel`, `runs.resume` and `runs.reviewEffect` of a control model.
fn legacy(control: &ControlModel) -> MethodTable {
    let (answers, cancels, resumes, reviews) = (control.clone(), control.clone(), control.clone(), control.clone());
    let review = move |params: RunsReviewEffectParams, ctx: MethodContext| {
        let control = reviews.clone();
        async move { control.review_effect(params, ctx.mutation_actor).await }
    };
    let resume = move |params: RunsResumeParams, ctx: MethodContext| {
        let control = resumes.clone();
        async move { control.resume_run(params, ctx.execution_resume_authority).await }
    };
    let answer = move |params: InputsAnswerParams, ctx: MethodContext| {
        let control = answers.clone();
        async move {
            let call = AnswerCall {
                actor: ctx.mutation_actor,
                authority: ctx.live_answer_authority,
                expected: ctx.operator_decision_target,
            };
            control.answer_input(params, call).await
        }
    };
    let cancel = move |params: RunsCancelParams, ctx: MethodContext| {
        let control = cancels.clone();
        async move {
            let guard = ctx.operator_cancel_guard.as_deref().cloned();
            control.cancel_run(params, ctx.mutation_actor, guard).await
        }
    };
    MethodTable::from_iter([
        (
            "inputs.answer".to_owned(),
            Method::new(&INPUTS_ANSWER_PARAMS_SCHEMA, answer),
        ),
        (
            "runs.cancel".to_owned(),
            Method::new(&RUNS_CANCEL_PARAMS_SCHEMA, cancel),
        ),
        (
            "runs.resume".to_owned(),
            Method::new(&RUNS_RESUME_PARAMS_SCHEMA, resume),
        ),
        (
            "runs.reviewEffect".to_owned(),
            Method::new(&RUNS_REVIEW_EFFECT_PARAMS_SCHEMA, review),
        ),
    ])
}

/// `runs.recovery`, as packages/daemon/src/methods.ts has it.
fn recovery(reads: Rc<ReadModel>) -> MethodTable {
    let assess = move |params: RunsRecoveryParams, ctx: MethodContext| {
        let reads = reads.clone();
        async move {
            let principal = ctx.mutation_actor.as_ref().map(|actor| actor.principal_id.as_str());
            let artifacts = ctx.read_scope.is_none_or(|scope| scope.artifacts);
            reads.runs_recovery(&params, principal, artifacts).await
        }
    };
    let method = Method::new(&RUNS_RECOVERY_PARAMS_SCHEMA, assess);
    MethodTable::from_iter([("runs.recovery".to_owned(), method)])
}

#[derive(Deserialize)]
struct Continue {
    command: ContinuationCommand,
    retry: RetryOptions,
}

/// `runs.continue`, `continuations.get` and `continuations.reconcile`, as
/// packages/daemon/src/methods.ts adds them.
fn continuations(model: &Rc<ContinuationAdmissionModel>, access: OfCaller<ContinuationAccess>) -> MethodTable {
    let ((admits, admitting), (reads, reading)) = ((model.clone(), access.clone()), (model.clone(), access.clone()));
    let (reconciles, reconciling) = (model.clone(), access);
    let admit = move |params: Continue, call: MethodContext| {
        let (model, access) = (admits.clone(), admitting(call));
        async move { model.admit(params.command, params.retry, access.await?).await }
    };
    let get = move |params: ContinuationsGetParams, call: MethodContext| {
        let (model, access) = (reads.clone(), reading(call));
        async move { model.inspect(&params.continuation_id, access.await?).await }
    };
    let reconcile = move |params: ContinuationsGetParams, call: MethodContext| {
        let (model, access) = (reconciles.clone(), reconciling(call));
        async move { model.reconcile(&params.continuation_id, access.await?).await }
    };
    MethodTable::from_iter([
        (
            "runs.continue".to_owned(),
            Method::new(&RUNS_CONTINUE_PARAMS_SCHEMA, admit),
        ),
        (
            "continuations.get".to_owned(),
            Method::new(&CONTINUATIONS_GET_PARAMS_SCHEMA, get),
        ),
        (
            "continuations.reconcile".to_owned(),
            Method::new(&CONTINUATIONS_RECONCILE_PARAMS_SCHEMA, reconcile),
        ),
    ])
}

/// The models that a daemon was given.
#[derive(Default)]
pub struct Installed {
    pub requests: Option<Rc<RequestSubmissionModel>>,
    pub admissions: Option<Rc<AdmissionRetryModel>>,
    pub commands: Option<Rc<OperatorCommandModel>>,
    pub continuations: Option<Rc<ContinuationAdmissionModel>>,
}

/// The operator's methods of one daemon, called with credentials.
pub struct Desk {
    pub authorizer: Rc<Authorizer>,
    pub audit: Rc<MemoryAuditSink>,
    credentials: Rc<CredentialStore>,
    methods: OnceCell<MethodTable>,
    /// Methods with names of their own that the operator's go beside.
    plain: OnceCell<MethodTable>,
}

/// Who a call is bound to.
struct Bound {
    actor: MutationActor,
    principal: LivePrincipal,
}

impl Desk {
    pub fn open(
        orchestrator: Rc<dyn OrchestratorControl>,
        control: &ControlModel,
        people: &People,
        installed: Installed,
    ) -> Rc<Self> {
        let audit = Rc::new(MemoryAuditSink::default());
        let authorizer = audited(orchestrator.clone(), people, Some(audit.clone()));
        let desk = Rc::new(Desk {
            credentials: people.credentials.clone(),
            methods: OnceCell::new(),
            plain: OnceCell::new(),
            authorizer: authorizer.clone(),
            audit,
        });
        let plain = installed.continuations.as_ref();
        let plain = plain.map(|model| continuations(model, desk.continuation_access()));
        let mut plain = plain.unwrap_or_default();
        plain.extend(legacy(control));
        plain.extend(recovery(Rc::new(ReadModel::new(orchestrator, None))));
        assert!(desk.plain.set(authorizer.guard(&plain)).is_ok());
        let composition = Rc::new(Composition {
            credentials: people.credentials.clone(),
            legacy: authorizer.guard(&legacy(control)),
            authorizer: authorizer.clone(),
        });
        let sources = OperatorMutationSources {
            composition,
            identity: identity(),
            control: true,
            reads: true,
            requests: installed.requests.map(|model| (model, desk.request_authority())),
            admissions: installed.admissions.map(|model| (model, desk.admission_authorities())),
            commands: installed.commands.map(|model| (model, desk.command_authority())),
            continuations: installed.continuations.map(|model| (model, desk.continuation_access())),
            revisions: None,
            maintenance: None,
        };
        let methods = authorizer.guard(&operator_mutation_methods(Some(sources)));
        assert!(desk.methods.set(methods).is_ok());
        desk
    }

    fn bound(&self, invocation: &MethodContext) -> Result<Bound> {
        let binding = principal_of(invocation).ok_or_else(auth_required)?;
        let credential_id = binding.principal.credential_id.as_deref().ok_or_else(auth_required)?;
        Ok(Bound {
            actor: binding.principal.actor(),
            principal: live(&self.credentials, credential_id),
        })
    }

    fn request_authority(self: &Rc<Self>) -> OfCaller<Rc<dyn SubmissionAuthority>> {
        let own = self.clone();
        Rc::new(move |call| {
            let bound = own.bound(&call);
            let authorizer = own.authorizer.clone();
            Box::pin(async move {
                let Bound { actor, principal } = bound?;
                Ok(Rc::new(PrincipalSubmissionAuthority {
                    workspace_id: WORKSPACE.to_owned(),
                    principal,
                    authorizer,
                    actor,
                }) as Rc<dyn SubmissionAuthority>)
            })
        })
    }

    fn admission_authorities(self: &Rc<Self>) -> OfCaller<Rc<dyn AdmissionAuthorities>> {
        let own = self.clone();
        Rc::new(move |call| {
            let bound = own.bound(&call);
            let authorizer = own.authorizer.clone();
            Box::pin(async move {
                let Bound { actor, principal } = bound?;
                Ok(Rc::new(CredentialAuthorities {
                    direct: PrincipalAdmissionAuthority {
                        workspace_id: WORKSPACE.to_owned(),
                        actor,
                        principal,
                        authorizer,
                    },
                    execution: call.execution_resume_authority,
                }) as Rc<dyn AdmissionAuthorities>)
            })
        })
    }

    fn command_authority(self: &Rc<Self>) -> CommandAuthority {
        let own = self.clone();
        Rc::new(move |call, permission: Permission| {
            let (bound, authorizer) = (own.bound(&call), own.authorizer.clone());
            Box::pin(async move {
                let Bound { actor, principal } = bound?;
                let id = actor.principal_id.clone();
                let authorize = async move |command: &Json| {
                    let current = principal().await?;
                    let run_id = command["runId"].as_str().ok_or_else(auth_forbidden)?;
                    let allowed = current.id == actor.principal_id
                        && holds(&current, permission)
                        && authorizer.runs.allows(&current, run_id, RunAccessKind::Read).await?;
                    if allowed { Ok(()) } else { Err(auth_forbidden()) }
                };
                Ok(Rc::new(RetryAuthorityFn {
                    principal_id: id,
                    workspace_id: WORKSPACE.to_owned(),
                    authorize,
                }) as Rc<dyn RetryAuthority>)
            })
        })
    }

    fn continuation_access(self: &Rc<Self>) -> OfCaller<ContinuationAccess> {
        let own = self.clone();
        Rc::new(move |call| {
            let (bound, authorizer) = (own.bound(&call), own.authorizer.clone());
            Box::pin(async move {
                Ok(ContinuationAccess {
                    current: bound?.principal,
                    workspace_id: WORKSPACE.to_owned(),
                    authorizer,
                    execution_authority: call.execution_resume_authority,
                })
            })
        })
    }

    /// `daemon.recoverContinuations`: only with the credential that a continuation was accepted from.
    pub async fn recover(&self, model: &Rc<ContinuationAdmissionModel>) -> Result<()> {
        let access = async |entry: ContinuationEntry| {
            let credential_id = entry.actor.and_then(|actor| actor.credential_id).unwrap_or_default();
            if entry.workspace_id != WORKSPACE {
                return Ok(None);
            }
            let Ok(principal) = self.credentials.current(&credential_id) else {
                return Ok(None);
            };
            let decides = entry.command.decision.is_some();
            let allowed = principal.id == entry.principal_id
                && holds(&principal, Permission::RunsControl)
                && (!decides || holds(&principal, Permission::InputsAnswer))
                && self
                    .authorizer
                    .runs
                    .allows(&principal, &entry.receipt.run_id, RunAccessKind::Act)
                    .await?;
            Ok(allowed.then(|| ContinuationAccess {
                current: live(&self.credentials, &credential_id),
                workspace_id: entry.workspace_id,
                authorizer: self.authorizer.clone(),
                execution_authority: Some(self.authorizer.execution_resume_authority(&principal)),
            }))
        };
        model.recover_batch(access).await
    }

    pub fn methods(&self) -> &MethodTable {
        self.methods.get().unwrap()
    }

    /// The methods that this caller is told of.
    pub fn permitted(&self, caller: &Issued) -> Vec<String> {
        let caller = self.credentials.current(&caller.credential.id).unwrap();
        let names = self.methods().keys().map(String::as_str);
        let permitted = self.authorizer.permitted_methods(&caller, names);
        permitted.into_iter().map(str::to_owned).collect()
    }

    /// One call as the daemon dispatches it: who calls, whether they may, what they ask.
    pub async fn call(&self, caller: &Issued, name: &str, params: Json) -> Result<Json> {
        self.call_with(&caller.token, name, params).await
    }

    pub async fn call_with(&self, token: &str, name: &str, params: Json) -> Result<Json> {
        let principal = self.credentials.authenticate(token).map_err(|_| auth_invalid())?;
        let meta = RequestMeta::of(AuditTransport::Http);
        let method = self.methods().get(name).or_else(|| self.plain.get().unwrap().get(name));
        self.authorizer
            .check_operation(&principal, name, method.is_some(), &meta)?;
        let method = method.unwrap_or_else(|| panic!("no method {name}"));
        let params = method.params.safe_parse(&params).map_err(|refused| {
            let message = format!("invalid params for '{name}': {refused:?}");
            OrreryError::from(ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, message))
        })?;
        (method.handle)(params, bind_principal(&MethodContext::default(), principal, meta)).await
    }
}

/// The target every operator call names.
pub fn target() -> Json {
    json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE })
}
