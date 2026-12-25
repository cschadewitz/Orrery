//! What a running Claude Agent SDK session reports about itself, for its live controls (#1144):
//! Claude Code's answers cleaned into Orrery's shapes, and its background tasks as its stream
//! reports them.
//!
//! Claude Code's text is untrusted. Names and descriptions are cleaned and cut (`claude_label`),
//! counts are bounded, a row without a usable id is left out, and error text a server or the CLI
//! gave is never kept.

use indexmap::IndexMap;
use orrery_contracts::agents::{
    LiveCommand, LiveContextCategory, LiveContextCategoryKind, LiveContextUsage, LiveMcpServer, LiveMcpServerState,
    LiveTask,
};
use orrery_js::regexp;
use serde_json::Value;

use crate::config_options::claude_label;
use crate::js::{count_of, items_of, number_of, text_of};

const MAX_COMMANDS: usize = 200;
const MAX_CATEGORIES: usize = 32;
const MAX_TASKS: usize = 64;
const MAX_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 200;

const CONTEXT_IDS: [&str; 13] = [
    "system_prompt",
    "system_tools",
    "mcp_tools",
    "mcp_instructions",
    "mcp_tools_deferred",
    "system_tools_deferred",
    "custom_agents",
    "memory_files",
    "skills",
    "messages",
    "autocompact_buffer",
    "compact_buffer",
    "free_space",
];

/// Claude Code's slash commands and skills, cleaned; bad and duplicate rows left out.
pub fn live_commands(rows: Option<&Value>) -> Vec<LiveCommand> {
    let mut commands: Vec<LiveCommand> = Vec::new();
    for row in items_of(rows).iter().take(MAX_COMMANDS) {
        let name = text_of(row.get("name")).filter(|n| regexp!("^[A-Za-z0-9][A-Za-z0-9._:/-]{0,79}$").test(n));
        let Some(name) = name.filter(|n| commands.iter().all(|c| c.name != *n)) else {
            continue;
        };
        commands.push(LiveCommand {
            name: name.to_owned(),
            description: claude_label(row.get("description"), MAX_DESCRIPTION),
            argument_hint: claude_label(row.get("argumentHint"), MAX_NAME),
        });
    }
    commands
}

/// Claude Code's context usage, its totals and categories only. `None` when it makes no sense.
pub fn live_context_usage(usage: Option<&Value>) -> Option<LiveContextUsage> {
    let usage = usage?;
    let total_tokens = count_of(usage.get("totalTokens"))?;
    let max_tokens = count_of(usage.get("maxTokens"))?;
    let percentage = match number_of(usage.get("percentage")) {
        Some(percentage) => percentage.clamp(0.0, 100.0),
        None if max_tokens > 0.0 => (total_tokens / max_tokens * 100.0).min(100.0),
        None => 0.0,
    };
    let category = |row: &Value| {
        Some(LiveContextCategory {
            tokens: count_of(row.get("tokens"))?,
            name: claude_label(row.get("name"), MAX_NAME)?,
            kind: match text_of(row.get("kind"))? {
                "used" => LiveContextCategoryKind::Used,
                "free" => LiveContextCategoryKind::Free,
                "buffer" => LiveContextCategoryKind::Buffer,
                "deferred" => LiveContextCategoryKind::Deferred,
                _ => return None,
            },
            id: text_of(row.get("id"))
                .filter(|id| CONTEXT_IDS.contains(id))
                .map(str::to_owned),
        })
    };
    let rows = items_of(usage.get("categories")).iter().take(MAX_CATEGORIES);
    Some(LiveContextUsage {
        total_tokens,
        max_tokens,
        percentage,
        categories: rows.filter_map(category).collect(),
    })
}

/// The status of the MCP servers Orrery gave the session (`given`), in that order. A server Claude
/// Code does not report is `pending`; any other server it reports is left out, and so is every
/// error text.
pub fn live_mcp_servers<'a>(rows: Option<&Value>, given: impl IntoIterator<Item = &'a str>) -> Vec<LiveMcpServer> {
    let rows = items_of(rows);
    let server = |name: &str| {
        // The last row of a name counts, as in a map filled row by row.
        let row = rows.iter().rev().find(|row| text_of(row.get("name")) == Some(name));
        let status = match row.and_then(|row| text_of(row.get("status"))) {
            Some("connected") => LiveMcpServerState::Connected,
            Some("failed") => LiveMcpServerState::Failed,
            Some("needs-auth") => LiveMcpServerState::NeedsAuth,
            Some("disabled") => LiveMcpServerState::Disabled,
            _ => LiveMcpServerState::Pending,
        };
        let tools = row.and_then(|row| row.get("tools")?.as_array());
        LiveMcpServer {
            name: name.to_owned(),
            status,
            tools: tools
                .filter(|_| status == LiveMcpServerState::Connected)
                .and_then(|tools| i64::try_from(tools.len()).ok()),
        }
    };
    given.into_iter().map(server).collect()
}

/// The session's live background tasks, from Claude Code's stream: `background_tasks_changed` (its
/// level signal) replaces the set, leaving out ambient watchers, and a `task_notification`
/// (completed, failed or stopped) takes one out at once. Bounded: a task past the cap is not
/// tracked, so it cannot be stopped here.
#[derive(Debug, Default)]
pub struct LiveTaskSet {
    tasks: IndexMap<String, LiveTask>,
}

impl LiveTaskSet {
    /// `m` is one message of Claude Code's stream.
    pub fn handle(&mut self, m: &Value) {
        if text_of(m.get("type")) != Some("system") {
            return;
        }
        match text_of(m.get("subtype")) {
            Some("background_tasks_changed") => {
                self.tasks.clear();
                for task in items_of(m.get("tasks")) {
                    if task.get("ambient") != Some(&Value::Bool(true)) {
                        self.add(task);
                    }
                }
            }
            Some("task_notification") => {
                if let Some(id) = text_of(m.get("task_id")) {
                    self.tasks.shift_remove(id);
                }
            }
            _ => {}
        }
    }

    pub fn has(&self, task_id: &str) -> bool {
        self.tasks.contains_key(task_id)
    }

    pub fn list(&self) -> Vec<LiveTask> {
        self.tasks.values().cloned().collect()
    }

    pub fn clear(&mut self) {
        self.tasks.clear();
    }

    fn add(&mut self, task: &Value) {
        // What `stopTask` takes back. Anything else is not tracked.
        let id = text_of(task.get("task_id")).filter(|id| regexp!("^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$").test(id));
        let Some(id) = id.filter(|id| self.has(id) || self.tasks.len() < MAX_TASKS) else {
            return;
        };
        let task = LiveTask {
            task_id: id.to_owned(),
            r#type: claude_label(task.get("task_type"), 40).unwrap_or_else(|| "task".to_owned()),
            description: claude_label(task.get("description"), MAX_DESCRIPTION),
        };
        self.tasks.insert(id.to_owned(), task);
    }
}

#[cfg(test)]
mod tests {
    use orrery_js::json::{parse, to_value};

    use super::*;
    use crate::testing::answer;

    #[test]
    fn reports_what_the_typescript_reports() {
        orrery_vectors::load("claude/live-controls.commands").check(|case| {
            let rows = parse(&case.input).unwrap();
            answer(Some(to_value(&live_commands(Some(&rows)))))
        });
        orrery_vectors::load("claude/live-controls.context").check(|case| {
            let usage = parse(&case.input).unwrap();
            answer(live_context_usage(Some(&usage)).map(|u| to_value(&u)))
        });
        orrery_vectors::load("claude/live-controls.servers").check(|case| {
            let input = parse(&case.input).unwrap();
            let given = input["given"].as_array().unwrap().iter().map(|n| n.as_str().unwrap());
            answer(Some(to_value(&live_mcp_servers(input.get("rows"), given))))
        });
        orrery_vectors::load("claude/live-controls.tasks").check(|case| {
            let messages = parse(&case.input).unwrap();
            let mut set = LiveTaskSet::default();
            let lists = messages.as_array().unwrap().iter().map(|m| {
                set.handle(m);
                to_value(&set.list())
            });
            answer(Some(lists.collect()))
        });
    }
}
