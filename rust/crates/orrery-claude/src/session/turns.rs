//! Prompts, cancelling them, and guidance into the turn that runs.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Promise, Result, Timeout, finish, json};
use orrery_contracts::agents::{
    PromptInput, PromptOptions, SteerFrom, SteerOptions, SteerOutcome, SteerResult, TurnResult,
};
use orrery_js::string::trim;
use serde_json::Value;

use super::checks::is_session_id;
use super::live::{ActiveTurn, Live, WaitingSteer};
use super::messages::claude_content;
use crate::js::text_of;
use crate::tool_only::claude_sdk_tool_only_text;

/// What the model is told when a person sends guidance into its turn (#1174).
fn person_guidance(text: &str) -> String {
    format!("A person sent you this guidance while you work: {text}")
}

impl Live {
    pub(super) async fn prompt(self: &Rc<Self>, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        if !self.host_grants_on || self.over() {
            return finish(self.send(input, options)?).await;
        }
        // Before any work: every judged host grant must still hold (#1150). A grant that no longer holds stops
        // Claude Code before the prompt is sent (`promptSent`), so a restarting session sends it to the next
        // Claude Code instead.
        let live = self.clone();
        finish(async move {
            if !live.host_grants_hold().await {
                return Err(live
                    .error(
                        ErrorCode::AgentTransport,
                        "a host Orrery's judge allowed for this Claude session is no longer allowed; the prompt was \
                         not sent",
                    )
                    .with_details(
                        json!({ "agentId": live.agent_id(), "hostGrantRevoked": true, "promptSent": false }),
                    ));
            }
            live.send(input, options)?.await
        })
        .await
    }

    pub(super) async fn host_grants_hold(&self) -> bool {
        match self.bridge.get() {
            Some(bridge) => bridge.check_host_grants().await,
            None => true,
        }
    }

    /// Sends the prompt, now; what it returns waits for the turn to end.
    fn send(
        self: &Rc<Self>,
        input: PromptInput,
        options: PromptOptions,
    ) -> Result<impl Future<Output = Result<TurnResult>> + 'static> {
        self.check_live()?;
        if self.active_turn().is_some() {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "a prompt turn is already active on this session",
            ));
        }
        if self.config_pending.get() > 0 {
            return Err(self.error(ErrorCode::RunState, "a model or effort change is being applied"));
        }
        if self.mode_fenced.get() {
            return Err(self.error(
                ErrorCode::RunState,
                "Claude Code's permission mode is being put back to default",
            ));
        }
        if let Some(reason) = options.signal.as_ref().and_then(|signal| signal.reason()) {
            return Err(OrreryError::new(ErrorCode::Cancelled, reason.to_js_string()));
        }
        // Claude Code's output format is fixed when it starts (#1137): a turn asking for another shape, or for
        // none on a session that has one, would get the wrong kind of answer.
        if options.output_schema != self.o.output_schema {
            let what = if options.output_schema.is_some() {
                "this Claude Agent SDK session was not opened for this step's output schema"
            } else {
                "this Claude Agent SDK session was opened for a typed result and takes only prompts that ask for it"
            };
            return Err(self
                .error(ErrorCode::NotSupported, what)
                .with_details(json!({ "agentId": self.agent_id() })));
        }
        let mut prompt = claude_content(input)?;
        // A tool-only session's message is never one of Claude Code's slash commands (#1904).
        if self.o.tool_only.is_some()
            && let Some(first) = prompt.first_mut()
            && let Some(text) = text_of(first.get("text"))
        {
            *first = json!({ "type": "text", "text": claude_sdk_tool_only_text(text) });
        }
        // A person's guidance no turn could take goes first (#1854).
        let held = self.held_guidance.take().into_iter();
        let content: Vec<Value> = held
            .map(|text| json!({ "type": "text", "text": text }))
            .chain(prompt)
            .collect();
        let turn = ActiveTurn::new(self.o.clock.now(), options.turn.as_deref());
        self.start_turn(turn.clone());
        let cancelled = options.signal.as_ref().map(|signal| {
            let live = self.clone();
            signal.on_abort(move |reason| live.request_cancel(&format!("aborted: {}", reason.to_js_string())))
        });
        let timer = options.timeout_ms.filter(|ms| *ms != 0).map(|ms| {
            let live = self.clone();
            Timeout::new(u64::try_from(ms).unwrap_or(0), move || {
                live.request_cancel(&format!("turn timed out after {ms}ms"));
            })
        });
        let mut message = json!({
            "type": "user",
            "message": { "role": "user", "content": content },
            "parent_tool_use_id": null,
            "session_id": "",
        });
        // The caller's id for this message, which Claude Code keeps its file checkpoint by (#1139).
        if let Some(checkpoint) = options
            .file_checkpoint
            .filter(|id| self.o.file_checkpoints && is_session_id(id))
        {
            message["uuid"] = checkpoint.into();
        }
        if let Ok(sdk) = self.sdk() {
            sdk.prompt(message);
        }
        let done = turn.done.promise();
        Ok(async move {
            let _until_then = (cancelled, timer);
            done.await
        })
    }

    /// Hands a person's guidance, or Orrery's framed peer messages, to the running turn (#1854).
    pub(super) async fn steer(self: &Rc<Self>, text: &str, options: SteerOptions) -> Result<SteerResult> {
        let words = trim(text);
        // Each refused before anything is handed to Claude Code (`promptSent: false`).
        if words.is_empty() {
            return Err(unsent(
                ErrorCode::NotSupported,
                "there is nothing to send: the guidance is empty",
            ));
        }
        if self.over() {
            return Err(unsent(ErrorCode::RunState, "the session is closed"));
        }
        if let Some(reason) = options.signal.as_ref().and_then(|signal| signal.reason()) {
            return Err(unsent(ErrorCode::Cancelled, &reason.to_js_string()));
        }
        let framed = match options.from {
            SteerFrom::Peer => words.to_owned(),
            SteerFrom::Person => person_guidance(words),
        };
        let Some(turn) = self.active_turn().filter(|turn| !turn.cancelled.get()) else {
            let outcome = if options.hold_for_next {
                self.held_guidance.borrow_mut().push(framed);
                SteerOutcome::NextPrompt
            } else {
                SteerOutcome::NotSteered
            };
            return Ok(SteerResult {
                outcome,
                reason: Some("no turn is running".to_owned()),
            });
        };
        let (settled, done) = Promise::with_resolver();
        let steer = Rc::new(WaitingSteer {
            turn_id: turn.id.clone(),
            text: framed,
            hold: options.hold_for_next,
            done,
            cancel: None.into(),
        });
        self.waiting_steers.borrow_mut().push(steer.clone());
        if let Some(signal) = &options.signal {
            let (live, waiting) = (Rc::downgrade(self), Rc::downgrade(&steer));
            let taken_back = signal.on_abort(move |reason| {
                let (Some(live), Some(steer)) = (live.upgrade(), waiting.upgrade()) else {
                    return;
                };
                let still_waiting = {
                    let mut waiting = live.waiting_steers.borrow_mut();
                    let at = waiting.iter().position(|other| Rc::ptr_eq(other, &steer));
                    at.map(|at| waiting.remove(at)).is_some()
                };
                // Still waiting for a tool boundary: nothing was handed over.
                if still_waiting {
                    steer
                        .done
                        .resolve(Err(unsent(ErrorCode::Cancelled, &reason.to_js_string())));
                }
            });
            steer.cancel.replace(Some(taken_back));
        }
        drop(steer);
        settled.await
    }
}

/// Refused with nothing handed to Claude Code.
fn unsent(code: ErrorCode, message: &str) -> OrreryError {
    OrreryError::new(code, message).with_details(json!({ "promptSent": false }))
}
