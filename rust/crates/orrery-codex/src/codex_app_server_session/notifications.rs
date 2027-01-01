//! What the live app-server tells the session: its turns, items, plans, usage and account.

use std::rc::Rc;

use orrery_base::AbortController;
use orrery_contracts::acp::{ContentChunk, SessionUpdate};
use serde_json::{Value, json};

use crate::codex_app_server_account::{codex_rate_limits_problem, codex_signed_out};
use crate::codex_app_server_asks::{CodexMcpCall, codex_environment_problem};
use crate::json::{known, nullable_string, text};

use super::items::{
    CodexItemPhase, codex_file_diff_reports, codex_hook_run_report, codex_item_problem, codex_item_update,
    codex_plan_problem, codex_plan_update, codex_subagent_update, codex_token_usage_problem,
};
use super::state::{
    ActiveTurn, CODEX_SUBAGENT_LIMIT, CodexSubagent, FinishedTurn, RunningMcpCall, Session, subagent_turn_key,
};

/// The notifications the session reads; anything else Codex sends is ignored.
const HANDLED: [&str; 13] = [
    "item/agentMessage/delta",
    "item/reasoning/summaryTextDelta",
    "item/reasoning/textDelta",
    "item/started",
    "item/completed",
    "turn/plan/updated",
    "thread/tokenUsage/updated",
    "turn/started",
    "turn/completed",
    "account/updated",
    "account/rateLimits/updated",
    "thread/environment/connected",
    "mcpServer/startupStatus/updated",
];

/// What Orrery takes from a subagent's thread (#1183): its turns and items, never its message deltas
/// or plan.
const FROM_SUBAGENTS: [&str; 5] = [
    "item/started",
    "item/completed",
    "turn/started",
    "turn/completed",
    "hook/completed",
];

/// The statuses that end a command item.
const TERMINAL_COMMAND_STATUSES: [&str; 3] = ["completed", "failed", "declined"];

/// What Codex sent is not what the pinned protocol allows: the connection ends, and the session with
/// it.
type Checked = Result<(), String>;

fn check(problem: Option<impl Into<String>>) -> Checked {
    problem.map_or(Ok(()), |problem| Err(problem.into()))
}

/// A string the message has to have, empty or not.
fn wanted<'a>(params: &'a Value, name: &str, problem: &str) -> Result<&'a str, String> {
    text(params, name).ok_or_else(|| problem.to_owned())
}

fn message_chunk(text: &str) -> SessionUpdate {
    SessionUpdate::AgentMessageChunk(ContentChunk::text(text))
}

/// An item notification, read.
struct ItemNews<'a> {
    item: &'a Value,
    id: &'a str,
    kind: &'a str,
    status: Option<&'a str>,
    phase: CodexItemPhase,
    turn_id: Option<&'a str>,
    /// Whose thread it is on, when it is a subagent's.
    sub: Option<&'a CodexSubagent>,
}

impl ItemNews<'_> {
    fn completed(&self) -> bool {
        self.phase == CodexItemPhase::Completed
    }

    fn key(&self) -> String {
        format!("{}\0{}", self.turn_id.unwrap_or_default(), self.id)
    }
}

impl Session {
    /// The error is what is wrong with what Codex sent.
    pub fn on_notification(self: &Rc<Self>, method: &str, params: &Value) -> Checked {
        if !params.is_object() {
            return check(HANDLED.contains(&method).then_some("params that are not an object"));
        }
        // Another thread's: only a subagent's of this session (#1183), and only its turns and items.
        let own = self.thread_id();
        let other = text(params, "threadId").filter(|thread| !own.is_empty() && *thread != own);
        let sub = other.and_then(|thread| self.subagent(thread));
        if other.is_some() && (sub.is_none() || !FROM_SUBAGENTS.contains(&method)) {
            return Ok(());
        }
        match method {
            // Fenced on the connection (see `connect`); here only its payload is checked.
            "thread/environment/connected" => check(codex_environment_problem(params)),
            "hook/completed" => {
                // Diagnostics only (#1182): a run Orrery cannot read is not reported, and ends nothing.
                match codex_hook_run_report(params) {
                    Some(report) => self.report(&report),
                    None => self.logger().debug(
                        "Codex reported a hook run Orrery cannot read",
                        json!({ "agentId": self.agent_id() }),
                    ),
                }
                Ok(())
            }
            "item/agentMessage/delta" => {
                let problem = "a delta without its item id and text";
                let id = wanted(params, "itemId", problem)?;
                let delta = wanted(params, "delta", problem)?;
                if let Some(turn) = self.active() {
                    turn.streamed.borrow_mut().insert(id.to_owned());
                }
                if !delta.is_empty() {
                    self.emit(message_chunk(delta));
                }
                Ok(())
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let delta = wanted(params, "delta", "a reasoning delta without its text")?;
                if !delta.is_empty() {
                    let thought = ContentChunk::text(delta);
                    self.emit(SessionUpdate::AgentThoughtChunk(thought));
                }
                Ok(())
            }
            "item/started" => self.on_item(params, CodexItemPhase::Started, sub.as_deref()),
            "item/completed" => self.on_item(params, CodexItemPhase::Completed, sub.as_deref()),
            // Only a subagent's turn is followed (#1183); this thread's own turn is known from
            // turn/start.
            "turn/started" => match sub {
                Some(sub) => self.on_subagent_turn(&sub, params),
                None => Ok(()),
            },
            "turn/plan/updated" => {
                check(codex_plan_problem(params.get("plan")))?;
                self.emit(codex_plan_update(&params["plan"]));
                Ok(())
            }
            "thread/tokenUsage/updated" => {
                check(codex_token_usage_problem(params.get("tokenUsage")))?;
                let usage = &params["tokenUsage"];
                *self.token_usage.borrow_mut() = Some(usage.clone());
                if let Some(told) = &self.opts().on_token_usage {
                    told(usage);
                }
                Ok(())
            }
            "account/rateLimits/updated" => {
                let snapshot = params.get("rateLimits").unwrap_or(&Value::Null);
                check(codex_rate_limits_problem(snapshot))?;
                if let Some(c) = self.conn() {
                    self.apply_limits(&c, snapshot, None);
                }
                Ok(())
            }
            "account/updated" => self.on_account_updated(params),
            "turn/completed" => self.on_turn_completed(params, sub.as_deref()),
            _ => Ok(()),
        }
    }

    fn on_account_updated(self: &Rc<Self>, params: &Value) -> Checked {
        let readable = ["authMode", "planType", "reason"]
            .iter()
            .all(|name| nullable_string(params.get(name)).is_some());
        check((!readable).then_some("an account update whose auth mode, plan or reason is not a string"))?;
        // Signed out: no new turn until Codex reports an account again.
        if params.get("authMode").is_some_and(Value::is_null) {
            *self.account_problem.borrow_mut() = Some(codex_signed_out(self.agent_id()));
        }
        // Before the session is open there is no account to compare yet: the open re-reads it.
        let known = self.session_account.borrow().is_some();
        if let Some(c) = self.conn().filter(|_| known) {
            self.recheck_account(&c);
        }
        Ok(())
    }

    fn on_item(&self, params: &Value, phase: CodexItemPhase, sub: Option<&CodexSubagent>) -> Checked {
        let item = params.get("item").unwrap_or(&Value::Null);
        check(codex_item_problem(item))?;
        let news = ItemNews {
            item,
            id: text(item, "id").unwrap_or_default(),
            kind: text(item, "type").unwrap_or_default(),
            status: text(item, "status"),
            phase,
            turn_id: text(params, "turnId"),
            sub,
        };
        let active = self.active();
        let turn = active.as_deref();
        match news.kind {
            "subAgentActivity" => self.on_subagent(&news),
            "fileChange" => self.on_file_change(&news, turn),
            "mcpToolCall" => on_mcp_call(&news, turn),
            "commandExecution" => self.on_command(&news, turn),
            "agentMessage" => self.on_message(&news, turn),
            // A review's findings (#1176), kept under the turn the item names.
            "exitedReviewMode" if news.completed() && sub.is_none() => {
                if let Some(turn) = turn.filter(|turn| turn.review) {
                    let review = text(item, "review").unwrap_or_default().to_owned();
                    let of = news.turn_id.unwrap_or_default().to_owned();
                    turn.reviews.borrow_mut().insert(of, review);
                }
            }
            _ => {}
        }
        if let Some(update) = codex_item_update(item, phase) {
            self.emit(match sub {
                Some(sub) => codex_subagent_update(update, &sub.thread_id, &sub.path),
                None => update,
            });
        }
        Ok(())
    }

    /// A subagent Codex started, for this thread or one of its subagents (#1183).
    fn on_subagent(&self, news: &ItemNews<'_>) {
        let thread_id = text(news.item, "agentThreadId").unwrap_or_default();
        let path = text(news.item, "agentPath").unwrap_or_default();
        let mut subagents = self.subagents.borrow_mut();
        if text(news.item, "kind") != Some("started") || subagents.contains_key(thread_id) {
            return;
        }
        if subagents.len() >= CODEX_SUBAGENT_LIMIT {
            self.logger().warn(
                "Codex started more subagents than Orrery follows; the rest are not followed",
                json!({ "agentId": self.agent_id(), "path": path }),
            );
            return;
        }
        subagents.insert(thread_id.to_owned(), CodexSubagent::new(thread_id, path));
    }

    fn on_file_change(&self, news: &ItemNews<'_>, turn: Option<&ActiveTurn>) {
        // What a file change ask is about: Codex starts the item before it asks (#1159). Keyed by its
        // turn too: it can come before turn/start has answered with the turn's id.
        if let (Some(turn), Some(_)) = (turn, news.turn_id) {
            let changes = news.item.get("changes").and_then(Value::as_array);
            let changes = changes.cloned().unwrap_or_default();
            turn.file_changes.borrow_mut().insert(news.key(), changes);
        }
        // Each file of a change Codex applied, as diagnostics (#1182).
        if news.completed() && news.status == Some("completed") {
            for report in codex_file_diff_reports(news.item, news.turn_id) {
                self.report(&report);
            }
        }
    }

    /// Commands in flight, for telling whether a cancel ended them (#1299).
    fn on_command(&self, news: &ItemNews<'_>, turn: Option<&ActiveTurn>) {
        let key = news.key();
        let agent_id = self.agent_id();
        if !news.completed() {
            if news.status == Some("inProgress") {
                self.open_commands.borrow_mut().insert(key.clone());
                // A command started once its turn's cancel was asked for, or after that turn returned,
                // is the cancel's to account for too. Owned by the turn the event names: a later cancel
                // never shadows an earlier one's fence.
                let of_this_turn = turn.is_some_and(|turn| turn.turn_id().as_deref() == news.turn_id);
                if news.turn_id.is_some_and(|id| self.turn_was_cancelled(id)) && !of_this_turn {
                    self.unsettled.borrow_mut().insert(key);
                    self.logger().warn(
                        "Codex started a command in a turn Orrery cancelled",
                        json!({ "agentId": agent_id, "item": news.id }),
                    );
                } else if let Some(turn) = turn
                    && turn.cancelled()
                    && (of_this_turn || turn.turn_id().is_none())
                {
                    turn.cancel_owned.borrow_mut().insert(key);
                }
            }
        } else if let Some(status) = news.status.filter(|status| TERMINAL_COMMAND_STATUSES.contains(status)) {
            self.on_command_ended(news, &key, status, turn);
        } else {
            // Only a recognized terminal report settles a command: any other keeps it tracked.
            self.logger().warn(
                "Codex reported a command finished with a status that does not end it",
                known(json!({ "agentId": agent_id, "item": news.id, "status": news.status })),
            );
        }
        self.command_news.notify_waiters();
    }

    fn on_command_ended(&self, news: &ItemNews<'_>, key: &str, status: &str, turn: Option<&ActiveTurn>) {
        let agent_id = self.agent_id();
        self.open_commands.borrow_mut().shift_remove(key);
        if let Some(turn) = turn.filter(|turn| turn.cancel_owned.borrow().contains(key)) {
            let mut ended = turn.cancel_ended.borrow_mut();
            ended.insert(key.to_owned(), status.to_owned());
        }
        let settled = self.unsettled.borrow_mut().shift_remove(key);
        // A subagent's command that ran to completion after Orrery stopped its turn (#1183): as for
        // the session thread's own cancelled turn (#1299), no further prompt.
        let stopped_subagent = news
            .turn_id
            .is_some_and(|id| self.subagent_turns.borrow().contains_key(id) && self.turn_was_cancelled(id));
        if status == "completed" && stopped_subagent && !settled {
            self.cancel_not_carried_out.set(true);
            self.logger().warn(
                "Codex reported a command of a stopped subagent turn completed",
                json!({ "agentId": agent_id, "item": news.id }),
            );
        }
        if settled {
            if status == "completed" {
                self.cancel_not_carried_out.set(true);
            }
            self.logger().warn(
                "Codex reported a command from a cancelled turn finished",
                json!({ "agentId": agent_id, "item": news.id, "status": status }),
            );
        }
    }

    fn on_message(&self, news: &ItemNews<'_>, turn: Option<&ActiveTurn>) {
        // A subagent's messages go to the thread that started it, which answers in its own words.
        if news.sub.is_some() || !news.completed() {
            return;
        }
        let said = text(news.item, "text").unwrap_or_default();
        let streamed = turn.is_some_and(|turn| turn.streamed.borrow().contains(news.id));
        if !streamed && !said.is_empty() {
            self.emit(message_chunk(said));
        }
        // The turn's final answer (#1172): its last message that Codex does not mark as commentary.
        // Before the turn's id is known an answer is kept under the turn it names, to be matched then.
        let Some(turn) = turn.filter(|_| text(news.item, "phase") != Some("commentary")) else {
            return;
        };
        match (turn.turn_id(), news.turn_id) {
            (None, Some(of)) => {
                let mut early = turn.early_answers.borrow_mut();
                early.insert(of.to_owned(), said.to_owned());
            }
            (Some(own), Some(of)) if own == of => *turn.final_answer.borrow_mut() = Some(said.to_owned()),
            _ => {}
        }
    }

    fn on_subagent_turn(&self, sub: &CodexSubagent, params: &Value) -> Checked {
        let turn = params.get("turn").unwrap_or(&Value::Null);
        let id = text(turn, "id").filter(|id| !id.is_empty());
        let id = id.ok_or("a turn without its id")?.to_owned();
        let root = text(turn, "rootTurnId").map(str::to_owned);
        // A new turn replaces the one before it: no ask of that one is allowed from now on.
        sub.abort_turn();
        *sub.turn_live.borrow_mut() = Some(AbortController::new());
        *sub.turn_id.borrow_mut() = Some(id.clone());
        (*sub.root_turn_id.borrow_mut()).clone_from(&root);
        self.subagent_turns.borrow_mut().insert(id, root.clone());
        // Work for no running step, or for one that is being cancelled or has ended, is stopped.
        let for_live_turn = self.active().is_some_and(|active| {
            !active.cancelled()
                && !active.asks.signal().aborted()
                && root.is_some()
                && active.turn_id().is_none_or(|own| Some(own) == root)
        });
        if !for_live_turn {
            self.logger().warn(
                "Codex started a subagent turn for no running step; Orrery stops it",
                json!({ "agentId": self.agent_id(), "path": sub.path }),
            );
            self.stop_subagent_turn(self.conn().as_ref(), sub);
        }
        Ok(())
    }

    fn on_turn_completed(&self, params: &Value, sub: Option<&CodexSubagent>) -> Checked {
        let ended = params.get("turn").unwrap_or(&Value::Null);
        let problem = "a turn without its id and status";
        let id = wanted(ended, "id", problem)?;
        wanted(ended, "status", problem)?;
        if let Some(sub) = sub {
            if sub.turn_id().as_deref() == Some(id) {
                sub.turn_over();
            }
            self.unsettled.borrow_mut().shift_remove(&subagent_turn_key(id));
            self.command_news.notify_waiters();
            return Ok(());
        }
        let Some(turn) = self.active() else { return Ok(()) };
        let finished = FinishedTurn {
            turn: ended.clone(),
            timed_out: turn.timed_out.get(),
        };
        match turn.turn_id() {
            Some(own) if own == id => {
                // Ended: no ask of it is answered from now on, before the prompt even settles.
                turn.asks.abort_default();
                turn.done(finished);
            }
            Some(_) => {}
            // Only while this session's turn/start is still unanswered: its turn may finish first, and
            // then none of its asks is answered either.
            None => {
                turn.finished_early.borrow_mut().insert(id.to_owned(), finished);
                turn.asks.abort_default();
            }
        }
        Ok(())
    }
}

/// What an MCP ask is about (#1163): the call Codex started, until it finishes.
fn on_mcp_call(news: &ItemNews<'_>, turn: Option<&ActiveTurn>) {
    let (Some(turn), Some(turn_id)) = (turn, news.turn_id) else {
        return;
    };
    let mut calls = turn.mcp_calls.borrow_mut();
    if news.completed() || news.status != Some("inProgress") {
        calls.shift_remove(&news.key());
        return;
    }
    let field = |name: &str| text(news.item, name).unwrap_or_default().to_owned();
    let call = CodexMcpCall {
        item_id: news.id.to_owned(),
        turn_id: turn_id.to_owned(),
        server: field("server"),
        tool: field("tool"),
        arguments: news.item.get("arguments").cloned(),
        asked: false,
    };
    let running = RunningMcpCall {
        call,
        asked: std::cell::Cell::new(false),
    };
    calls.insert(news.key(), Rc::new(running));
}
