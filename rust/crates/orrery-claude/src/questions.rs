//! Claude's `AskUserQuestion` on a Claude Agent SDK session (#1135): the questions become the same form a
//! person answers on the ACP route (#1133), and the person's answer becomes the tool's `answers`, as
//! Claude Code's own question UI fills them in.
//!
//! The form is the one Claude's ACP adapter sends Orrery for the same tool: per question, a choice
//! (`question_<n>`, a list for a multi-select question) and an optional free-text box beside it
//! (`question_<n>_custom`), nothing required, so a person can skip a question. It is checked by
//! [`elicitation_form`], like every agent question, and declined if it is beyond what Orrery shows. An
//! option's `preview` is not shown: the form has no place for it.
//!
//! The answer is folded the way that adapter folds it. A single-select question is answered by the pick,
//! with the typed text as the pick's note (Claude's `annotations[question].notes`), or by the typed text
//! alone when nothing was picked. A multi-select question's picks and typed text together are its
//! answer, comma-joined in Claude Code's own quoting. A decline answers nothing, which Claude tells the
//! model as the person not answering.

use orrery_base::{JsonObject, json};
use orrery_contracts::agents::{ElicitationAnswer, ElicitationForm};
use orrery_js::json::stringify;
use orrery_js::string;
use orrery_model::elicitation::elicitation_form;
use serde_json::Value;

use crate::js::{js_string, object_of, text_of};

/// The tool Claude asks the person with.
pub const CLAUDE_ASK_USER_QUESTION: &str = "AskUserQuestion";

/// One question of a call, which its answer is folded against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    pub header: Option<String>,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: Option<String>,
}

/// The tool input's questions, or `None` when it has none Orrery can show.
fn questions_of(input: &Value) -> Option<Vec<Question>> {
    let mut questions: Vec<Question> = Vec::new();
    for asked in object_of(Some(input))?.get("questions")?.as_array()? {
        // A malformed question refuses the whole form: an answer without it is not what was asked.
        let asked = object_of(Some(asked))?;
        let question = text_of(asked.get("question"))?.to_owned();
        let options = asked.get("options")?.as_array().filter(|options| !options.is_empty())?;
        let options = options
            .iter()
            .map(|option| {
                let option = object_of(Some(option))?;
                Some(QuestionOption {
                    label: text_of(option.get("label"))?.to_owned(),
                    description: text_of(option.get("description")).map(str::to_owned),
                })
            })
            .collect::<Option<_>>()?;
        // The answer is keyed by question text: two questions with one text could not both be answered.
        if questions.iter().any(|other| other.question == question) {
            return None;
        }
        questions.push(Question {
            question,
            header: text_of(asked.get("header"))
                .filter(|header| !header.is_empty())
                .map(str::to_owned),
            multi_select: asked.get("multiSelect") == Some(&Value::Bool(true)),
            options,
        });
    }
    (!questions.is_empty()).then_some(questions)
}

fn pick(at: usize) -> String {
    format!("question_{at}")
}

fn custom(at: usize) -> String {
    format!("question_{at}_custom")
}

/// The form a person answers for one `AskUserQuestion` call and the questions the answer is folded
/// against, or why Orrery declines to show it.
pub fn ask_user_question_form(input: &Value) -> Result<(ElicitationForm, Vec<Question>), String> {
    let Some(questions) = questions_of(input) else {
        return Err("the question has no options Orrery can show".to_owned());
    };
    let mut properties = JsonObject::new();
    for (at, question) in questions.iter().enumerate() {
        let options: Vec<Value> = question
            .options
            .iter()
            .map(|option| {
                let mut shown = json!({ "const": option.label, "title": option.label });
                if let Some(description) = option.description.as_ref().filter(|text| !text.is_empty()) {
                    shown["description"] = json!(description);
                }
                shown
            })
            .collect();
        let mut field = json!({ "type": if question.multi_select { "array" } else { "string" } });
        if let Some(header) = &question.header {
            field["title"] = json!(header);
        }
        // One question is the form's message; several each carry their own text.
        if questions.len() > 1 {
            field["description"] = json!(question.question);
        }
        if question.multi_select {
            field["items"] = json!({ "anyOf": options });
        } else {
            field["oneOf"] = json!(options);
        }
        properties.insert(pick(at), field);
        let about = if question.multi_select {
            "Type your own answer to add to your selection above (optional)."
        } else {
            "Type your own answer, or add a note to the option you chose above (optional)."
        };
        properties.insert(
            custom(at),
            json!({ "type": "string", "title": "Other", "description": about }),
        );
    }
    let message = match questions.as_slice() {
        [only] => &only.question,
        _ => "Please answer the following questions.",
    };
    let form = elicitation_form(message, Some(&json!({ "type": "object", "properties": properties })))?;
    Ok((form, questions))
}

/// A multi-select answer as Claude Code writes it: comma-joined, an item with ", " or `"` quoted.
fn join_multi_select(items: &[String]) -> String {
    let quoted: Vec<String> = items
        .iter()
        .map(|item| {
            if item.contains(", ") || item.contains('"') {
                stringify(item)
            } else {
                item.clone()
            }
        })
        .collect();
    quoted.join(", ")
}

/// The tool input with the person's answer in it. `answers` and `annotations` are always replaced by what
/// the person gave (nothing, for a decline): whatever the call itself carried in them is dropped, so the
/// model never reads an answer the person did not give.
pub fn answered_ask_user_question(
    mut input: JsonObject,
    questions: &[Question],
    answer: &ElicitationAnswer,
) -> JsonObject {
    input.shift_remove("answers");
    input.shift_remove("annotations");
    let mut answers = JsonObject::new();
    let mut annotations = JsonObject::new();
    if let ElicitationAnswer::Accept { content } = answer {
        for (at, question) in questions.iter().enumerate() {
            let typed = content
                .get(&custom(at))
                .and_then(Value::as_str)
                .map_or("", string::trim);
            let mut picks: Vec<String> = match content.get(&pick(at)) {
                Some(Value::Array(items)) => items.iter().map(|item| js_string(Some(item))).collect(),
                Some(value) => vec![js_string(Some(value))],
                None => Vec::new(),
            };
            picks.retain(|item| !item.is_empty());
            let key = question.question.clone();
            if question.multi_select {
                if !typed.is_empty() {
                    picks.push(typed.to_owned());
                }
                let joined = join_multi_select(&picks);
                if !joined.is_empty() {
                    answers.insert(key, json!(joined));
                }
                continue;
            }
            let picked = picks.join(", ");
            if picked.is_empty() {
                if !typed.is_empty() {
                    answers.insert(key, json!(typed));
                }
                continue;
            }
            if !typed.is_empty() {
                annotations.insert(key.clone(), json!({ "notes": typed }));
            }
            answers.insert(key, json!(picked));
        }
    }
    input.insert("answers".to_owned(), Value::Object(answers));
    if !annotations.is_empty() {
        input.insert("annotations".to_owned(), Value::Object(annotations));
    }
    input
}
