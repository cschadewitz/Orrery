//! `workflows.validateInputs` (#330), the launch preflight: which definition a launch would
//! start on, its revision, and what is wrong with the vars - without starting anything.
//!
//! The model is the method's body and nothing else. It takes its definition resolver by injection -
//! the orchestrator's `select_definition` in a daemon, a fixture in a test. The resolver being the one
//! admission uses is what keeps a preflight and the launch it guards on the same definition.

use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{LocalBoxFuture, Result};
use orrery_core::workflow::{ValidationIssue, validate_workflow_inputs, workflow_revision};
use orrery_model::WorkflowDefinition;
use orrery_protocol::{
    ValidationIssueView, ValidationResultView, WorkflowsValidateInputsParams, WorkflowsValidateInputsResult,
};

/// The definition a launch of a workflow (at a version, when given) would be admitted on. It
/// fails with what admission would: `WORKFLOW_NOT_FOUND`, `WORKFLOW_VERSION_NOT_FOUND`, or
/// `WORKFLOW_INVALID` for a same-version edit of a recorded definition.
pub type WorkflowDefinitionResolver =
    Rc<dyn Fn(String, Option<String>) -> LocalBoxFuture<'static, Result<Arc<WorkflowDefinition>>>>;

pub type RevisionOf = Rc<dyn Fn(&WorkflowDefinition) -> String>;

pub struct WorkflowInputsModel {
    resolve: WorkflowDefinitionResolver,
    revision: RevisionOf,
}

impl WorkflowInputsModel {
    pub fn new(resolve: WorkflowDefinitionResolver) -> Self {
        Self::with_revision(resolve, Rc::new(workflow_revision))
    }

    /// With the content digest given, for a test that pins it.
    pub fn with_revision(resolve: WorkflowDefinitionResolver, revision: RevisionOf) -> Self {
        Self { resolve, revision }
    }

    /// Field failures come back in `validation`; only an unresolvable workflow is an error.
    pub async fn validate_inputs(
        &self,
        params: WorkflowsValidateInputsParams,
    ) -> Result<WorkflowsValidateInputsResult> {
        let def = (self.resolve)(params.workflow_id, params.version).await?;
        // The resolved vars stay behind: the wire result never echoes values (they may be sensitive).
        let vars = params.vars.into_iter().collect();
        let validation = validate_workflow_inputs(&def.vars, def.input_schema.as_ref(), &vars).validation;
        Ok(WorkflowsValidateInputsResult {
            workflow_id: def.id.clone(),
            version: def.version.clone(),
            revision: (self.revision)(&def),
            validation: ValidationResultView {
                ok: validation.ok,
                errors: issues(validation.errors),
                warnings: issues(validation.warnings),
            },
        })
    }
}

fn issues(issues: Vec<ValidationIssue>) -> Vec<ValidationIssueView> {
    let view = |issue: ValidationIssue| ValidationIssueView {
        path: issue.path,
        message: issue.message,
    };
    issues.into_iter().map(view).collect()
}
