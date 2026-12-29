//! The human input port a plugin set: it lives in the plugin host. A question crosses as plain fields;
//! its owner and lifetime in this process (`live`) never do.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, Json, JsonObject, OrreryError, Promise, Result, json};
use orrery_js::json::{from_value, to_value};
use orrery_model::run::to_gate_option;
use orrery_run::human_input::{
    HumanAnswer, HumanInputKind, HumanInputPending, HumanInputPort, HumanInputPresentation, HumanInputQuery,
    PermissionChoice, human_input_cancelled,
};
use orrery_run::model::{ElicitationForm, GateOption};
use serde::Deserialize;

use super::client::PluginHost;
use super::registered::RegisteredHumanInput;

/// The questions the plugin's port has not answered yet, by the number of the call that asked them.
type Open = Rc<RefCell<HashMap<u64, Rc<HumanInputQuery>>>>;

pub struct PluginHumanInput {
    host: PluginHost,
    registered: RegisteredHumanInput,
    open: Open,
}

impl PluginHumanInput {
    #[expect(clippy::new_ret_no_self, reason = "whoever sets it needs a `HumanInputPort`")]
    pub fn new(host: &PluginHost, registered: RegisteredHumanInput) -> Rc<dyn HumanInputPort> {
        let open = Open::default();
        on_note(host, "query.note", &open, |query, note| {
            if let Some(on_note) = &query.on_note {
                on_note(note);
            }
        });
        on_note(host, "query.answerNote", &open, |query, note| {
            query.answer_note.replace(Some(note.to_owned()));
        });
        Rc::new(PluginHumanInput {
            host: host.clone(),
            registered,
            open,
        })
    }
}

/// Hand each note of the port to the question it belongs to, while that is open.
fn on_note(host: &PluginHost, method: &'static str, open: &Open, deliver: fn(&HumanInputQuery, &str)) {
    let open = open.clone();
    host.on_notify(
        method,
        Rc::new(move |params| {
            let call = params.get("call").and_then(Json::as_u64);
            let query = call.and_then(|call| open.borrow().get(&call).cloned());
            if let (Some(query), Some(note)) = (query, params.get("note").and_then(Json::as_str)) {
                deliver(&query, note);
            }
        }),
    );
}

impl HumanInputPort for PluginHumanInput {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        let signal = query.signal.clone();
        // A call does not pass on an abort from before it.
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Ok(Promise::resolved(Err(human_input_cancelled(signal.as_ref()))));
        }
        let params = asked(&query);
        let (call, answer) = self.host.call_numbered("humanInput.ask", params, signal.as_ref());
        self.open.borrow_mut().insert(call, query.clone());
        let open = self.open.clone();
        Ok(Promise::spawn(async move {
            let answer = answer.await;
            open.borrow_mut().remove(&call);
            match answer {
                Ok(None | Some(Json::Null)) => Ok(None),
                Ok(Some(Json::String(answer))) => Ok(Some(answer)),
                Ok(Some(_)) => Err(OrreryError::new(
                    ErrorCode::Internal,
                    "the plugin's human input port answered with something else than a text",
                )),
                Err(error) if error.is(ErrorCode::HumanInputPending) => Err(error.attach(HumanInputPending {
                    request_id: query.request_id.clone(),
                    step_run_id: query.step_run_id.clone(),
                    question: query.question.clone(),
                })),
                Err(error) => Err(error),
            }
        }))
    }

    /// An error of the plugin's function is a no: the engine then records the answer itself.
    fn records_answer(&self, query: &HumanInputQuery) -> bool {
        let asked = || self.host.call_sync("humanInput.recordsAnswer", asked(query));
        self.registered.records_answer && matches!(asked(), Ok(Some(Json::Bool(true))))
    }
}

/// What the host is told of a question.
fn asked(query: &HumanInputQuery) -> Json {
    json!({ "query": write_query(query), "takesNote": query.on_note.is_some() })
}

fn write_query(query: &HumanInputQuery) -> Json {
    let mut written = json!({
        "runId": query.run_id,
        "stepRunId": query.step_run_id,
        "requestId": query.request_id,
        "kind": to_value(&query.kind),
        "question": query.question,
        "options": to_value(&query.options),
        "context": query.context,
    });
    without_empty_ids(written.as_object_mut());
    if let Some(choices) = &query.permission_options {
        let choices = choices.iter();
        written["permissionOptions"] = choices
            .map(|choice| json!({ "optionId": choice.option_id, "kind": choice.kind }))
            .collect();
    }
    if let Some(form) = &query.elicitation {
        written["elicitation"] = to_value(form);
    }
    if query.needs_person {
        written["needsPerson"] = json!(true);
    }
    if let Some(shown) = &*query.presentation.borrow() {
        written["presentation"] = json!({
            "question": shown.question, "options": to_value(&shown.options), "context": shown.context,
        });
    }
    written
}

/// Leave out the ids that a plugin did not give with its question, which are empty here.
fn without_empty_ids(fields: Option<&mut JsonObject>) {
    if let Some(fields) = fields {
        fields.retain(|name, value| !matches!(&**name, "runId" | "stepRunId" | "requestId") || *value != "");
    }
}

/// What a question of a plugin's step fails with. The one of a port that parks the run names the ids of the
/// question, as far as it has them.
pub(super) fn unanswered(error: &OrreryError) -> OrreryError {
    error.rewritten(&str::to_owned, &|details| {
        let mut details = details.clone();
        without_empty_ids(Some(&mut details));
        details
    })
}

/// Nothing looks at what a plugin asks with, and a plugin without types gives what it thinks of: only the
/// question has to be there.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
    run_id: Option<String>,
    step_run_id: Option<String>,
    request_id: Option<String>,
    kind: Option<Json>,
    question: String,
    options: Option<Vec<Offered>>,
    permission_options: Option<Vec<Choice>>,
    elicitation: Option<ElicitationForm>,
    #[serde(default)]
    needs_person: bool,
    context: Option<JsonObject>,
    presentation: Option<Shown>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Offered {
    Whole(GateOption),
    Unlabelled {
        id: String,
        consequence: Option<String>,
        destructive: Option<bool>,
    },
    Word(String),
}

impl From<Offered> for GateOption {
    fn from(offered: Offered) -> Self {
        match offered {
            Offered::Whole(option) => option,
            Offered::Unlabelled {
                id,
                consequence,
                destructive,
            } => GateOption {
                consequence,
                destructive,
                ..to_gate_option(&id)
            },
            Offered::Word(word) => to_gate_option(&word),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Choice {
    option_id: String,
    kind: String,
}

#[derive(Deserialize)]
struct Shown {
    question: String,
    options: Vec<GateOption>,
    context: JsonObject,
}

/// A question that a plugin asks through its step's port.
pub(super) fn read_query(query: Json, signal: AbortSignal) -> Result<HumanInputQuery, serde_json::Error> {
    let asked: Asked = from_value(query)?;
    let choice = |Choice { option_id, kind }| PermissionChoice { option_id, kind };
    // Every port asks only whether it is a permission.
    let kind = asked.kind.and_then(|kind| from_value(kind).ok());
    Ok(HumanInputQuery {
        run_id: asked.run_id.unwrap_or_default(),
        step_run_id: asked.step_run_id.unwrap_or_default(),
        request_id: asked.request_id.unwrap_or_default(),
        kind: kind.unwrap_or(HumanInputKind::Question),
        question: asked.question,
        options: asked.options.into_iter().flatten().map(GateOption::from).collect(),
        permission_options: asked
            .permission_options
            .map(|choices| choices.into_iter().map(choice).collect()),
        elicitation: asked.elicitation,
        needs_person: asked.needs_person,
        context: asked.context.unwrap_or_default(),
        presentation: RefCell::new(asked.presentation.map(|shown| HumanInputPresentation {
            question: shown.question,
            options: shown.options,
            context: shown.context,
        })),
        signal: Some(signal),
        answer_note: RefCell::default(),
        live: RefCell::default(),
        on_note: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_crosses_with_every_field_a_port_may_read() {
        let whole = json!({
            "runId": "run_1", "stepRunId": "step_1", "requestId": "hin_1", "kind": "permission",
            "question": "May it?", "options": [{ "id": "allow", "label": "Allow once" }],
            "permissionOptions": [{ "optionId": "allow", "kind": "allow_once" }],
            "elicitation": { "message": "Which?", "fields": [] },
            "needsPerson": true,
            "context": { "tool": "Bash" },
            "presentation": { "question": "May it?", "options": [], "context": {} },
        });
        let query = read_query(whole.clone(), AbortSignal::never()).unwrap();
        assert_eq!(write_query(&query), whole);
        let mut short = whole;
        for optional in ["permissionOptions", "elicitation", "needsPerson", "presentation"] {
            short.as_object_mut().unwrap().shift_remove(optional);
        }
        let query = read_query(short.clone(), AbortSignal::never()).unwrap();
        assert_eq!(write_query(&query), short);
    }

    #[test]
    fn a_question_needs_nothing_but_its_text() {
        let read = |query| read_query(query, AbortSignal::never()).map(|query| write_query(&query));
        assert_eq!(
            read(json!({ "question": "Whose?" })).unwrap(),
            json!({ "kind": "question", "question": "Whose?", "options": [], "context": {} })
        );
        let loose = json!({
            "stepRunId": "step_1", "kind": "choice", "question": "Whose?",
            "options": ["mine", { "id": "yours", "destructive": false }, { "id": "its", "label": "Its", "destructive": true }],
        });
        assert_eq!(
            read(loose).unwrap(),
            json!({
                "stepRunId": "step_1", "kind": "question", "question": "Whose?", "context": {},
                "options": [
                    { "id": "mine", "label": "mine" }, { "id": "yours", "label": "yours", "destructive": false },
                    { "id": "its", "label": "Its", "destructive": true },
                ],
            })
        );
        assert!(read(json!({ "options": [] })).is_err());
        // A permission stays one: no port answers it for a person.
        let permission = read_query(
            json!({ "question": "May it?", "kind": "permission" }),
            AbortSignal::never(),
        );
        assert!(permission.unwrap().held_by_agent_turn());
    }
}
