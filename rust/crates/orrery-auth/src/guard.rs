//! The guard: a wrapper over an existing method table that authorizes every call against the
//! principal the transport bound to its context.
//!
//! It is a wrapper rather than a change to the methods because the methods are shared and
//! this is not their business: `guard(table)` returns a table with the same names and param
//! schemas whose handlers check, filter and audit around the originals. It works on any table:
//! the daemon's own, a test's injected table, or one carrying a method no daemon registers yet.
//! So the contract can be exercised without the daemon.
//!
//! Order, per call:
//!
//! 1. `check_operation` - the transport calls it after the envelope parses and *before* the
//!    params do, so a caller learns nothing about a method's params it may not call. An
//!    operation missing from the inventory is refused even if the table answers it.
//! 2. Params validation - `dispatch`, unchanged.
//! 3. The handler below: the operation check again (a table used without the transport is
//!    not a bypass), then the resource check, then the original handler, then filtering of
//!    what it returned, then the audit record.
//!
//! A principal with an unrestricted scope skips step 3's resource work entirely, so the
//! owner sees exactly the daemon it always saw.

mod authority;
mod filter;
mod notifications;
mod target;

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{Clock, ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json, system_clock};

use crate::audit::{
    AuditActor, AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport, actor_of, cut,
};
use crate::errors::{auth_forbidden, auth_required, code_of, run_not_found};
use crate::method::{
    Method, MethodContext, MethodTable, RunListScope, SearchRuns, SearchScope, WorkspaceRead, WorkspaceReadOutcome,
};
use crate::operations::{OperationSpec, ResourceKind, WORKSPACE_FILE_PERMISSIONS, mobile_operation, operation};
use crate::ownership::OwnershipStore;
use crate::principal::{
    MobilePermission, PLAN_PERMISSIONS, Permission, Principal, PrincipalKind, holds, holds_mobile, holds_plan,
    plan_allowed, plans_restricted, runs_unrestricted,
};
use crate::resources::{ResourceResolver, RunAccess, RunAccessKind};
use orrery_core::features::feature_enabled;
use orrery_model::ActorVia;

use target::{operation_target, refused_gate_target};

/// The coordinator thread whose hosted session made a call, and for an approved action's call the
/// action whose approval it is made under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorCall {
    pub thread_id: String,
    pub action_id: Option<String>,
}

#[derive(Clone)]
pub struct RequestMeta {
    /// `Dashboard`: a browser session's request under `/dashboard/` (#2006). `Coordinator`: the
    /// coordinator's gateway, reading on behalf of a thread's owner (#1881), or the daemon making an
    /// approved coordinator action's call as its approver (#1885, with `via`).
    pub transport: AuditTransport,
    /// The peer address, or the client address a trusted proxy forwarded.
    pub remote: Option<String>,
    /// Set only by the daemon's coordinator execution path (`start_daemon`), never from a request: the
    /// thread and action an approved call is made for. It rides on the bound actor (`mutation_actor`)
    /// into the events the call writes, and on every audit record of the call.
    pub via: Option<ActorVia>,
    /// For `Coordinator` only: the thread whose hosted session made the call, as the coordinator's
    /// own service knows it (#1973). Set by the daemon's gateway from its session binding and by
    /// nothing a request carries, so a method may treat it as verified: an HTTP or socket call
    /// never has one. For an approved action's call (and a call an approval covers, #1974) the daemon's
    /// execution path sets it from `via` as well, with the action whose approval the call is made
    /// under (`action_id`), which a view's revision records in `author.via`.
    pub coordinator: Option<CoordinatorCall>,
    /// Set only by the daemon's hook execution path (`hook_operator_execute`, #1943), never from a
    /// request: a synchronous check the guard calls as the very last step before the operation's
    /// inner handler, after every resource, ownership and credential await of its own, with no await
    /// in between. Unless it says `true` the handler is not called: the call is refused
    /// `HOOK_UNTRUSTED` and audited as `authz.denied` (reason `hook-trust-changed`, with `via`). It
    /// rides on the binding, so a guarded method the handler dispatches to asks it again before its
    /// own handler. Absent, the guard behaves exactly as without it.
    pub before_handle: Option<Rc<dyn Fn() -> bool>>,
}

impl RequestMeta {
    pub fn of(transport: AuditTransport) -> Self {
        RequestMeta {
            transport,
            remote: None,
            via: None,
            coordinator: None,
            before_handle: None,
        }
    }
}

impl fmt::Debug for RequestMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestMeta")
            .field("transport", &self.transport)
            .field("remote", &self.remote)
            .field("via", &self.via)
            .field("coordinator", &self.coordinator)
            .finish_non_exhaustive()
    }
}

/// Who a call is made as, and how it arrived.
pub struct Binding {
    pub principal: Principal,
    pub meta: RequestMeta,
}

/// A copy of `ctx` that carries `principal`. Nothing a caller sends reaches the binding: only this
/// sets it.
pub fn bind_principal(ctx: &MethodContext, principal: Principal, meta: RequestMeta) -> MethodContext {
    MethodContext {
        binding: Some(Rc::new(Binding { principal, meta })),
        publication: Rc::default(),
        ..ctx.clone()
    }
}

pub fn principal_of(ctx: &MethodContext) -> Option<&Binding> {
    ctx.binding.as_deref()
}

/// How a guarded call ends when it does not succeed.
enum Failure {
    /// A refusal the guard decided on: the error the caller sees, and the reason only the audit log sees.
    Denied(OrreryError, String),
    Thrown(OrreryError),
}

impl From<OrreryError> for Failure {
    fn from(error: OrreryError) -> Self {
        Failure::Thrown(error)
    }
}

type Guarded<T> = std::result::Result<T, Failure>;

fn denied<T>(error: OrreryError, reason: impl Into<String>) -> Guarded<T> {
    Err(Failure::Denied(error, reason.into()))
}

/// The method's own handler, with the call's context in it.
type Original = Rc<dyn Fn(Json) -> LocalBoxFuture<'static, Guarded<Json>>>;
/// The caller's last-moment check (`before_handle`).
type Gate = Rc<dyn Fn() -> Guarded<()>>;

/// Rechecks a credential that was verified earlier: the principal it speaks for now, or a refusal.
pub type CurrentPrincipal = Rc<dyn Fn(&Principal) -> Result<Principal>>;

pub struct AuthorizerOptions {
    pub resolver: Rc<dyn ResourceResolver>,
    /// Live-answer acceptance rechecks credentials under the owner lease.
    pub current_principal: Option<CurrentPrincipal>,
    pub ownership: OwnershipStore,
    pub audit: Option<Rc<dyn AuditSink>>,
    pub clock: Rc<dyn Clock>,
}

impl AuthorizerOptions {
    pub fn new(resolver: Rc<dyn ResourceResolver>, ownership: OwnershipStore) -> Self {
        AuthorizerOptions {
            resolver,
            current_principal: None,
            ownership,
            audit: None,
            clock: system_clock(),
        }
    }
}

/// Reads taken through the list scope before a moving ownership fails the list closed.
const SCOPED_ATTEMPTS: usize = 3;

/// Retryable, and names nothing: not which run moved, nor that one was visible.
fn visibility_moved() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "run visibility changed while this list was read; try again",
    )
}

/// What a restricted principal's list reads are filtered through (#367): its runs, by the same
/// root rule every other check uses. A store-wide artifact listing also leaves out dry runs'
/// artifacts, as it did when it was rebuilt from a default `runs.list`.
///
/// It remembers every run it let through, so the guard can judge them again once the read
/// that built the rows has finished, against ownership as it is then.
struct GuardListScope {
    authorizer: Rc<Authorizer>,
    principal: Principal,
    applied: Cell<bool>,
    allowed: RefCell<IndexSet<String>>,
}

impl GuardListScope {
    fn reset(&self) {
        self.applied.set(false);
        self.allowed.borrow_mut().clear();
    }

    /// Whether every run let through is still visible now, judged against one read of ownership.
    async fn still_allowed(&self) -> Result<bool> {
        let allowed: Vec<String> = self.allowed.borrow().iter().cloned().collect();
        self.authorizer
            .runs
            .allows_all(&self.principal, &allowed, RunAccessKind::Read)
            .await
    }
}

#[async_trait(?Send)]
impl RunListScope for GuardListScope {
    async fn visible(&self, run_id: &str) -> Result<bool> {
        let ok = self
            .authorizer
            .runs
            .allows(&self.principal, run_id, RunAccessKind::Read)
            .await?;
        if ok {
            self.allowed.borrow_mut().insert(run_id.to_owned());
        }
        Ok(ok)
    }

    async fn artifacts_visible(&self, run_id: &str) -> Result<bool> {
        // A run's dry-run flag is fixed at `run.created`; only its visibility can move.
        Ok(self.visible(run_id).await? && !self.authorizer.runs.dry_run(run_id).await)
    }

    fn set_applied(&self) {
        self.applied.set(true);
    }
}

/// What `subscribe` answers with: the run's events so far, or nothing ever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubscribeScope {
    Replay,
    Silent,
}

/// Who a dashboard session's audit record names.
pub enum SessionActor<'a> {
    Principal(&'a Principal),
    /// A session whose credential is known by name only.
    Credential {
        principal: &'a str,
        credential_id: &'a str,
    },
}

pub struct Authorizer {
    pub runs: RunAccess,
    audit: Option<Rc<dyn AuditSink>>,
    clock: Rc<dyn Clock>,
    current_principal: Option<CurrentPrincipal>,
    /// The workspace reads already in the audit log (`workspace_read`), oldest first.
    reads_seen: RefCell<IndexSet<ReadSeen>>,
    /// When a listing was last written to the audit log (`listed`), by caller and run, oldest first.
    listings_seen: RefCell<IndexMap<ListingSeen, i64>>,
}

/// Who read a file of a workspace, and what came of it.
type ReadSeen = (Caller, WorkspaceRead);

/// Who asked for the files of which run.
type ListingSeen = (Caller, String);

/// A caller as the audit log tells them apart: the same credential from another address is another one.
type Caller = (String, Option<String>, AuditTransport, Option<String>);

fn caller_of(principal: &Principal, meta: &RequestMeta) -> Caller {
    let credential = principal.credential_id.clone();
    (principal.id.clone(), credential, meta.transport, meta.remote.clone())
}

/// How many workspace reads are remembered as written to the audit log.
const MAX_READS_SEEN: usize = 4096;
/// How long after a listing (`audit_listing`) another by the same caller of the same run is not recorded.
const LISTING_AUDIT_MS: i64 = 60_000;

impl Authorizer {
    pub fn new(opts: AuthorizerOptions) -> Rc<Self> {
        Rc::new(Authorizer {
            runs: RunAccess::new(opts.resolver, opts.ownership),
            audit: opts.audit,
            clock: opts.clock,
            current_principal: opts.current_principal,
            reads_seen: RefCell::default(),
            listings_seen: RefCell::default(),
        })
    }

    pub fn resolver(&self) -> &dyn ResourceResolver {
        &*self.runs.resolver
    }

    // ------------------------------------------------------------------ operations

    /// The operation check, before params are parsed. `exists` is whether the table answers the
    /// method: an un-inventoried method nobody answers falls through to `PROTOCOL_METHOD`, which
    /// discloses nothing `hello` does not; an un-inventoried method somebody *does* answer is
    /// refused, because that is the bypass deny-by-default exists to stop.
    pub fn check_operation(&self, principal: &Principal, method: &str, exists: bool, meta: &RequestMeta) -> Result<()> {
        let refuse = |reason: &str| {
            self.deny(Some(principal), meta, Some(method), None, "AUTH_FORBIDDEN", reason);
            Err(auth_forbidden())
        };
        // The audience fence (#472), ahead of everything else. A device may call the mobile
        // operations and nothing more, whether or not anything answers the method it named: an
        // unknown method is refused like a known one, so a device learns nothing from the difference.
        let mobile = mobile_operation(method);
        if principal.device.is_some() {
            return match mobile {
                None => refuse("device-audience"),
                Some(mobile) if !holds_mobile(principal, mobile) => refuse(&format!("missing-permission:{mobile}")),
                Some(_) => Ok(()),
            };
        }
        if mobile.is_some() {
            return refuse("not-a-device");
        }
        if method.starts_with("requests.")
            && !(holds(principal, Permission::RunsStart) && holds(principal, Permission::PlanWrite))
        {
            return refuse("request-submission-not-permitted");
        }
        if matches!(method, "inputs.revise" | "inputs.replaceRevision")
            && !(holds(principal, Permission::InputsAnswer) && holds(principal, Permission::RunsControl))
        {
            return refuse("revision-not-permitted");
        }
        let Some(spec) = operation(method) else {
            return if exists {
                refuse("operation-not-inventoried")
            } else {
                Ok(())
            };
        };
        if let Some(missing) = missing_grant(principal, spec) {
            // The hook acts (#1944) with the `hooks` flag off: no daemon answers them and no credential
            // issued then holds their grant, so they answer as any unknown method does
            // (`PROTOCOL_METHOD`) rather than naming a grant nobody can hold.
            if !exists && missing == Permission::HooksTrust && !feature_enabled("hooks") {
                return Ok(());
            }
            return refuse(&format!("missing-permission:{missing}"));
        }
        Ok(())
    }

    fn permitted(&self, principal: &Principal, name: &str) -> bool {
        let Some(spec) = operation(name) else { return false };
        let mobile = mobile_operation(name);
        if principal.device.is_some() {
            return mobile.is_some_and(|mobile| holds_mobile(principal, mobile));
        }
        mobile.is_none()
            && missing_grant(principal, spec).is_none()
            && (name != "operator.artifact" || holds(principal, Permission::RunsRead))
            && (!name.starts_with("requests.") || holds(principal, Permission::RunsStart))
            && (!matches!(name, "inputs.revise" | "inputs.replaceRevision")
                || holds(principal, Permission::RunsControl))
    }

    /// The methods of `names` this principal may call - what `hello.methods` tells it.
    pub fn permitted_methods<'a>(
        &self,
        principal: &Principal,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Vec<&'a str> {
        names
            .into_iter()
            .filter(|name| self.permitted(principal, name))
            .collect()
    }

    /// Attribute a root run to a principal. The integration seam for `ControlModel::start_run`.
    pub fn attribute_run(&self, run_id: &str, principal: &Principal) -> Result<()> {
        self.runs.ownership.record(run_id, &principal.id)
    }

    // ----------------------------------------------------------------- the table

    pub fn guard(self: &Rc<Self>, table: &MethodTable) -> MethodTable {
        let whole = Rc::new(table.clone());
        let guard = |(name, method): (&String, &Method)| {
            let (authorizer, whole) = (self.clone(), whole.clone());
            let (called, inner) = (name.clone(), method.clone());
            let handle = move |params, ctx| {
                let (authorizer, whole) = (authorizer.clone(), whole.clone());
                let (name, method) = (called.clone(), inner.clone());
                Box::pin(async move { authorizer.call(&name, &method, &whole, params, ctx).await })
                    as LocalBoxFuture<'static, Result<Json>>
            };
            (
                name.clone(),
                Method {
                    params: method.params.clone(),
                    handle: Rc::new(handle),
                },
            )
        };
        table.iter().map(guard).collect()
    }

    async fn call(
        self: &Rc<Self>,
        name: &str,
        method: &Method,
        table: &MethodTable,
        params: Json,
        ctx: MethodContext,
    ) -> Result<Json> {
        // No principal is no call: a context that did not come through an authenticating
        // transport is refused, never treated as local.
        let Some(bound) = ctx.binding.clone() else {
            return Err(auth_required());
        };
        let Binding { principal, meta } = &*bound;
        self.check_operation(principal, name, true, meta)?;
        let Some(spec) = operation(name) else {
            self.deny(
                Some(principal),
                meta,
                Some(name),
                Some(&params),
                "AUTH_FORBIDDEN",
                "operation-not-inventoried",
            );
            return Err(auth_forbidden());
        };
        if let Some(missing) = missing_grant(principal, spec) {
            let reason = format!("missing-permission:{missing}");
            self.deny(
                Some(principal),
                meta,
                Some(name),
                Some(&params),
                "AUTH_FORBIDDEN",
                &reason,
            );
            return Err(auth_forbidden());
        }
        let list_scope = (!runs_unrestricted(&principal.scope)).then(|| {
            Rc::new(GuardListScope {
                authorizer: self.clone(),
                principal: principal.clone(),
                applied: Cell::new(false),
                allowed: RefCell::default(),
            })
        });
        let mut invocation = self.invocation(&ctx, principal, meta, list_scope.clone());
        if spec.resource == ResourceKind::File {
            let (authorizer, bound, operation) = (self.clone(), bound.clone(), name.to_owned());
            invocation.record_workspace_read = Some(Rc::new(move |read| {
                authorizer.workspace_read(&bound.principal, &bound.meta, &operation, read);
            }));
        }
        // The files of a run's workspace are listed for a caller who may ask for them (#2544).
        invocation.lists_workspace_files = spec.audit_listing && reads_workspaces(principal, meta);
        // The caller's last-moment check (`before_handle`), synchronously and immediately before
        // each call of the inner handler: every await of the guard is behind it.
        let gate: Option<Gate> = meta.before_handle.clone().map(|confirm| {
            Rc::new(move || {
                if confirm() {
                    return Ok(());
                }
                denied(
                    OrreryError::new(
                        ErrorCode::HookUntrusted,
                        "The caller's binding is no longer current; nothing was called",
                    ),
                    "hook-trust-changed",
                )
            }) as Gate
        });
        let handle = method.handle.clone();
        let before = gate.clone();
        let original: Original = Rc::new(move |params| {
            let (handle, before, invocation) = (handle.clone(), before.clone(), invocation.clone());
            Box::pin(async move {
                if let Some(gate) = before {
                    gate()?;
                }
                Ok(handle(params, invocation).await?)
            })
        });
        let call = filter::Call {
            authorizer: self,
            name,
            spec,
            principal,
            table,
            ctx: &ctx,
            original,
            gate,
        };
        match call.run(&params, list_scope.as_deref()).await {
            Ok(result) => {
                if spec.audit.is_some() {
                    let target = operation_target(Some(name), Some(&params), Some(&result));
                    self.operation(principal, meta, name, target, AuditOutcome::Succeeded, None);
                }
                if spec.audit_listing {
                    self.listed(principal, meta, name, &params);
                }
                Ok(result)
            }
            Err(Failure::Denied(error, reason)) => {
                self.deny(
                    Some(principal),
                    meta,
                    Some(name),
                    Some(&params),
                    &code_of(&error),
                    &reason,
                );
                Err(error)
            }
            Err(Failure::Thrown(error)) => {
                let code = code_of(&error);
                if name.starts_with("operator.")
                    && matches!(code.as_str(), "AUTH_REQUIRED" | "AUTH_INVALID" | "AUTH_FORBIDDEN")
                {
                    let reason = "operator-authority-refused";
                    self.deny(Some(principal), meta, Some(name), Some(&params), &code, reason);
                }
                if spec.audit.is_some() {
                    let mut target = operation_target(Some(name), Some(&params), None);
                    if let Some(refused) = refused_gate_target(&error) {
                        target.get_or_insert_default().extend(refused);
                    }
                    self.operation(principal, meta, name, target, AuditOutcome::Failed, Some(code));
                }
                Err(error)
            }
        }
    }

    /// The context one call's handler is given: `ctx`, with what this principal may do in it.
    fn invocation(
        self: &Rc<Self>,
        ctx: &MethodContext,
        principal: &Principal,
        meta: &RequestMeta,
        list_scope: Option<Rc<GuardListScope>>,
    ) -> MethodContext {
        let mut next = bind_principal(ctx, principal.clone(), meta.clone());
        // Still the same call.
        next.publication = ctx.publication.clone();
        if let Some(list_scope) = list_scope {
            next.list_scope = Some(list_scope);
        }
        next.read_scope = Some(SearchScope {
            // Restricted: only the named run, which `search` authorizes first.
            runs: if runs_unrestricted(&principal.scope) {
                SearchRuns::All
            } else {
                SearchRuns::Named
            },
            artifacts: holds(principal, Permission::ArtifactsRead),
        });
        let mut actor = principal.actor();
        actor.via.clone_from(&meta.via);
        next.mutation_actor = Some(actor);
        // A plan read that would look inside an item's run asks first (#366).
        if !sees_every_run(principal) {
            let (authorizer, principal) = (self.clone(), principal.clone());
            next.plan_run_visible = Some(Rc::new(move |run_id: &str| {
                let (authorizer, principal, run_id) = (authorizer.clone(), principal.clone(), run_id.to_owned());
                Box::pin(async move { authorizer.sees_run(&principal, &run_id).await })
            }));
        }
        // `plans.list` builds views only for plans in scope (#366); the guard filters again.
        if plans_restricted(&principal.scope) {
            let scope = principal.scope.clone();
            next.plan_scope = Some(Rc::new(move |id: &str, key: &str| plan_allowed(&scope, id, key)));
        }
        next.configuration_authority = Some(self.configuration_authority(principal));
        next.live_answer_authority = Some(self.live_answer_authority(principal));
        next.execution_resume_authority = Some(self.execution_resume_authority(principal));
        next.dry_run_authority = Some(self.dry_run_authority(principal));
        next.run_read_authority = Some(self.run_read_authority(principal));
        let (authorizer, owner) = (self.clone(), principal.clone());
        next.attribute_started_run = Some(Rc::new(move |run_id: &str| {
            let (authorizer, owner, run_id) = (authorizer.clone(), owner.clone(), run_id.to_owned());
            Box::pin(async move {
                authorizer.attribute_run(&run_id, &owner)?;
                let ownership = &authorizer.runs.ownership;
                ownership.flush(&run_id).await?;
                if ownership.owner(&run_id)?.as_deref() != Some(owner.id.as_str()) {
                    return Err(OrreryError::new(
                        ErrorCode::Internal,
                        "run ownership could not be persisted; execution was not started",
                    ));
                }
                Ok(())
            })
        }));
        next
    }

    /// Whether the principal could read this run: `runs.read`, and the run in its run scope.
    async fn sees_run(&self, principal: &Principal, run_id: &str) -> Result<bool> {
        Ok(holds(principal, Permission::RunsRead) && self.runs.allows(principal, run_id, RunAccessKind::Read).await?)
    }

    /// Whether a plan, named by id or key, exists and is in the principal's plan scope.
    async fn plan_visible(&self, principal: &Principal, id_or_key: &str) -> bool {
        if !plans_restricted(&principal.scope) {
            return true;
        }
        // A store this check cannot read is a plan it cannot vouch for.
        match self.resolver().plan(id_or_key).await {
            Ok(Some(plan)) => plan_allowed(&principal.scope, &plan.id, &plan.key),
            _ => false,
        }
    }

    /// `subscribe` over the socket. A run-scoped stream needs `runs.read`; for a run the caller
    /// cannot see it is answered exactly as one for a run that does not exist - a subscription
    /// that replays nothing and delivers nothing - so `replayed` is never a count of hidden events.
    pub async fn subscribe_scope(
        &self,
        principal: &Principal,
        run_id: Option<&str>,
        meta: &RequestMeta,
    ) -> Result<SubscribeScope> {
        let refuse = |params: Option<&Json>, code: &str, reason: &str| {
            self.deny(Some(principal), meta, Some("subscribe"), params, code, reason);
        };
        if principal.device.is_some() {
            refuse(None, "AUTH_FORBIDDEN", "device-audience");
            return Err(auth_forbidden());
        }
        let Some(run_id) = run_id else {
            return Ok(SubscribeScope::Replay);
        };
        let params = json!({ "runId": run_id });
        if !holds(principal, Permission::RunsRead) {
            refuse(Some(&params), "AUTH_FORBIDDEN", "missing-permission:runs.read");
            return Err(auth_forbidden());
        }
        if self.runs.allows(principal, run_id, RunAccessKind::Read).await? {
            return Ok(SubscribeScope::Replay);
        }
        refuse(Some(&params), "SUBSCRIPTION_SILENCED", "run-not-visible");
        Ok(SubscribeScope::Silent)
    }

    // --------------------------------------------------------------------- audit

    fn record(&self, event: AuditEvent, transport: AuditTransport, outcome: AuditOutcome, rest: AuditRecord) {
        if let Some(audit) = &self.audit {
            audit.record(AuditRecord {
                at: self.clock.iso_now(),
                event,
                transport,
                outcome,
                ..rest
            });
        }
    }

    pub fn deny(
        &self,
        principal: Option<&Principal>,
        meta: &RequestMeta,
        operation: Option<&str>,
        params: Option<&Json>,
        code: &str,
        reason: &str,
    ) {
        let event = if principal.is_some() {
            AuditEvent::AuthzDenied
        } else {
            AuditEvent::AuthnDenied
        };
        let rest = AuditRecord {
            actor: principal.map(actor_of),
            operation: operation.filter(|name| !name.is_empty()).map(str::to_owned),
            target: operation_target(operation, params, None),
            code: Some(code.to_owned()),
            reason: Some(reason.to_owned()),
            remote: meta.remote.clone(),
            via: meta.via.clone(),
            ..AuditRecord::blank()
        };
        self.record(event, meta.transport, AuditOutcome::Denied, rest);
    }

    /// One look at a file of a run's workspace (#2539): the run, the path and the version, never what is
    /// in it. A file read in a thousand pieces is one entry: an entry is written once for a caller at an
    /// address, a file and a version (while this daemon runs and remembers it, `MAX_READS_SEEN`),
    /// whichever of the two methods came first. So is one that failed, for each reason. A refusal is
    /// written every time, with the reason the caller is not told.
    fn workspace_read(&self, principal: &Principal, meta: &RequestMeta, operation: &str, read: WorkspaceRead) {
        use WorkspaceReadOutcome::{Failed, Omitted, Refused, Served};
        if read.outcome != Refused {
            let mut seen = self.reads_seen.borrow_mut();
            if !seen.insert((caller_of(principal, meta), read.clone())) {
                return;
            }
            while seen.len() > MAX_READS_SEEN {
                seen.shift_remove_index(0);
            }
        }
        let WorkspaceRead {
            outcome,
            run_id,
            step_run_id,
            path,
            content_hash,
            reason,
        } = read;
        let mut target = AuditTarget::new();
        for (key, id) in [
            ("runId", Some(run_id)),
            ("stepRunId", step_run_id),
            ("contentHash", content_hash),
        ] {
            if let Some(id) = id {
                target.insert(key.to_owned(), cut(&id, 200));
            }
        }
        target.insert("path".to_owned(), cut(&path, 1024));
        let rest = AuditRecord {
            actor: Some(actor_of(principal)),
            operation: Some(operation.to_owned()),
            target: Some(target),
            code: (outcome == Refused).then(|| ErrorCode::FileNotFound.as_str().to_owned()),
            reason: match outcome {
                Omitted => reason.map(|reason| format!("omitted: {reason}")),
                _ => reason,
            },
            remote: meta.remote.clone(),
            ..AuditRecord::blank()
        };
        let (event, outcome) = match outcome {
            Served => (AuditEvent::Operation, AuditOutcome::Succeeded),
            Refused => (AuditEvent::AuthzDenied, AuditOutcome::Denied),
            Omitted | Failed => (AuditEvent::Operation, AuditOutcome::Failed),
        };
        self.record(event, meta.transport, outcome, rest);
    }

    /// A listing of a run's files (#2544): the caller and the run, never a name on it. It is asked for a
    /// page at a time and again while a run goes on, so for a caller and a run it is written at most once
    /// in `LISTING_AUDIT_MS`.
    fn listed(&self, principal: &Principal, meta: &RequestMeta, operation: &str, params: &Json) {
        let run_id = &params["runId"];
        let key = (
            caller_of(principal, meta),
            run_id.as_str().unwrap_or_default().to_owned(),
        );
        let now = self.clock.now();
        {
            let mut seen = self.listings_seen.borrow_mut();
            if seen.get(&key).is_some_and(|last| now - last < LISTING_AUDIT_MS) {
                return;
            }
            seen.shift_remove(&key);
            seen.insert(key, now);
            while seen.len() > MAX_READS_SEEN {
                seen.shift_remove_index(0);
            }
        }
        let target = operation_target(Some(operation), Some(&json!({ "runId": run_id })), None);
        self.operation(principal, meta, operation, target, AuditOutcome::Succeeded, None);
    }

    /// An authentication refusal at the transport: no principal, and the reason is internal.
    pub fn deny_authentication(&self, meta: &RequestMeta, code: &str, reason: &str, credential_id: Option<&str>) {
        let rest = AuditRecord {
            code: Some(code.to_owned()),
            reason: Some(reason.to_owned()),
            target: credential_id.map(|id| AuditTarget::from([("credentialId".to_owned(), id.to_owned())])),
            remote: meta.remote.clone(),
            ..AuditRecord::blank()
        };
        self.record(AuditEvent::AuthnDenied, meta.transport, AuditOutcome::Denied, rest);
    }

    /// A dashboard browser session opened or closed (#2006): the credential id, the listener and the
    /// client address. Never the credential or the cookie, which nothing here is handed. `session` is
    /// the session's public id (#2017), never its cookie.
    pub fn dashboard_session(
        &self,
        opened: bool,
        actor: SessionActor<'_>,
        meta: &RequestMeta,
        listener: &str,
        reason: Option<&str>,
        session: Option<&str>,
    ) {
        let mut target = AuditTarget::from([("listener".to_owned(), listener.to_owned())]);
        if let Some(session) = session.filter(|session| !session.is_empty()) {
            target.insert("session".to_owned(), session.to_owned());
        }
        let actor = match actor {
            SessionActor::Principal(principal) => actor_of(principal),
            SessionActor::Credential {
                principal,
                credential_id,
            } => AuditActor {
                principal: principal.to_owned(),
                kind: PrincipalKind::Credential,
                credential: Some(credential_id.to_owned()),
            },
        };
        let rest = AuditRecord {
            actor: Some(actor),
            target: Some(target),
            reason: reason.filter(|reason| !reason.is_empty()).map(str::to_owned),
            remote: meta.remote.clone(),
            ..AuditRecord::blank()
        };
        let event = if opened {
            AuditEvent::SessionOpened
        } else {
            AuditEvent::SessionClosed
        };
        self.record(event, meta.transport, AuditOutcome::Succeeded, rest);
    }

    /// A browser asked to sign in with the owner's approval, or such a request ended unclaimed
    /// (#2018): the listener and the client address, and why it ended. Never the code, the
    /// pre-session cookie or a token, none of which this is handed. The approval itself is the
    /// owner's `operation` record, and a claimed one is `session.opened` with reason `approved`.
    pub fn dashboard_sign_in(&self, requested: bool, meta: &RequestMeta, listener: &str, reason: Option<&str>) {
        let rest = AuditRecord {
            target: Some(AuditTarget::from([("listener".to_owned(), listener.to_owned())])),
            reason: reason.filter(|reason| !reason.is_empty()).map(str::to_owned),
            remote: meta.remote.clone(),
            ..AuditRecord::blank()
        };
        let event = if requested {
            AuditEvent::SigninRequested
        } else {
            AuditEvent::SigninEnded
        };
        self.record(event, meta.transport, AuditOutcome::Succeeded, rest);
    }

    /// A socket the daemon closed because its credential stopped being valid.
    pub fn connection_closed(&self, principal: &Principal, meta: &RequestMeta, reason: &str) {
        let rest = AuditRecord {
            actor: Some(actor_of(principal)),
            code: Some("AUTH_INVALID".to_owned()),
            reason: Some(reason.to_owned()),
            remote: meta.remote.clone(),
            ..AuditRecord::blank()
        };
        self.record(AuditEvent::ConnectionClosed, meta.transport, AuditOutcome::Denied, rest);
    }

    fn operation(
        &self,
        principal: &Principal,
        meta: &RequestMeta,
        name: &str,
        target: Option<AuditTarget>,
        outcome: AuditOutcome,
        code: Option<String>,
    ) {
        let rest = AuditRecord {
            actor: Some(actor_of(principal)),
            operation: Some(name.to_owned()),
            target,
            code,
            remote: meta.remote.clone(),
            via: meta.via.clone(),
            ..AuditRecord::blank()
        };
        self.record(AuditEvent::Operation, meta.transport, outcome, rest);
    }
}

/// Whether the principal has `permission` for this operation. The plan methods take a plan
/// grant from a plan-scoped principal too (`holds_plan`), because each checks its plan; every
/// other operation asks `holds`, so a plan list never opens a workspace-wide plan path (#366).
fn grants(principal: &Principal, spec: &OperationSpec, permission: Permission) -> bool {
    if matches!(spec.resource, ResourceKind::Plan | ResourceKind::PlanList) && PLAN_PERMISSIONS.contains(&permission) {
        return holds_plan(principal, permission);
    }
    holds(principal, permission)
}

/// The first grant the caller lacks for this operation, before its params are read. Where the grant
/// depends on the file ref (`ref_permissions`) the caller passes with those of any one kind, and
/// `ResourceKind::File` then asks for the ones of the kind it named.
fn missing_grant(principal: &Principal, spec: &OperationSpec) -> Option<Permission> {
    let held = |permission: &Permission| grants(principal, spec, *permission);
    if spec.ref_permissions.iter().any(|(_, needed)| needed.iter().all(held)) {
        return None;
    }
    let mut needed = spec.permission.iter().chain(spec.additional_permissions);
    needed.find(|permission| !held(permission)).copied()
}

/// Whether files of a run's workspace are the caller's to have (#2539), for a run it may see: it holds
/// what a `workspace` ref needs, and is a client on its own connection. A workspace is never read for a
/// page, a hook or a coordinator.
fn reads_workspaces(principal: &Principal, meta: &RequestMeta) -> bool {
    let needed = WORKSPACE_FILE_PERMISSIONS;
    matches!(meta.transport, AuditTransport::Http | AuditTransport::Socket)
        && needed.iter().all(|permission| holds(principal, *permission))
}

/// Whether every run id is the principal's to see: `runs.read` over an unrestricted run scope.
fn sees_every_run(principal: &Principal) -> bool {
    holds(principal, Permission::RunsRead) && runs_unrestricted(&principal.scope)
}

/// `permission` over a run that is there but not the caller's answers as one that is not there.
fn run_hidden<T>(run_id: &str, reason: &str) -> Guarded<T> {
    denied(run_not_found(run_id), reason)
}

/// Whether a device principal reads runs on the mobile surface.
fn reads_mobile(principal: &Principal) -> bool {
    principal.device.is_some() && holds_mobile(principal, MobilePermission::Read)
}
