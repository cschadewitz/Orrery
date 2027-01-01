//! A launch of one workflow, bound to the generation it was captured under.

use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_core::workflow::workflow_revision;
use orrery_js::json::to_value;
use orrery_model::WorkflowDefinition;
use orrery_model::generated::model_workflow_inputs::WorkflowInputUnknownPolicy;
use orrery_model::workflow_inputs::validate_workflow_inputs;
use orrery_run::generation::{GenerationMaterial, WorkflowIdentity};
use orrery_run::orchestrator::StartRunOptions;

use super::{GenerationAdmission, GenerationOptions};
use crate::launch::{CapturedLaunch, LaunchCheck, LaunchPurpose, LaunchSelection};

const ITEM_WORKFLOW: &str = "itemWorkflow";

pub(super) struct GenerationLaunch {
    admission: Rc<dyn GenerationAdmission>,
    purpose: LaunchPurpose,
    material: Rc<GenerationMaterial>,
    definition: Arc<WorkflowDefinition>,
    workflow: WorkflowIdentity,
    recorded_request_id: Option<String>,
    /// Whether `definition` is one that Orrery wrote and has not recorded (#2472).
    unrecorded: bool,
}

fn invalid(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::WorkflowInvalid, message)
}

impl GenerationLaunch {
    pub async fn capture(
        options: &GenerationOptions,
        selection: LaunchSelection,
        material: Rc<GenerationMaterial>,
        recorded_request_id: Option<String>,
        unrecorded: Option<Arc<WorkflowDefinition>>,
    ) -> Result<Self> {
        let id = selection.workflow_id.or_else(|| match selection.purpose {
            LaunchPurpose::Request => Some(material.snapshot.config.program.workflow.clone()),
            LaunchPurpose::Workflow => None,
        });
        let id = id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| OrreryError::new(ErrorCode::WorkflowNotFound, "workflow launch requires a workflow id"))?;
        let live = match material.workflows.has(&id) {
            true => Some(material.workflows.get(&id)?.clone()),
            false => None,
        };
        let is_unrecorded = unrecorded.is_some();
        let definition = match (unrecorded, &selection.workflow_version) {
            (Some(unrecorded), _) => Some(unrecorded),
            (None, None) => live,
            (None, Some(version)) => match options.workflows.get(&id, version).await? {
                Some(kept) => Some(Arc::new(kept)),
                None => live.filter(|live| live.version == *version),
            },
        };
        let definition = definition.ok_or_else(|| {
            OrreryError::new(
                ErrorCode::WorkflowVersionNotFound,
                "selected workflow version is unavailable",
            )
        })?;
        let revision = workflow_revision(&definition);
        if selection.workflow_version.is_none() {
            let kept = options.workflows.get(&definition.id, &definition.version).await?;
            if kept.is_some_and(|kept| workflow_revision(&kept) != revision) {
                return Err(invalid(
                    "recorded workflow version has different content; bump its version",
                ));
            }
        }
        let expected = selection.expected_workflow_revision;
        if expected.is_some_and(|expected| expected != revision) {
            return Err(invalid("workflow changed; validate inputs again before launching"));
        }
        Ok(GenerationLaunch {
            admission: options.admission.clone(),
            purpose: selection.purpose,
            workflow: WorkflowIdentity {
                id: definition.id.clone(),
                version: definition.version.clone(),
                revision,
            },
            material,
            definition,
            recorded_request_id,
            unrecorded: is_unrecorded,
        })
    }

    /// Whether a Request's item workflow is filled in from the configuration: not where the
    /// workflow would refuse it as an unknown input.
    fn takes_item_workflow(&self) -> bool {
        self.purpose == LaunchPurpose::Request
            && (self.definition.vars.contains_key(ITEM_WORKFLOW)
                || self.definition.input_schema.as_ref().is_none_or(|schema| {
                    schema.unknown != Some(WorkflowInputUnknownPolicy::Reject)
                        || schema.fields.contains_key(ITEM_WORKFLOW)
                }))
    }

    /// The options a run starts with. An explicit list keeps out an inline workflow and another
    /// workflow, generation or checkpoint.
    fn bound(&self, options: StartRunOptions) -> Result<StartRunOptions> {
        if let (Some(recorded), Some(given)) = (&self.recorded_request_id, &options.request_id)
            && recorded != given
        {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "recovery Request differs from recorded admission",
            ));
        }
        let given = options.vars.as_ref();
        let filled = self.takes_item_workflow();
        let item_workflow_from_config = filled && !given.is_some_and(|vars| vars.contains_key(ITEM_WORKFLOW));
        let vars = if filled {
            let configured = self.material.snapshot.config.program.item_workflow.as_str();
            let mut vars = JsonObject::from_iter([(ITEM_WORKFLOW.to_owned(), configured.into())]);
            vars.extend(given.cloned().unwrap_or_default());
            Some(vars)
        } else {
            options.vars
        };
        if self.purpose == LaunchPurpose::Request {
            self.check_request(
                vars.as_ref(),
                options.overrides.as_ref().and_then(|o| o.item_workflow.as_ref()),
            )?;
        }
        let some = |text: Option<String>| text.filter(|text| !text.is_empty());
        let list = |items: Option<Vec<String>>| items.filter(|items| !items.is_empty());
        Ok(StartRunOptions {
            workflow_id: Some(self.workflow.id.clone()),
            workflow_version: Some(self.workflow.version.clone()),
            expected_workflow_revision: Some(self.workflow.revision.clone()),
            unrecorded: self.unrecorded.then(|| self.definition.clone()),
            actor: options.actor,
            vars,
            item_workflow_from_config,
            workspace: options.workspace,
            request_id: some(self.recorded_request_id.clone().or(options.request_id)),
            request_admission_id: some(options.request_admission_id),
            direct_admission_id: some(options.direct_admission_id),
            admission_run_id: some(options.admission_run_id),
            work_item_id: some(options.work_item_id),
            parent_run_id: some(options.parent_run_id),
            parent_step_run_id: some(options.parent_step_run_id),
            overrides: options.overrides,
            origin: options.origin,
            coordinator: options.coordinator,
            collaboration: options.collaboration,
            eval_trial: options.eval_trial,
            one_off: options.one_off,
            turn_limit: options.turn_limit,
            git_ref: options.git_ref,
            git_ref_object: options.git_ref_object,
            allowed_git_ref: options.allowed_git_ref,
            base_commit: options.base_commit,
            sensitive_vars: list(options.sensitive_vars),
            protected_values: list(options.protected_values),
            ..StartRunOptions::default()
        })
    }

    /// Strict Request input diagnostics precede lookup in the captured item-workflow registry.
    fn check_request(&self, vars: Option<&JsonObject>, overridden: Option<&String>) -> Result<()> {
        let definition = &self.definition;
        let nothing = JsonObject::new();
        let schema = definition.input_schema.as_ref();
        let checked = validate_workflow_inputs(&definition.vars, schema, vars.unwrap_or(&nothing)).validation;
        if !checked.ok {
            let message = format!("workflow '{}' inputs are invalid", definition.id);
            let details = json!({ "errors": to_value(&checked.errors), "warnings": to_value(&checked.warnings) });
            return Err(OrreryError::new(ErrorCode::WorkflowInputInvalid, message).with_details(details));
        }
        let declared = schema.and_then(|schema| schema.fields.get(ITEM_WORKFLOW));
        let default = declared.and_then(|field| field.default.as_ref());
        let given = [
            vars.and_then(|vars| vars.get(ITEM_WORKFLOW)),
            definition.vars.get(ITEM_WORKFLOW),
        ];
        let given = given.into_iter().flatten().find(|value| !value.is_null()).or(default);
        let item_workflow = overridden.map(String::as_str).or(given.and_then(Json::as_str));
        match item_workflow {
            Some(id) if !id.is_empty() && !self.material.workflows.has(id) => Err(OrreryError::new(
                ErrorCode::WorkflowNotFound,
                "Selected item workflow is unavailable",
            )),
            _ => Ok(()),
        }
    }
}

#[async_trait(?Send)]
impl CapturedLaunch for GenerationLaunch {
    fn generation_id(&self) -> &str {
        &self.material.snapshot.id
    }

    fn workflow(&self) -> &WorkflowIdentity {
        &self.workflow
    }

    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck> {
        let options = self.bound(options)?;
        self.admission.validate_start_run(options, self.material.clone()).await
    }

    async fn start_run(&self, options: StartRunOptions) -> Result<String> {
        let options = self.bound(options)?;
        self.admission.start_run(options, self.material.clone()).await
    }
}
