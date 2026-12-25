//! Calls that an earlier approval in the thread covers, made at once as the person.
//!
//! Workflow drafts (#1891) take one approval per draft. `create_workflow_draft` and
//! `open_workflow_draft` are asked like any action; once one was approved and its call made the
//! person's own draft, its approval covers that draft ([`CoordinatorDraftGrant`], which the service
//! reads from the thread's journal): open, edit, review and dry run of it in the same thread are made
//! at once, as the person's current credential through the same execute path with `via` naming the
//! covering action. The call carries a check that the draft service asks at the effect boundary, inside
//! the draft's own lock and after its last await before the write (for a dry run, again just before its
//! run is made): the turn has not ended, no draft action of the workflow (a discard, another create or
//! open) has started since the approval was read, the person's current credential may still make the
//! call and the approvals still offer it, and the draft is still the person's and the very draft the
//! approval made or opened (its `createdAt`). So a draft discarded and opened again by hand, another's,
//! or one replaced while the call waited is not covered, and nothing is written. Edit, review and dry
//! run are refused without a covering approval; discard always asks.
//!
//! Views (#1974, `views.rs`; with `agent-ui` on too). The coordinator reads the person's views as a
//! proposer, narrowed (`ui.read`: the catalog, validation, their views and the comments on them), and
//! `propose_ui_view` is an action, offered only where discovery lists those reads and the person could
//! approve a save, never with any of the person's own decisions about a view (`UI_OWNER_ONLY_METHODS`).
//! The spec is validated first and an invalid one refused with the validator's issues; a valid one is
//! proposed with the daemon's reading of it under `proposed`. Its approval covers later revisions of
//! that view in that thread, made at once as the person through `execute` with `via` naming the
//! covering action. Every save is recorded as an agent's, from the thread and action, under the
//! approver's principal. Never in a watch's turn, never under a mandate, never on a linked daemon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_auth::method::DraftCheck;
use orrery_base::{Json, JsonObject, OrreryError};
use orrery_model::{COORDINATOR_ACTION_ARGS_MAX, CoordinatorVia, MutationActor};
use orrery_protocol::{OPERATOR_MAX_RESULT_BYTES, OperatorToolDefinition, OperatorToolDraftApproval};

use super::helpers::{clip_line, error_code, is_denial, json_bytes, refs_with, refusal_message, result_refs};
use super::types::*;
use super::{CoordinatorGateway, NO_COVERED_DRAFT, gated};
use crate::schemas;
use crate::value::{path, text_of};
use crate::views::{CoordinatorViewGrant, issues_line, read_proposal, saved_view_id, with_proposal};

/// The draft approval in this thread that a `get_workflow_draft` of `args` reads under (#1891): one
/// for that workflow, still in force. `None` otherwise: then nothing is read.
pub(super) fn draft_read_grant(
    args: &JsonObject,
    scope: Option<&CoordinatorCallScope>,
) -> Option<CoordinatorDraftGrant> {
    let grant = draft_grant(args, scope?)?;
    scope?.still_in_force(&grant).then_some(grant)
}

/// The approval in the thread for the workflow the arguments name.
fn draft_grant(args: &JsonObject, scope: &CoordinatorCallScope) -> Option<CoordinatorDraftGrant> {
    let workflow_id = text_of(args, "workflowId")?;
    (scope.draft_grant)(workflow_id).filter(|grant| grant.workflow_id == workflow_id)
}

/// Whether a draft read answered the very draft `grant` covers, after the read: the approval still in
/// force, and the draft the person's own, made at the approval's `created_at`. Anyone else's draft, or
/// none, is withheld.
pub(super) fn is_covered_draft(
    actor: &MutationActor,
    result: &Json,
    grant: &CoordinatorDraftGrant,
    scope: Option<&CoordinatorCallScope>,
) -> bool {
    if scope.is_some_and(|scope| !scope.still_in_force(grant)) {
        return false;
    }
    let named = |keys: &[&str]| path(result, keys).and_then(Json::as_str);
    named(&["draft", "workflowId"]) == Some(&grant.workflow_id)
        && named(&["draft", "createdAt"]) == Some(&grant.created_at)
        && path(result, &["draft", "owner", "you"]) == Some(&Json::Bool(true))
        && named(&["draft", "owner", "principalId"]) == Some(&actor.principal_id)
}

/// Why the effect-boundary check of a covered call refused: then nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Refused {
    /// The turn or its session ended.
    Ended(String),
    /// The approval that covers the draft ended.
    Revoked,
    /// The person may no longer make the call.
    Authority,
    /// The draft is not the one the approval covers.
    Instance,
}

/// What an effect-boundary check came to: whether it was asked, and why it refused, if it did.
#[derive(Default)]
struct Boundary {
    checked: Cell<bool>,
    refused: RefCell<Option<Refused>>,
}

impl Boundary {
    fn refuse(&self, why: Refused, message: &str) -> OrreryError {
        self.refused.replace(Some(why));
        OrreryError::plain(message)
    }
}

impl CoordinatorGateway {
    /// The check a covered draft call carries, asked inside the draft's lock.
    fn draft_check(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        grant: &CoordinatorDraftGrant,
        scope: &CoordinatorCallScope,
        boundary: &Rc<Boundary>,
    ) -> DraftCheck {
        let (gateway, actor, tool) = (self.clone(), actor.clone(), *tool);
        let (grant, scope, boundary) = (grant.clone(), scope.clone(), boundary.clone());
        Rc::new(move |draft| {
            boundary.checked.set(true);
            if let Some(why) = scope.ended_why() {
                return Err(boundary.refuse(Refused::Ended(why), "the turn ended before the call was made"));
            }
            if !scope.still_in_force(&grant) {
                return Err(boundary.refuse(Refused::Revoked, "the approval covering the draft ended"));
            }
            if !gateway.may_cover(&actor, &tool) {
                return Err(boundary.refuse(Refused::Authority, "the person may no longer make this call"));
            }
            let same = draft.is_some_and(|draft| {
                draft.workflow_id == grant.workflow_id
                    && draft.owner == actor.principal_id
                    && draft.created_at == grant.created_at
            });
            if !same {
                return Err(boundary.refuse(Refused::Instance, "the draft is not the one the approval covers"));
            }
            scope.began();
            Ok(())
        })
    }

    /// A workflow draft call covered by the draft's one approval (#1891), made now as `actor`'s current
    /// credential with `via` naming the covering action, or `None` when nothing covers it: no approval
    /// for this workflow in the thread, or (for create and open, which then ask) the draft is not the
    /// one it made or opened. The call carries a check the draft service asks at the effect boundary,
    /// inside the draft's lock: the turn has not ended, the person may still make the call, and the
    /// draft is still the approved one (theirs, same `createdAt`). A refused check writes nothing. The
    /// caller has checked the tool is offered to `actor` now and parsed the arguments. Never fails: a
    /// refusal is an answer, its message the daemon's own.
    pub(super) async fn covered_draft_call(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        args: &JsonObject,
        scope: Option<&CoordinatorCallScope>,
    ) -> Option<GatewayAnswer> {
        let scope = scope?;
        self.options.execute.as_ref()?;
        let grant = draft_grant(args, scope)?;
        let refs = || vec![grant.workflow_id.clone()];
        let boundary = Rc::new(Boundary::default());
        let answered = self
            .execute_call(CoordinatorExecution {
                approver: actor.clone(),
                method: tool.method().to_owned(),
                params: Json::Object(args.clone()),
                via: covering(scope, &grant.action_id),
                // A covered call has no approval deadline of its own (it is made at once, in the turn that
                // asked it); its effect-boundary check is the draft check.
                due: Rc::new(|| true),
                draft_instance: Some(self.draft_check(actor, tool, &grant, scope, &boundary)),
                write_check: None,
            })
            .await;
        let raw = match answered {
            Ok(raw) => raw,
            // The check refused: nothing was written. Create and open ask instead; the rest are refused.
            Err(error) => {
                let denied = |code, message| Some(GatewayAnswer::denied(code, message).with_refs(refs()));
                return match boundary.refused.take() {
                    Some(Refused::Instance) if tool.draft_approval == Some(OperatorToolDraftApproval::Grants) => None,
                    Some(Refused::Instance) => denied("AUTH_FORBIDDEN", NO_COVERED_DRAFT.to_owned()),
                    Some(Refused::Ended(why)) => denied("RUN_STATE", format!("{why}: the call was not made")),
                    Some(Refused::Revoked) => denied(
                        "AUTH_FORBIDDEN",
                        "the approval covering this draft ended while the call waited (the draft was discarded, or opened or created again): the call was not made".to_owned(),
                    ),
                    Some(Refused::Authority) => denied(
                        "AUTH_FORBIDDEN",
                        "the person may no longer make this call; it was not made".to_owned(),
                    ),
                    None => Some(
                        refused_draft_call(&error)
                            .with_refs(refs())
                            .covered_by(&grant.action_id),
                    ),
                };
            }
        };
        let withheld = |code, message| {
            Some(
                GatewayAnswer::error(code, message)
                    .with_refs(refs())
                    .covered_by(&grant.action_id),
            )
        };
        // Fail closed: a method that answered without asking the check was not bound to the draft.
        if !boundary.checked.get() {
            return withheld(
                "INTERNAL",
                "the call was not bound to the approved draft; its result is withheld",
            );
        }
        let Some(safe) = schemas::tool_output(tool, &raw) else {
            return withheld("PROTOCOL_MESSAGE", "the daemon returned an invalid result");
        };
        if json_bytes(&safe) as i64 > OPERATOR_MAX_RESULT_BYTES {
            return withheld("PROTOCOL_MESSAGE", "the result exceeds the bounded result contract");
        }
        let refs = refs_with(&grant.workflow_id, result_refs(Some(&safe)));
        Some(made_as_person(safe, refs, tool, &grant.action_id))
    }

    /// A `propose_ui_view` the agent asked for (#1974, `views.rs`): read with the validator first, and
    /// refused with its issues when it is not a view, so nothing invalid is proposed. A revision of a
    /// view an approval in this thread covers is made at once as the person
    /// ([`Self::covered_view_call`]); anything else is gated as an action whose arguments carry the
    /// daemon's reading under `proposed`, refused when the two together exceed what an action holds.
    /// Never in a watch's turn. Never fails. `asked` is the call as the agent made it (with
    /// `daemon: "here"`, when it named it): what the action stores.
    pub(super) async fn propose_view(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        args: &JsonObject,
        asked: &JsonObject,
        scope: Option<&CoordinatorCallScope>,
    ) -> GatewayCall {
        let view_id = text_of(args, "viewId");
        let refs = || view_id.map(str::to_owned).into_iter().collect();
        // The service refuses it by name first (#1895); this is the gateway's own refusal of the same.
        if scope.is_some_and(|scope| scope.watch_turn) {
            return GatewayAnswer::denied("WATCH_TURN", "a turn a watch started never proposes a view")
                .with_refs(refs())
                .into();
        }
        let proposed = match read_proposal(args) {
            Ok(proposed) => proposed,
            Err(issues) => {
                let message = format!(
                    "the spec is not a view this daemon would save, so nothing was proposed. Fix every issue (validate_ui_view shows them whole) and propose again: {}",
                    issues_line(&issues)
                );
                return GatewayAnswer::error("UI_VIEW_INVALID", clip_line(&message, 2000))
                    .with_refs(refs())
                    .into();
            }
        };
        if let (Some(view_id), Some(scope)) = (view_id, scope) {
            let grant = scope.view_grant.as_ref().and_then(|grant| grant(view_id));
            if let Some(grant) = grant.filter(|grant| grant.view_id == view_id) {
                return self.covered_view_call(actor, tool, args, &grant, scope).await.into();
            }
        }
        let stored = with_proposal(asked, &proposed);
        if json_bytes(&stored) as i64 > COORDINATOR_ACTION_ARGS_MAX {
            let message = format!(
                "this proposal, with the daemon's reading of it for the approval card, is over the {} KiB an action holds. Make the spec smaller (fewer components, shorter notes) and propose again. Nothing was proposed.",
                COORDINATOR_ACTION_ARGS_MAX / 1024
            );
            return GatewayAnswer::error("PROTOCOL_MESSAGE", message)
                .with_refs(refs())
                .into();
        }
        gated(tool, Some(stored))
    }

    /// A revision of a view covered by the view's one approval in this thread (#1974), made now as
    /// `actor`'s current credential through the same execute path, with `via` naming the covering
    /// action, so the view service records it as an agent's revision from this thread and action. Its
    /// last check is asked synchronously at the guarded dispatch, immediately before the save: the turn
    /// has not ended (nor the thread closed under it) and the person may still make the call (the
    /// approvals in force, their credential, `coordinator.use` and `ui.propose`). A refused check saves
    /// nothing. A save answers only with a new revision: it never moves the one the person sees. Never
    /// fails: a refusal is an answer, its message the daemon's own.
    async fn covered_view_call(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        args: &JsonObject,
        grant: &CoordinatorViewGrant,
        scope: &CoordinatorCallScope,
    ) -> GatewayAnswer {
        let covered = |answer: GatewayAnswer| {
            answer
                .with_refs(vec![grant.view_id.clone()])
                .covered_by(&grant.action_id)
        };
        if self.options.execute.is_none() {
            return covered(GatewayAnswer::denied(
                "NOT_SUPPORTED",
                "this daemon makes no coordinator calls",
            ));
        }
        // Why the last check refused, if it did: then nothing was saved.
        let refused: Rc<RefCell<Option<Refused>>> = Rc::default();
        let still = {
            let (gateway, actor, tool) = (self.clone(), actor.clone(), *tool);
            let (scope, refused) = (scope.clone(), refused.clone());
            move || {
                if let Some(why) = scope.ended_why() {
                    refused.replace(Some(Refused::Ended(why)));
                } else if !gateway.may_cover(&actor, &tool) {
                    refused.replace(Some(Refused::Authority));
                } else {
                    return true;
                }
                false
            }
        };
        let due: Due = {
            let (still, scope) = (still.clone(), scope.clone());
            Rc::new(move || {
                let still = still();
                if still {
                    scope.began();
                }
                still
            })
        };
        // The same check again at the write boundary (#1974): the view service's save may wait behind
        // another write of the view after the dispatch, and a turn that ended or an authority withdrawn
        // meanwhile must leave no revision. Asked under the journal's lock, before anything is written.
        let write_check = {
            let refused = refused.clone();
            Rc::new(move || {
                still();
                match &*refused.borrow() {
                    Some(_) => Err(OrreryError::foreign(CoordinatorDispatchLapsed)),
                    None => Ok(()),
                }
            })
        };
        let answered = self
            .execute_call(CoordinatorExecution {
                approver: actor.clone(),
                method: tool.method().to_owned(),
                params: Json::Object(args.clone()),
                via: covering(scope, &grant.action_id),
                due,
                draft_instance: None,
                write_check: Some(write_check),
            })
            .await;
        let raw = match answered {
            Ok(raw) => raw,
            Err(error) => {
                let lapsed = error.downcast_ref::<CoordinatorDispatchLapsed>().is_some();
                return covered(match refused.take() {
                    Some(Refused::Ended(why)) => {
                        GatewayAnswer::denied("RUN_STATE", format!("{why}: the revision was not saved"))
                    }
                    Some(_) => no_longer_may_revise(),
                    None if lapsed => no_longer_may_revise(),
                    None => refused_revision(&error),
                });
            }
        };
        let safe = schemas::tool_output(tool, &raw);
        let Some(safe) = safe.filter(|safe| saved_view_id(Some(safe)) == Some(&grant.view_id)) else {
            return covered(GatewayAnswer::error(
                "PROTOCOL_MESSAGE",
                "the daemon returned an invalid result",
            ));
        };
        let refs = refs_with(&grant.view_id, result_refs(Some(&safe)));
        made_as_person(safe, refs, tool, &grant.action_id)
    }
}

/// What a covered call is made under: this thread, and the action whose approval covers it.
fn covering(scope: &CoordinatorCallScope, action_id: &str) -> CoordinatorVia {
    CoordinatorVia {
        coordinator: scope.thread_id.clone(),
        action: action_id.to_owned(),
        mandate: None,
    }
}

/// The answer of a covered call that was made: delivered only while the person may still act.
fn made_as_person(result: Json, refs: Vec<String>, tool: &OperatorToolDefinition, action_id: &str) -> GatewayAnswer {
    GatewayAnswer {
        authority: AnswerAuthority::Act,
        ..GatewayAnswer::ok(result, refs, tool.method()).covered_by(action_id)
    }
}

/// `code` with `message`: denied when a guard refused the call, an error otherwise.
fn refused_with(code: String, message: &str) -> GatewayAnswer {
    let outcome = if is_denial(&code) {
        GatewayOutcome::Denied
    } else {
        GatewayOutcome::Error
    };
    GatewayAnswer::refuse(outcome, code, clip_line(message, 700))
}

fn refused_draft_call(error: &OrreryError) -> GatewayAnswer {
    let code = error_code(error);
    let own = refusal_message(error);
    let message = if is_denial(&code) {
        "Orrery refused the call for the person".to_owned()
    } else if code == "CONFIG_STALE" {
        format!(
            "CONFIG_STALE: {} Open the draft again to read its current revision, then redo the change on it.",
            own.as_deref().unwrap_or("the draft changed since that revision")
        )
    } else {
        own.unwrap_or_else(|| "Orrery refused the call".to_owned())
    };
    refused_with(code, &message)
}

fn refused_revision(error: &OrreryError) -> GatewayAnswer {
    let code = error_code(error);
    let message = if is_denial(&code) {
        "Orrery refused the call for the person".to_owned()
    } else {
        format!(
            "{}. Nothing was saved; read the view again (get_ui_view) before revising its latest revision.",
            refusal_message(error)
                .as_deref()
                .unwrap_or("Orrery refused the revision")
        )
    };
    refused_with(code, &message)
}

fn no_longer_may_revise() -> GatewayAnswer {
    GatewayAnswer::denied(
        "AUTH_FORBIDDEN",
        "the person may no longer make this call; the revision was not saved",
    )
}
