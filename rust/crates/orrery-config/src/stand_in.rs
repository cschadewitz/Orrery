//! Names other pieces own and have not handed over yet, with the shape this crate needs of them.
//! Each one goes when the real one lands:
//!
//! | Here | From |
//! | --- | --- |
//! | `resolve_capabilities` | CORE, core/src/model/capabilities.ts |
//! | `validate_workflow_inputs`, `redact_workflow_input_schema`, `sensitive_input_names` | CORE, core/src/model/workflow-inputs.ts |
//! | `workflow_revision` | ENGINE, engine/src/workflow-revision.ts |

use indexmap::IndexMap;
use orrery_base::Json;
use orrery_model::generated::model_workflow_inputs::WorkflowInputDeclaration;
use orrery_model::{AgentSpec, CapabilitiesConfig, WorkflowDefinition, WorkflowInputSchema};
use orrery_protocol::ConfigAgentCapabilities;

/// What a workflow is checked against. A part that is absent is not checked.
pub type ValidationContext = orrery_core::workflow::ValidationContext<'static>;

pub fn resolve_capabilities(_catalog: Option<&CapabilitiesConfig>, _agent: &AgentSpec) -> ConfigAgentCapabilities {
    todo!("CORE: resolve_capabilities")
}

/// CORE, core/src/model/workflow-inputs.ts.
pub fn validate_workflow_inputs(
    _def: &WorkflowDefinition,
    _vars: &IndexMap<String, Json>,
) -> orrery_protocol::ValidationResultView {
    todo!("CORE: validate_workflow_inputs")
}

/// ENGINE, engine/src/workflow-revision.ts.
pub fn workflow_revision(_def: &WorkflowDefinition) -> String {
    todo!("ENGINE: workflow_revision")
}

/// CORE, core/src/model/workflow-inputs.ts. The declaration as discovery may show it: a sensitive input
/// keeps its type, description and constraints but loses its `default` and `enum`, which are values, at
/// every depth.
pub fn redact_workflow_input_schema(schema: &WorkflowInputSchema) -> WorkflowInputSchema {
    WorkflowInputSchema {
        fields: schema
            .fields
            .iter()
            .map(|(name, declaration)| (name.clone(), redact_declaration(declaration, false)))
            .collect(),
        ..schema.clone()
    }
}

fn redact_declaration(declaration: &WorkflowInputDeclaration, inherited: bool) -> WorkflowInputDeclaration {
    let sensitive = inherited || declaration.sensitive == Some(true);
    WorkflowInputDeclaration {
        default: (!sensitive && !contains_sensitive_input(declaration))
            .then(|| declaration.default.clone())
            .flatten(),
        r#enum: (!sensitive).then(|| declaration.r#enum.clone()).flatten(),
        items: declaration
            .items
            .as_ref()
            .map(|items| Box::new(redact_declaration(items, sensitive))),
        properties: declaration.properties.as_ref().map(|properties| {
            properties
                .iter()
                .map(|(name, inner)| (name.clone(), redact_declaration(inner, sensitive)))
                .collect()
        }),
        ..declaration.clone()
    }
}

/// Whether a value contains any sensitive declaration, including object properties and array items.
fn contains_sensitive_input(declaration: &WorkflowInputDeclaration) -> bool {
    declaration.sensitive == Some(true)
        || declaration.items.as_deref().is_some_and(contains_sensitive_input)
        || declaration
            .properties
            .iter()
            .flatten()
            .any(|(_, inner)| contains_sensitive_input(inner))
}

/// CORE, core/src/model/workflow-inputs.ts. Top-level vars containing sensitive declarations; omit the
/// whole value from discovery.
pub fn sensitive_input_names(schema: Option<&WorkflowInputSchema>) -> Vec<String> {
    schema
        .iter()
        .flat_map(|schema| &schema.fields)
        .filter(|(_, declaration)| contains_sensitive_input(declaration))
        .map(|(name, _)| name.clone())
        .collect()
}
