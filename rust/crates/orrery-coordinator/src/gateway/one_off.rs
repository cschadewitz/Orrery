//! One-off workflows (#2442, #2445, `one_off.rs`; with `one-off-workflows` on too).
//! `check_one_off_workflow` and `run_one_off_workflow` are the coordinator's own tools as well, offered
//! while the owner may write and start any workflow. The first reads. The second is always a card, whose
//! action stores the daemon's reading of the graph under `checked`; an approved one starts only while
//! all of that still holds.

use std::rc::Rc;

use orrery_base::{Json, JsonObject, Result, json};
use orrery_js::json;
use orrery_model::{CoordinatorActionEffect, MutationActor, RUN_ONE_OFF_WORKFLOW_TOOL};

use super::helpers::{args_bytes, clip_line, coordinator_digest, error_code};
use super::offers::invalid_arguments;
use super::types::*;
use super::{Approved, CoordinatorGateway, MAX_ARGS_BYTES};
use crate::one_off::{ApprovedOneOff, CoordinatorOneOffTool, OneOffNotProposed};
use crate::one_off_start::OneOffStartAnswer;

impl CoordinatorGateway {
    /// One one-off workflow tool call: the check's answer, or a proposal gated as an action. Never
    /// started here.
    pub(super) async fn one_off_call(
        &self,
        actor: &MutationActor,
        tool: CoordinatorOneOffTool,
        args: &Json,
        scope: Option<&CoordinatorCallScope>,
    ) -> GatewayCall {
        let answered = self.answer_one_off(actor, tool, args, scope).await;
        answered.unwrap_or_else(|error| {
            GatewayAnswer::error(
                error_code(&error),
                "Orrery could not check the graph; nothing was proposed",
            )
            .into()
        })
    }

    async fn answer_one_off(
        &self,
        actor: &MutationActor,
        tool: CoordinatorOneOffTool,
        args: &Json,
        scope: Option<&CoordinatorCallScope>,
    ) -> Result<GatewayCall> {
        let one_off = self.options.one_off.as_ref();
        let Some(one_off) = one_off.filter(|one_off| one_off.offers(actor, tool, self.one_off_policy())) else {
            let message = format!("the coordinator offers no tool {}", tool.as_str());
            return Ok(GatewayAnswer::denied("NOT_SUPPORTED", message).into());
        };
        if args_bytes(args) > MAX_ARGS_BYTES {
            return Ok(GatewayAnswer::error("PROTOCOL_MESSAGE", "the arguments exceed 64 KiB").into());
        }
        if tool == CoordinatorOneOffTool::Check {
            let Some(result) = one_off.check(args) else {
                return Ok(invalid_arguments().into());
            };
            return Ok(GatewayAnswer::ok(json::to_value(&result), Vec::new(), tool.as_str()).into());
        }
        // The service refuses it by name first (#1895); this is the gateway's own refusal of the same.
        if scope.is_some_and(|scope| scope.watch_turn) {
            let message = "a turn a watch started never proposes a one-off workflow";
            return Ok(GatewayAnswer::denied("WATCH_TURN", message).into());
        }
        let default_max_turns = self.options.one_off_max_turns.as_ref().and_then(|max| max());
        Ok(match one_off.propose(args, default_max_turns).await? {
            Ok(stored) => GatedCall {
                tool: tool.as_str().to_owned(),
                effect: CoordinatorActionEffect::Run,
                method: tool.as_str().to_owned(),
                args: Some(stored),
                daemon: None,
            }
            .into(),
            Err(OneOffNotProposed { code, message }) => GatewayAnswer::error(code, clip_line(&message, 4000)).into(),
        })
    }

    /// Start an approved one-off workflow (#2445) as its approver. Never fails.
    pub(super) async fn execute_one_off(&self, approved: &Approved<'_>, stored: &JsonObject) -> ExecutedAnswer {
        let key = approved.key;
        let Some(one_off) = &self.options.one_off else {
            let message = "one-off workflows are turned off on this daemon";
            return ExecutedAnswer::refused(key, "NOT_SUPPORTED", message);
        };
        let (gateway, approver) = (self.clone(), approved.approver.clone());
        let asked = ApprovedOneOff {
            approver: approved.approver,
            stored,
            via: approved.via,
            due: approved.due,
            may_run: Rc::new(move || gateway.may_decide(&approver, RUN_ONE_OFF_WORKFLOW_TOOL, None)),
        };
        match one_off.start(asked).await {
            OneOffStartAnswer::Started { run_id, operation_id } => {
                let result = json!({ "runId": run_id, "operationId": operation_id });
                ExecutedAnswer {
                    outcome: ExecutedOutcome::Ok,
                    made: true,
                    result_digest: Some(coordinator_digest(&result)),
                    result: Some(result),
                    refs: vec![run_id.clone()],
                    receipt: run_id,
                    code: None,
                    message: None,
                }
            }
            OneOffStartAnswer::Refused { code, message } => ExecutedAnswer::refused(key, code, message),
            OneOffStartAnswer::Unknown { message, run_id, .. } => {
                ExecutedAnswer::without_result(ExecutedOutcome::Unknown, true, key, "unconfirmed", message)
                    .with_refs(run_id.into_iter().collect())
            }
        }
    }
}
