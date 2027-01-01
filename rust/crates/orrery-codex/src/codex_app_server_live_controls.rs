//! What a running Codex app-server session reports about itself, for its live controls (#1181,
//! `orrery_contracts::agents::live_controls`): Codex's answers to `model/list`,
//! `mcpServerStatus/list`, `hooks/list` and, from its experimental API,
//! `thread/backgroundTerminals/list` (#1652), cleaned into Orrery's shapes.
//!
//! Codex's text is untrusted. Names and descriptions are cleaned and cut (`codex_label`), counts
//! are bounded, a row without a usable id is left out, and error text Codex or a server gave is
//! never kept. Only Orrery's own MCP servers are reported: a server Orrery did not configure is the
//! session's fence (`codex_app_server_mcp`), never a row here.

use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::{LiveHook, LiveMcpServer, LiveMcpServerState, LiveModelChoice, LiveTask};
use orrery_js::string;
use serde_json::Value;

const MAX_MODELS: usize = 100;
const MAX_EFFORTS: usize = 16;
const MAX_HOOKS: usize = 32;
const MAX_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 200;

/// A model id Orrery sends back to Codex in `turn/start`. Anything else is not offered.
fn is_model_id(id: &str) -> bool {
    id.len() <= 128
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

fn is_effort(effort: &str) -> bool {
    effort.len() <= 32
        && effort.starts_with(|c: char| c.is_ascii_lowercase())
        && effort
            .bytes()
            .all(|b| b.is_ascii_lowercase() || matches!(b, b'_' | b'-'))
}

/// A terminal's id, which Orrery sends back to stop it: Codex parses it as a 32-bit number.
fn is_terminal_id(id: &str) -> bool {
    (1..=10).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

fn is_hook_word(word: &str) -> bool {
    word.len() <= 64
        && word.starts_with(|c: char| c.is_ascii_alphabetic())
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Codex text cleaned of control and direction characters, trimmed and cut to `max`; `None` when
/// empty, or not text.
pub fn codex_label(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value?.as_str()?;
    let clean = text.replace(
        |c: char| {
            matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        },
        " ",
    );
    let clean = string::trim(&clean);
    if clean.is_empty() {
        return None;
    }
    if string::len(clean) <= max {
        return Some(clean.to_owned());
    }
    let end = isize::try_from(max).unwrap_or(isize::MAX) - 1;
    Some(string::slice(clean, 0, Some(end)) + "\u{2026}")
}

/// One model of Codex's `model/list`, as Orrery reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexListedModel {
    pub model: String,
    pub display_name: String,
    pub description: String,
    pub hidden: bool,
    pub efforts: Vec<String>,
    /// The effort Codex runs the model on when none is asked for.
    pub default_effort: Option<String>,
}

/// `answer.data`, or nothing for an answer without a list.
fn rows(answer: &Value) -> &[Value] {
    answer
        .as_object()
        .and_then(|answer| answer.get("data")?.as_array())
        .map_or(&[], Vec::as_slice)
}

/// Codex's `model/list` answer, cleaned; bad and duplicate rows left out.
pub fn codex_listed_models(answer: &Value) -> Vec<CodexListedModel> {
    let mut models: Vec<CodexListedModel> = Vec::new();
    for row in rows(answer).iter().take(MAX_MODELS).filter_map(Value::as_object) {
        let text = |key: &str| row.get(key).and_then(Value::as_str);
        let Some(model) = text("model").filter(|model| is_model_id(model)) else {
            continue;
        };
        if models.iter().any(|seen| seen.model == model) {
            continue;
        }
        let mut efforts: Vec<String> = Vec::new();
        for effort in row
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|effort| effort.as_object()?.get("reasoningEffort")?.as_str())
            .filter(|effort| is_effort(effort))
        {
            if !efforts.iter().any(|seen| seen == effort) {
                efforts.push(effort.to_owned());
            }
        }
        efforts.truncate(MAX_EFFORTS);
        models.push(CodexListedModel {
            model: model.to_owned(),
            display_name: codex_label(row.get("displayName"), MAX_NAME).unwrap_or_else(|| model.to_owned()),
            description: codex_label(row.get("description"), MAX_DESCRIPTION).unwrap_or_default(),
            hidden: row.get("hidden") == Some(&Value::Bool(true)),
            default_effort: text("defaultReasoningEffort")
                .filter(|default| efforts.iter().any(|effort| effort == default))
                .map(str::to_owned),
            efforts,
        });
    }
    models
}

/// The models a person may switch to: the ones Codex does not hide, and the current one.
pub fn codex_visible_models(models: &[CodexListedModel], current: Option<&str>) -> Vec<CodexListedModel> {
    models
        .iter()
        .filter(|model| !model.hidden || Some(model.model.as_str()) == current)
        .cloned()
        .collect()
}

pub fn codex_live_model_choices(models: &[CodexListedModel]) -> Vec<LiveModelChoice> {
    models
        .iter()
        .map(|model| LiveModelChoice {
            value: model.model.clone(),
            name: model.display_name.clone(),
            description: Some(model.description.clone()).filter(|text| !text.is_empty()),
        })
        .collect()
}

fn mcp_state(runtime_status: Option<&str>) -> LiveMcpServerState {
    match runtime_status {
        Some("connected") => LiveMcpServerState::Connected,
        Some("failed" | "cancelled") => LiveMcpServerState::Failed,
        Some("authenticationRequired") => LiveMcpServerState::NeedsAuth,
        Some("disabled") => LiveMcpServerState::Disabled,
        // `notStarted`, `starting`, and any Orrery does not know.
        _ => LiveMcpServerState::Pending,
    }
}

/// One page of `mcpServerStatus/list`, Orrery's servers only (`own`). A row for any other name is
/// left out here: the session's own check refuses it.
pub fn codex_live_mcp_servers(answer: &Value, own: &[String]) -> Vec<LiveMcpServer> {
    rows(answer)
        .iter()
        .filter_map(|row| {
            let row = row.as_object()?;
            let name = row.get("name")?.as_str()?;
            own.iter().find(|own| *own == name)?;
            let status = mcp_state(row.get("runtimeStatus").and_then(Value::as_str));
            let tools = match (status, row.get("tools")) {
                (LiveMcpServerState::Connected, Some(Value::Object(tools))) => Some(tools.len().min(10_000) as i64),
                _ => None,
            };
            Some(LiveMcpServer {
                name: name.to_owned(),
                status,
                tools,
            })
        })
        .collect()
}

/// Codex's `hooks/list` answer: each hook's event, source and whether it is on. Bad rows left out.
pub fn codex_live_hooks(answer: &Value) -> Vec<LiveHook> {
    rows(answer)
        .iter()
        .filter_map(|entry| entry.as_object()?.get("hooks")?.as_array())
        .flatten()
        .filter_map(|hook| {
            let hook = hook.as_object()?;
            let word = |key: &str| hook.get(key)?.as_str().filter(|word| is_hook_word(word));
            Some(LiveHook {
                event: word("eventName")?.to_owned(),
                source: word("source")?.to_owned(),
                enabled: hook.get("enabled")?.as_bool()?,
            })
        })
        .take(MAX_HOOKS)
        .collect()
}

/// One page of `thread/backgroundTerminals/list` (#1652): each command still running in a terminal of
/// the thread, by the id that stops it. The command is a label, cleaned, cut, and with the session's
/// secrets taken out by `hide`; its output is never asked for. A row without a usable id fails the
/// whole list: leaving it out would say that a command that may be running is not.
pub fn codex_live_terminals(answer: &Value, hide: impl Fn(&str) -> String) -> Result<Vec<LiveTask>> {
    let Some(rows) = answer.get("data").and_then(Value::as_array) else {
        return Err(OrreryError::plain("Codex's list of background terminals is not one"));
    };
    rows.iter()
        .map(|row| {
            let id = row.get("processId").and_then(Value::as_str);
            let Some(id) = id.filter(|id| is_terminal_id(id)) else {
                return Err(OrreryError::plain(
                    "Codex's list of background terminals has a row without a usable id",
                ));
            };
            let command = row.get("command").and_then(Value::as_str);
            Ok(LiveTask {
                task_id: id.to_owned(),
                r#type: "terminal".to_owned(),
                description: command.and_then(|command| codex_label(Some(&hide(command).into()), MAX_DESCRIPTION)),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use orrery_base::json;
    use orrery_vectors::Answer;
    use serde_json::Map;

    use super::*;

    #[test]
    fn cleans_text_as_the_typescript_does() {
        orrery_vectors::load("codex/live-controls.label").check(|case| {
            let input: Value = case.input();
            let max = input["max"].as_u64().expect("a number") as usize;
            match codex_label(input.get("value"), max) {
                // JavaScript's own writer: a cut can leave half a pair.
                Some(label) => Answer::Output(orrery_js::json::stringify(&label)),
                None => Answer::undefined(),
            }
        });
    }

    #[test]
    fn lists_models_as_the_typescript_does() {
        orrery_vectors::load("codex/live-controls.models").check(|case| {
            let models = codex_listed_models(&case.input::<Value>());
            let shown = |models: &[CodexListedModel]| -> Vec<Value> {
                models
                    .iter()
                    .map(|m| {
                        let mut row = Map::new();
                        row.insert("model".to_owned(), json!(m.model));
                        row.insert("displayName".to_owned(), json!(m.display_name));
                        row.insert("description".to_owned(), json!(m.description));
                        row.insert("hidden".to_owned(), json!(m.hidden));
                        row.insert("efforts".to_owned(), json!(m.efforts));
                        if let Some(effort) = &m.default_effort {
                            row.insert("defaultEffort".to_owned(), json!(effort));
                        }
                        Value::Object(row)
                    })
                    .collect()
            };
            let visible = codex_visible_models(&models, Some("hidden-1"));
            Answer::json(&json!({
                "models": shown(&models),
                "visible": shown(&visible),
                "choices": codex_live_model_choices(&visible),
            }))
        });
    }

    #[test]
    fn lists_servers_and_hooks_as_the_typescript_does() {
        orrery_vectors::load("codex/live-controls.servers").check(|case| {
            let own = ["files".to_owned(), "hub".to_owned()];
            Answer::json(&codex_live_mcp_servers(&case.input::<Value>(), &own))
        });
        orrery_vectors::load("codex/live-controls.hooks")
            .check(|case| Answer::json(&codex_live_hooks(&case.input::<Value>())));
    }

    #[test]
    fn lists_terminals_as_the_typescript_does() {
        orrery_vectors::load("codex/live-controls.terminals").check(|case| {
            let hide = |text: &str| text.replace("s3cret", "\u{0}[hidden]");
            match codex_live_terminals(&case.input::<Value>(), hide) {
                Ok(tasks) => Answer::Output(orrery_js::json::stringify(&tasks)),
                Err(error) => Answer::error(None, error.message(), None),
            }
        });
    }
}
