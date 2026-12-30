//! `custom:eval-given` (#2472): records the artifacts a case gives a prompt template, before the step
//! that uses it, so the template reads them as it reads any earlier step's. Only the workflow Orrery
//! writes for a prompt target has this step: in any other it is refused when the workflow is checked.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, Result};
use orrery_core::evals::eval_given_kind;
use orrery_core::workflow::{UnlistedWorkflowKind, unlisted_workflow_kind};
use orrery_model::{ArtifactSpec, EVAL_GIVEN_NODE, EVAL_GIVEN_VAR, NodeDef, StepResult};
use orrery_run::model::{NodeIssue, NodeValidation};
use orrery_run::step::{NodeExecutor, RecordArtifact, StepContext, StepEffect, StepOutcome};

use crate::generated::evals_given::GIVEN_SCHEMA;

pub struct EvalGivenExecutor;

/// The artifacts of the case whose trial this run is: name to text. `None` in any other run.
fn given(ctx: &dyn StepContext) -> Option<Json> {
    let state = ctx.run().state.borrow();
    let run = &state.run;
    let of_a_prompt = unlisted_workflow_kind(&run.workflow_id) == Some(UnlistedWorkflowKind::EvalPrompt);
    if run.eval_trial.is_none() || !of_a_prompt {
        return None;
    }
    // A case may give none when another one does.
    let given = run.vars.get(EVAL_GIVEN_VAR).filter(|given| !given.is_null());
    Some(given.cloned().unwrap_or_else(|| Json::Object(JsonObject::new())))
}

#[async_trait(?Send)]
impl NodeExecutor for EvalGivenExecutor {
    fn node_type(&self) -> &str {
        EVAL_GIVEN_NODE
    }

    fn validate(&self, _node: &NodeDef) -> Option<NodeValidation> {
        let message = format!("'{EVAL_GIVEN_NODE}' is only for the workflows Orrery writes for evals");
        Some(NodeValidation {
            errors: vec![NodeIssue { path: None, message }],
            ..NodeValidation::default()
        })
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let Some(given) = given(&*ctx) else {
            let message = format!("'{EVAL_GIVEN_NODE}' runs only in an eval's own trial");
            return Ok(StepOutcome::failed(ErrorCode::NotSupported, message).with_effect(StepEffect::None));
        };
        let given = GIVEN_SCHEMA.parse(&given)?;
        let mut artifact_ids = Vec::new();
        for (name, text) in given.as_object().into_iter().flatten() {
            let spec = ArtifactSpec {
                name: Some(name.clone()),
                ..ArtifactSpec::new(eval_given_kind(name), String::new())
            };
            let text = text.as_str().unwrap_or_default();
            let recorded = ctx.record_artifact(&spec, text, RecordArtifact::default()).await?;
            artifact_ids.push(recorded.id);
        }
        Ok(StepOutcome::completed(StepResult {
            artifact_ids,
            ..StepResult::default()
        }))
    }
}
