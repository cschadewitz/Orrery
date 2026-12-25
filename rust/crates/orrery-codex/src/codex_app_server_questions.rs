//! Codex's questions and MCP servers' forms on the app-server route (#1170), put to a person as
//! an agent's form is on the ACP route (#1133, #1169) and on the Claude Agent SDK route (#1135):
//! Orrery's checked subset of what was asked (`elicitation_form`), in the live turn only, answered
//! only by a person. Orrery's permission policy, its rules and the judge never answer one.
//!
//! - **Codex's questions** (`item/tool/requestUserInput`, Codex's `request_user_input` tool): one
//!   form for all of a call's questions. A question with options is a choice, with a free-text
//!   box beside it when Codex offers "other"; a question without options is a text box. Nothing
//!   is required, so a person can skip a question. The answer goes back in Codex's own shape, as
//!   Codex's terminal UI writes it: the picked option's label, and typed text as an extra
//!   `user_note: <text>` answer. A question that asks for a secret is never shown (the answer
//!   would be written to the run's log): the whole call is answered with nothing. A decline, no
//!   answer, a turn that ended or a non-blocking question whose time ran out answers nothing
//!   (`answers: {}`), which Codex tells the model as the person not answering.
//! - **An MCP server's own form** (`mcpServer/elicitation/request`, mode `form`, not Codex's MCP
//!   tool-call ask): from a server Orrery configured for the session only, shown as Orrery's checked
//!   subset of the server's schema, prefixed with the server's name. Anything else (a URL, an
//!   OpenAI form, a form Orrery cannot show whole) is declined and nobody is asked.
//!
//! From packages/agents/src/codex-app-server-questions.ts.

use std::collections::HashSet;

use orrery_base::json;
use orrery_contracts::agents::{ElicitationAnswer, ElicitationForm};
use orrery_js::string::trim;
use orrery_model::elicitation::elicitation_form;
use serde_json::{Map, Value};

use crate::codex_app_server_asks::CODEX_MCP_TOOL_CALL_ASK;
use crate::json::{safe_integer, text};

/// The method Codex asks its questions with.
pub const CODEX_QUESTION_METHOD: &str = "item/tool/requestUserInput";

/// The session flag that offers Codex's `request_user_input` tool outside Plan mode, set only
/// where somebody can be asked. Without it, Codex 0.171.0 offers the tool in Plan mode only.
pub const CODEX_QUESTION_FLAGS: &[&str] = &["-c", "features.default_mode_request_user_input=true"];

/// How long a non-blocking question waits for its answer when Codex names no time: Codex's own
/// terminal UI answers one with nothing after a minute's grace and a minute's countdown.
pub const CODEX_QUESTION_DEFAULT_WAIT_MS: u64 = 120_000;

/// One of Codex's questions, as Orrery read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub is_other: bool,
    pub is_secret: bool,
    pub options: Option<Vec<CodexQuestionOption>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexQuestionOption {
    pub label: String,
    pub description: String,
}

impl CodexQuestion {
    /// What a person can pick from: nothing where the question takes typed text only.
    fn choices(&self) -> &[CodexQuestionOption] {
        self.options.as_deref().unwrap_or_default()
    }
}

/// What a question call is about, for matching it to the live turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexQuestionCall {
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
    pub questions: Vec<CodexQuestion>,
    /// How long Orrery waits for a person before it answers nothing; `None` waits for the turn.
    pub wait_ms: Option<u64>,
}

/// The call an `item/tool/requestUserInput` payload is, or what is wrong with it.
pub fn codex_question_call(params: &Value) -> Result<CodexQuestionCall, &'static str> {
    if !params.is_object() {
        return Err("params that are not an object");
    }
    let (Some(thread_id), Some(turn_id), Some(item_id)) =
        (text(params, "threadId"), text(params, "turnId"), text(params, "itemId"))
    else {
        return Err("a question without its thread, turn and item");
    };
    let Some(is_blocking) = params.get("isBlocking").and_then(Value::as_bool) else {
        return Err("a question without isBlocking");
    };
    let auto_resolution_ms = match params.get("autoResolutionMs") {
        None | Some(Value::Null) => None,
        value => match safe_integer(value).and_then(|ms| u64::try_from(ms).ok()) {
            Some(ms) => Some(ms),
            None => return Err("a question with an autoResolutionMs that is not a duration"),
        },
    };
    let Some(questions) = params.get("questions").and_then(Value::as_array) else {
        return Err("a question call without its questions");
    };
    Ok(CodexQuestionCall {
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        item_id: item_id.to_owned(),
        questions: questions.iter().map(read_question).collect::<Result<_, _>>()?,
        // `autoResolutionMs` is deprecated in favour of `isBlocking`: a blocking question waits for
        // its answer however long it takes; a non-blocking one for Codex's time, or Codex's default.
        wait_ms: (!is_blocking).then(|| auto_resolution_ms.unwrap_or(CODEX_QUESTION_DEFAULT_WAIT_MS)),
    })
}

fn read_question(value: &Value) -> Result<CodexQuestion, &'static str> {
    const UNREADABLE: &str = "a question Orrery cannot read";
    let words = |name| text(value, name).map(str::to_owned).ok_or(UNREADABLE);
    let flag = |name: &str| value.get(name).and_then(Value::as_bool).ok_or(UNREADABLE);
    let mut question = CodexQuestion {
        id: words("id")?,
        header: words("header")?,
        question: words("question")?,
        is_other: flag("isOther")?,
        is_secret: flag("isSecret")?,
        options: None,
    };
    question.options = match value.get("options") {
        None | Some(Value::Null) => None,
        Some(Value::Array(options)) => Some(options.iter().map(read_option).collect::<Result<_, _>>()?),
        Some(_) => return Err("a question whose options are not a list"),
    };
    Ok(question)
}

fn read_option(value: &Value) -> Result<CodexQuestionOption, &'static str> {
    match (text(value, "label"), text(value, "description")) {
        (Some(label), Some(description)) => Ok(CodexQuestionOption {
            label: label.to_owned(),
            description: description.to_owned(),
        }),
        _ => Err("a question option Orrery cannot read"),
    }
}

fn pick(i: usize) -> String {
    format!("question_{i}")
}

fn note(i: usize) -> String {
    format!("question_{i}_note")
}

/// The form a person answers for one question call, or why Orrery declines to show it. Fields are
/// keyed by the question's place, not Codex's id, so no id can collide with another's field.
pub fn codex_question_form(questions: &[CodexQuestion]) -> Result<ElicitationForm, String> {
    let message = match questions {
        [] => return Err("a question call with no questions".into()),
        [one] => &one.question,
        _ => "Codex asks the following questions.",
    };
    // The answer is keyed by Codex's id: two questions with one id could not both be answered.
    let ids: HashSet<&str> = questions.iter().map(|q| q.id.as_str()).collect();
    if ids.len() != questions.len() {
        return Err("two questions with one id".into());
    }
    if questions.iter().any(|q| q.is_secret) {
        return Err("a question that asks for a secret, which Orrery does not collect through a question".into());
    }
    let mut properties = Map::new();
    for (i, q) in questions.iter().enumerate() {
        let mut field = Map::new();
        field.insert("type".into(), json!("string"));
        if !q.header.is_empty() {
            field.insert("title".into(), json!(q.header));
        }
        // One question is the form's message; several each carry their own text.
        if questions.len() > 1 {
            field.insert("description".into(), json!(q.question));
        }
        if q.choices().is_empty() {
            if field.len() == 1 {
                field.insert("title".into(), json!("Answer"));
            }
            properties.insert(note(i), Value::Object(field));
            continue;
        }
        let choices = q.choices().iter().map(|option| {
            let mut choice = json!({"const": option.label, "title": option.label});
            if !option.description.is_empty() {
                choice["description"] = json!(option.description);
            }
            choice
        });
        field.insert("oneOf".into(), choices.collect());
        properties.insert(pick(i), Value::Object(field));
        if q.is_other {
            let other = json!({
                "type": "string",
                "title": "Other",
                "description": "Type your own answer, or add a note to the option you chose above (optional).",
            });
            properties.insert(note(i), other);
        }
    }
    checked_form(message, Some(&json!({"type": "object", "properties": properties})))
}

/// [`elicitation_form`], in the type a session puts to a person: the generated one, which says the
/// same.
fn checked_form(message: &str, requested_schema: Option<&Value>) -> Result<ElicitationForm, String> {
    let form = elicitation_form(message, requested_schema)?;
    orrery_js::json::from_value(orrery_js::json::to_value(&form)).map_err(|error| error.to_string())
}

/// Codex's response for a person's answer: the picked label and any typed text as
/// `user_note: <text>`, per question. No answer, or a decline, answers nothing. Built from Orrery's
/// own form only, so nothing the call carried is echoed back as an answer.
pub fn codex_question_response(questions: &[CodexQuestion], answer: Option<&ElicitationAnswer>) -> Value {
    let mut answers = Map::new();
    if let Some(ElicitationAnswer::Accept { content }) = answer {
        for (i, q) in questions.iter().enumerate() {
            let said = |field: &str| content.get(field).and_then(Value::as_str);
            let mut out = Vec::new();
            if let Some(picked) = said(&pick(i))
                && q.choices().iter().any(|option| option.label == picked)
            {
                out.push(picked.to_owned());
            }
            let typed = trim(said(&note(i)).unwrap_or_default());
            if !typed.is_empty() {
                out.push(format!("user_note: {typed}"));
            }
            if !out.is_empty() {
                answers.insert(q.id.clone(), json!({"answers": out}));
            }
        }
    }
    json!({"answers": answers})
}

/// Whether an `mcpServer/elicitation/request` is Codex's MCP tool-call ask (#1163), decided by
/// Orrery's policy.
pub fn is_codex_mcp_tool_call_ask(params: &Value) -> bool {
    let kind = params.get("_meta").and_then(|meta| text(meta, "codex_approval_kind"));
    kind == Some(CODEX_MCP_TOOL_CALL_ASK)
}

/// An MCP server's own form, as Orrery read it.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexMcpFormCall {
    pub thread_id: String,
    pub turn_id: String,
    pub server_name: String,
    pub form: ElicitationForm,
}

/// An MCP server's form Orrery declines, and whose it is as far as Codex said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexRefusedMcpForm {
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    pub refused: String,
}

/// An MCP server's own form from `mcpServer/elicitation/request`, or why Orrery declines it without
/// asking anybody: a server Orrery did not configure, no turn, a URL or any mode other than `form`,
/// or a form Orrery cannot show whole.
pub fn codex_mcp_form(params: &Value, mcp_servers: &HashSet<String>) -> Result<CodexMcpFormCall, CodexRefusedMcpForm> {
    let thread_id = text(params, "threadId");
    let turn_id = text(params, "turnId");
    let refused = |why: &str| CodexRefusedMcpForm {
        thread_id: thread_id.map(str::to_owned),
        turn_id: turn_id.map(str::to_owned),
        refused: why.to_owned(),
    };
    if !params.is_object() {
        return Err(refused("params that are not an object"));
    }
    let (Some(thread), Some(server)) = (thread_id.filter(|id| !id.is_empty()), text(params, "serverName")) else {
        return Err(refused("an MCP form without its thread and server"));
    };
    // Codex correlates an elicitation with a turn only when it can: one it could not is no turn's.
    let Some(turn) = turn_id.filter(|id| !id.is_empty()) else {
        return Err(refused("an MCP form outside a turn"));
    };
    if !mcp_servers.contains(server) {
        return Err(refused("an MCP form from a server Orrery did not configure"));
    }
    // A URL would send a person to a page a server names; an OpenAI form is not MCP's schema.
    if text(params, "mode") != Some("form") {
        return Err(refused("an MCP elicitation that is not a form"));
    }
    // Whose form it is, in Orrery's words, ahead of what the server wrote; checked as shown, so a
    // message that no longer fits whole with it is declined rather than cut.
    let message = format!("{server} asks: {}", text(params, "message").unwrap_or_default());
    let form = checked_form(&message, params.get("requestedSchema")).map_err(|why| refused(&why))?;
    Ok(CodexMcpFormCall {
        thread_id: thread.to_owned(),
        turn_id: turn.to_owned(),
        server_name: server.to_owned(),
        form,
    })
}

/// Codex's response to an MCP server's form: the person's checked answer, or a decline or cancel.
pub fn codex_mcp_form_response(answer: Option<&ElicitationAnswer>) -> Value {
    let (action, content) = match answer {
        None => ("cancel", Value::Null),
        Some(ElicitationAnswer::Decline) => ("decline", Value::Null),
        Some(ElicitationAnswer::Accept { content }) => ("accept", json!(content)),
    };
    json!({"action": action, "content": content, "_meta": null})
}

#[cfg(test)]
mod tests;
