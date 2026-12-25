//! What a `custom:jev-eval` step does, against what the TypeScript does with the same node, inputs and
//! answer (rust/vectors/triggers/jev.rec.mjs).

use std::cell::RefCell;

use super::*;
use crate::testing::step::{TestStep, artifact};
use orrery_vectors::Answer;
use serde::Deserialize;

#[derive(Deserialize)]
struct Step {
    node: Json,
    resolved: Json,
    answer: Given,
    options: Json,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Given {
    body: Json,
    provider: Option<Json>,
    orrery: Option<(String, String, Json)>,
    error: Option<String>,
    hangs: bool,
    cancel: bool,
}

/// Answers one request as the case says, and keeps it.
struct Scripted {
    given: Given,
    step: Rc<TestStep>,
    asked: RefCell<Vec<Json>>,
}

#[async_trait(?Send)]
impl JevProvider for Scripted {
    async fn evaluate(&self, request: &JevRequest, signal: &AbortSignal) -> Result<Json> {
        self.asked.borrow_mut().push(to_value(request));
        let given = self.given.clone();
        if given.cancel {
            self.step.cancel.abort(OrreryError::plain("run cancelled"));
        }
        if given.cancel || given.hangs {
            return Err(signal.wait().await.to_error());
        }
        if let Some(error) = given.provider {
            let message = error["message"].as_str().unwrap();
            let status = error["status"].as_u64().map(|status| status as u16);
            return Err(JevProviderError::new(message, error["retryable"] == true, status).into());
        }
        if let Some(message) = given.error {
            return Err(OrreryError::plain(message));
        }
        match given.orrery {
            Some(error) => Err(orrery_error(error)),
            None => Ok(given.body),
        }
    }
}

fn orrery_error((code, message, details): (String, String, Json)) -> OrreryError {
    OrreryError::new(code.as_str(), message).with_details(details)
}

fn resolved(given: &Json) -> Result<Vec<Option<ResolvedArtifact>>> {
    if let Some(error) = given.get("orrery") {
        return Err(orrery_error(orrery_js::json::from_value(error.clone()).unwrap()));
    }
    let read = |given: &Json| {
        let text = |name: &str| given[name].as_str();
        Some(artifact(text("id")?, text("name")?, text("kind")?, text("content")?))
    };
    Ok(given.as_array().unwrap().iter().map(read).collect())
}

fn outcome(outcome: StepOutcome) -> Json {
    match outcome {
        StepOutcome::Completed { result } => json!({ "kind": "completed", "result": to_value(&result) }),
        StepOutcome::Failed {
            error,
            retryable,
            effect,
        } => {
            let mut said = json!({ "code": error.code, "message": error.message });
            if let Some(details) = error.details {
                said["details"] = Json::Object(details);
            }
            let mut outcome = json!({ "kind": "failed", "error": said, "retryable": retryable });
            if let Some(effect) = effect {
                outcome["effect"] = match effect {
                    StepEffect::None => "none",
                    StepEffect::Repeatable => "repeatable",
                }
                .into();
            }
            outcome
        }
        StepOutcome::Paused { .. } => unreachable!("an evaluation never pauses"),
    }
}

async fn run(case: Step) -> Json {
    let Step {
        node,
        resolved: inputs,
        answer: given,
        options,
    } = case;
    let step = TestStep::new("jev", node, move || resolved(&inputs)).await;
    let provider = Rc::new(Scripted {
        given,
        step: step.clone(),
        asked: RefCell::default(),
    });
    let option = |name: &str| options[name].as_str().map(str::to_owned);
    let env: HashMap<String, String> = orrery_js::json::from_value(options["env"].clone()).unwrap_or_default();
    let executor = JevEvalExecutor::new(JevEvalOptions {
        provider: (options["ownProvider"] != false).then(|| provider.clone() as Rc<dyn JevProvider>),
        model: option("model"),
        env: Some(env),
        ..JevEvalOptions::default()
    });
    let result = executor.execute(step.clone()).await;
    let recorded = step.recorded.take().into_iter().map(|recorded| {
        json!({
            "kind": recorded.spec.kind, "name": recorded.spec.name, "path": recorded.spec.path,
            "content": recorded.content, "parents": recorded.parents,
        })
    });
    let logs = step.lines.take().into_iter();
    let logs = logs.map(|line| json!([format!("{:?}", line.level).to_lowercase(), line.message, line.fields]));
    let mut out = json!({
        "asked": provider.asked.take(),
        "recorded": recorded.collect::<Vec<_>>(),
        "logs": logs.collect::<Vec<_>>(),
    });
    match result {
        Ok(result) => out["outcome"] = outcome(result),
        Err(error) => out["thrown"] = error.message().into(),
    }
    out
}

#[test]
fn does_what_the_typescript_does_with_the_same_node_inputs_and_answer() {
    orrery_vectors::load("triggers/jev.step").check(|case| {
        let answer = orrery_testkit::local(run(case.input()));
        Answer::Output(stringify(&answer))
    });
}

#[test]
fn says_what_is_wrong_with_a_node_as_the_typescript_does() {
    let executor = JevEvalExecutor::new(JevEvalOptions::default());
    orrery_vectors::load("triggers/jev.validate").check(|case| {
        let node: NodeDef = case.input();
        let errors = executor.validate(&node).unwrap().errors.into_iter();
        let errors: Vec<_> = errors
            .map(|e| json!({ "path": e.path, "message": e.message }))
            .collect();
        Answer::Output(stringify(&match errors.is_empty() {
            true => json!({}),
            false => json!({ "errors": errors }),
        }))
    });
}
