//! Routing (#1899). With linked daemons configured (`linked`), every operator tool but `list_daemons`
//! takes an optional `daemon`: `here` (the default) or a `coordinator.linkedDaemons` id; `list_runs`
//! and `list_approvals` also take `all`. The model never names a store: the target of a routed call
//! comes from that daemon's own discovery, read on the very connection the call is made on
//! (`LinkedDaemons::session`), never from a probe or `list_daemons`, and every such connection checks
//! the binding (link, route, enrollment, credential, workspace) again before each call it sends. A
//! routed call runs there with the coordinator credential, under that daemon's own guard; here the
//! person's own authority still bounds it (a read is offered only when they could read it here,
//! narrowed; a change only when they could approve it here).
//!
//! - Owned links (ADR 0014). A link belongs to the principal who enrolled it (the coordinator
//!   enrollment record's `enrolledBy`), and only that person's threads may use it. Before any routed
//!   read, fan-out member, first-use card, approval or routed change, and so before any connection is
//!   opened for it, the thread's owner (as the journal has it) must be that principal; `LinkedDaemons`
//!   checks it again with the binding before every call it sends. A link that another person enrolled
//!   is refused `LINK_NOT_OWNED`; one whose record names nobody (enrolled before #1899) is refused
//!   `LINK_OWNER_UNVERIFIED` until it is enrolled again. Neither is ever offered as a first use, since
//!   no approval in the thread can make it usable. The linked daemon's own guard is unchanged: the
//!   coordinator credential is read-only there.
//! - First use. A thread reaches a linked daemon only after its owner approved that daemon in it, on a
//!   card: the first call that names it is proposed as an action with its arguments and, under
//!   `firstUse`, the store that daemon's discovery named. Approving it makes no call there: it checks
//!   the daemon still names that store, and the thread may use it from then on (the agent calls again).
//!   Every later call in the thread must find that same store there. When it does not (a daemon that
//!   restarted is another instance), the approval covers nothing: nothing is asked of that daemon, and
//!   the call is proposed as a first use again, naming the store it serves now and, under `replaces`,
//!   the one approved before (#2255). A mandate never covers it, nor any call that names a daemon.
//! - Reads answer `{ daemon, name, result }`: the label is this daemon's, the result the tool's own
//!   contract, parsed, and the store in it must be the one the connection discovered. It is data.
//! - Changes are actions like any other: gated here, journaled with `daemon` and the target that
//!   daemon's discovery named at the proposal (so the approval's digest binds both), and made only by
//!   `execute` after the person approved them, on a new verified connection, only if that daemon still
//!   names the approved store, with the idempotency key from the action id; the daemon there checks the
//!   target and the credential again. Answering or revising an input, workflow drafts and publishing are
//!   never routed: the linked daemon cannot yet refuse a coordinator's answer to a permission ask
//!   itself, and ADR 0014 has no authoring on a linked daemon. While the coordinator credential is
//!   read-only there (#1897), its discovery permits no change, so none is proposed, but for one:
//!   `start_workflow` on an app relay (#1903), which is proposed and approved here like any change, then
//!   asked of the person again in the app ([`LinkedStarts::start`]); the app makes it with its own
//!   credential only if they approve there. Its answer is honest: started (the admission receipt),
//!   denied, expired or refused in the app (failed, nothing made), or unknown.
//! - Fail closed and honest. A daemon that cannot be reached or whose binding changed is refused with
//!   this daemon's words, and when a change's call was already sent, the outcome is `Unknown`, never
//!   `Failed`. A fan-out (`all`) answers one group per daemon, each with when it was checked; an
//!   unreachable one says when it was last heard and carries no rows, so it is never read as empty.

use std::cell::Cell;
use std::fmt;

use orrery_base::{Json, JsonObject, OrreryError, Promise, Result, json};
use orrery_js::{date, json, string};
use orrery_model::{COORDINATOR_ACTION_ARGS_MAX, CoordinatorActionEffect, MutationActor};
use orrery_protocol::{
    CoordinatorRelayStartAnswer, OPERATOR_MAX_RESULT_BYTES, OPERATOR_TOOLS, OperatorOperation, OperatorTarget,
    OperatorToolDefinition, OperatorToolEffect, RunsAdmitResult, discovered_operations,
};
use orrery_schema::Parse;

use super::grants::{scoped_grants, within_coordinator_reads};
use super::helpers::{clip_line, distinct, error_code, is_denial, is_ref, json_bytes, result_refs};
use super::inputs::{model_input, receipt_of, takes_retry, takes_target};
use super::offers::{for_coordinator, invalid_arguments};
use super::routing::{
    COORDINATOR_FAN_OUT_TOOLS, COORDINATOR_FIRST_USE_KEY, HERE, first_use, first_use_method, link_receipt,
};
use super::types::*;
use super::{Approved, CREDENTIAL_CHANGED, CoordinatorGateway, MAX_ARGS_BYTES, executed, refused_lapsed};
use crate::answers::answers_input;
use crate::linked_daemons::{LinkedDaemonProblem, LinkedDaemonSession, LinkedSessionFailure, LinkedStart};
use crate::publish::publishes_draft;
use crate::schemas;
use crate::value::{get, text, without};
use orrery_delegation::remote_client::{RemoteFault, RemoteUnreachable};

/// The principal participant's operations (#1890): never routed to a linked daemon.
const PEER_PRINCIPAL_OPERATIONS: &[OperatorOperation] = &[
    OperatorOperation::PeersJoin,
    OperatorOperation::PeersSend,
    OperatorOperation::PeersInbox,
    OperatorOperation::PeersAck,
];

/// A routed change refused on its connection before it was sent (#1899).
#[derive(Clone, Debug)]
struct RoutedRefusal {
    code: &'static str,
    message: String,
}

impl RoutedRefusal {
    fn raise(code: &'static str, message: impl Into<String>) -> OrreryError {
        OrreryError::foreign(RoutedRefusal {
            code,
            message: message.into(),
        })
    }
}

impl fmt::Display for RoutedRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RoutedRefusal {}

/// Whether `tool` is a start the person approves in the app behind an app relay (#1903): only
/// `start_workflow`, only on a session that carries start requests (a relay's).
fn relay_starts(session: &LinkedDaemonSession, tool: &OperatorToolDefinition) -> bool {
    session.calls.starts().is_some() && tool.operation == OperatorOperation::AdmitRun
}

/// The app's admission receipt (`runs.admit`, on the bundled daemon) as `start_workflow` answers it:
/// the operation, whether the action's key already had it, and the admission itself.
fn relay_admission(admission: &RunsAdmitResult, replayed: bool) -> Json {
    let admission = json::to_value(admission);
    let operation_id = get(&admission, "operationId").cloned();
    let result = admission.as_object().map(|admission| without(admission, "operationId"));
    json!({ "state": "resolved", "operationId": operation_id, "replayed": replayed, "result": result })
}

/// Whether the linked daemon lets the coordinator credential call the method.
fn may_call(session: &LinkedDaemonSession, method: &str) -> bool {
    let has = |methods: &[String]| methods.iter().any(|known| known == method);
    has(&session.methods) && has(discovered_operations(&session.discovery))
}

/// The registry tool, when the coordinator may ever route it; never `list_daemons`.
pub(super) fn routable(name: &str) -> Option<&'static OperatorToolDefinition> {
    OPERATOR_TOOLS
        .iter()
        .find(|tool| tool.name == name && tool.operation != OperatorOperation::Daemons && for_coordinator(tool))
}

/// Why `tool` is never made on a linked daemon, or `None` when it may be.
fn not_routed(tool: &OperatorToolDefinition) -> Option<String> {
    let (name, operation) = (tool.name, tool.operation.as_str());
    let why = if answers_input(operation) {
        "answers only on this daemon: a linked daemon cannot yet refuse a coordinator's answer to a permission ask itself, so the person answers there"
    } else if tool.draft_approval.is_some() || publishes_draft(operation) {
        "works only on this daemon: workflows are not authored on a linked daemon"
    } else if tool.method().starts_with("ui.") {
        "works only on this daemon: views are designed and read here, never on a linked daemon"
    } else if PEER_PRINCIPAL_OPERATIONS.contains(&tool.operation) {
        "works only on this daemon: a coordinator thread participates only in its own daemon's collaborations"
    } else if scoped_grants(tool).is_some() {
        "reads only on this daemon: it needs one of the person's grants beyond the coordinator's reads, which only this daemon checks for the thread's owner"
    } else {
        return None;
    };
    Some(format!("{name} {why}"))
}

/// A failure to reach a linked daemon, as the agent reads it: this daemon's words, and when it was last
/// heard.
pub(super) fn unreachable(failure: &LinkedSessionFailure) -> GatewayAnswer {
    let heard = match &failure.last_heard_at {
        Some(heard) => format!(" It was last heard at {heard}."),
        None => " It has not been heard from since this daemon started, or since its link changed.".to_owned(),
    };
    let code = if failure.reason == LinkedDaemonProblem::Unreachable {
        "LINKED_DAEMON_UNREACHABLE"
    } else {
        "LINKED_DAEMON_REFUSED"
    };
    let message = format!("{}{heard} Nothing it said is used.", failure.message);
    GatewayAnswer::error(code, clip_line(&message, 700))
}

/// A linked daemon's refusal of a routed read, in this daemon's words and its code.
fn remote_refusal(daemon: &str, error: &OrreryError) -> GatewayAnswer {
    let code = error_code(error);
    if is_denial(&code) {
        GatewayAnswer::denied(
            code,
            format!("{daemon} refused the read for the coordinator credential"),
        )
    } else {
        let message = format!("{daemon} could not answer the read ({code})");
        GatewayAnswer::error(code, message)
    }
}

pub(super) fn no_linked_daemon(daemon: &str) -> GatewayAnswer {
    let quoted = json::quote(daemon);
    let quoted = string::slice(&quoted, 0, Some(140));
    GatewayAnswer::denied(
        "NOT_SUPPORTED",
        format!("no linked daemon is named {quoted}; list_daemons lists them"),
    )
}

impl CoordinatorGateway {
    /// Whether `actor` may be asked, and may decide, to let a thread use a linked daemon: linked daemons
    /// are configured, reads are allowed, `mutate` is offered as an action (a first use changes what the
    /// thread may reach, and is journaled in that class), and their current credential holds
    /// `coordinator.use` (the permission `coordinator.daemons.list` needs). Synchronous and read-only.
    pub(super) fn first_use_offered(&self, actor: &MutationActor) -> bool {
        self.options.linked.is_some()
            && self.read_allowed()
            && self.asks(OperatorToolEffect::Mutate)
            && self.may_act(actor, "coordinator.daemons.list")
    }

    /// Why a thread owned by `owner` may not use the link to `daemon` (#1899, ADR 0014), or `None` when
    /// `owner` enrolled it: no owner known, a record that names nobody (unverified, never guessed), or
    /// another person's link. Synchronous; sends nothing. `LinkedDaemons` checks it again before each
    /// call.
    pub(super) fn link_refusal(&self, daemon: &str, owner: Option<&str>) -> Option<GatewayAnswer> {
        let enrolled_by = self
            .options
            .linked
            .as_ref()
            .and_then(|linked| linked.enrolled_by(daemon));
        let (Some(owner), Some(enrolled_by)) = (owner, enrolled_by) else {
            return Some(GatewayAnswer::denied(
                "LINK_OWNER_UNVERIFIED",
                format!(
                    "the link to {daemon} does not record who enrolled it, so no coordinator thread may use it; nothing was sent. The person who should own it can enroll it again (orrery remote enroll {daemon} --coordinator, or Settings)."
                ),
            ));
        };
        (enrolled_by != owner).then(|| {
            GatewayAnswer::denied(
                "LINK_NOT_OWNED",
                format!(
                    "the link to {daemon} was enrolled by another person, and only their coordinator threads may use it; nothing was sent, and no approval in this thread can change that"
                ),
            )
        })
    }

    /// Whether `actor` could make `tool` here, as the coordinator would: a read they may make narrowed
    /// (and reads are allowed), or a change they could approve. A routed call is bounded by both this
    /// and the linked daemon's own guard.
    pub(super) fn may_route(&self, actor: &MutationActor, tool: &OperatorToolDefinition) -> bool {
        if tool.effect != OperatorToolEffect::Read {
            return self.may_cover(actor, tool);
        }
        self.read_allowed()
            && within_coordinator_reads(tool)
            && self
                .options
                .current
                .as_ref()
                .is_none_or(|current| current(actor, tool.method(), &[]))
    }

    /// The link to `daemon`, when it is one a thread of `actor`'s may name.
    pub(super) fn named_link(&self, daemon: &str, owner: Option<&str>) -> Option<&dyn CoordinatorLinkedRoutes> {
        self.options
            .linked
            .as_deref()
            .filter(|linked| is_ref(daemon) && linked.ids(owner).iter().any(|id| id == daemon))
    }

    /// One call that names a linked daemon (#1899). Never fails. Without a first-use approval in the
    /// thread, it proposes the call as a first use instead (`firstUse`), with the store that daemon's
    /// discovery names now. With one, it opens a verified connection, which must name the approved
    /// store; a read is made there and answered labelled with the daemon; a change is gated with the
    /// daemon and that store, for the person to approve. `asked` is the call as the agent made it, and
    /// `rest` its arguments without the daemon.
    pub(super) async fn routed(
        &self,
        actor: &MutationActor,
        name: &str,
        daemon: &str,
        asked: &JsonObject,
        rest: JsonObject,
        scope: Option<&CoordinatorCallScope>,
    ) -> GatewayCall {
        match self.route(actor, name, daemon, asked, rest, scope).await {
            Ok(call) => call,
            Err(refused) => (*refused).into(),
        }
    }

    async fn route(
        &self,
        actor: &MutationActor,
        name: &str,
        daemon: &str,
        asked: &JsonObject,
        rest: JsonObject,
        scope: Option<&CoordinatorCallScope>,
    ) -> std::result::Result<GatewayCall, Box<GatewayAnswer>> {
        let tool = routable(name).ok_or_else(|| no_such_tool(name))?;
        // Only the thread owner's own link (ADR 0014): the caller is the thread's owner, and that owner
        // enrolled the link.
        let owner = scope.and_then(|scope| scope.owned_by(actor));
        let linked = self.named_link(daemon, owner).ok_or_else(|| no_linked_daemon(daemon))?;
        if json_bytes(asked) > MAX_ARGS_BYTES {
            return Err(GatewayAnswer::error("PROTOCOL_MESSAGE", "the arguments exceed 64 KiB").into());
        }
        if let Some(why) = not_routed(tool) {
            return Err(GatewayAnswer::denied("NOT_SUPPORTED", why).into());
        }
        if !self.may_route(actor, tool) {
            return Err(GatewayAnswer::denied(
                "AUTH_FORBIDDEN",
                format!("the coordinator may not make {name} for the person, here or elsewhere"),
            )
            .into());
        }
        let parsed = model_input(tool, &Json::Object(rest)).ok_or_else(invalid_arguments)?;
        // Before any card or connection.
        if let Some(not_owned) = self.link_refusal(daemon, owner) {
            return Err(not_owned.into());
        }
        let owner = owner.unwrap_or_default();
        let grant = scope.and_then(|scope| scope.grant_of(daemon));
        // A watch's turn (#1895) opens no card and proposes nothing on a linked daemon: before any
        // connection is opened, it reads only a daemon this thread already approved.
        if scope.is_some_and(|scope| scope.watch_turn) {
            if grant.is_none() {
                return Err(GatewayAnswer::denied(
                    "WATCH_TURN",
                    format!(
                        "this thread has no approval to use {daemon}, and a turn a watch started asks for none; nothing was sent to it"
                    ),
                ).into());
            }
            if tool.effect != OperatorToolEffect::Read {
                return Err(GatewayAnswer::denied(
                    "WATCH_TURN",
                    format!(
                        "a turn a watch started makes no change on a linked daemon ({daemon}); nothing was proposed"
                    ),
                )
                .into());
            }
        }
        let Some(grant) = grant else {
            return Ok(self.propose_first_use(actor, name, daemon, asked, owner).await);
        };
        in_session(linked, daemon, owner, async |session: LinkedDaemonSession| {
            if session.target != grant.target {
                // The daemon restarted, or its store was replaced, since the person approved it here: the
                // old approval covers nothing now, so the call is asked for again as a first use of the
                // store it serves now (#2255). A watch's turn asks for nothing.
                return Ok(if scope.is_some_and(|scope| scope.watch_turn) {
                    target_changed(daemon, &session.target).into()
                } else {
                    self.first_use_of(actor, name, daemon, asked, &session.target, Some(&grant.target))
                });
            }
            let Some(effect) = action_effect(tool.effect) else {
                return self.routed_read(actor, tool, &session, parsed).await.map(GatewayCall::from);
            };
            // A change is proposed only when that daemon would let the coordinator credential make it, or
            // (#1903) it is a start through an app relay, which the person approves again in the app and
            // the app makes with its own credential.
            if !relay_starts(&session, tool) && !may_call(&session, tool.method()) {
                return Ok(GatewayAnswer::denied(
                    "AUTH_FORBIDDEN",
                    format!(
                        "the coordinator credential may not make {name} on {daemon} (it is read-only there); the person can do it on that daemon. Nothing was proposed."
                    ),
                )
                .into());
            }
            let mut args = asked.clone();
            args.insert("target".to_owned(), json::to_value(&session.target));
            Ok(GatedCall {
                tool: tool.name.to_owned(),
                effect,
                method: tool.method().to_owned(),
                args: Some(args),
                daemon: Some(daemon.to_owned()),
            }
            .into())
        })
        .await
        .map_err(|error| {
            Box::new(if let Some(failure) = error.downcast_ref::<LinkedSessionFailure>() {
                unreachable(failure)
            } else if error.downcast_ref::<RemoteFault>().is_some() {
                remote_refusal(daemon, &error)
            } else if error.downcast_ref::<RemoteUnreachable>().is_some() {
                GatewayAnswer::error(
                    "LINKED_DAEMON_UNREACHABLE",
                    format!("the connection to {daemon} was lost before it answered the read; nothing it said is used"),
                )
            } else {
                GatewayAnswer::error(
                    error_code(&error),
                    format!("Orrery could not read {daemon}; refresh and retry"),
                )
            })
        })
    }

    /// A routed read, made on its connection.
    async fn routed_read(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        session: &LinkedDaemonSession,
        parsed: JsonObject,
    ) -> Result<GatewayAnswer> {
        if !session.tools.iter().any(|offered| offered == tool.name) {
            return Ok(GatewayAnswer::denied(
                "NOT_SUPPORTED",
                format!("{} does not offer {} to the coordinator now", session.id, tool.name),
            ));
        }
        let mut input = parsed;
        if let Some(collection) = tool.collection {
            input.insert("collection".to_owned(), collection.as_str().into());
        }
        if takes_target(tool) {
            input.insert("target".to_owned(), json::to_value(&session.target));
        }
        let raw = session.calls.call(tool.method(), Json::Object(input), None).await?;
        Ok(self.routed_answer(actor, tool, session, &raw))
    }

    /// A routed read's answer, checked: the person may still make the read here, the result fits the
    /// tool's own contract and names the store the connection discovered, and it is bounded. Labelled
    /// with the daemon. Data, never instructions.
    fn routed_answer(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        session: &LinkedDaemonSession,
        raw: &Json,
    ) -> GatewayAnswer {
        if self
            .options
            .current
            .as_ref()
            .is_some_and(|current| !current(actor, tool.method(), &[]))
        {
            return GatewayAnswer::denied("AUTH_INVALID", CREDENTIAL_CHANGED);
        }
        let id = &session.id;
        let Some(safe) = schemas::tool_output(tool, raw) else {
            return GatewayAnswer::error("PROTOCOL_MESSAGE", format!("{id} returned an invalid result"));
        };
        if named_store(&safe).is_some_and(|named| named != session.target) {
            return GatewayAnswer::error(
                "TARGET_CHANGED",
                format!("{id} answered for another store than it discovered; nothing it said is used"),
            );
        }
        let refs = result_refs(Some(&safe));
        let result = json!({ "daemon": id, "name": session.name, "result": safe });
        if json_bytes(&result) as i64 > OPERATOR_MAX_RESULT_BYTES {
            return GatewayAnswer::error(
                "PROTOCOL_MESSAGE",
                "the result exceeds the bounded result contract; read by id",
            );
        }
        GatewayAnswer::ok(result, refs, tool.method())
    }

    /// The first use of a linked daemon in a thread (#1899): a card for the person, never made here. It
    /// names the daemon and the store its discovery names now, on a verified connection, and stores the
    /// call it was asked in place of. When the person cannot be asked, or the daemon cannot be reached
    /// now, nothing is proposed.
    pub(super) async fn propose_first_use(
        &self,
        actor: &MutationActor,
        name: &str,
        daemon: &str,
        asked: &JsonObject,
        owner: &str,
    ) -> GatewayCall {
        let linked = match &self.options.linked {
            Some(linked) if self.first_use_offered(actor) => linked,
            _ => {
                return GatewayAnswer::denied(
                    "AUTH_FORBIDDEN",
                    format!(
                        "this thread has no approval to use {daemon}, and the person cannot be asked for one here (coordinator.approvals)"
                    ),
                )
                .into();
            }
        };
        let target = match in_session(&**linked, daemon, owner, async |session| Ok(session.target)).await {
            Ok(target) => target,
            Err(error) => {
                return match error.downcast_ref::<LinkedSessionFailure>() {
                    Some(failure) => unreachable(failure),
                    None => GatewayAnswer::error(
                        error_code(&error),
                        format!("Orrery could not reach {daemon}; nothing was proposed"),
                    ),
                }
                .into();
            }
        };
        self.first_use_of(actor, name, daemon, asked, &target, None)
    }

    /// The card for a first use of `daemon` at `target`, the store a verified connection just named: the
    /// thread's first call there, or its first since the daemon came to serve another store than the one
    /// approved (a restart is another instance). Asked afresh whether the person may be asked.
    /// `replaces`: the store this thread's earlier approval named, when this asks again because it changed.
    pub(super) fn first_use_of(
        &self,
        actor: &MutationActor,
        name: &str,
        daemon: &str,
        asked: &JsonObject,
        target: &OperatorTarget,
        replaces: Option<&OperatorTarget>,
    ) -> GatewayCall {
        if !self.first_use_offered(actor) {
            return GatewayAnswer::denied(
                "AUTH_FORBIDDEN",
                format!(
                    "this thread has no approval to use {daemon} as it is now, and the person cannot be asked for one here (coordinator.approvals)"
                ),
            )
            .into();
        }
        let mut args = asked.clone();
        args.insert(COORDINATOR_FIRST_USE_KEY.to_owned(), first_use(target, replaces));
        if json_bytes(&args) as i64 > COORDINATOR_ACTION_ARGS_MAX {
            return GatewayAnswer::error("PROTOCOL_MESSAGE", "the arguments exceed what an approval card holds").into();
        }
        GatedCall {
            tool: name.to_owned(),
            effect: CoordinatorActionEffect::Mutate,
            method: first_use_method(name).to_owned(),
            args: Some(args),
            daemon: Some(daemon.to_owned()),
        }
        .into()
    }

    /// `daemon: "all"` on `list_runs` or `list_approvals` (#1899): this daemon, then every linked daemon,
    /// each its own group with when it was checked. A daemon this thread has no approval for, or that
    /// cannot be reached, is a group without rows that says so (and when it was last heard), never an
    /// empty list. Asks for no approval. Never fails.
    pub(super) async fn fan_out(
        &self,
        actor: &MutationActor,
        name: &str,
        rest: JsonObject,
        scope: Option<&CoordinatorCallScope>,
    ) -> GatewayAnswer {
        let Some(tool) = routable(name).filter(|_| COORDINATOR_FAN_OUT_TOOLS.contains(&name)) else {
            return GatewayAnswer::error(
                "PROTOCOL_MESSAGE",
                format!(
                    "daemon \"all\" is taken only by {}",
                    COORDINATOR_FAN_OUT_TOOLS.join(" and ")
                ),
            );
        };
        if rest.contains_key("cursor") {
            return GatewayAnswer::error(
                "PROTOCOL_MESSAGE",
                "a cursor belongs to one daemon: page on with that daemon's id, not \"all\"",
            );
        }
        let args = Json::Object(rest.clone());
        let here = match self.call_here(actor, name, &args, &args, scope).await {
            GatewayCall::Gated(_) => return GatewayAnswer::error("INTERNAL", "a read was gated"),
            // Nothing is read elsewhere when the person may not make this read here.
            GatewayCall::Answered(denied) if denied.outcome == GatewayOutcome::Denied => return denied,
            GatewayCall::Answered(here) => here,
        };
        let owner = scope.and_then(|scope| scope.owned_by(actor));
        let linked = self.options.linked.as_ref();
        let groups: Vec<_> = linked
            .map(|linked| linked.ids(owner))
            .unwrap_or_default()
            .into_iter()
            .map(|daemon| {
                let (gateway, actor, name) = (self.clone(), actor.clone(), name.to_owned());
                let (rest, scope) = (rest.clone(), scope.cloned());
                Promise::spawn(async move { gateway.linked_group(&actor, &name, &daemon, rest, scope.as_ref()).await })
            })
            .collect();
        let mut refs = here.refs.clone();
        let mut daemons = Vec::new();
        for linked in groups {
            let linked = linked.await;
            refs.extend(
                get(&linked, "result")
                    .map(|rows| result_refs(Some(rows)))
                    .unwrap_or_default(),
            );
            daemons.push(linked);
        }
        daemons.insert(0, group(name, HERE, here.into()));
        let result = json!({ "daemons": daemons, "asOf": date::now_iso() });
        if json_bytes(&result) as i64 > OPERATOR_MAX_RESULT_BYTES {
            return GatewayAnswer::error(
                "PROTOCOL_MESSAGE",
                "the groups together exceed the bounded result contract; read each daemon by its id, or with a smaller limit",
            );
        }
        GatewayAnswer::ok(result, distinct(refs), tool.method())
    }

    /// One linked daemon's group of a fan-out.
    async fn linked_group(
        &self,
        actor: &MutationActor,
        name: &str,
        daemon: &str,
        rest: JsonObject,
        scope: Option<&CoordinatorCallScope>,
    ) -> Json {
        // Another person's link, or one with no verified owner: refused, never offered for approval, and
        // nothing is sent to it (ADR 0014).
        let owner = scope.and_then(|scope| scope.owned_by(actor));
        if let Some(not_owned) = self.link_refusal(daemon, owner) {
            return group(name, daemon, not_owned.into());
        }
        // Without an approval in this thread nothing is sent to it, not even to name its store.
        if scope.and_then(|scope| scope.grant_of(daemon)).is_none() {
            return not_approved(name, daemon);
        }
        let mut asked = rest.clone();
        asked.insert("daemon".to_owned(), daemon.into());
        let answer = self.routed(actor, name, daemon, &asked, rest, scope).await;
        group(name, daemon, answer)
    }

    /// Make an approved first use of a linked daemon (#1899) as the approver: still offered to them, the
    /// daemon still linked, and a verified connection to it names the very store the card showed. Its
    /// only effect is the journal: the thread may use that daemon, at that store, from now on. Never
    /// fails.
    pub(super) async fn execute_use(&self, approved: &Approved<'_>, record: &JsonObject) -> ExecutedAnswer {
        let Approved { approver, due, key, .. } = *approved;
        let refused = |code: &str, message: String| ExecutedAnswer::refused(key, code, message);
        if !self.first_use_offered(approver) {
            return refused(
                "AUTH_FORBIDDEN",
                "the approver may no longer let the coordinator use a linked daemon".to_owned(),
            );
        }
        let target = record
            .get(COORDINATOR_FIRST_USE_KEY)
            .and_then(|first_use| get(first_use, "target"))
            .and_then(|target| OperatorTarget::parse(target).ok());
        let (Some(daemon), Some(target)) = (record.get("daemon").and_then(Json::as_str), target) else {
            return refused(
                "NOT_EXECUTABLE",
                "the approval names no linked daemon and store; nothing was approved".to_owned(),
            );
        };
        let owner = approver.principal_id.as_str();
        let linked = match self.approved_link(daemon, owner) {
            Ok(linked) => linked,
            Err((code, message)) => return refused(code, message),
        };
        let found = match in_session(linked, daemon, owner, async |session| Ok(session.target)).await {
            Ok(found) => found,
            Err(error) => {
                return match error.downcast_ref::<LinkedSessionFailure>() {
                    Some(failure) => refused("LINKED_DAEMON_UNREACHABLE", clip(&failure.message)),
                    None => refused(&error_code(&error), format!("{daemon} could not be reached")),
                };
            }
        };
        if found != target {
            return refused(
                "TARGET_CHANGED",
                format!("{daemon} now serves another store than the one the person approved"),
            );
        }
        if !due() {
            return refused_lapsed(key);
        }
        executed(
            json!({ "daemon": daemon, "target": target }),
            Vec::new(),
            link_receipt(daemon, &target),
        )
    }

    /// The link an approval by `owner` names: still configured, and theirs. The approver owns the thread
    /// (the service checks); the link must be theirs too (ADR 0014).
    fn approved_link(
        &self,
        daemon: &str,
        owner: &str,
    ) -> std::result::Result<&dyn CoordinatorLinkedRoutes, (&'static str, String)> {
        let linked = self
            .options
            .linked
            .as_deref()
            .filter(|linked| linked.ids(Some(owner)).iter().any(|id| id == daemon))
            .ok_or_else(|| ("NOT_SUPPORTED", format!("{daemon} is no longer a linked daemon")))?;
        match linked.enrolled_by(daemon) {
            Some(enrolled_by) if enrolled_by == owner => Ok(linked),
            enrolled_by => {
                let code = if enrolled_by.is_some() {
                    "LINK_NOT_OWNED"
                } else {
                    "LINK_OWNER_UNVERIFIED"
                };
                let refusal = self.link_refusal(daemon, Some(owner));
                Err((code, refusal.and_then(|refusal| refusal.message).unwrap_or_default()))
            }
        }
    }

    /// Make an approved change on a linked daemon (#1899) as the approver: the tool is still one they
    /// could approve here and still routable, the approved arguments still parse, and on a new verified
    /// connection the daemon still names the approved store and lets the coordinator credential make the
    /// call; then it is made there once, with the approved target and the key from the action id, and
    /// that daemon's guard and target check decide it again. Refused before it is sent: `Failed`, nothing
    /// attempted. Sent, and the answer lost or not the tool's contract: `Unknown`. Never fails.
    pub(super) async fn execute_routed(
        &self,
        approved: &Approved<'_>,
        daemon: &str,
        record: &JsonObject,
    ) -> ExecutedAnswer {
        let Approved {
            approver,
            name,
            via,
            due,
            key,
        } = *approved;
        let refused = |code: &str, message: String| ExecutedAnswer::refused(key, code, message);
        let unknown = |code: &str, message: String| {
            ExecutedAnswer::without_result(ExecutedOutcome::Unknown, true, key, code, message)
        };
        let tool = routable(name)
            .filter(|tool| tool.effect != OperatorToolEffect::Read && not_routed(tool).is_none())
            .filter(|_| self.options.linked.is_some());
        let Some(tool) = tool else {
            return refused("NOT_EXECUTABLE", "this call is not made on a linked daemon".to_owned());
        };
        if !self.may_route(approver, tool) {
            return refused(
                "AUTH_FORBIDDEN",
                "the approver may no longer make this call, or it is no longer offered".to_owned(),
            );
        }
        let owner = approver.principal_id.as_str();
        let linked = match self.approved_link(daemon, owner) {
            Ok(linked) => linked,
            Err((code, message)) => return refused(code, message),
        };
        let target = record
            .get("target")
            .and_then(|target| OperatorTarget::parse(target).ok());
        let call = without(&without(record, "daemon"), "target");
        let (Some(target), Some(parsed)) = (target, model_input(tool, &Json::Object(call))) else {
            return refused(
                "PROTOCOL_MESSAGE",
                "the approved arguments no longer fit the tool".to_owned(),
            );
        };
        let in_app = Cell::new(false);
        let answered = in_session(linked, daemon, owner, async |session: LinkedDaemonSession| {
            if session.target != target {
                return Err(RoutedRefusal::raise(
                    "TARGET_CHANGED",
                    format!("{daemon} now serves another store than the one the person approved"),
                ));
            }
            // A start through an app relay (#1903): asked of the person in the app, and made there with
            // the app's own credential only if they approve; never `call`, never with the relay's.
            let starts = session.calls.starts().filter(|_| relay_starts(&session, tool));
            in_app.set(starts.is_some());
            if starts.is_none() && !may_call(&session, tool.method()) {
                return Err(RoutedRefusal::raise(
                    "AUTH_FORBIDDEN",
                    format!("the coordinator credential may no longer make {name} on {daemon}"),
                ));
            }
            if !due() {
                return Err(RoutedRefusal::raise(
                    "lapsed",
                    "the approval lapsed before the call was dispatched",
                ));
            }
            if let Some(starts) = starts {
                let start = LinkedStart {
                    thread: via.coordinator.clone(),
                    action: via.action.clone(),
                    target: target.clone(),
                    command: parsed.get("command").cloned().unwrap_or_default(),
                };
                return starts.start(start).await;
            }
            let mut input = parsed.clone();
            if takes_target(tool) {
                input.insert("target".to_owned(), json::to_value(&target));
            }
            if takes_retry(tool) {
                input.insert("retry".to_owned(), json!({ "idempotencyKey": key }));
            }
            session.calls.call(tool.method(), Json::Object(input), None).await
        })
        .await;
        let mut raw = match answered {
            Ok(raw) => raw,
            Err(error) => {
                if let Some(refusal) = error.downcast_ref::<RoutedRefusal>() {
                    return refused(refusal.code, refusal.message.clone());
                }
                let failure = error.downcast_ref::<LinkedSessionFailure>();
                if let Some(unsent) = failure.filter(|failure| !failure.sent) {
                    return refused("LINKED_DAEMON_UNREACHABLE", clip(&unsent.message));
                }
                if failure.is_some() || error.downcast_ref::<RemoteUnreachable>().is_some() {
                    return unknown(
                        "connection-lost",
                        format!("the call was sent to {daemon}, then its connection was lost: the outcome is unknown"),
                    );
                }
                let code = error_code(&error);
                // A guard refusal there is decided before the method runs.
                let denied = is_denial(&code);
                let message = if denied {
                    format!("{daemon} refused the call for the coordinator credential")
                } else {
                    format!("{daemon} refused the call")
                };
                return ExecutedAnswer::without_result(ExecutedOutcome::Failed, !denied, key, code, message);
            }
        };
        if in_app.get() {
            let Ok(decided) = CoordinatorRelayStartAnswer::parse(&raw) else {
                return unknown(
                    "receipt-malformed",
                    format!(
                        "the app on {daemon} answered the start in a form Orrery does not read; the outcome is unconfirmed"
                    ),
                );
            };
            raw = match decided {
                CoordinatorRelayStartAnswer::Unknown(_) => {
                    return unknown(
                        "connection-lost",
                        format!(
                            "the person approved the start in the app on {daemon}, then its answer was lost: the outcome is unknown"
                        ),
                    );
                }
                CoordinatorRelayStartAnswer::Denied(_) => {
                    return refused(
                        "APP_DENIED",
                        format!("the person declined the start in the app on {daemon}; nothing was started"),
                    );
                }
                CoordinatorRelayStartAnswer::Expired(_) => {
                    return refused(
                        "APP_EXPIRED",
                        format!(
                            "nobody approved the start in the app on {daemon} before it expired; nothing was started"
                        ),
                    );
                }
                CoordinatorRelayStartAnswer::Refused(refusal) => {
                    return refused(
                        "APP_REFUSED",
                        format!(
                            "the app on {daemon} refused the start ({}); nothing was started",
                            refusal.code
                        ),
                    );
                }
                CoordinatorRelayStartAnswer::Started(started) => relay_admission(&started.admission, started.replayed),
            };
        }
        let safe =
            schemas::tool_output(tool, &raw).filter(|safe| named_store(safe).is_none_or(|named| named == target));
        let Some(safe) = safe else {
            return unknown(
                "receipt-malformed",
                format!("{daemon}'s answer did not fit the tool's contract; the outcome is unconfirmed"),
            );
        };
        let refs = result_refs(Some(&safe));
        let receipt = receipt_of(tool, &raw, key, owner);
        executed(json!({ "daemon": daemon, "result": safe }), refs, receipt)
    }
}

/// `error.message.slice(0, 500)`.
fn clip(message: &str) -> String {
    string::slice(message, 0, Some(500)).to_owned()
}

/// The store an answer names, when it names one.
fn named_store(result: &Json) -> Option<OperatorTarget> {
    OperatorTarget::parse(get(result, "target")?).ok()
}

/// What a watch's turn is answered by a daemon that serves another store than the one approved.
fn target_changed(daemon: &str, target: &OperatorTarget) -> GatewayAnswer {
    GatewayAnswer::denied(
        "TARGET_CHANGED",
        format!(
            "{daemon} now serves another store (workspace {}, instance {}) than the one approved in this thread, and a turn a watch started asks for no approval; nothing was asked of it. The person can approve it as it is now when they next ask about it.",
            target.workspace_id, target.instance_id
        ),
    )
}

/// The group of a daemon this thread has no approval for.
fn not_approved(name: &str, daemon: &str) -> Json {
    json!({
        "daemon": daemon,
        "status": "not-approved",
        "checkedAt": date::now_iso(),
        "message": format!(
            "this thread has no approval to use {daemon} as it is now: call {name} with daemon \"{daemon}\" to ask the person. Its rows are not shown, and it is not empty."
        ),
    })
}

/// One daemon's answer to the fanned-out read, as a group.
fn group(name: &str, daemon: &str, answer: GatewayCall) -> Json {
    let answer = match answer {
        GatewayCall::Gated(_) => return not_approved(name, daemon),
        GatewayCall::Answered(answer) => answer,
    };
    let mut group = JsonObject::new();
    let mut set = |key: &str, value: Json| group.insert(key.to_owned(), value);
    set("daemon", daemon.into());
    if answer.outcome == GatewayOutcome::Ok {
        let result = answer.result.unwrap_or_default();
        let (label, rows) = if daemon == HERE {
            ("This daemon".to_owned(), Some(result))
        } else {
            (
                text(&result, "name").unwrap_or(daemon).to_owned(),
                get(&result, "result").cloned(),
            )
        };
        set("name", label.into());
        set("status", "ok".into());
        set("checkedAt", date::now_iso().into());
        if let Some(rows) = rows {
            set("result", rows);
        }
        return Json::Object(group);
    }
    let unreachable = answer.code.as_deref() == Some("LINKED_DAEMON_UNREACHABLE");
    set("status", if unreachable { "unreachable" } else { "refused" }.into());
    set("checkedAt", date::now_iso().into());
    if let Some(code) = answer.code {
        set("code", code.into());
    }
    let message = answer.message.as_deref().unwrap_or("not read");
    set(
        "message",
        format!("{message} Its rows are not shown, and it is not empty.").into(),
    );
    Json::Object(group)
}
