//! A person's words into the running turn (#1174).

use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result};
use orrery_contracts::agents::{LiveControlScope, SteerFrom, SteerOutcome, SteerResult};
use orrery_js::string::trim;
use serde_json::{Value, json};

use crate::codex_app_server_client::CodexRpcError;
use crate::json::text;

use super::items::person_guidance;
use super::state::{ActiveTurn, Connection, HeldWords, Session, reason_of};

/// Words on their way, and what may still stop them: the caller's cancel, and the step's hold on the
/// session (a live control).
#[derive(Clone)]
pub(super) struct Guidance {
    pub signal: Option<AbortSignal>,
    pub scope: Option<LiveControlScope>,
    pub from: SteerFrom,
    /// Whether what no turn can take waits for the next prompt.
    pub hold: bool,
}

/// What a steer checks before each thing it changes, and how what it cannot send is kept.
struct Sending<'a> {
    text: &'a str,
    /// Set for a call that can be stopped: a person's reason for a decline cannot.
    guidance: Option<&'a Guidance>,
}

fn unknown(reason: impl Into<String>) -> SteerResult {
    SteerResult {
        outcome: SteerOutcome::Unknown,
        reason: Some(reason.into()),
    }
}

impl Session {
    /// The caller's cancel and the session, checked again before each thing the call changes.
    fn guidance_stopped(&self, guidance: &Guidance) -> Result<()> {
        if guidance.signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err(OrreryError::new(
                ErrorCode::Cancelled,
                reason_of(guidance.signal.as_ref()),
            ));
        }
        if guidance.scope.as_ref().is_some_and(|scope| !(scope.held)()) {
            return Err(self.refusal(
                ErrorCode::RunState,
                "the step let go of the session; nothing was sent",
                Value::Null,
            ));
        }
        self.still_open()?;
        if self.takes_nothing_more() {
            return Err(self.refusal(
                ErrorCode::RunState,
                "the session takes no further prompt, so it takes no guidance",
                Value::Null,
            ));
        }
        Ok(())
    }

    /// Holds a person's words for the next prompt (#1174), unless the call or the session ended
    /// first: then nothing is held.
    fn hold_for_next(&self, sending: &Sending<'_>, why: &str) -> Result<SteerResult> {
        let guidance = sending.guidance;
        if let Some(guidance) = guidance {
            self.guidance_stopped(guidance)?;
        }
        // The caller keeps it (#1854): nothing is held for the next prompt.
        if guidance.is_some_and(|guidance| !guidance.hold) {
            return Ok(SteerResult {
                outcome: SteerOutcome::NotSteered,
                reason: Some(why.to_owned()),
            });
        }
        self.logger().info(
            "a person's words go with the next prompt",
            json!({ "agentId": self.agent_id(), "why": why }),
        );
        self.undelivered.borrow_mut().push(Rc::new(HeldWords {
            text: sending.text.to_owned(),
            scope: guidance.and_then(|guidance| guidance.scope.clone()),
        }));
        Ok(SteerResult {
            outcome: SteerOutcome::NextPrompt,
            reason: Some(why.to_owned()),
        })
    }

    /// Hands the turn a person's words with `turn/steer`, bound to that turn's id (#1174). A turn
    /// that ended, or that Codex will not steer (a review or a compaction: Codex answers with an
    /// error), gets them with the next prompt instead. A steer whose outcome is unknown (no answer in
    /// time, the connection ended) may have reached the turn, so it is not sent again: the miss is
    /// logged and reported.
    async fn steer_turn(
        &self,
        c: &Rc<Connection>,
        turn: &Rc<ActiveTurn>,
        turn_id: &str,
        sending: Sending<'_>,
    ) -> Result<SteerResult> {
        let ended = !self.is_live(c) || !self.is_active(turn) || turn.cancelled();
        if ended || self.closing.get() || self.is_broken() {
            return self.hold_for_next(&sending, "the turn ended");
        }
        // The last check before the words go out: a call cancelled by now sends nothing.
        if let Some(guidance) = sending.guidance {
            self.guidance_stopped(guidance)?;
        }
        let params = json!({
            "threadId": self.thread_id(),
            "expectedTurnId": turn_id,
            "input": [{ "type": "text", "text": sending.text, "text_elements": [] }],
        });
        let agent_id = self.agent_id();
        let answer = match c.request("turn/steer", params).await {
            Ok(answer) => answer,
            // Codex refused: the words did not reach the turn.
            Err(error) if CodexRpcError::of(&error).is_some() => return self.hold_for_next(&sending, error.message()),
            Err(error) => {
                self.logger().warn(
                    "whether a person's words reached the turn is unknown; they are not sent again",
                    json!({ "agentId": agent_id, "why": error.message() }),
                );
                return Ok(unknown(error.message()));
            }
        };
        // Only an answer naming the very turn the steer was bound to confirms it. Anything else may
        // still have reached a turn, so the words are not held for another copy.
        if text(&answer, "turnId") == Some(turn_id) {
            self.logger()
                .debug("steered the turn with a person's words", json!({ "agentId": agent_id }));
            return Ok(SteerResult {
                outcome: SteerOutcome::Steered,
                reason: None,
            });
        }
        self.logger().warn(
            "Codex answered a steer without naming the turn; whether the words reached it is unknown",
            json!({ "agentId": agent_id }),
        );
        Ok(unknown("Codex's answer did not name the turn"))
    }

    /// A person's reason for a decline: the run log already has it beside the answer.
    pub async fn steer_with_note(&self, c: &Rc<Connection>, turn: &Rc<ActiveTurn>, turn_id: &str, text: &str) {
        let sending = Sending { text, guidance: None };
        // It is told, held or logged; there is nobody to hand an error to.
        let _ = self.steer_turn(c, turn, turn_id, sending).await;
    }

    /// A person's guidance (#1174): into the running turn with `turn/steer`, or first in the next
    /// prompt when no turn can take it. Rechecks the caller's cancel, the step's hold on the session
    /// (a live control), and the session before each thing it changes.
    pub async fn give_guidance(&self, text: &str, guidance: Guidance) -> Result<SteerResult> {
        let words = trim(text);
        if words.is_empty() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "there is nothing to send: the guidance is empty",
            ));
        }
        self.guidance_stopped(&guidance)?;
        // Peer messages (#1854) come framed by Orrery already; a person's words are framed here.
        let words = match guidance.from {
            SteerFrom::Peer => words.to_owned(),
            SteerFrom::Person => person_guidance(words),
        };
        let sending = Sending {
            text: &words,
            guidance: Some(&guidance),
        };
        // No turn is running: the words go first in the next one.
        let turn = match self.active() {
            None => return self.hold_for_next(&sending, "no turn is running"),
            Some(turn) if turn.review => {
                return self.hold_for_next(&sending, "a code review turn takes no guidance");
            }
            Some(turn) if turn.cancelled() => return self.hold_for_next(&sending, "the turn was cancelled"),
            Some(turn) => turn,
        };
        // Before turn/start answers there is no turn id to bind the steer to: wait for it.
        let turn_id = match &guidance.signal {
            Some(signal) if turn.turn_id().is_none() => signal
                .race(turn.known_turn_id())
                .await
                .map_err(|reason| OrreryError::new(ErrorCode::Cancelled, reason.to_js_string()))?,
            _ => turn.known_turn_id().await,
        };
        let (Some(turn_id), Some(c)) = (turn_id, self.conn()) else {
            return self.hold_for_next(&sending, "the turn ended");
        };
        self.steer_turn(&c, &turn, &turn_id, sending).await
    }
}
