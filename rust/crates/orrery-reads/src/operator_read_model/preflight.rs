//! `operator.preflight`: what a launch would run, checked against the configuration it would run under.
//! It writes nothing and contacts no agent.

use std::rc::Rc;

use indexmap::IndexSet;
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_admission::launch::{CapturedLaunch, LaunchPurpose, LaunchSelection, Launches as _};
use orrery_admission::program::submission_request;
use orrery_auth::principal::{Permission, Principal, holds, workflow_allowed};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_core::workflow::{ValidationIssue, workflow_revision};
use orrery_js::json::to_value;
use orrery_model::generated::model_workflow_inputs::{WorkflowInputDeclaration, WorkflowInputUnknownPolicy};
use orrery_model::workflow_inputs::{redact_workflow_input_schema, validate_workflow_inputs};
use orrery_model::{
    RunOverridesModel, SUBMISSION_CORRELATION_VAR, SubmissionCommand, WorkflowDefinition, WorkflowInputSchema,
};
use orrery_protocol::generated::operator_reads::{
    OperatorPreflightParams, OperatorPreflightParamsPurpose, OperatorPreflightResult,
};
use orrery_protocol::operator_reads::OPERATOR_MAX_RESULT_BYTES;
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::StartRunOptions;
use orrery_schema::Parse as _;
use orrery_store::redact_execution_value;

use super::{OperatorReadModel, json_bytes, no_workflow, refused, unsupported};

const ITEM_WORKFLOW: &str = "itemWorkflow";

fn issue(path: impl Into<String>, message: &str) -> ValidationIssue {
    ValidationIssue {
        path: path.into(),
        message: message.to_owned(),
    }
}

impl OperatorReadModel {
    /// `raw` is what the caller sent.
    pub async fn preflight(&self, raw: &Json) -> Result<OperatorPreflightResult> {
        let may_start = |latest: &Principal| holds(latest, Permission::RunsStart);
        let may_read = |latest: &Principal| holds(latest, Permission::ConfigRead);
        let principal = self.principal(may_start).await?;
        let params = OperatorPreflightParams::parse(raw)?;
        self.target(&params.target)?;
        let generations = self.options.generations.as_ref().ok_or_else(unsupported)?;
        let material = generations.current();
        let program = &material.snapshot.config.program;
        let of_request = params.purpose == OperatorPreflightParamsPurpose::Request;
        let default_workflow = of_request.then_some(&program.workflow);
        let workflow_id = params.workflow_id.as_ref().or(default_workflow);
        let workflow_id = workflow_id.filter(|id| !id.is_empty() && workflow_allowed(&principal.scope, id));
        let workflow_id = workflow_id.ok_or_else(no_workflow)?.clone();
        if (params.request.is_some() || params.overrides.is_some()) && !of_request {
            return Err(refused("Request drafts and overrides require Request preflight"));
        }
        let chosen_item_workflow = params
            .overrides
            .as_ref()
            .and_then(|chosen| chosen.item_workflow.as_deref());
        let unavailable = |id: Option<&str>| id.is_some_and(|id| !workflow_allowed(&principal.scope, id));
        let asked_item_workflow = params.vars.get(ITEM_WORKFLOW);
        if unavailable(chosen_item_workflow.or_else(|| asked_item_workflow.and_then(Json::as_str))) {
            return Err(no_workflow());
        }

        // Capture may select stored content before the active definition for an explicit version.
        // The generation guard alone therefore does not prove that our validation uses that content.
        let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        let expected_generation = params.expected_config_generation.clone();
        let launch = generations
            .capture_launch(LaunchSelection {
                purpose: if of_request {
                    LaunchPurpose::Request
                } else {
                    LaunchPurpose::Workflow
                },
                workflow_id: Some(workflow_id.clone()),
                workflow_version: given(&params.workflow_version),
                expected_workflow_revision: given(&params.expected_workflow_revision),
                expected_config_generation: expected_generation.or_else(|| Some(material.snapshot.id.clone())),
                across_restart: false,
            })
            .await?;
        let definition = captured_definition(&material, &*launch)?;

        let mut supplied: JsonObject = params.vars.clone().into_iter().collect();
        if let Some(draft) = &params.request {
            let command = SubmissionCommand {
                source: draft.source.clone(),
                labels: draft.labels.clone(),
                ..SubmissionCommand::new(draft.title.clone(), draft.body.clone())
            };
            let request = submission_request(&command, &*self.options.clock, None);
            supplied.insert("request".to_owned(), to_value(&request));
        }
        // Match the captured Request launch's configuration default beneath caller vars.
        let schema = definition.input_schema.as_ref();
        let takes_item_workflow = schema.is_none_or(|schema| {
            schema.unknown != Some(WorkflowInputUnknownPolicy::Reject) || schema.fields.contains_key(ITEM_WORKFLOW)
        });
        let inject = of_request && (takes_item_workflow || definition.vars.contains_key(ITEM_WORKFLOW));
        let mut bound = JsonObject::new();
        if inject {
            bound.insert(ITEM_WORKFLOW.to_owned(), Json::from(program.item_workflow.as_str()));
        }
        bound.extend(supplied.clone());
        let declared = schema.and_then(|schema| schema.fields.get(ITEM_WORKFLOW));
        let of_vars = [
            bound.get(ITEM_WORKFLOW),
            definition.vars.get(ITEM_WORKFLOW),
            declared.and_then(|field| field.default.as_ref()),
        ];
        let of_vars = of_vars.into_iter().flatten().find(|value| !value.is_null());
        if of_request && unavailable(chosen_item_workflow.or_else(|| of_vars.and_then(Json::as_str))) {
            return Err(no_workflow());
        }

        let inputs = validate_workflow_inputs(&definition.vars, schema, &bound);
        let mut validation = inputs.validation;
        self.check_selections(&params, &material, &mut validation.errors);
        validation.ok = validation.errors.is_empty();
        if validation.ok {
            let options = StartRunOptions {
                vars: Some(supplied),
                overrides: params.overrides.clone(),
                ..StartRunOptions::default()
            };
            if let Err(error) = launch.validate_start_run(options).await {
                validation.errors.extend(launch_issues(error, &params)?);
                validation.ok = false;
            }
        }
        let resolved = if validation.ok {
            let from_config = inject && asked_item_workflow.is_none();
            let overrides = params.overrides.as_ref();
            let resolved = launch_provenance(&material, definition, &inputs.vars, &bound, overrides, from_config)?;
            Some(resolved)
        } else {
            None
        };
        let model = params.overrides.as_ref().and_then(|chosen| chosen.model.as_ref());
        if let (Some(resolved), Some(RunOverridesModel::String(model))) = (&resolved, model) {
            let effective: IndexSet<&str> = resolved
                .selections
                .iter()
                .map(|selection| selection.agent.value.as_str())
                .collect();
            for agent in material.agents.list_agents() {
                let models = agent.models.as_deref().unwrap_or_default();
                let declares = models.is_empty() || models.iter().any(|declared| declared.id == *model);
                if effective.contains(agent.id.as_str()) && !declares {
                    let message = "is not a declared model choice for an effective agent";
                    validation.errors.push(issue("overrides.model", message));
                }
            }
            validation.ok = validation.errors.is_empty();
        }

        let detailed_choices = may_read(&principal);
        self.unchanged(&principal, may_start).await?;
        if detailed_choices {
            self.unchanged(&principal, may_read).await?;
        }
        if generations.current().snapshot.id != material.snapshot.id {
            let message = "Active configuration changed; refresh before launching";
            return Err(OrreryError::new(ErrorCode::ConfigStale, message));
        }
        let secrets: Vec<Json> = configured_generation_secrets(&material)
            .into_iter()
            .map(Json::from)
            .collect();
        let input_schema = match schema {
            Some(schema) => operator_input_schema(schema, &secrets),
            None => Json::Null,
        };
        let mut result = json!({
            "target": self.options.target,
            "workflowId": workflow_id,
            "workflowVersion": launch.workflow().version,
            "expectedWorkflowRevision": launch.workflow().revision,
            "expectedConfigGeneration": launch.generation_id(),
            "validation": redact_execution_value(&to_value(&validation), &secrets, false),
            "inputSchema": input_schema,
        });
        if let Some(provenance) = resolved.filter(|_| validation.ok && detailed_choices) {
            result["selections"] = to_value(&provenance.selections);
            if let Some(pack) = &provenance.template_pack {
                result["templatePack"] = to_value(pack);
            }
            if let Some(choice) = &provenance.item_workflow
                && of_request
                && workflow_allowed(&principal.scope, &choice.value)
            {
                result["itemWorkflow"] = to_value(choice);
            }
        }
        result["asOf"] = Json::from(self.stamp());
        let result = OperatorPreflightResult::parse(&result)?;
        if json_bytes(&result) * 3 > OPERATOR_MAX_RESULT_BYTES as usize {
            let message = "Preflight projection exceeds the operator read limit";
            return Err(OrreryError::new(ErrorCode::NotSupported, message));
        }
        Ok(result)
    }

    /// What the caller may not name, and models that no agent declares.
    fn check_selections(
        &self,
        params: &OperatorPreflightParams,
        material: &GenerationMaterial,
        errors: &mut Vec<ValidationIssue>,
    ) {
        if params.purpose == OperatorPreflightParamsPurpose::Request {
            for name in ["request", SUBMISSION_CORRELATION_VAR] {
                if params.vars.contains_key(name) {
                    errors.push(issue(format!("vars.{name}"), "is supplied by Request submission"));
                }
            }
        }
        // Guided choices are declared configuration reads. Dynamic ACP model discovery remains
        // the existing session admission contract; this read must never contact an agent.
        let model = params.overrides.as_ref().and_then(|chosen| chosen.model.as_ref());
        let Some(RunOverridesModel::Map(models)) = model else {
            return;
        };
        let agents = material.agents.list_agents();
        for (agent_id, model_id) in models {
            let agent = agents.iter().find(|candidate| candidate.id == *agent_id);
            let mut declared = agent.iter().flat_map(|agent| agent.models.iter().flatten());
            if !declared.any(|model| model.id == *model_id) {
                errors.push(issue(
                    format!("overrides.model.{agent_id}"),
                    "is not a declared model choice",
                ));
            }
        }
    }
}

/// The definition the launch captured, when the generation still has it as it was captured.
fn captured_definition<'a>(
    material: &'a Rc<GenerationMaterial>,
    launch: &dyn CapturedLaunch,
) -> Result<&'a WorkflowDefinition> {
    let captured = launch.workflow();
    let mut definitions = material.snapshot.workflow_definitions.iter().flatten();
    let definition =
        definitions.find(|definition| definition.id == captured.id && definition.version == captured.version);
    let definition = definition.filter(|definition| workflow_revision(definition) == captured.revision);
    definition.ok_or_else(|| {
        OrreryError::new(
            ErrorCode::NotSupported,
            "The captured workflow definition is unavailable for preflight validation",
        )
    })
}

/// What a refused launch says about the caller's selection. An error about anything else stays one.
fn launch_issues(error: OrreryError, params: &OperatorPreflightParams) -> Result<Vec<ValidationIssue>> {
    // A step whose MCP servers or skills do not resolve (#335) names its own fields.
    if error.is(ErrorCode::ConfigInvalid)
        && let Some(details) = error.details()
        && details.contains_key("nodeId")
        && let Some(Json::Array(issues)) = details.get("errors")
    {
        let text = |issue: &Json, key: &str| issue[key].as_str().unwrap_or_default().to_owned();
        let issues = issues.iter().map(|found| ValidationIssue {
            path: text(found, "path"),
            message: text(found, "message"),
        });
        return Ok(issues.collect());
    }
    let chooses_item_workflow = |params: &OperatorPreflightParams| {
        let overrides = params.overrides.as_ref();
        overrides.is_some_and(|chosen| chosen.item_workflow.is_some())
    };
    let path = match error.code() {
        ErrorCode::AgentNotFound => "overrides.roles",
        ErrorCode::AgentModelNotFound => "overrides.model",
        ErrorCode::TemplateNotFound => "overrides.templatePack",
        ErrorCode::WorkflowNotFound if chooses_item_workflow(params) => "overrides.itemWorkflow",
        ErrorCode::WorkflowNotFound if params.vars.contains_key(ITEM_WORKFLOW) => "vars.itemWorkflow",
        ErrorCode::WorkflowNotFound => "program.itemWorkflow",
        _ => return Err(error),
    };
    Ok(vec![issue(path, "selection is unavailable or invalid")])
}

/// Concealed configured defaults are declarations of sensitivity, never usable placeholder values.
fn operator_input_schema(schema: &WorkflowInputSchema, secrets: &[Json]) -> Json {
    let mut marked = schema.clone();
    marked
        .fields
        .values_mut()
        .for_each(|field| mark_concealed(field, secrets));
    let shown = to_value(&redact_workflow_input_schema(&marked));
    redact_execution_value(&shown, secrets, true)
}

fn mark_concealed(field: &mut WorkflowInputDeclaration, secrets: &[Json]) {
    let holds_secret = |value: &Json| *value != redact_execution_value(value, secrets, false);
    if field.default.as_ref().is_some_and(holds_secret)
        || field.r#enum.as_ref().map(to_value).as_ref().is_some_and(holds_secret)
    {
        field.sensitive = Some(true);
    }
    if let Some(items) = &mut field.items {
        mark_concealed(items, secrets);
    }
    for property in field
        .properties
        .iter_mut()
        .flat_map(|properties| properties.values_mut())
    {
        mark_concealed(property, secrets);
    }
}
