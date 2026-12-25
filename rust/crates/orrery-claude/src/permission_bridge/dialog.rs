//! Claude Code's dialogs, and what a delegated run's prompts are judged for.

use std::rc::Rc;

use orrery_base::{AbortSignal, describe_error, json, spawn};
use orrery_contracts::agents::{AboutElicitation, ElicitationAnswer};
use orrery_guards::permissions::permission_rule_record;
use orrery_js::string::slice;
use orrery_model::PermissionDecision;
use orrery_model::permission::JudgedAdviceKind;
use orrery_model::permission::{PermissionBasis, PermissionExplanation};
use serde_json::{Map, Value};

use super::ClaudeSdkPermissionBridge;
use crate::adapter::{HookCallback, OnUserDialog};
use crate::js::{js_string, text_of};
use crate::refusal_fallback::{
    CLAUDE_REFUSAL_FALLBACK_DIALOG, ClaudeSdkFallbackOfferState, REFUSAL_FALLBACK_RETRY, refusal_fallback_choice,
    refusal_fallback_form, refusal_fallback_opt_in_choice, refusal_fallback_opt_in_form,
};

impl ClaudeSdkPermissionBridge {
    pub fn user_dialog_callback(self: &Rc<Self>) -> OnUserDialog {
        let bridge = self.clone();
        Rc::new(move |request, signal| {
            let bridge = bridge.clone();
            Box::pin(async move { bridge.user_dialog(&request, &signal).await })
        })
    }

    /// Claude Code's offer to retry a refused turn on its fallback model (#1135, `refusal_fallback`),
    /// put to a person in the live turn as Claude's questions are. Only a person's pick of "retry"
    /// retries; any other answer, none, a turn that ended, an offer Orrery cannot show or another dialog
    /// kind is `cancelled`, and the turn ends with the refusal.
    pub async fn user_dialog(self: &Rc<Self>, request: &Value, signal: &AbortSignal) -> Value {
        match self.retry_offer(request, signal).await {
            Ok(()) => json!({ "behavior": "completed", "result": REFUSAL_FALLBACK_RETRY }),
            Err(decision) => {
                self.note_offer(request, decision);
                json!({ "behavior": "cancelled" })
            }
        }
    }

    fn note_offer(&self, request: &Value, decision: &str) {
        let decision = format!("fallback:{decision}");
        let tool_call_id = text_of(request.get("toolUseID")).filter(|id| !id.is_empty());
        self.note(tool_call_id, "Claude: retry on another model", decision, None);
    }

    /// Whether the turn is retried, or why it is not.
    async fn retry_offer(self: &Rc<Self>, request: &Value, signal: &AbortSignal) -> Result<(), &'static str> {
        let kind = request.get("dialogKind");
        if text_of(kind) != Some(CLAUDE_REFUSAL_FALLBACK_DIALOG) {
            let kind = slice(&js_string(kind), 0, Some(100));
            self.o
                .logger
                .debug("Claude Code dialog not shown", json!({ "kind": kind }));
            return Err("unknown-dialog");
        }
        let turn = self.live_turn().filter(|_| !signal.aborted()).ok_or("no-turn")?;
        let ask = self.o.ask_elicitation.as_ref().ok_or("no-answerer")?;
        let payload = request.get("payload");
        let shown = refusal_fallback_form(payload).map_err(|reason| {
            let message = "Claude Code's model fallback offer not shown";
            self.o.logger.debug(message, json!({ "reason": reason }));
            "refused"
        })?;
        // Only an offer from the session's own model to one it offers is put to anybody; whatever cannot
        // be established ends without a retry.
        let model = |key: &str| text_of(payload.and_then(|payload| payload.get(key)));
        let offered = self.o.model_fallback.as_ref().ok_or("ineligible")?;
        let original = model("originalModel").ok_or("ineligible")?;
        let fallback = model("fallbackModel").ok_or("ineligible")?;
        let eligible = || (offered.eligible)(original, fallback).then_some(()).ok_or("ineligible");
        eligible()?;
        let asking = self.asking(&turn, signal);
        let live = || (asking.live)();
        let about = || AboutElicitation {
            tool_call_id: text_of(request.get("toolUseID"))
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            judged: None,
        };
        // The agent's setting, read now: off shows nothing; at its default with nobody asked yet, a person
        // is first asked, once, whether to turn retry offers on.
        let setting = offered.setting.as_ref().ok_or("off")?;
        let state = setting.state().await.unwrap_or_else(|error| {
            let message = "the retry-offer setting could not be read; treating it as off";
            self.o.logger.warn(message, json!({ "error": describe_error(&error) }));
            ClaudeSdkFallbackOfferState::Off
        });
        match state {
            ClaudeSdkFallbackOfferState::Off => return Err("off"),
            ClaudeSdkFallbackOfferState::On => {}
            ClaudeSdkFallbackOfferState::AskFirst => {
                let form = refusal_fallback_opt_in_form(&self.o.agent_id, &shown.fallback);
                let answer = ask(form, self.invocation(&asking), about()).await.map_err(|error| {
                    self.ask_failed(&asking, &error);
                    "failed"
                })?;
                // Nobody answered: nothing is remembered, and the question can come again.
                let answer = answer.filter(|_| live());
                let on = refusal_fallback_opt_in_choice(answer.as_ref()).ok_or("opt-in-unanswered")?;
                if let Err(error) = setting.answered(on).await {
                    // The answer holds for this offer even when it could not be kept for the next one.
                    let message = "the retry-offer setting could not be saved";
                    self.o.logger.warn(message, json!({ "error": describe_error(&error) }));
                }
                self.note_offer(request, if on { "opt-in-on" } else { "opt-in-off" });
                if !on {
                    return Err("off");
                }
                if !live() {
                    return Err("ineligible");
                }
                eligible()?;
            }
        }
        let answer = ask(shown.form, self.invocation(&asking), about())
            .await
            .map_err(|error| {
                self.ask_failed(&asking, &error);
                "failed"
            })?;
        let answer = answer.filter(|_| live()).ok_or("unanswered")?;
        if refusal_fallback_choice(Some(&answer)) != REFUSAL_FALLBACK_RETRY {
            return Err(match answer {
                ElicitationAnswer::Accept { .. } => "stop",
                ElicitationAnswer::Decline => "decline",
            });
        }
        // The session may have moved while the person read the offer.
        eligible()?;
        (offered.approved)(original, fallback);
        self.note_offer(request, "retry");
        Ok(())
    }

    /// A `UserPromptSubmit` hook that judges an incoming prompt for advice (#1152), when this session has
    /// one to judge; it answers nothing and never waits for the judge.
    pub fn prompt_submitted_hook(self: &Rc<Self>) -> Option<HookCallback> {
        self.judge_of(&self.o.judge_kinds.prompt)?;
        let from = self.o.incoming_prompts?;
        let bridge = self.clone();
        Some(Rc::new(move |input, _tool_use_id, _signal| {
            if text_of(input.get("hook_event_name")) == Some("UserPromptSubmit") {
                bridge.prompt_submitted(from);
            }
            Box::pin(async { json!({}) })
        }))
    }

    /// An incoming prompt (#1152): the delegated step's task, judged for advice off the prompt's path,
    /// and the verdict recorded in the run. Only the task the other daemon asked for, as its template
    /// rendered it: never the assembled prompt Claude receives (Orrery's instructions, deliverable paths,
    /// revision material), and nothing at all of a turn whose task holds a value the run keeps protected
    /// (#363). Once per step, at its first turn. The hook answers nothing, so the turn goes ahead
    /// whatever the judge says, and a typed rule is what would stop a tool call that follows.
    fn prompt_submitted(self: &Rc<Self>, from: &'static str) {
        let Some(turn) = self.live_turn() else { return };
        let Some(step) = turn
            .step
            .filter(|step| !step.sensitive && step.follow_up == 0 && !step.task.is_empty())
        else {
            return;
        };
        let Some(judge) = self.judge_of(&self.o.judge_kinds.prompt) else {
            return;
        };
        let bridge = self.clone();
        spawn(async move {
            let Ok(policy) = bridge.current_policy().await else {
                return;
            };
            let evidence = Map::from_iter([
                ("from".to_owned(), Value::from(from)),
                ("task".to_owned(), step.task.as_str().into()),
            ]);
            let title = "A task from another daemon";
            let about = JudgedAdviceKind::IncomingPrompts;
            let said = judge.advise(&policy, about, title, evidence, &turn.signal).await;
            if let Some(said) = said {
                let explained = PermissionExplanation {
                    judged: Some(said),
                    ..PermissionExplanation::new(PermissionDecision::Ask, PermissionBasis::Default)
                };
                let rule = permission_rule_record(&explained);
                bridge.note(None, "Incoming prompt", "prompt:judged:advisory", Some(rule));
            }
        });
    }
}
