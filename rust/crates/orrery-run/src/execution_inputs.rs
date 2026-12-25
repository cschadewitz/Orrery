//! Admission sensitivity and the logger boundary, from packages/engine/src/execution-inputs.ts.
//! Only execution contexts may retain authoritative values.

use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{Json, JsonObject, LogLevel, Logger, Result};
use orrery_js::json;
use orrery_model::generated::model_workflow_inputs::WorkflowInputDeclaration;
use orrery_store::redact_execution_value;

use crate::model::{ExecutionInputs, WorkflowDefinition};

fn contains_sensitive(declaration: &WorkflowInputDeclaration) -> bool {
    declaration.sensitive == Some(true)
        || declaration.items.as_deref().is_some_and(contains_sensitive)
        || declaration
            .properties
            .as_ref()
            .is_some_and(|properties| properties.values().any(contains_sensitive))
}

/// What a launch protects beyond what its workflow declares (#363).
#[derive(Clone, Copy, Default)]
pub struct AlsoProtect<'a> {
    /// Names the launch asked to protect though the definition does not declare them.
    pub names: &'a [String],
    /// Values the launch asked to redact wherever they appear: the original protected values inside
    /// a delegated task, so each is redacted on its own and not only the whole task.
    pub values: &'a [String],
}

/// `protectExecutionInputs`: the private record of a launch, or `None` when nothing in it is
/// sensitive. Inherited names stay sensitive even when a child accepts them as undeclared vars.
pub fn protect_execution_inputs(
    run_id: &str,
    definition: &WorkflowDefinition,
    vars: &IndexMap<String, Json>,
    parent: Option<&ExecutionInputs>,
    also: AlsoProtect<'_>,
) -> Result<Option<ExecutionInputs>> {
    let inherited = parent.map_or(&[][..], |parent| &parent.sensitive_names);
    let mut sensitive_names: IndexSet<String> = inherited.iter().chain(also.names).cloned().collect();
    let declared = definition.input_schema.as_ref().map(|schema| &schema.fields);
    for (name, declaration) in declared.into_iter().flatten() {
        if contains_sensitive(declaration) {
            sensitive_names.insert(name.clone());
        }
    }
    let parent_secrets = parent.map_or(&[][..], |parent| &parent.secrets);
    if sensitive_names.is_empty() && parent_secrets.is_empty() && also.values.is_empty() {
        return Ok(None);
    }
    let mut secrets: Vec<Json> = parent_secrets.to_vec();
    secrets.extend(also.values.iter().cloned().map(Json::String));
    for name in &sensitive_names {
        secrets.extend(vars.get(name).cloned());
        let Some(declaration) = declared.and_then(|fields| fields.get(name)) else {
            continue;
        };
        secrets.extend(declaration.default.clone());
        for value in declaration.r#enum.iter().flatten() {
            secrets.push(json::to_value(value));
        }
    }
    Ok(Some(ExecutionInputs::new(
        sensitive_names.into_iter().collect(),
        secrets,
        run_id.to_owned(),
        definition.id.clone(),
        definition.version.clone(),
        vars.clone(),
    )))
}

struct ExecutionLogger {
    logger: Rc<dyn Logger>,
    secrets: Rc<dyn Fn() -> Vec<Json>>,
    bindings: JsonObject,
}

fn bind(bindings: &JsonObject, fields: Json) -> JsonObject {
    let mut all = bindings.clone();
    if let Json::Object(fields) = fields {
        all.extend(fields);
    }
    all
}

impl Logger for ExecutionLogger {
    fn log(&self, level: LogLevel, message: &str, fields: Json) {
        let secrets = (self.secrets)();
        let redact = |value: Json| redact_text_and_keys(value, &secrets);
        let all = bind(&self.bindings, fields);
        let projected = if all.is_empty() {
            Json::Null
        } else {
            redact(Json::Object(all))
        };
        let message = redact(Json::String(message.to_owned()));
        self.logger.log(level, message.as_str().unwrap_or_default(), projected);
    }

    fn child(&self, fields: JsonObject) -> Rc<dyn Logger> {
        Rc::new(ExecutionLogger {
            logger: self.logger.clone(),
            secrets: self.secrets.clone(),
            bindings: bind(&self.bindings, Json::Object(fields)),
        })
    }
}

/// `redactExecutionValue(value, secrets, true)`, which changes nothing without secrets.
fn redact_text_and_keys(value: Json, secrets: &[Json]) -> Json {
    if secrets.is_empty() {
        return value;
    }
    redact_execution_value(&value, secrets, true)
}

/// `executionLogger`: redacts at the logger boundary, including child bindings and structured
/// fields. `secrets` is asked at every line, since a run learns secrets while it goes on.
pub fn execution_logger(logger: Rc<dyn Logger>, secrets: Rc<dyn Fn() -> Vec<Json>>) -> Rc<dyn Logger> {
    Rc::new(ExecutionLogger {
        logger,
        secrets,
        bindings: JsonObject::new(),
    })
}
