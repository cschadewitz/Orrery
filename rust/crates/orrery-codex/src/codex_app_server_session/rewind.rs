//! Taking the session's thread back to an earlier turn (#1175).

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result};
use serde_json::{Value, json};

use crate::codex_app_server_client::CodexRpcError;
use crate::json::text;

use super::history::codex_thread_history;
use super::state::Session;

impl Session {
    /// Takes the thread back to `at`, a turn it holds, or to its start: how many turns were dropped.
    pub async fn rewind_conversation(self: &Rc<Self>, at: Option<&str>) -> Result<i64> {
        self.still_open()?;
        let busy = |why| Err(OrreryError::new(ErrorCode::RunState, why));
        // Codex would take a running turn's history away under it (0.171.0 accepts the revert).
        if self.active.borrow().is_some() {
            return busy("a prompt turn is active on this session; rewind once it ends");
        }
        if self.running_command.get() {
            return busy("a command step is running on this session; rewind once it ends");
        }
        if self.rewinding.get() {
            return busy("the session's thread is already being rewound");
        }
        if self.takes_nothing_more() {
            return Err(self.refusal(
                ErrorCode::RunState,
                "the session takes no further prompt, so it is not rewound",
                Value::Null,
            ));
        }
        self.rewinding.set(true);
        let outcome = self.rewind_thread(at).await;
        self.rewinding.set(false);
        outcome
    }

    /// Takes the session thread back to `at` with `thread/revert`.
    async fn rewind_thread(self: &Rc<Self>, at: Option<&str>) -> Result<i64> {
        let refuse = |why: &str| self.refusal(ErrorCode::RunState, why, Value::Null);
        let c = self
            .conn()
            .ok_or_else(|| refuse("Codex is not running for this session; it is not rewound"))?;
        let (agent_id, thread_id) = (self.agent_id(), self.thread_id());
        // The thread's turns as Codex has them now, so no turn Orrery did not start survives the
        // rewind.
        let mut kept = codex_thread_history(c.client()?, &thread_id, agent_id, true)
            .await?
            .turn_ids;
        let keep = match at {
            None => 0,
            Some(at) => match kept.iter().position(|id| id == at) {
                Some(found) => found + 1,
                None => return Err(refuse(&format!("the thread has no turn {at} to rewind to"))),
            },
        };
        let dropped = kept.split_off(keep);
        let Some(before) = dropped.first() else {
            *self.turn_ids.borrow_mut() = kept;
            return Ok(0);
        };
        if self.active.borrow().is_some() || !self.is_live(&c) || self.closing.get() || self.is_broken() {
            return Err(refuse("the session changed while it was being rewound"));
        }
        // The revert's outcome is unknown: the thread's history is unknown, so the session stops.
        let unknown = |what: &str| {
            let stop = self.refusal(
                ErrorCode::AgentTransport,
                &format!(
                    "thread/revert got {what}, so the thread's history is unknown; Orrery stops the session and takes \
                     no further prompt on it"
                ),
                Value::Null,
            );
            self.break_session(stop.clone());
            stop
        };
        let params = json!({ "threadId": thread_id, "beforeTurnId": before });
        let answer = c.request("thread/revert", params).await.map_err(|error| {
            // Codex refused: the history is as it was.
            match CodexRpcError::of(&error) {
                Some(refused) => self.refusal(
                    ErrorCode::AgentProtocol,
                    &format!("Codex refused thread/revert: {}", refused.message),
                    json!({ "code": refused.code }),
                ),
                None => unknown("no usable answer"),
            }
        })?;
        // Success is what Codex then holds: this thread, ending right before the dropped turn.
        if answer.get("thread").and_then(|thread| text(thread, "id")) != Some(&thread_id) {
            return Err(unknown("an answer for another thread"));
        }
        let after = codex_thread_history(c.client()?, &thread_id, agent_id, true)
            .await
            .map_err(|_| unknown("a history Orrery could not read back"))?;
        if after.turn_ids != kept {
            return Err(unknown("a history that does not end where it was asked to"));
        }
        *self.turn_ids.borrow_mut() = kept;
        // What was held for the next prompt was about turns that are gone.
        self.undelivered.borrow_mut().clear();
        self.logger().info(
            "rewound the Codex thread; files are not restored",
            json!({ "agentId": agent_id, "removedTurns": dropped.len() }),
        );
        Ok(i64::try_from(dropped.len()).unwrap_or(i64::MAX))
    }
}
