//! Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): the
//! daemon's side of an `orrery` hook's call. [`HookOperator`] makes one call of one operator tool as
//! the principal that trusted the hook, through the guarded method table, so every operation, scope,
//! resource and ownership check of that principal's current credential applies, and
//! `via: { hook, delivery }` rides on the bound actor into the events the call writes and onto every
//! audit record of it (transport `hook`). From packages/daemon/src/hook-operator.ts.
//!
//! Checked here again, whatever the engine already checked:
//!
//! - the tool is in the operator registry and is a `read` tool, or `cancel_run` (or `pause`, once the
//!   registry has it), and its kind is the one the engine asked for;
//! - a run tool acts only on the run that triggered the hook, and a `runId` argument of any tool is
//!   that run;
//! - the principal has a current credential that may act for the hook and covers the call alone
//!   (`hook_credentials`): it holds `hooks.trust` and may call the tool's operation. The first that does
//!   is bound, and the guard then decides on it as on any caller;
//! - the hook's trust and the principal's credential, bound together as one synchronous check
//!   (`Bound::current`: the engine's `confirm`, which reads the trust record at once and holds it to the
//!   grant the engine saw, and the principal's credential, which must be the very one the call was bound
//!   with). It is asked once before the guard, and then - the binding one - by the guard itself as
//!   `RequestMeta::before_handle`: after every resource, ownership and credential await of the guard,
//!   immediately before the inner handler, with no await in between. A guarded method the operation
//!   dispatches to (`operator.cancel` to `runs.cancel`, by `invoke_legacy`) carries the same binding and
//!   asks it again before its own handler. A grant revoked or re-trusted to another digest, or a
//!   credential revoked or replaced, by then calls nothing: `untrusted`, sent `no`, audited by the guard
//!   as `authz.denied` (`hook-trust-changed`, with `via`). A read tool's answer is also dropped
//!   (`untrusted`) when the binding no longer holds once it returns.
//!
//! Every refusal is audited as `authz.denied` with the hook's `via`, by fixed reason. `start_daemon`
//! builds the executor over its own guarded table (`DaemonOptions::on_hook_operator`).

use std::cell::Cell;
use std::rc::{Rc, Weak};

use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::code_of;
use orrery_auth::hook_credential::{PrincipalsNow, hook_credential_now, hook_credentials};
use orrery_auth::{Authorizer, MethodContext, MethodTable, Principal, RequestMeta, bind_principal};
use orrery_base::{Json, JsonObject, json};
use orrery_core::hooks::{HookOrreryToolKind, hook_orrery_tool_kind};
use orrery_hooks::hook_runner::HookHttpSent;
use orrery_hooks::hooks::{HookOrreryAnswer, HookOrreryCall, HookOrrerySettings, HookToolFailure};
use orrery_model::ActorVia;
use orrery_protocol::{
    OPERATOR_TOOLS, OperatorOperation, OperatorToolDefinition, OperatorToolEffect, tool_collection,
    untargeted_operation,
};

/// Makes an `orrery` hook's calls.
pub struct HookOperator {
    /// The guarded method table (`Authorizer::guard`): every call goes through the guard. Weak, because
    /// what runs hooks outlives the daemon it hands them to.
    pub methods: Weak<MethodTable>,
    pub ctx: MethodContext,
    /// The principal's current authorities, one per credential, read at each call.
    pub principals: PrincipalsNow,
    pub authorizer: Rc<Authorizer>,
}

/// Whether `tool` may be called by an `orrery` hook as `kind`, by the registry itself.
fn allowed_by_registry(tool: &OperatorToolDefinition, kind: HookOrreryToolKind) -> bool {
    hook_orrery_tool_kind(tool.name) == Some(kind)
        && match kind {
            HookOrreryToolKind::Read => tool.effect == OperatorToolEffect::Read,
            HookOrreryToolKind::Run => matches!(tool.name, "cancel_run" | "pause"),
        }
}

/// What a call is held to: that the hook's trust is still the very grant the engine saw, and that the
/// principal's credential is still the one the call is bound with. Synchronous.
struct Bound {
    confirm: Rc<dyn Fn() -> bool>,
    principals: PrincipalsNow,
    principal: Principal,
    refused_at_guard: Cell<bool>,
}

impl Bound {
    fn current(&self) -> bool {
        (self.confirm)() && hook_credential_now(&self.principals, &self.principal).is_some()
    }
}

/// Why a call was not made, or is not answered.
fn refused(code: HookToolFailure, sent: HookHttpSent) -> HookOrreryAnswer {
    HookOrreryAnswer::Refused { code, sent }
}

/// One call's refusals: each is audited by fixed reason.
struct Refusals<'a> {
    authorizer: &'a Authorizer,
    meta: &'a RequestMeta,
    method: Option<&'static str>,
    params: Json,
}

impl Refusals<'_> {
    fn refuse(
        &self,
        principal: Option<&Principal>,
        code: HookToolFailure,
        reason: &str,
        wire: &str,
    ) -> HookOrreryAnswer {
        let params = Some(&self.params);
        self.authorizer
            .deny(principal, self.meta, self.method, params, wire, reason);
        refused(code, HookHttpSent::No)
    }
}

impl HookOperator {
    /// What the daemon gives `orrery` hooks.
    pub fn settings(self) -> HookOrrerySettings {
        let operator = Rc::new(self);
        HookOrrerySettings {
            execute: Rc::new(move |call| {
                let operator = operator.clone();
                Box::pin(async move { Ok(operator.execute(call).await) })
            }),
        }
    }

    /// The call one hook makes. Every refusal is an answer, by fixed code.
    pub async fn execute(&self, call: HookOrreryCall) -> HookOrreryAnswer {
        const FORBIDDEN: &str = "AUTH_FORBIDDEN";
        let tool_error = || refused(HookToolFailure::ToolError, HookHttpSent::No);
        let held = hook_credentials(&self.principals, &call.principal_id);
        let first = held.first();
        let mut meta = RequestMeta::of(AuditTransport::Hook);
        meta.via = Some(ActorVia::HookVia(call.via.clone()));
        let tool = OPERATOR_TOOLS.iter().find(|candidate| candidate.name == call.tool);
        let refusals = Refusals {
            authorizer: &self.authorizer,
            meta: &meta,
            method: tool.map(OperatorToolDefinition::method),
            params: match &call.run_id {
                Some(run_id) => json!({ "runId": run_id }),
                None => json!({}),
            },
        };
        let refuse = |code, reason| refusals.refuse(first, code, reason, FORBIDDEN);
        let Some(tool) = tool.filter(|tool| allowed_by_registry(tool, call.kind)) else {
            return refuse(HookToolFailure::ToolNotAllowed, "hook-tool-not-allowed");
        };
        if first.is_none() {
            let reason = "hook-principal-not-current";
            return refusals.refuse(None, HookToolFailure::Forbidden, reason, "AUTH_INVALID");
        }
        let mut args = call.arguments;
        let names_another = |run_id: &Json| call.run_id.is_none() || run_id.as_str() != call.run_id.as_deref();
        if args.get("runId").is_some_and(names_another) {
            return refuse(HookToolFailure::RunNotAllowed, "hook-other-run");
        }
        if call.kind == HookOrreryToolKind::Run {
            let Some(run_id) = &call.run_id else {
                return refuse(HookToolFailure::RunNotAllowed, "hook-no-run");
            };
            args.insert("runId".to_owned(), json!(run_id));
        }
        // The tool's own input, then the method's params, as the coordinator's gateway builds them.
        let input = tool.input_schema();
        let target = json!({ "workspaceId": call.target.workspace_id, "instanceId": call.target.instance_id });
        let takes_target = input.has_field("target");
        if takes_target {
            args.insert("target".to_owned(), target.clone());
        }
        let Ok(Json::Object(parsed)) = input.safe_parse(&Json::Object(args)) else {
            return tool_error();
        };
        if tool.operation == OperatorOperation::Daemons {
            return tool_error();
        }
        let params = method_params(tool, parsed, takes_target.then_some(target));
        let methods = self.methods.upgrade();
        let Some(method) = methods.and_then(|methods| methods.get(tool.method()).cloned()) else {
            return tool_error();
        };
        // The one credential the call is bound with: the first that covers it alone.
        let covers = |candidate: &&Principal| {
            let permitted = self.authorizer.permitted_methods(candidate, [tool.method()]);
            permitted.len() == 1
        };
        let now = hook_credentials(&self.principals, &call.principal_id);
        let Some(principal) = now.iter().find(covers) else {
            return refuse(HookToolFailure::Forbidden, "hook-no-covering-credential");
        };
        let Ok(params) = method.params.safe_parse(&Json::Object(params)) else {
            return tool_error();
        };
        let bound = Rc::new(Bound {
            confirm: call.confirm,
            principals: self.principals.clone(),
            principal: principal.clone(),
            refused_at_guard: Cell::new(false),
        });
        let trust_changed = || {
            refusals.refuse(
                Some(principal),
                HookToolFailure::Untrusted,
                "hook-trust-changed",
                FORBIDDEN,
            )
        };
        // An early answer only: the guard asks the binding again, last, before the inner handler.
        if !bound.current() {
            return trust_changed();
        }
        let ctx = {
            let bound = bound.clone();
            // Asked by the guard as the last step before the inner handler (and audited there on refusal).
            let before_handle = move || {
                let current = bound.current();
                if !current {
                    bound.refused_at_guard.set(true);
                }
                current
            };
            let meta = RequestMeta {
                before_handle: Some(Rc::new(before_handle)),
                ..meta.clone()
            };
            bind_principal(&self.ctx, principal.clone(), meta)
        };
        match (method.handle)(params, ctx).await {
            // A read's answer is released only while the binding still holds; a run tool's effect, made
            // under a binding the guard confirmed, is reported as it happened.
            Ok(_) if call.kind == HookOrreryToolKind::Read && !bound.current() => trust_changed(),
            Ok(result) => HookOrreryAnswer::Answered { result },
            // The guard refused at its last step (and audited it): no inner handler was called.
            Err(_) if bound.refused_at_guard.get() => refused(HookToolFailure::Untrusted, HookHttpSent::No),
            // The guard decides before the handler runs: its refusals called nothing.
            Err(error) if code_of(&error).starts_with("AUTH_") => refused(HookToolFailure::Forbidden, HookHttpSent::No),
            Err(_) => refused(HookToolFailure::ToolError, HookHttpSent::Unknown),
        }
    }
}

/// The method's params of a call whose `parsed` input the tool took: the collection a page tool fixes,
/// and the target where the method takes one.
fn method_params(tool: &OperatorToolDefinition, mut parsed: JsonObject, target: Option<Json>) -> JsonObject {
    parsed.shift_remove("target");
    if let Some(collection) = tool_collection(tool, &parsed) {
        parsed.insert("collection".to_owned(), json!(collection));
    }
    if let Some(target) = target.filter(|_| !untargeted_operation(tool.operation)) {
        parsed.insert("target".to_owned(), target);
    }
    parsed
}
