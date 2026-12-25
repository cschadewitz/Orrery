//! The coordinator's tool gateway (#1881; incubating flag `coordinator`, ADR 0014): the one function
//! every tool call of the coordinator's session reaches, whatever transport carried it.
//!
//! Tools come from the shared operator registry (`OPERATOR_TOOLS`, orrery-protocol). Its `read` tools
//! are offered when `coordinator.approvals.read` allows them. A tool that changes anything (`message`,
//! `mutate`, `run`) is offered when its class is `ask` in `coordinator.approvals`, its method needs
//! nothing outside `COORDINATOR_ACTION_PERMISSIONS` and the coordinator's reads, and the owner's
//! current credential holds `coordinator.use` and may call that method (`may_act`). Such a call is
//! never made by the gateway on the agent's say-so: `call` answers [`GatewayCall::Gated`] with the
//! exact arguments, which the service journals as an action and answers `waiting` (the action gate,
//! #1885).
//!
//! The run tools (`start_workflow`, `submit_request`, `cancel_run`, `continue_run`, `resume_run` and
//! the reconcile tools, #1893) are such actions. Their preflight guards (the workflow version and
//! revision and the configuration generation the person saw) are part of the approved arguments and
//! reach admission unchanged, so a workflow or configuration that moved since is refused, never
//! silently re-pinned. The gateway sends no coordinator record: the public admission and Request
//! commands have none, and the daemon records the run's thread and action (`verified`) from the
//! guard-bound `via` after it has checked the input. It is a record: nothing about the call's
//! authority depends on it.
//!
//! An approved action is made by `execute`, as the approver: the tool is looked up again and must
//! still be offered to the approver now (the approvals in force, their current credential,
//! `coordinator.use` and the method's permission); the arguments the person approved are parsed again
//! by the tool's own schema; the target comes from discovery and the idempotency key from the action
//! id ([`coordinator_idempotency_key`]), never from the agent; and the call goes through the guarded
//! method table with `via` ([`CoordinatorExecute`]), where every scope and ownership check applies.
//! The approval's `executeBy` is carried to the dispatch: asked after the gateway's own awaits and
//! again inside the guarded table immediately before the handler, so a slow append, discovery or read
//! can never start the effect after it (refused there, with nothing attempted). An answer that does
//! not fit the tool's contract is recorded `unknown`, never `ok`, and never made again. An answer to an
//! input (`respond_to_approval`, `revise_input`; #1889, `answers.rs`) is checked against the input as
//! this daemon's own record holds it, at the proposal and again at the call: a permission ask is
//! refused with a link to its card in Attention (and `inputs.answer` refuses it a third time, at the
//! receiving side, for any call that carries a coordinator `via`), an "always" answer is refused, and
//! only an input open now, on the daemon that owns its turn, unchanged since the proposal, is answered.
//! Its action stores the input as the card shows it under `pending`.
//!
//! A call runs as the thread's owner, narrowed. `invoke` (built by the daemon) calls the guarded method
//! table under the person's current credential with its permissions intersected with
//! `COORDINATOR_READ_PERMISSIONS`, so every guard, scope and run-visibility check applies, and a person
//! who can only look gets a coordinator that can only look. Like the MCP operator adapter, availability
//! is what `operator.discover` says this narrowed person may call; unlike it, the model never types the
//! daemon's identity: the gateway fills in the target from that discovery.
//!
//! A read can take a while, and the person's authority can change under it. When the read completes,
//! the gateway asks again whether the credential it ran under is still the one in force and may still
//! call the method (`current`); if not, the result is withheld and the call answers `denied`
//! (`AUTH_INVALID`). The service asks again (`holds`) at the moment it would hand the result to the
//! agent, after journaling it, together with its own check of the turn and the session.
//!
//! Workflow drafts (#1891) take one approval per draft; `covered.rs` has the rules, and those of the
//! views (#1974). Publishing (#1892, `publishing.rs`) is an `ask-always` action that no draft approval
//! covers. The draft methods are the only ones a coordinator action may reach with the configuration
//! grants; deleting and renaming are not among them.
//!
//! What the journal keeps of a call is a digest of its arguments and result and the identifiers they
//! named (`refs`), never the bodies.
//!
//! With project memory on (#1905), the gateway also offers `memory_search` and `memory_propose`
//! (`memory.rs`). They are not operator tools and call no daemon method: they reach this daemon's own
//! memory service in process, as a step's memory tools do, under the owner's current credential's
//! `memory.read` and `memory.write` rather than the narrowed reads above. `memory_search` follows
//! `coordinator.approvals.read`; `memory_propose`, a private pending write for a person to accept
//! (ADR 0014's one exception to the action gate), is offered only while `coordinator.approvals.mutate`
//! is `ask`, and is off under `deny`.
//!
//! Mandates (#1894, protocol 2.88). `request_mandate` is the coordinator's own tool, offered while
//! `coordinator.mandates.maxActions` is above 0 and the owner could approve at least one tool a
//! mandate can cover. It is never made by the gateway: it answers gated like any change, so asking for
//! a mandate is always a card. Its arguments must name only tools the owner could approve now, and stay
//! within `coordinator.mandates`. Whether a granted mandate covers a later call is the service's to
//! decide (it holds the journal); the gateway answers whether the mandate's approver may still make
//! that call now (`may_use_mandate`) and makes it through `execute`, exactly as an approved card's call,
//! with `via.mandate` naming the mandate.
//!
//! Watches (#1895, #1900) are in `watching.rs` and calls to linked daemons (#1899) in `linked.rs`.

mod covered;
mod grants;
mod helpers;
mod inputs;
mod linked;
mod offers;
mod publishing;
mod routing;
mod types;
mod watching;

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::Permission;
use orrery_auth::method::WriteCheck;
use orrery_base::{Json, JsonObject, OrreryError, Result, json};
use orrery_js::json;
use orrery_model::{COORDINATOR_REFS_MAX, COORDINATOR_REQUEST_MANDATE_TOOL, CoordinatorVia, MutationActor};
use orrery_protocol::{
    CoordinatorDaemonsListResult, CoordinatorToolView, OPERATOR_MAX_RESULT_BYTES, OperatorDiscovery, OperatorOperation,
    OperatorToolDefinition, OperatorToolDraftApproval, OperatorToolEffect,
};

pub use grants::*;
pub use helpers::{argument_refs, coordinator_digest, error_code, result_refs, stable_json};
pub(crate) use helpers::{clip_line, is_ref};
pub use routing::*;
pub use types::*;

use crate::answers::{
    AnswerRefusal, COORDINATOR_PENDING_KEY, CheckAnswer, PendingInputSnapshot, agent_args, always_refusal,
    answers_input, check_answer, same_input, with_snapshot,
};
use crate::memory::{CoordinatorMemoryAnswer, CoordinatorMemoryCall, CoordinatorMemoryTool, MemoryFailure};
use crate::publish::{agent_publish_args, publishes_draft};
use crate::schemas;
use crate::value::without;
use crate::views::{agent_view_args, proposal_changed, proposes_view};
use helpers::{args_bytes, distinct, is_denial, json_bytes, refs_with};
use inputs::{model_input, receipt_of, takes_retry, takes_target};
use offers::invalid_arguments;

/// The most bytes of arguments one call may carry, as the MCP operator adapter bounds them.
const MAX_ARGS_BYTES: usize = 64 * 1024;

/// The registry's `list_daemons`: it lists every daemon, so it is never routed (#1899).
const LIST_DAEMONS_TOOL: &str = "list_daemons";

/// The refusal of a draft call that no approval in the thread covers.
const NO_COVERED_DRAFT: &str = "no approved draft of this workflow in this thread, or the draft was discarded or replaced since: open_workflow_draft (or create_workflow_draft) asks the person first";

/// The refusal of a read whose owner's credential changed while it ran.
const CREDENTIAL_CHANGED: &str =
    "the owner's credential was revoked or replaced while the read ran; its result is withheld";

/// What the coordinator service asks of its gateway.
#[async_trait(?Send)]
pub trait CoordinatorTools {
    async fn list(&self, actor: &MutationActor) -> Result<Vec<CoordinatorToolView>>;
    async fn daemons(&self, actor: &MutationActor) -> Result<CoordinatorDaemonsListResult>;
    async fn call(
        &self,
        actor: &MutationActor,
        name: &str,
        args: &Json,
        scope: Option<&CoordinatorCallScope>,
        context: Option<CoordinatorMemoryCall>,
    ) -> GatewayCall;
    async fn execute(
        &self,
        approver: &MutationActor,
        name: &str,
        args: Option<&JsonObject>,
        via: CoordinatorVia,
        due: Due,
    ) -> ExecutedAnswer;
    fn holds(&self, actor: &MutationActor, method: &str, authority: AnswerAuthority, grants: &[Permission]) -> bool;
    fn may_decide(&self, actor: &MutationActor, tool: &str, args: Option<&JsonObject>) -> bool;
    fn mandate_refusal(&self, actor: &MutationActor, request: &Json) -> Option<MandateRefusal>;
    fn may_use_mandate(&self, approver: &MutationActor, tool: &str) -> bool;
    fn owner_in_force(&self, actor: &MutationActor) -> bool;
    fn watches_offered(&self, actor: &MutationActor) -> bool;
    async fn watch_read(&self, actor: &MutationActor, run_id: &str) -> WatchRead;
    fn watch_grant(&self, actor: &MutationActor) -> Option<String>;
    fn watch_grant_holds(&self, actor: &MutationActor, grant: Option<&str>) -> bool;
    fn linked_watch_refusal(
        &self,
        actor: &MutationActor,
        daemon: &str,
        owner: &str,
        grant: Option<&str>,
    ) -> Option<LinkedWatchEnd>;
    async fn linked_watch_read(&self, read: LinkedWatchAsk) -> LinkedWatchRead;
    async fn linked_watch_start(
        &self,
        actor: &MutationActor,
        daemon: &str,
        run_id: &str,
        asked: &JsonObject,
        scope: &CoordinatorCallScope,
    ) -> LinkedWatchStart;
}

#[derive(Clone)]
pub struct CoordinatorGateway {
    options: Rc<CoordinatorGatewayOptions>,
}

/// Why a view proposal's write-boundary check refused (#1974): then nothing was saved.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteRefused {
    Lapsed,
    Authority,
}

/// How far [`CoordinatorGateway::execute`] got.
#[derive(Default)]
struct Making {
    /// The method was reached.
    made: Cell<bool>,
    write_refused: Rc<Cell<Option<WriteRefused>>>,
}

/// An approved action's call, as `execute` was asked for it.
struct Approved<'a> {
    approver: &'a MutationActor,
    name: &'a str,
    via: &'a CoordinatorVia,
    due: &'a Due,
    /// The idempotency key of the call, and its receipt when its answer names no better one.
    key: &'a str,
}

impl From<AnswerRefusal> for GatewayAnswer {
    fn from(refusal: AnswerRefusal) -> Self {
        GatewayAnswer::denied(refusal.code, refusal.message).with_refs(link_refs(refusal.link))
    }
}

/// The input's card, as the journal names it.
fn link_refs(link: Option<String>) -> Vec<String> {
    link.into_iter().filter(|link| is_ref(link)).collect()
}

impl CoordinatorGateway {
    pub fn new(options: CoordinatorGatewayOptions) -> Self {
        CoordinatorGateway {
            options: Rc::new(options),
        }
    }

    /// The input an answer or revision names, read from this daemon's own record as `actor` and
    /// checked (see `answers.rs`): the snapshot an action stores, or why the coordinator may not answer
    /// it.
    async fn input_for(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        parsed: &Json,
        instance_id: &str,
    ) -> std::result::Result<PendingInputSnapshot, AnswerRefusal> {
        let asked = CheckAnswer {
            operation: tool.operation.as_str(),
            parsed,
            instance_id,
        };
        check_answer(asked, async |run_id: &str| {
            self.invoke(actor, "inputs.list", json!({ "runId": run_id }), None, &[])
                .await
        })
        .await
    }

    /// One memory tool call (#1905), with what the journal keeps of it.
    async fn memory_call(
        &self,
        actor: &MutationActor,
        tool: CoordinatorMemoryTool,
        args: &Json,
        call: Option<CoordinatorMemoryCall>,
    ) -> GatewayAnswer {
        let Some(memory) = &self.options.memory else {
            return GatewayAnswer::denied(
                "NOT_SUPPORTED",
                format!("the coordinator offers no tool {}", tool.as_str()),
            );
        };
        if args_bytes(args) > MAX_ARGS_BYTES {
            return GatewayAnswer::error("PROTOCOL_MESSAGE", "the arguments exceed 64 KiB");
        }
        let gateway = self.clone();
        let policy = Rc::new(move || gateway.memory_policy());
        match memory.call(actor, tool, Some(args), call, policy).await {
            CoordinatorMemoryAnswer::Failed { outcome, code, message } => {
                let outcome = match outcome {
                    MemoryFailure::Error => GatewayOutcome::Error,
                    MemoryFailure::Denied => GatewayOutcome::Denied,
                };
                GatewayAnswer::refuse(outcome, code, message)
            }
            CoordinatorMemoryAnswer::Ok { result, refs } => {
                let refs = refs
                    .into_iter()
                    .filter(|named| is_ref(named))
                    .take(COORDINATOR_REFS_MAX as usize)
                    .collect();
                GatewayAnswer::ok(Json::Object(result), refs, tool.as_str())
            }
        }
    }

    /// One call of a tool, as `actor`, narrowed. Never fails: every failure is an answer. A tool that
    /// changes anything is not called: it answers [`GatewayCall::Gated`], for the service to journal as
    /// an action. `context` is the journaled call this is, for a tool that writes (`memory_propose`).
    pub async fn call(
        &self,
        actor: &MutationActor,
        name: &str,
        args: &Json,
        scope: Option<&CoordinatorCallScope>,
        context: Option<CoordinatorMemoryCall>,
    ) -> GatewayCall {
        if let Some(tool) = CoordinatorMemoryTool::named(name) {
            return self.memory_call(actor, tool, args, context).await.into();
        }
        if name == COORDINATOR_REQUEST_MANDATE_TOOL {
            return self.request_mandate(actor, args);
        }
        // Routing (#1899): `here` is this daemon; a linked daemon's id or `all` goes elsewhere. What an
        // action stores keeps the call as the agent made it, `daemon: "here"` included.
        if self.options.linked.is_some()
            && name != LIST_DAEMONS_TOOL
            && let Some((daemon, rest)) = split_daemon(args)
        {
            let Some(daemon) = daemon.as_str() else {
                return invalid_arguments().into();
            };
            if daemon == "all" {
                return self.fan_out(actor, name, rest, scope).await.into();
            }
            if daemon != HERE {
                let asked = args.as_object().cloned().unwrap_or_default();
                return self.routed(actor, name, daemon, &asked, rest, scope).await;
            }
            return self.call_here(actor, name, args, &Json::Object(rest), scope).await;
        }
        self.call_here(actor, name, args, args, scope).await
    }

    /// One call of a tool on this daemon. `asked` is the call as the agent made it, `daemon: "here"`
    /// included when it named it: what an action stores.
    async fn call_here(
        &self,
        actor: &MutationActor,
        name: &str,
        asked: &Json,
        args: &Json,
        scope: Option<&CoordinatorCallScope>,
    ) -> GatewayCall {
        self.answer_here(actor, name, asked, args, scope)
            .await
            .unwrap_or_else(|error| {
                let code = error_code(&error);
                if is_denial(&code) {
                    GatewayAnswer::denied(code, "Orrery refused the read for the thread's owner").into()
                } else {
                    GatewayAnswer::error(code, "Orrery could not answer the read; refresh and retry").into()
                }
            })
    }

    async fn answer_here(
        &self,
        actor: &MutationActor,
        name: &str,
        asked: &Json,
        args: &Json,
        scope: Option<&CoordinatorCallScope>,
    ) -> Result<GatewayCall> {
        let discovery = self.discover(actor).await?;
        // The scoped discovery is made only for a scoped read.
        let scoped = match &discovery {
            Some(_) if is_scoped(name) => self.discover_scoped(actor).await,
            _ => None,
        };
        let offered = self.offered(discovery.as_ref(), actor, scoped.as_ref());
        let tool = offered.into_iter().find(|tool| tool.name == name);
        let (Some(tool), Some(discovery)) = (tool, discovery) else {
            return Ok(no_such_tool(name).into());
        };
        let operation = tool.operation.as_str();
        if args_bytes(args) > MAX_ARGS_BYTES {
            return Ok(GatewayAnswer::error("PROTOCOL_MESSAGE", "the arguments exceed 64 KiB").into());
        }
        if answers_input(operation) {
            // "Always" is refused by name, before the schema would only call the field unknown (#1889).
            if let Some(always) = always_refusal(args) {
                return Ok(GatewayAnswer::denied(always.code, always.message).into());
            }
            // The input an answer carries is the daemon's to read, never the agent's to supply.
            if args
                .as_object()
                .is_some_and(|args| args.contains_key(COORDINATOR_PENDING_KEY))
            {
                return Ok(invalid_arguments().into());
            }
        }
        let Some(parsed) = model_input(tool, args) else {
            return Ok(invalid_arguments().into());
        };
        if tool.effect != OperatorToolEffect::Read {
            return Ok(self
                .propose_here(actor, tool, asked, parsed, scope, &discovery)
                .await);
        }
        self.read_here(actor, tool, parsed, scope, discovery)
            .await
            .map(GatewayCall::Answered)
    }

    /// A call of a tool that changes something: gated, or made at once under an approval in the thread
    /// that covers it.
    async fn propose_here(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        asked: &Json,
        parsed: JsonObject,
        scope: Option<&CoordinatorCallScope>,
        discovery: &OperatorDiscovery,
    ) -> GatewayCall {
        let operation = tool.operation.as_str();
        let Some(asked) = asked.as_object() else {
            return GatewayAnswer::error("PROTOCOL_MESSAGE", "an action's arguments are an object").into();
        };
        if proposes_view(operation) {
            return self.propose_view(actor, tool, &parsed, asked, scope).await;
        }
        if publishes_draft(operation) {
            // `daemon: "here"` was taken out before the call was parsed: the stored action keeps it.
            let here = asked.contains_key("daemon");
            return self.propose_publish(actor, tool, &parsed, scope, here).await;
        }
        if tool.draft_approval.is_some() {
            if let Some(covered) = self.covered_draft_call(actor, tool, &parsed, scope).await {
                return covered.into();
            }
            if tool.draft_approval == Some(OperatorToolDraftApproval::Covered) {
                return GatewayAnswer::denied("AUTH_FORBIDDEN", NO_COVERED_DRAFT).into();
            }
        }
        if !answers_input(operation) {
            return gated(tool, None);
        }
        // An answer carries the person's own choice (#1889): never "always", never a permission ask,
        // only an input open now on this daemon; the action stores the input as the card shows it.
        let instance_id = &discovery.target.instance_id;
        let snapshot = match self
            .input_for(actor, tool, &Json::Object(parsed), instance_id)
            .await
        {
            Ok(snapshot) => snapshot,
            Err(refusal) => return GatewayAnswer::from(refusal).into(),
        };
        match with_snapshot(asked, &snapshot) {
            Ok(stored) => gated(tool, Some(stored)),
            Err(refusal) => GatewayAnswer::from(refusal).into(),
        }
    }

    /// A call of a tool that changes nothing, made now.
    async fn read_here(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        parsed: JsonObject,
        scope: Option<&CoordinatorCallScope>,
        discovery: OperatorDiscovery,
    ) -> Result<GatewayAnswer> {
        let grants = scoped_grants(tool).unwrap_or_default();
        // A workflow draft is read only within the draft rules (#1891): the draft an approval in this
        // thread covers, still in force. Anything else is refused before the read.
        let draft_grant = if tool.operation == OperatorOperation::WorkflowDraft {
            let Some(grant) = covered::draft_read_grant(&parsed, scope) else {
                return Ok(GatewayAnswer::denied("AUTH_FORBIDDEN", NO_COVERED_DRAFT));
            };
            Some(grant)
        } else {
            None
        };
        let raw = match tool.operation {
            OperatorOperation::Discover => json::to_value(&discovery),
            OperatorOperation::Daemons => json::to_value(&self.daemons_from(actor, &discovery).await?),
            _ => {
                let mut input = parsed;
                if let Some(collection) = tool.collection {
                    input.insert("collection".to_owned(), collection.as_str().into());
                }
                if takes_target(tool) {
                    input.insert("target".to_owned(), json::to_value(&discovery.target));
                }
                let thread = scope.map(|scope| scope.thread_id.as_str());
                self.invoke(actor, tool.method(), Json::Object(input), thread, grants)
                    .await?
            }
        };
        // The credential may have been revoked or replaced while the read ran: its result is not used.
        if self
            .options
            .current
            .as_ref()
            .is_some_and(|current| !current(actor, tool.method(), grants))
        {
            return Ok(GatewayAnswer::denied("AUTH_INVALID", CREDENTIAL_CHANGED));
        }
        let safe = if tool.operation == OperatorOperation::Daemons {
            schemas::coordinator_daemons_list_result(&raw)
        } else {
            schemas::tool_output(tool, &raw)
        };
        let Some(safe) = safe else {
            return Ok(GatewayAnswer::error(
                "PROTOCOL_MESSAGE",
                "the daemon returned an invalid result",
            ));
        };
        if let Some(grant) = &draft_grant
            && !covered::is_covered_draft(actor, &safe, grant, scope)
        {
            return Ok(GatewayAnswer::denied(
                "AUTH_FORBIDDEN",
                "the draft is no longer the one this thread's approval covers (discarded, replaced, or not the person's): its content is withheld; open_workflow_draft asks the person first",
            )
            .with_refs(vec![grant.workflow_id.clone()]));
        }
        if json_bytes(&safe) as i64 > OPERATOR_MAX_RESULT_BYTES {
            return Ok(GatewayAnswer::error(
                "PROTOCOL_MESSAGE",
                "the result exceeds the bounded result contract; read by id",
            ));
        }
        let refs = result_refs(Some(&safe));
        let refs = match &draft_grant {
            Some(grant) => refs_with(&grant.workflow_id, refs),
            None => refs,
        };
        Ok(GatewayAnswer {
            grants,
            covered_by: draft_grant.map(|grant| grant.action_id),
            ..GatewayAnswer::ok(safe, refs, tool.method())
        })
    }

    /// Make an approved action's call as `approver`, with every check made again now: the tool is still
    /// offered to the approver, the approved arguments still parse, an answer is not to a permission
    /// ask, and the approval is still `due` (before its `executeBy`) once those awaits are over and
    /// again inside the guarded dispatch, immediately before the handler. The target is discovery's and
    /// the idempotency key is derived from `via.action`. Never fails: a refusal is an answer.
    ///
    /// An answer that does not fit the tool's contract is `Unknown`: the call was made and may have had
    /// its effect, but nothing verified says so, so it is neither `Ok` nor `Failed`.
    pub async fn execute(
        &self,
        approver: &MutationActor,
        name: &str,
        args: Option<&JsonObject>,
        via: CoordinatorVia,
        due: Due,
    ) -> ExecutedAnswer {
        let key = coordinator_idempotency_key(&via.action);
        if self.options.execute.is_none() {
            return ExecutedAnswer::refused(&key, "NOT_SUPPORTED", "this daemon makes no coordinator calls");
        }
        let approved = Approved {
            approver,
            name,
            via: &via,
            due: &due,
            key: &key,
        };
        let none = JsonObject::new();
        let stored = args.unwrap_or(&none);
        // Routing (#1899): a first-use approval, or a change on a linked daemon.
        if is_first_use(Some(stored)) {
            return self.execute_use(&approved, stored).await;
        }
        if let Some(daemon) = routed_daemon_of(Some(stored)) {
            return self.execute_routed(&approved, daemon, stored).await;
        }
        // `daemon: "here"` is this daemon: the call as the tool takes it.
        let record = without(stored, "daemon");
        let making = Making::default();
        match self.make(&approved, &record, &making).await {
            Ok(answer) => answer,
            Err(error) => {
                let refused = |code, message| ExecutedAnswer::refused(&key, code, message);
                match making.write_refused.get() {
                    // Refused under the view journal's lock (#1974): nothing was written.
                    Some(WriteRefused::Authority) => refused(
                        "AUTH_FORBIDDEN",
                        "the approver may no longer make this call; the view was not saved",
                    ),
                    Some(WriteRefused::Lapsed) => refused("lapsed", "the approval lapsed before the view was saved"),
                    // Refused inside the guarded dispatch, before the handler: nothing was attempted.
                    None if error.downcast_ref::<CoordinatorDispatchLapsed>().is_some() => refused_lapsed(&key),
                    None => failed_call(&error, making.made.get(), &key),
                }
            }
        }
    }

    async fn make(&self, approved: &Approved<'_>, record: &JsonObject, making: &Making) -> Result<ExecutedAnswer> {
        let Approved {
            approver,
            name,
            via,
            due,
            key,
        } = *approved;
        let refused = |code: &str, message: &str| Ok(ExecutedAnswer::refused(key, code, message));
        let refused_for = |refusal: AnswerRefusal| {
            Ok(ExecutedAnswer::refused(key, refusal.code, refusal.message).with_refs(link_refs(refusal.link)))
        };
        let discovery = self.discover(approver).await?;
        // A covered draft tool is never an action of its own, so never made as one.
        let offered = self.offered(discovery.as_ref(), approver, None);
        let tool = offered.into_iter().find(|tool| {
            tool.name == name
                && tool.effect != OperatorToolEffect::Read
                && tool.draft_approval != Some(OperatorToolDraftApproval::Covered)
        });
        let (Some(tool), Some(discovery)) = (tool, discovery) else {
            return refused(
                "AUTH_FORBIDDEN",
                "the approver may no longer make this call, or it is no longer offered",
            );
        };
        let operation = tool.operation.as_str();
        let (answers, publishes, proposes) = (
            answers_input(operation),
            publishes_draft(operation),
            proposes_view(operation),
        );
        // The agent's call: for an answer, without the daemon's snapshot of the input it answers; for a
        // publish, without the daemon's review; for a view, without the daemon's reading of it.
        let call = Json::Object(if answers {
            agent_args(record)
        } else if publishes {
            agent_publish_args(record)
        } else if proposes {
            agent_view_args(record)
        } else {
            record.clone()
        });
        if answers && let Some(always) = always_refusal(&call) {
            return refused_for(always);
        }
        let Some(parsed) = model_input(tool, &call) else {
            return refused("PROTOCOL_MESSAGE", "the approved arguments no longer fit the tool");
        };
        if publishes {
            return Ok(self.execute_publish(approved, tool, record, parsed).await);
        }
        // A view proposal (#1974) is made only as the card showed it: the spec still reads the same.
        if proposes && let Some(changed) = proposal_changed(record, &parsed) {
            return refused("NOT_EXECUTABLE", changed);
        }
        let parsed = Json::Object(parsed);
        if answers {
            // Every check of the proposal again, against the input as it stands now, and the input the
            // person approved must be that input: a changed, re-asked or closed one is never answered.
            let instance_id = &discovery.target.instance_id;
            let snapshot = match self.input_for(approver, tool, &parsed, instance_id).await {
                Ok(snapshot) => snapshot,
                Err(refusal) => return refused_for(refusal),
            };
            let Some(pending) = record.get(COORDINATOR_PENDING_KEY) else {
                return refused(
                    "NOT_EXECUTABLE",
                    "the approved answer carries no input; nothing was answered",
                );
            };
            if let Some(changed) = same_input(Some(pending), &snapshot) {
                return refused_for(changed);
            }
        }
        // No coordinator record is sent (#1893): the public command has none, and the daemon records
        // the thread and action from the `via` this call is made under, after checking the input.
        let mut input = parsed;
        if takes_target(tool) {
            input["target"] = json::to_value(&discovery.target);
        }
        if takes_retry(tool) {
            input["retry"] = json!({ "idempotencyKey": key });
        }
        // Discovery and the permission-ask read took time: the deadline is asked again now, and once
        // more inside the guarded dispatch (`due`), immediately before the handler.
        if !due() {
            return Ok(refused_lapsed(key));
        }
        making.made.set(true);
        let raw = self
            .execute_call(CoordinatorExecution {
                approver: approver.clone(),
                method: tool.method().to_owned(),
                params: input,
                via: via.clone(),
                due: due.clone(),
                draft_instance: None,
                write_check: proposes.then(|| self.proposal_write_check(approver, tool, due, making)),
            })
            .await?;
        Ok(match schemas::tool_output(tool, &raw) {
            // The call was made and answered, but its answer is not a receipt anyone can verify: the
            // effect may have happened, so it is unconfirmed, under the key it was made with.
            None => ExecutedAnswer::without_result(
                ExecutedOutcome::Unknown,
                true,
                key,
                "receipt-malformed",
                "the daemon's answer did not fit the tool's contract; the outcome is unconfirmed",
            ),
            Some(safe) => {
                let refs = result_refs(Some(&safe));
                executed(safe, refs, receipt_of(tool, &raw, key, &approver.principal_id))
            }
        })
    }

    /// A view proposal (#1974) is checked once more under the view journal's write lock, where its
    /// save may have waited behind another write: the approval still due and the approver still able to
    /// make the call (the approvals in force, their credential, `coordinator.use` and `ui.propose`). A
    /// refusal there writes nothing.
    fn proposal_write_check(
        &self,
        approver: &MutationActor,
        tool: &OperatorToolDefinition,
        due: &Due,
        making: &Making,
    ) -> WriteCheck {
        let (gateway, approver, tool) = (self.clone(), approver.clone(), *tool);
        let (due, refused) = (due.clone(), making.write_refused.clone());
        Rc::new(move || {
            if !due() {
                refused.set(Some(WriteRefused::Lapsed));
            } else if !gateway.may_cover(&approver, &tool) {
                refused.set(Some(WriteRefused::Authority));
            }
            match refused.get() {
                Some(_) => Err(OrreryError::foreign(CoordinatorDispatchLapsed)),
                None => Ok(()),
            }
        })
    }

    /// The daemon's own dispatch of an approved call.
    async fn execute_call(&self, call: CoordinatorExecution) -> Result<Json> {
        match &self.options.execute {
            Some(execute) => execute(call).await,
            None => Err(OrreryError::new(
                "NOT_SUPPORTED",
                "this daemon makes no coordinator calls",
            )),
        }
    }
}

/// A call to journal as an action, with the arguments it stores when they are more than the agent's.
fn gated(tool: &OperatorToolDefinition, args: Option<JsonObject>) -> GatewayCall {
    match action_effect(tool.effect) {
        Some(effect) => GatedCall {
            tool: tool.name.to_owned(),
            effect,
            method: tool.method().to_owned(),
            args,
            daemon: None,
        }
        .into(),
        None => GatewayAnswer::denied("NOT_SUPPORTED", "not an action").into(),
    }
}

/// A call that was made and answered as its tool's contract says.
fn executed(result: Json, refs: Vec<String>, receipt: String) -> ExecutedAnswer {
    ExecutedAnswer {
        outcome: ExecutedOutcome::Ok,
        made: true,
        result_digest: Some(coordinator_digest(&result)),
        result: Some(result),
        refs,
        receipt,
        code: None,
        message: None,
    }
}

fn refused_lapsed(key: &str) -> ExecutedAnswer {
    ExecutedAnswer::refused(key, "lapsed", "the approval lapsed before the call was dispatched")
}

/// A call the daemon failed or refused. A guard refusal is decided before the method runs.
fn failed_call(error: &OrreryError, made: bool, key: &str) -> ExecutedAnswer {
    let code = error_code(error);
    let denied = is_denial(&code);
    ExecutedAnswer::without_result(
        ExecutedOutcome::Failed,
        made && !denied,
        key,
        code,
        if denied {
            "Orrery refused the call for the approver"
        } else {
            "Orrery refused the call"
        },
    )
}
