//! The human input port a plugin set: it lives in the plugin host. A question crosses as plain fields;
//! its owner and lifetime in this process (`live`) never do.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, Json, JsonObject, OrreryError, Promise, Result, json};
use orrery_js::json::{from_value, to_value};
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
    run_id: String,
    step_run_id: String,
    request_id: String,
    kind: HumanInputKind,
    question: String,
    options: Vec<GateOption>,
    permission_options: Option<Vec<Choice>>,
    elicitation: Option<ElicitationForm>,
    #[serde(default)]
    needs_person: bool,
    context: JsonObject,
    presentation: Option<Shown>,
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
    Ok(HumanInputQuery {
        run_id: asked.run_id,
        step_run_id: asked.step_run_id,
        request_id: asked.request_id,
        kind: asked.kind,
        question: asked.question,
        options: asked.options,
        permission_options: asked
            .permission_options
            .map(|choices| choices.into_iter().map(choice).collect()),
        elicitation: asked.elicitation,
        needs_person: asked.needs_person,
        context: asked.context,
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
        assert!(read_query(json!({ "question": "May it?" }), AbortSignal::never()).is_err());
    }
}
