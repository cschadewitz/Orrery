//! A resumed thread's history.

use orrery_base::{ErrorCode, JsonObject, OrreryError, Result};
use orrery_contracts::acp::SessionUpdate;
use serde_json::Value;

use super::items::{codex_history_updates, codex_item_problem};
use crate::codex_app_server_client::CodexAppServerClient;
use crate::json::text;

/// How many turns a history page asks for, and how many pages Orrery reads at most.
const HISTORY_PAGE: u64 = 50;
const HISTORY_MAX_PAGES: usize = 200;

/// What `thread/turns/list` told of a thread.
#[derive(Debug, Default)]
pub struct CodexThreadHistory {
    pub updates: Vec<SessionUpdate>,
    /// The thread's turn ids, oldest first (#1175), when they were asked for.
    pub turn_ids: Vec<String>,
}

/// A thread's history as the session updates a live run of it reported: the user's messages,
/// Codex's messages and reasoning summaries, and each tool call started and ended. Read oldest
/// first with `thread/turns/list`; every item is checked against the pinned protocol, and with
/// `turn_ids` so is each turn's id.
pub async fn codex_thread_history(
    client: &CodexAppServerClient,
    thread_id: &str,
    agent_id: &str,
    turn_ids: bool,
) -> Result<CodexThreadHistory> {
    let malformed = |what: &str| {
        OrreryError::new(
            ErrorCode::AgentProtocol,
            format!("agent {agent_id}: thread/turns/list answered with {what}"),
        )
    };
    let mut history = CodexThreadHistory::default();
    let mut cursor: Option<String> = None;
    for _ in 0..HISTORY_MAX_PAGES {
        let mut params = JsonObject::new();
        params.insert("threadId".into(), thread_id.into());
        params.insert("sortDirection".into(), "asc".into());
        params.insert("itemsView".into(), "full".into());
        params.insert("limit".into(), HISTORY_PAGE.into());
        if let Some(cursor) = cursor.as_deref().filter(|cursor| !cursor.is_empty()) {
            params.insert("cursor".into(), cursor.into());
        }
        let answer = client.request("thread/turns/list", Value::Object(params)).await?;
        let turns = answer.get("data").and_then(Value::as_array);
        for turn in turns.ok_or_else(|| malformed("no list of turns"))? {
            let items = turn.get("items").and_then(Value::as_array);
            let items = items.ok_or_else(|| malformed("a turn without its items"))?;
            if turn_ids {
                let id = text(turn, "id").filter(|id| !id.is_empty());
                history
                    .turn_ids
                    .push(id.ok_or_else(|| malformed("a turn without its id"))?.to_owned());
            }
            for item in items {
                if let Some(problem) = codex_item_problem(item) {
                    return Err(malformed(&problem));
                }
                history.updates.extend(codex_history_updates(item));
            }
        }
        let next = match answer.get("nextCursor") {
            None | Some(Value::Null) => return Ok(history),
            Some(next) => next.as_str().map(str::to_owned),
        };
        if next.is_none() || next == cursor {
            return Err(malformed("a cursor that does not advance"));
        }
        cursor = next;
    }
    Err(malformed(&format!("more than {HISTORY_MAX_PAGES} pages")))
}
