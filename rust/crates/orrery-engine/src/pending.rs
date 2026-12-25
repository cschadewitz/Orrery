//! What this crate calls in the crates below it that is not ported yet. Each function goes away
//! when its owner's version is there, under the name in its comment.

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject, Result};
use orrery_core::expr::JsValue;
use orrery_model::{RunOutcome, RunState, RunStatus};
use orrery_run::step::StepContext;

/// `orrery_model::run::succeeded` (SCHEMA): this run delivered what was asked of it.
pub(crate) fn succeeded(state: &RunState) -> bool {
    state.run.status == RunStatus::Completed && state.run.outcome == Some(RunOutcome::Success)
}

/// `orrery_core::workflow::evaluate_vars` (CORE): node `vars`, with each value that starts with
/// `=` evaluated and the others as they are.
pub(crate) async fn evaluate_vars(
    vars: &IndexMap<String, Json>,
    evaluate: impl AsyncFn(&str) -> Result<JsValue>,
) -> Result<JsonObject> {
    let mut out = JsonObject::new();
    for (name, value) in vars {
        match value.as_str().and_then(|text| text.strip_prefix('=')) {
            Some(expression) => {
                if let Some(value) = evaluate(expression).await?.to_json() {
                    out.insert(name.clone(), value);
                }
            }
            None => {
                out.insert(name.clone(), value.clone());
            }
        }
    }
    Ok(out)
}

/// `orrery_model::artifact::check_step_output` (SCHEMA): the agent's final answer, checked against
/// the schema the step asked for, or what is wrong with it.
pub(crate) fn check_step_output(
    _schema: &IndexMap<String, Json>,
    _answer: Option<&str>,
) -> std::result::Result<JsonObject, String> {
    todo!("SCHEMA: checkStepOutput")
}

/// What a decision matrix answered.
pub(crate) struct MatrixChoice {
    pub choice: String,
    pub key: String,
    pub decided_by: String,
}

/// `orrery_plan::executors::resolve_matrix_choice` (CORE).
pub(crate) async fn resolve_matrix_choice(
    _ctx: &dyn StepContext,
    _artifact: &str,
    _decision: Option<&str>,
) -> Result<MatrixChoice> {
    todo!("CORE: resolveMatrixChoice")
}
