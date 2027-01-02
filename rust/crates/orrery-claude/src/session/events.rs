//! What Claude Code's stream says, message by message, and how it ends.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_contracts::agents::{SubagentTask, SubagentTaskStatus, TurnResult};
use serde_json::Value;

use super::checks::is_chain_entry;
use super::live::Live;
use super::messages::{session_updates, turn_outcome};
use crate::adapter::QueryEvent;
use crate::js::{items_of, text_of};
use crate::refusal_fallback::refusal_fallback_notice;
use crate::tool_only::claude_sdk_tool_only_breach;
use crate::usage::{
    CallSample, ClaudeSdkCaps, LimitEvidence, call_failure, cap_failure, rate_limit_notice, usage_limit_failure,
    usage_update,
};

/// How many role subagents that ended a session keeps listed.
const ENDED_TASKS_KEPT: usize = 64;
/// How many other subagents' tasks a session remembers the type of; past it the oldest is forgotten.
const OTHER_TASKS_KEPT: usize = 256;

fn flag(m: &Value, name: &str) -> bool {
    m.get(name) == Some(&Value::Bool(true))
}

impl Live {
    pub(super) fn heard(self: &Rc<Self>, event: QueryEvent) {
        let (error, failed) = match event {
            QueryEvent::Message(m) => return self.handle(&m),
            // The stream ending under a running turn that Orrery did not close is a dead session, not a close:
            // it is marked failed before the turn is settled, so its whole group goes (#1951).
            QueryEvent::End => (
                self.error(ErrorCode::AgentTransport, "Claude Code ended the session"),
                self.active_turn().is_some() && !self.terminating(),
            ),
            QueryEvent::Failed(error) => (
                self.error(ErrorCode::AgentTransport, "the Claude Agent SDK session failed")
                    .with_details(json!({ "sdkError": error.name })),
                !self.terminating(),
            ),
        };
        self.ended.set(true);
        self.fail_turn(&error);
        // A session that failed on its own, or whose stream ended under a running turn, takes the group; one
        // that ended because Orrery closed it, or that Claude Code ended cleanly between turns, stops Claude
        // Code only (#1951). On another machine the host cannot tell that last one from a crash and has stopped
        // everything there (#1952).
        self.terminate(failed || (self.stopping.remote.is_some() && !self.terminating()));
    }

    fn handle(self: &Rc<Self>, m: &Value) {
        let kind = text_of(m.get("type")).unwrap_or_default();
        let system = Some(kind)
            .filter(|kind| *kind == "system")
            .and_then(|_| text_of(m.get("subtype")))
            .unwrap_or_default();
        if !self.shown_tool_only(m, kind, system) {
            return;
        }
        self.live_tasks.borrow_mut().handle(m);
        if matches!(system, "init" | "status")
            && let Some(mode) = text_of(m.get("permissionMode"))
        {
            self.permission_mode.replace(Some(mode.to_owned()));
        }
        let main_chain = m.get("parent_tool_use_id") == Some(&Value::Null);
        // The main chain's entries, not a subagent's (which Claude Code keeps in a side transcript), and not a
        // replay of what the transcript already held.
        if matches!(kind, "assistant" | "user")
            && main_chain
            && !flag(m, "isReplay")
            && let Some(uuid) = text_of(m.get("uuid")).filter(|uuid| is_chain_entry(uuid))
        {
            self.fork_point.replace(Some(uuid.to_owned()));
        }
        // A subagent's tool calls name the tool call that started it.
        if let Some(parent) = text_of(m.get("parent_tool_use_id")).filter(|_| kind == "assistant") {
            let content = m.get("message").and_then(|message| message.get("content"));
            let mut parents = self.parents.borrow_mut();
            for block in items_of(content) {
                if let Some(id) = text_of(block.get("id")).filter(|_| text_of(block.get("type")) == Some("tool_use")) {
                    parents.insert(id.to_owned(), parent.to_owned());
                }
            }
        }
        match system {
            "task_started" => self.task_started(m),
            "task_notification" => self.task_ended(m),
            _ => {}
        }
        let updates = session_updates(m, &mut self.tools.borrow_mut());
        for update in updates {
            self.emit(update);
        }
        match kind {
            "assistant" if main_chain => self.main_loop_call(m),
            "system" if system == "model_refusal_fallback" && text_of(m.get("direction")) == Some("retry") => {
                self.retried_on_another_model(m);
            }
            "rate_limit_event" => self.usage_limit(m),
            "result" => self.turn_ended(m),
            _ => {}
        }
    }

    /// Whether a tool-only session (#1904) may go on with `m`: its Claude Code showed only the session's own
    /// tools before anything ran. Every other session may.
    fn shown_tool_only(self: &Rc<Self>, m: &Value, kind: &str, system: &str) -> bool {
        let (Some(tool_only), Some(names)) = (&self.o.tool_only, &self.tool_only_names) else {
            return true;
        };
        if system == "init" {
            let servers: Vec<&str> = tool_only.servers.iter().map(|server| server.name()).collect();
            let found = claude_sdk_tool_only_breach(m, names, &servers);
            if !found.is_empty() {
                self.tool_only_breached(&found);
                return false;
            }
            self.tool_only_verified.set(true);
        } else if !self.tool_only_verified.get()
            && (matches!(kind, "assistant" | "result" | "stream_event") || (kind == "user" && !flag(m, "isReplay")))
        {
            // A turn ran with no inventory reported first: nothing shows it is tool-only.
            self.tool_only_breached(&["no system/init reported its tools before the turn ran".to_owned()]);
            return false;
        }
        true
    }

    /// A tool-only session's Claude Code (#1904) reported more than its given tools, reported them malformed,
    /// or ran a turn before reporting them at all: fail closed.
    fn tool_only_breached(self: &Rc<Self>, found: &[String]) {
        self.tool_only_verified.set(false);
        if self.ended.get() {
            return;
        }
        let what = format!(
            "Claude Code did not show a tool-only turn with only its given tools ({}); the session was stopped",
            found.join(", ")
        );
        let error = self
            .error(ErrorCode::NotSupported, &what)
            .with_details(json!({ "agentId": self.agent_id(), "reason": "tool-only-breached" }));
        self.o.logger.warn(
            "Claude Code did not show only a tool-only session's own tools; stopping the session",
            json!({ "agentId": self.agent_id(), "found": found }),
        );
        // A breach is a failed session (#1951): its whole process group goes, as for any other.
        self.stop_for(&error);
    }

    /// A subagent's task (#1141): started as one of the session's roles, or as another type.
    fn task_started(&self, m: &Value) {
        let (Some(id), Some(started_as)) = (text_of(m.get("task_id")), text_of(m.get("subagent_type"))) else {
            return;
        };
        if self.o.subagents.iter().any(|subagent| subagent.role == started_as) {
            let task = SubagentTask {
                task_id: id.to_owned(),
                role: started_as.to_owned(),
                tool_use_id: text_of(m.get("tool_use_id"))
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
                background: flag(m, "is_backgrounded"),
                status: SubagentTaskStatus::Running,
            };
            self.tasks.borrow_mut().insert(id.to_owned(), task);
        } else {
            let mut others = self.other_tasks.borrow_mut();
            others.shift_remove(id);
            while others.len() >= OTHER_TASKS_KEPT {
                others.shift_remove_index(0);
            }
            others.insert(id.to_owned(), started_as.to_owned());
        }
    }

    fn task_ended(&self, m: &Value) {
        let mut tasks = self.tasks.borrow_mut();
        let Some(task) = text_of(m.get("task_id")).and_then(|id| tasks.get_mut(id)) else {
            return;
        };
        task.status = match text_of(m.get("status")) {
            Some("completed") => SubagentTaskStatus::Completed,
            Some("failed") => SubagentTaskStatus::Failed,
            _ => SubagentTaskStatus::Stopped,
        };
        let ended = |task: &SubagentTask| task.status != SubagentTaskStatus::Running;
        let mut over = tasks
            .values()
            .filter(|task| ended(task))
            .count()
            .saturating_sub(ENDED_TASKS_KEPT);
        tasks.retain(|_, task| {
            let dropped = over > 0 && ended(task);
            over -= usize::from(dropped);
            !dropped
        });
    }

    /// What one main-loop answer says about usage (#1127).
    fn main_loop_call(&self, m: &Value) {
        let Some(turn) = self.active_turn() else { return };
        let message = m.get("message");
        if let Some(model) = message.and_then(|message| text_of(message.get("model"))) {
            if let Some(usage) = message
                .and_then(|message| message.get("usage"))
                .filter(|u| !u.is_null())
            {
                turn.last_call.replace(Some(CallSample {
                    usage: usage.clone(),
                    model: model.to_owned(),
                }));
            }
            if let Some(told) = self
                .o
                .one_question
                .as_ref()
                .and_then(|question| question.on_model.as_ref())
            {
                told(model);
            }
        }
        if text_of(m.get("error")) == Some("rate_limit") {
            turn.rate_limited_call.set(true);
        }
        turn.call_error.replace(text_of(m.get("error")).map(str::to_owned));
    }

    /// A turn retried on the fallback model (#1135). Only the retry a person picked in this turn, from the
    /// session's model to the one they were shown, is taken: the session's model then follows it, and it is
    /// said. Any other retry ran on a model nobody approved, so the turn fails and the session is stopped
    /// rather than shown as running on it.
    fn retried_on_another_model(self: &Rc<Self>, m: &Value) {
        let approved = self.active_turn().and_then(|turn| turn.approved_fallback.take());
        let taken = approved.filter(|(from, to)| {
            let settings = self.settings.borrow();
            text_of(m.get("original_model")) == Some(from)
                && text_of(m.get("fallback_model")) == Some(to)
                && settings.model.as_ref() == Some(from)
                && settings.offers(to)
        });
        let Some((_, to)) = taken else {
            self.o.logger.warn(
                "Claude Code retried a refused turn on a model nobody approved; stopping the session",
                json!({ "agentId": self.agent_id() }),
            );
            return self.stop_for(&self.error(
                ErrorCode::AgentProtocol,
                "Claude Code retried a refused turn on a model nobody approved; the session was stopped",
            ));
        };
        self.emit(refusal_fallback_notice(m));
        if text_of(m.get("scope")) != Some("local") {
            self.settings.borrow_mut().moved_to(&to);
        }
    }

    fn usage_limit(&self, m: &Value) {
        let Some(info) = m.get("rate_limit_info") else { return };
        self.rate_limit.replace(Some(info.clone()));
        if text_of(info.get("status")) == Some("rejected")
            && let Some(turn) = self.active_turn()
        {
            turn.rejected_in_turn.set(true);
        }
        if let Some(notice) = rate_limit_notice(info) {
            self.emit(notice);
        }
    }

    fn turn_ended(&self, m: &Value) {
        let turn = self.active_turn();
        if let Some(turn) = &turn
            && let Some(usage) = usage_update(m, turn.last_call.borrow().as_ref())
        {
            self.emit(usage);
        }
        // A turn that went through says a reached limit has lifted, whether or not Claude Code said so.
        if text_of(m.get("subtype")) == Some("success") && !flag(m, "is_error") {
            let mut limit = self.rate_limit.borrow_mut();
            if limit.as_ref().and_then(|limit| text_of(limit.get("status"))) == Some("rejected") {
                *limit = None;
            }
        }
        let Some(turn) = turn else { return };
        let now = self.o.clock.now();
        let cancelled = turn.cancelled.get();
        let refused = if cancelled {
            None
        } else {
            let limit = self.rate_limit.borrow();
            let evidence = LimitEvidence {
                rate_limit: limit.as_ref(),
                rate_limited_call: turn.rate_limited_call.get(),
                rejected_in_turn: turn.rejected_in_turn.get(),
                now,
            };
            usage_limit_failure(self.agent_id(), m, evidence)
                .or_else(|| cap_failure(self.agent_id(), m, self.caps()))
                .or_else(|| call_failure(self.agent_id(), m, turn.call_error.borrow().as_deref()))
        };
        let typed = self.o.output_schema.is_some();
        let outcome = match refused {
            Some(refused) => Err(refused),
            None => turn_outcome(m, cancelled, now - turn.started, self.agent_id(), typed),
        };
        self.settle(
            &turn,
            outcome.map(|result| TurnResult {
                fork_point: self.fork_point.borrow().clone(),
                timed_out: turn.timed_out.get(),
                ..result
            }),
        );
    }

    pub(super) fn caps(&self) -> ClaudeSdkCaps {
        let claude_code = self.o.agent.claude_code.as_ref();
        ClaudeSdkCaps {
            max_turns: claude_code.and_then(|c| c.max_turns),
            max_budget_usd: claude_code.and_then(|c| c.max_budget_usd),
        }
    }

    /// What Claude Code and every command it started are stopped for (#1150): a judged host grant no longer
    /// holds. The live turn fails saying why, and the session is retired. The grants went with the process; a
    /// restarting session starts a new one on the same transcript.
    pub(super) fn host_grant_revoked(&self) -> OrreryError {
        self.error(
            ErrorCode::AgentTransport,
            "a host Orrery's judge allowed for this Claude session is no longer allowed by Orrery's permission \
             policy; Claude Code was stopped, and the session restarts on its transcript",
        )
        .with_details(json!({ "agentId": self.agent_id(), "hostGrantRevoked": true }))
    }
}
