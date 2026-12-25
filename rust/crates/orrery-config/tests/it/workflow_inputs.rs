//! `workflows.validateInputs`, against the TypeScript's answers (rust/vectors/config/workflow-inputs.rec.mjs).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_config::WorkflowInputsModel;
use orrery_config::workflow_inputs::WorkflowDefinitionResolver;
use orrery_core::workflow::parse_workflow;
use orrery_js::json as js;
use orrery_model::WorkflowDefinition;
use orrery_protocol::generated::workflow_inputs::{
    WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA, WORKFLOWS_VALIDATE_INPUTS_RESULT_SCHEMA,
};
use orrery_protocol::{WorkflowsValidateInputsParams, WorkflowsValidateInputsResult};
use orrery_testkit::local;
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;

/// What a resolver was asked for.
type Asked = Rc<RefCell<Vec<(String, Option<String>)>>>;

fn workflows() -> IndexMap<String, Arc<WorkflowDefinition>> {
    let read = |answer: &Answer| {
        let Answer::Output(text) = answer else {
            panic!("a workflow")
        };
        match js::parse(text).unwrap() {
            Json::String(yaml) => parse_workflow(&yaml, "<inline>"),
            _ => parse_workflow(text, "w.json"),
        }
    };
    let cases = load("config/workflow-inputs.workflows");
    let workflows = cases.cases().iter();
    workflows
        .map(|case| (case.name.clone(), Arc::new(read(&case.answer).unwrap())))
        .collect()
}

/// Resolves everything to one workflow, or refuses.
fn resolver(answer: Result<Arc<WorkflowDefinition>, (ErrorCode, String)>) -> (WorkflowDefinitionResolver, Asked) {
    let asked = Asked::default();
    let resolve: WorkflowDefinitionResolver = Rc::new({
        let asked = asked.clone();
        move |id, version| {
            asked.borrow_mut().push((id, version));
            let answer = answer
                .clone()
                .map_err(|(code, message)| OrreryError::new(code, message));
            Box::pin(async { answer })
        }
    });
    (resolve, asked)
}

#[test]
fn a_preflight_answers_what_typescript_answers() {
    let workflows = workflows();
    load("config/workflow-inputs.validate").check_values(|case| {
        let input = js::parse(&case.input).unwrap();
        let refused = input.get("refused").map(|refused| {
            let code = refused["code"].as_str().and_then(ErrorCode::known).unwrap();
            (code, refused["message"].as_str().unwrap().to_owned())
        });
        let workflow = workflows[input["workflow"].as_str().unwrap()].clone();
        let (resolve, asked) = resolver(refused.map_or(Ok(workflow), Err));
        let model = WorkflowInputsModel::new(resolve);
        let schema = &WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA;
        // The server reads the params with the schema; the TypeScript's model does it itself.
        let (told, answer) = match schema.read::<WorkflowsValidateInputsParams>(&input["params"]) {
            Err(refusal) => {
                let issues = refusal.issues.iter();
                let issues = issues.map(|issue| json!({ "path": issue.dotted(), "message": issue.message }));
                ("issues", Json::Array(issues.collect()))
            }
            Ok(params) => match local(model.validate_inputs(params)) {
                Ok(result) => ("result", js::to_value(&result)),
                Err(error) => ("error", json!({ "code": error.code(), "message": error.message() })),
            },
        };
        let asked = asked.borrow();
        let asked = asked.iter().map(|(id, version)| match version {
            Some(version) => json!([id, version]),
            None => json!([id]),
        });
        Answer::Output(js::stringify(&json!({ "asked": Json::from_iter(asked), told: answer })))
    });
}

/// The result has the version, the revision and the findings, and nothing that was resolved: a client has what
/// it sent, and a default may be sensitive.
#[test]
fn a_preflight_never_echoes_a_value() {
    let workflows = workflows();
    let ask = |workflow: &str, vars: Json| {
        let (resolve, _) = resolver(Ok(workflows[workflow].clone()));
        let model = WorkflowInputsModel::with_revision(resolve, Rc::new(|def| format!("revision of {}", def.id)));
        let params = WorkflowsValidateInputsParams {
            vars: js::from_value(vars).unwrap(),
            ..WorkflowsValidateInputsParams::new("typed".to_owned())
        };
        local(model.validate_inputs(params)).unwrap()
    };
    let refused = ask("typed", json!({ "count": 1, "apiKey": "sk-caller-secret" }));
    assert!(!refused.validation.ok);
    let accepted = ask("typed", json!({ "count": 1, "apiKey": "sk-default-secret" }));
    assert!(accepted.validation.ok);
    let nested = ask(
        "sensitive",
        json!({ "token": "canary-value-3", "login": { "canary-value": 1, "name": "canary-value-9" } }),
    );
    assert_eq!(nested.validation.errors.len(), 3);
    for result in [refused, accepted, nested] {
        assert!(result.revision.starts_with("revision of "));
        let shown = js::to_value(&result);
        let keys: Vec<&String> = shown.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["workflowId", "version", "revision", "validation"]);
        for text in [js::stringify(&shown), format!("{result:?}")] {
            assert!(!text.contains("secret") && !text.contains("canary"), "{text}");
        }
        let schema = &WORKFLOWS_VALIDATE_INPUTS_RESULT_SCHEMA;
        assert_eq!(schema.read::<WorkflowsValidateInputsResult>(&shown).unwrap(), result);
    }
}
