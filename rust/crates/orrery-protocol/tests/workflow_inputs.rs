//! The wire shapes of typed launch inputs, against TypeScript's answers
//! (rust/vectors/protocol/workflow-inputs.rec.mjs).

use orrery_js::json as js;
use orrery_model::{WORKFLOW_INPUT_SCHEMA_SCHEMA, WorkflowInputSchema};
use orrery_protocol::generated::workflow_inputs::{
    VALIDATION_RESULT_SCHEMA, WORKFLOW_INPUT_DECLARATION_VIEW_SCHEMA, WORKFLOW_INPUT_SCHEMA_VIEW_SCHEMA,
    WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA, WORKFLOWS_VALIDATE_INPUTS_RESULT_SCHEMA,
};
use orrery_protocol::generated::workflows::WORKFLOW_VIEW_SCHEMA;
use orrery_protocol::{
    ValidationResultView, WORKFLOWS_VALIDATE_INPUTS_METHOD, WorkflowInputDeclarationView, WorkflowInputSchemaView,
    WorkflowView, WorkflowsValidateInputsParams, WorkflowsValidateInputsResult,
};
use orrery_schema::{Schema, ZodError};
use orrery_vectors::{Answer, load};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// What the schema makes of a value, by way of the type the daemon holds it in.
fn through<T: DeserializeOwned + Serialize>(schema: &Schema, value: &Value) -> Result<Value, ZodError> {
    let read: T = schema.read(value)?;
    let written = js::to_value(&read);
    // The type loses nothing that the schema keeps.
    assert_eq!(written, schema.safe_parse(value)?);
    Ok(written)
}

fn read(schema: &str, value: &Value) -> Value {
    let read = match schema {
        "params" => through::<WorkflowsValidateInputsParams>(&WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA, value),
        "result" => through::<WorkflowsValidateInputsResult>(&WORKFLOWS_VALIDATE_INPUTS_RESULT_SCHEMA, value),
        "validation" => through::<ValidationResultView>(&VALIDATION_RESULT_SCHEMA, value),
        "declaration" => through::<WorkflowInputDeclarationView>(&WORKFLOW_INPUT_DECLARATION_VIEW_SCHEMA, value),
        "inputs" => through::<WorkflowInputSchemaView>(&WORKFLOW_INPUT_SCHEMA_VIEW_SCHEMA, value),
        "view" => through::<WorkflowView>(&WORKFLOW_VIEW_SCHEMA, value),
        other => panic!("no schema {other}"),
    };
    match read {
        Ok(value) => json!({ "value": value }),
        Err(refusal) => {
            let issues = refusal.issues.iter();
            let issues = issues.map(|issue| json!({ "path": issue.dotted(), "message": issue.message }));
            json!({ "issues": Value::from_iter(issues) })
        }
    }
}

#[test]
fn the_method_has_its_name() {
    load("protocol/workflow-inputs.method").check(|_| Answer::json(WORKFLOWS_VALIDATE_INPUTS_METHOD));
}

#[test]
fn a_client_reads_what_typescript_reads() {
    load("protocol/workflow-inputs.read").check_values(|case| {
        let input = js::parse(&case.input).unwrap();
        Answer::Output(js::stringify(&read(input["schema"].as_str().unwrap(), &input["value"])))
    });
}

#[test]
fn a_client_reads_every_declaration_that_core_accepts() {
    load("protocol/workflow-inputs.declared").check_values(|case| {
        let written = js::parse(&case.input).unwrap();
        let value = through::<WorkflowInputSchema>(&WORKFLOW_INPUT_SCHEMA_SCHEMA, &written).unwrap();
        let seen = read("inputs", &value);
        assert_eq!(seen["value"], value);
        Answer::Output(js::stringify(&json!({ "value": value, "seen": seen })))
    });
}
