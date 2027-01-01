//! Admitting a run: `validateStartRun`, `startRun` and the `run.admit` gate.

use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexMap;
use orrery_admission::capabilities::{
    agent_instructions, preflight_capabilities, preflight_secret_inputs, preflight_secret_references,
};
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_admission::program::request_admission_event::correlate_request_admission;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_core::features::{FeatureContext, feature_enabled, feature_turn_on};
use orrery_core::hooks::{HookDecisionValue, HookEventName};
use orrery_core::ids::IdPrefix;
use orrery_core::workflow::{
    OneOffGraph, UnlistedWorkflowKind, inline_definition, one_off_revision, one_off_workflow_id,
    unlisted_workflow_kind, workflow_revision,
};
use orrery_hooks::lifecycle::event::{LifecycleEventIds, gate_event};
use orrery_hooks::lifecycle::gate_outcomes::{GateRefusalWords, gate_refusal};
use orrery_js::json::to_value;
use orrery_js::regexp;
use orrery_model::generated::model_one_off::ONE_OFF_WORKFLOWS_FLAG;
use orrery_model::one_off::one_off_workflows_enabled;
use orrery_model::workflow_inputs::validate_workflow_inputs;
use orrery_model::{EvalTrial, OrreryEventPayload, RunCreated, RunOneOff, RunTurnLimit, WorkflowDefinition, Workspace};
use orrery_run::execution_inputs::{AlsoProtect, protect_execution_inputs};
use orrery_run::generation::GenerationMaterial;
use orrery_run::model::EventDraft;
use orrery_run::orchestrator::{HookAdmittingRun, StartRunOptions, ValidatedStart, dry_run_definition_key};
use orrery_run::workspace::{
    ProvisionInput, WorkspaceProvider, git_object_pattern, git_ref_allowance_valid, git_ref_moved, git_ref_refusal,
    is_base_branch_missing,
};
use orrery_schema::Parse as _;
use orrery_store::{EventRange, ExecutionInputs, redact_execution_value, unavailable};

use super::definitions::validate_overrides;
use super::{Orchestrator, given};
use crate::turn_limit::{RecordedTurnLimit, assert_turn_limit};

fn refused(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

/// What a run whose log holds only its launch is made from.
struct Launch<'a> {
    options: &'a StartRunOptions,
    definition: &'a Arc<WorkflowDefinition>,
    vars: &'a IndexMap<String, Json>,
    /// The names of `vars` and, in their places, those of the vars that are `undefined`.
    names: &'a [String],
    run_id: &'a str,
    generation: Option<&'a Rc<GenerationMaterial>>,
    /// The sealed inputs this launch takes over: its checkpoint's, or its parent's.
    inherited: Option<ExecutionInputs>,
}

impl Launch<'_> {
    fn protected_inputs(&self) -> Result<Option<ExecutionInputs>> {
        let also = AlsoProtect {
            names: self.options.sensitive_vars.as_deref().unwrap_or_default(),
            values: self.options.protected_values.as_deref().unwrap_or_default(),
        };
        protect_execution_inputs(self.run_id, self.definition, self.vars, self.inherited.as_ref(), also)
    }

    fn bare_inputs(&self) -> ExecutionInputs {
        let WorkflowDefinition { id, version, .. } = &**self.definition;
        ExecutionInputs::new(
            Vec::new(),
            Vec::new(),
            self.run_id.to_owned(),
            id.clone(),
            version.clone(),
            self.vars.clone(),
        )
    }

    /// The turn limit (#2443): the run's own, its parent's, or its checkpoint source's with the count
    /// that run left. It is in the private record, so a run that has one always has that record.
    fn turn_limit(&self) -> Option<RecordedTurnLimit> {
        let run_id = self.run_id.to_owned();
        if let Some(own) = &self.options.turn_limit {
            return Some(RecordedTurnLimit {
                max: own.max,
                count_run_id: run_id.clone(),
                tree_run_id: run_id,
            });
        }
        let inherited = self.inherited.as_ref()?.turn_limit.clone()?;
        Some(match self.options.checkpoint {
            Some(_) => RecordedTurnLimit {
                tree_run_id: run_id,
                ..inherited
            },
            None => inherited,
        })
    }
}

impl Orchestrator {
    /// The launch record of a run, or `None` when its log is empty or starts with something else.
    pub(super) async fn creation_of(&self, run_id: &str) -> Result<Option<RunCreated>> {
        let range = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let first = self.stores.events.read_range(run_id, range).await?;
        Ok(first.into_iter().next().and_then(|event| match event.payload {
            OrreryEventPayload::RunCreated(created) => Some(created),
            _ => None,
        }))
    }

    /// Whether anything of a run with this id was written.
    async fn is_prepared(&self, run_id: &str) -> Result<bool> {
        let range = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        Ok(!self.stores.events.read_range(run_id, range).await?.is_empty()
            || self.stores.execution.get_inputs(run_id).await?.is_some())
    }

    /// A child runs under the configuration its parent was admitted under.
    async fn admission_generation(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<Option<Rc<GenerationMaterial>>> {
        let generations = self.generations.get();
        let Some(parent) = given(&options.parent_run_id) else {
            return Ok(supplied.or_else(|| Some(generations?.current())));
        };
        let created = self.creation_of(parent).await?;
        let id = created.and_then(|created| Some(created.provenance?.config_generation));
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Ok(supplied);
        };
        let Some(generations) = generations else {
            return Err(unavailable());
        };
        if supplied.is_some_and(|supplied| supplied.snapshot.id != id) {
            let message = "child generation differs from parent";
            return Err(OrreryError::new(ErrorCode::ConfigStale, message));
        }
        generations.restore(&id).await.map(Some)
    }

    pub(super) fn provider_for(
        &self,
        generation: Option<&Rc<GenerationMaterial>>,
    ) -> Result<Rc<dyn WorkspaceProvider>> {
        match (generation, self.generation_workspace_provider.get()) {
            (Some(generation), Some(provider)) => provider(generation),
            _ => Ok(self.workspace_provider.get()),
        }
    }

    /// `validateStartRun`: side-effect-free admission used by Request submission before its first
    /// persistent write.
    pub(super) async fn validated_start(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        if options.request_admission_id.is_some()
            && (given(&options.request_admission_id).is_none()
                || given(&options.request_id).is_none()
                || options.actor.is_none()
                || given(&options.parent_run_id).is_some())
        {
            return Err(refused("request admission correlation is unavailable"));
        }
        if let Some(limit) = &options.turn_limit {
            self.assert_limited_launch(options, limit)?;
        }
        let generation = self.admission_generation(options, supplied).await?;
        // Admission (#330): select, check the preflight revision, check the selection and the launch
        // vars, all before anything is written, provisioned or appended, so a refused launch leaves
        // no definition, workspace, run, agent or child behind.
        let definition = match &options.inline {
            Some(inline) => {
                let version = inline.version.as_deref().unwrap_or("1");
                let scope = inline.capabilities.as_ref();
                Arc::new(inline_definition(&inline.id, &*inline.graph, version, scope))
            }
            None => {
                let id = options.workflow_id.as_deref().unwrap_or("undefined");
                let workflows = generation.as_ref().map(|generation| generation.workflows.clone());
                match &options.unrecorded {
                    Some(unrecorded) => unrecorded.clone(),
                    None => {
                        self.select_definition(id, options.workflow_version.as_deref(), workflows)
                            .await?
                    }
                }
            }
        };
        let id = &definition.id;
        self.assert_listed(options, &definition, generation.as_ref())?;
        if let Some(one_off) = &options.one_off {
            self.assert_one_off_launch(options, one_off, &definition)?;
        }
        if (options.expected_workflow_revision.as_ref())
            .is_some_and(|expected| *expected != workflow_revision(&definition))
        {
            let message =
                format!("workflow '{id}' changed since its inputs were validated; validate them again before starting");
            return Err(OrreryError::new(ErrorCode::WorkflowInvalid, message));
        }
        let (agents, workflows, templates) = match &generation {
            Some(generation) => (&generation.agents, &generation.workflows, &generation.templates),
            None => (&self.agents, &self.workflows, &self.templates),
        };
        if let Some(overrides) = &options.overrides {
            validate_overrides(&definition, overrides, agents, workflows, templates)?;
        }
        // Every agent step's MCP servers and skills resolve and can be delivered, under this run's
        // role overrides, before anything is written (#335).
        let agents = agents.with_overrides(options.overrides.as_ref());
        preflight_capabilities(&agents, &definition, self.capability_use.get().is_some())?;
        // A step whose agent uses a secret reference needs a use check to run (#336).
        let has_use_check = self.secret_use.get().is_some();
        if !has_use_check {
            preflight_secret_references(&agents, &definition)?;
        }
        let mut supplied = options.vars.clone().unwrap_or_default();
        // An explicit `undefined` is absence, not an override of a declared default. Without a declaration it
        // stays in the merge, where it hides the workflow's own var.
        if definition.input_schema.is_some() {
            supplied.retain(|name, _| !options.undefined_vars.contains(name));
        }
        let inputs = validate_workflow_inputs(&definition.vars, definition.input_schema.as_ref(), &supplied);
        if !inputs.validation.ok {
            let (errors, warnings) = (&inputs.validation.errors, &inputs.validation.warnings);
            let listed = errors.iter().take(3);
            let listed: Vec<_> = listed
                .map(|error| format!("{}: {}", error.path, error.message))
                .collect();
            let more = match errors.len() {
                0..=3 => String::new(),
                count => format!("; and {} more", count - 3),
            };
            let message = format!("workflow '{id}' inputs are invalid: {}{more}", listed.join("; "));
            return Err(OrreryError::new(ErrorCode::WorkflowInputInvalid, message)
                .with_details(json!({ "errors": errors, "warnings": warnings })));
        }
        // A step's `secretEnv` names a configured secret bound to its agent's host (#363).
        preflight_secret_inputs(&agents, &definition, &inputs.vars, has_use_check)?;
        self.assert_not_refused(&definition, generation.as_deref())?;
        let git_ref_object = self.checked_git_ref(options, generation.as_ref()).await?;
        if git_ref_object.is_none() {
            self.assert_base_branch(options, generation.as_ref()).await?;
        }
        Ok(ValidatedStart {
            definition,
            vars: inputs.vars,
            generation,
            git_ref_object,
        })
    }

    /// One Orrery wrote for its own use starts only for that use (#2472), whoever names its id. A new kind
    /// is refused everywhere until its own start is let through here. A person's workflow under such an id
    /// is let through only as the very definition that is registered: another one recorded under the same id
    /// may be Orrery's.
    fn assert_listed(
        &self,
        options: &StartRunOptions,
        definition: &WorkflowDefinition,
        generation: Option<&Rc<GenerationMaterial>>,
    ) -> Result<()> {
        let Some(unlisted) = unlisted_workflow_kind(&definition.id) else {
            return Ok(());
        };
        let own_use = match unlisted {
            UnlistedWorkflowKind::EvalPrompt => options.eval_trial.is_some(),
            UnlistedWorkflowKind::OneOff => options.one_off.is_some(),
        };
        if own_use || options.unrecorded.is_some() {
            return Ok(());
        }
        let registry = generation.map_or_else(|| self.current_workflows(), |generation| generation.workflows.clone());
        let registered = registry.get(&definition.id).ok();
        if registered.is_some_and(|registered| workflow_revision(registered) == workflow_revision(definition)) {
            return Ok(());
        }
        let message = format!(
            "workflow '{}' was made by Orrery for one use and starts no other way",
            definition.id
        );
        Err(OrreryError::new(ErrorCode::NotSupported, message))
    }

    /// A root run that gets a checkout of its own starts from the base branch. Said before anything is
    /// reserved for the run (#2673): once it is, a failure can only be reported as one to reconcile.
    async fn assert_base_branch(
        &self,
        options: &StartRunOptions,
        generation: Option<&Rc<GenerationMaterial>>,
    ) -> Result<()> {
        if self.dry_run.is_some()
            || options.eval_trial.is_some()
            || options.workspace.is_some()
            || given(&options.parent_run_id).is_some()
            || given(&options.work_item_id).is_some()
            || options.inline.is_some()
        {
            return Ok(());
        }
        match self.provider_for(generation)?.base_commit().await {
            Some(Err(error)) if is_base_branch_missing(&error) => Err(error),
            _ => Ok(()),
        }
    }

    /// The object that the run's `git_ref` names now; `None` for a launch without one.
    async fn checked_git_ref(
        &self,
        options: &StartRunOptions,
        generation: Option<&Rc<GenerationMaterial>>,
    ) -> Result<Option<String>> {
        let pinned = options.git_ref_object.as_ref();
        if pinned.is_some_and(|pinned| options.git_ref.is_none() || !git_object_pattern().test(pinned)) {
            return Err(refused("a pinned git ref object needs its ref"));
        }
        if let Some(allowed) = &options.allowed_git_ref
            && (!git_ref_allowance_valid(allowed)
                || options.git_ref.as_ref() != Some(&allowed.git_ref)
                || pinned.is_some_and(|pinned| *pinned != allowed.object))
        {
            let message = "a git ref allowance covers only the run's own ref and the object it names";
            return Err(refused(message));
        }
        let Some(git_ref) = &options.git_ref else {
            return Ok(None);
        };
        // Only a root run with no inherited or supplied workspace gets a checkout of its own.
        if options.workspace.is_some()
            || given(&options.parent_run_id).is_some()
            || given(&options.work_item_id).is_some()
            || given(&options.request_id).is_some()
            || options.inline.is_some()
            || options.checkpoint.is_some()
        {
            let why = "only a root run with a workspace of its own takes a ref";
            return Err(git_ref_refusal(git_ref, why));
        }
        let provider = self.provider_for(generation)?;
        let Some(object) = provider.check_ref(git_ref, options.allowed_git_ref.as_ref()).await else {
            let name = provider.name();
            let why = format!("the '{name}' workspace does not give runs a checkout of a ref");
            return Err(git_ref_refusal(git_ref, &why));
        };
        let object = object?;
        if pinned.is_some_and(|pinned| *pinned != object) {
            let why = "it moved after the run was admitted; admit the run again";
            return Err(git_ref_moved(git_ref, why));
        }
        Ok(Some(object))
    }

    /// `startRun`: create a run (emits `run.created`) without executing it.
    pub(super) async fn create_run(
        &self,
        options: StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<String> {
        if options.unrecorded.is_some() {
            return Err(refused("a workflow that is not recorded can only be checked"));
        }
        self.assert_associations(&options).await?;
        // A dry run (#183) is bound to no Request or work item and checks out nothing: it must not
        // show up in their projections, nor touch a workspace.
        if self.dry_run.is_some()
            && (given(&options.request_id).is_some()
                || given(&options.work_item_id).is_some()
                || options.git_ref.is_some()
                || given(&options.admission_run_id).is_some())
        {
            let message = "a dry run is bound to no Request, work item, git ref or admission";
            return Err(OrreryError::new(ErrorCode::NotSupported, message));
        }
        if let Some(trial) = &options.eval_trial {
            self.assert_trial_launch(&options, trial)?;
        }
        let ValidatedStart {
            definition,
            vars,
            generation,
            git_ref_object,
        } = self.validated_start(&options, supplied).await?;
        let provenance = match &generation {
            Some(generation) => {
                let supplied = options.vars.clone().unwrap_or_default();
                Some(launch_provenance(
                    generation,
                    &definition,
                    &vars,
                    &supplied,
                    options.overrides.as_ref(),
                    options.item_workflow_from_config,
                )?)
            }
            None => None,
        };
        if let Some(generation) = &generation {
            let generations = self.generations.get().ok_or_else(unavailable)?;
            generations.restore(&generation.snapshot.id).await?;
        }
        let run_id = self.reserved_run_id(&options).await?;

        // A child with an explicit workspace still has to validate its parent's sealed sensitivity
        // state before copying vars. Missing overlays must never downgrade it.
        let mut parent_inputs = None;
        let mut eval_trial = options.eval_trial.clone();
        if let Some(parent) = given(&options.parent_run_id) {
            let created = self.creation_of(parent).await?;
            parent_inputs = self.stores.execution.get_inputs(parent).await?;
            if let Some(created) = created {
                if created.execution_inputs_stored && parent_inputs.is_none() {
                    return Err(unavailable());
                }
                // Every run of an eval trial's tree is that trial's (#2465): the parent's log says so,
                // not the caller.
                eval_trial = created.eval_trial;
            }
        }
        // A checkpoint attempt keeps everything its source treated as sensitive, overlays included.
        let checkpoint = options.checkpoint.as_ref();
        let inherited = checkpoint.and_then(|checkpoint| checkpoint.inputs.clone());
        let hidden = |name: &String| definition.input_schema.is_none() && options.undefined_vars.contains(name);
        let names: Vec<String> = vars.keys().cloned().collect();
        let vars: IndexMap<String, Json> = vars.into_iter().filter(|(name, _)| !hidden(name)).collect();
        let launch = Launch {
            options: &options,
            definition: &definition,
            vars: &vars,
            names: &names,
            run_id: &run_id,
            generation: generation.as_ref(),
            inherited: inherited.or(parent_inputs),
        };
        // The `run.admit` gate (#1940): after every read-only check, before anything of the run is
        // written.
        self.run_admit_gate(&launch).await?;
        // Resolve the historical provider before committing any run-specific private input. An
        // unavailable reconstruction is an admission refusal, not an orphaned run record.
        let provider = match options.workspace {
            Some(_) => None,
            None => Some(self.provider_for(generation.as_ref())?),
        };
        // Record only after every admission/inherited-integrity check, before public run creation. A
        // dry run's definition (#183) never enters the workflow-version store: that store is where
        // live admission and version discovery look, and a simulated draft must never be selectable.
        // Its runs resolve it from the dry run's own registry. Instead, the exact definition each of
        // its runs walks (root, inline graph or registered child) is kept privately under the run,
        // before its `run.created`: a run whose snapshot did not land does not exist.
        let workflow_stored = if self.dry_run.is_some() {
            let key = dry_run_definition_key(&run_id);
            self.stores
                .execution
                .put_generation(&key, to_value(&*definition))
                .await?;
            false
        } else {
            self.record_definition(&definition).await?
        };
        let inputs_stored = self.seal_inputs(&launch).await?;
        let workspace = self.launch_workspace(&launch, provider, git_ref_object).await?;
        let created = RunCreated {
            actor: options.actor.clone(),
            provenance,
            execution_inputs_stored: inputs_stored,
            request_id: given(&options.request_id).map(str::to_owned),
            work_item_id: given(&options.work_item_id).map(str::to_owned),
            parent_run_id: given(&options.parent_run_id).map(str::to_owned),
            parent_step_run_id: given(&options.parent_step_run_id).map(str::to_owned),
            overrides: options.overrides.clone(),
            workflow_stored,
            checkpoint: options.checkpoint.as_ref().map(|checkpoint| checkpoint.seed.clone()),
            origin: options.origin.clone(),
            coordinator: options.coordinator.clone(),
            collaboration: options.collaboration.clone(),
            dry_run: self.dry_run.clone(),
            eval_trial,
            one_off: options.one_off.clone(),
            // On the tree's own root only: the runs below it draw on the same count (#2443).
            turn_limit: match given(&options.parent_run_id) {
                Some(_) => None,
                None => launch.turn_limit().map(|limit| RunTurnLimit { max: limit.max }),
            },
            direct_admission_id: match given(&options.request_admission_id) {
                Some(_) => None,
                None => given(&options.direct_admission_id).map(str::to_owned),
            },
            ..RunCreated::new(definition.id.clone(), definition.version.clone(), workspace, vars)
        };
        let created = match given(&options.request_admission_id) {
            Some(admission) => {
                correlate_request_admission(&run_id, created, admission, &*self.stores.execution).await?
            }
            None => created,
        };
        let created = EventDraft::from(created).for_run(&run_id);
        self.stores.events.append(created).await?;
        Ok(run_id)
    }

    /// Refuse a launch that may not be an eval trial (#2465). Bound to no Request or work item: it
    /// would show up in their projections, and a Request that ends is learned from.
    fn assert_trial_launch(&self, options: &StartRunOptions, trial: &EvalTrial) -> Result<()> {
        let unsupported = |message: String| Err(OrreryError::new(ErrorCode::NotSupported, message));
        // An attempt recovering a trial is that trial again, whatever the flag says by now.
        if options.checkpoint.is_none() && !feature_enabled("evals") {
            return unsupported(format!("eval trials need {}", feature_turn_on("evals")));
        }
        if self.dry_run.is_some() {
            return unsupported("a dry run is not an eval trial".to_owned());
        }
        if given(&options.parent_run_id).is_some() {
            return Err(refused("a child run takes its parent's eval trial"));
        }
        if given(&options.request_id).is_some() || given(&options.work_item_id).is_some() {
            return unsupported("an eval trial is bound to no Request or work item".to_owned());
        }
        if EvalTrial::parse(&to_value(trial)).is_err() {
            return Err(refused("the eval trial is malformed"));
        }
        Ok(())
    }

    /// Refuse a launch that may not be given a turn limit (#2443).
    fn assert_limited_launch(&self, options: &StartRunOptions, limit: &RunTurnLimit) -> Result<()> {
        if !one_off_workflows_enabled(&FeatureContext::default()) {
            let message = format!(
                "a run's turn limit needs {}, and {}",
                feature_turn_on(ONE_OFF_WORKFLOWS_FLAG),
                feature_turn_on("coordinator")
            );
            return Err(OrreryError::new(ErrorCode::NotSupported, message));
        }
        if given(&options.parent_run_id).is_some() || options.checkpoint.is_some() || self.dry_run.is_some() {
            let message = "only a root run that is no recovery or dry run is given a turn limit";
            return Err(refused(message));
        }
        assert_turn_limit(limit.max)
    }

    /// Refuse a launch that may not be a one-off graph's (#2444): what was approved is this graph, for this
    /// coordinator action, as a run of its own.
    fn assert_one_off_launch(
        &self,
        options: &StartRunOptions,
        one_off: &RunOneOff,
        definition: &WorkflowDefinition,
    ) -> Result<()> {
        let unsupported = |message: String| Err(OrreryError::new(ErrorCode::NotSupported, message));
        // An attempt recovering a one-off run is that run again, whatever the flag says by now.
        if options.checkpoint.is_none() && !one_off_workflows_enabled(&FeatureContext::default()) {
            return unsupported(format!(
                "one-off workflows need {} and {}",
                feature_turn_on("one-off-workflows"),
                feature_turn_on("coordinator")
            ));
        }
        if self.dry_run.is_some() {
            return unsupported("a dry run is not a one-off workflow".to_owned());
        }
        if options.inline.is_some()
            || given(&options.parent_run_id).is_some()
            || given(&options.request_id).is_some()
            || given(&options.work_item_id).is_some()
            || options.origin.is_some()
            || options.eval_trial.is_some()
        {
            return unsupported("a one-off workflow runs only as a run of its own".to_owned());
        }
        let graph = OneOffGraph {
            start: definition.start.clone(),
            nodes: definition.nodes.clone(),
            edges: definition.edges.clone(),
            vars: definition.vars.clone(),
            input_schema: definition.input_schema.clone(),
        };
        let revision = one_off_revision(&graph);
        let own_id = match (&options.checkpoint, &options.coordinator) {
            (Some(_), _) => true,
            (None, Some(coordinator)) => one_off_workflow_id(&coordinator.action_id, &revision) == definition.id,
            (None, None) => false,
        };
        if RunOneOff::parse(&to_value(one_off)).is_err() || one_off.graph_revision != revision || !own_id {
            return Err(refused("this is not the one-off workflow that was approved"));
        }
        Ok(())
    }

    async fn assert_associations(&self, options: &StartRunOptions) -> Result<()> {
        let requests = &self.stores.requests;
        let request = match given(&options.request_id) {
            Some(id) => {
                let request = requests.get(id).await?;
                Some(request.ok_or_else(|| refused("associated Request is unavailable"))?)
            }
            None => None,
        };
        let Some(id) = given(&options.work_item_id) else {
            return Ok(());
        };
        let missing = || refused("associated work item is unavailable");
        let item = self.stores.work_items.get(id).await?.ok_or_else(missing)?;
        requests.get(&item.request_id).await?.ok_or_else(missing)?;
        if request.is_some_and(|request| request.id != item.request_id) {
            return Err(refused("Request and work item associations do not match"));
        }
        Ok(())
    }

    /// The id of the new run: the one its admission or its checkpoint attempt reserved, or a new one.
    async fn reserved_run_id(&self, options: &StartRunOptions) -> Result<String> {
        let admission = given(&options.admission_run_id);
        let direct = given(&options.direct_admission_id).is_some();
        let request = given(&options.request_admission_id).is_some();
        if let Some(id) = admission
            && (!regexp!("^run_[a-f0-9-]{36}$").test(id)
                || options.actor.is_none()
                || given(&options.parent_run_id).is_some()
                // An eval trial's reservation is in its experiment's journal, and is no admission (#2471).
                || (!direct && !request && options.eval_trial.is_none())
                || (direct && request))
        {
            return Err(refused("Invalid reserved admission identity"));
        }
        let checkpoint = options.checkpoint.as_ref().map(|checkpoint| checkpoint.run_id.as_str());
        if let Some(checkpoint) = checkpoint
            && (given(&options.parent_run_id).is_some()
                || options.inline.is_some()
                || admission.is_some_and(|admission| admission != checkpoint))
        {
            let message = "a checkpoint attempt is a top-level run with its own reserved id";
            return Err(refused(message));
        }
        let reserved = options.admission_run_id.as_deref().or(checkpoint);
        let run_id = reserved.map_or_else(|| self.new_id(IdPrefix::Run), str::to_owned);
        if (checkpoint.is_some() || admission.is_some()) && self.is_prepared(&run_id).await? {
            return Err(refused(if checkpoint.is_some() {
                "this checkpoint attempt was already prepared"
            } else {
                "Reserved admission was already prepared; reconcile its original receipt"
            }));
        }
        Ok(run_id)
    }

    /// Keep the launch's private inputs, if it has any. Gives whether the run has such a record.
    async fn seal_inputs(&self, launch: &Launch<'_>) -> Result<bool> {
        let options = launch.options;
        let mut inputs = launch.protected_inputs()?;
        let turn_limit = launch.turn_limit();
        let configured = launch.generation.map_or_else(Vec::new, |generation| {
            configured_generation_secrets(generation)
                .into_iter()
                .map(Json::String)
                .collect()
        });
        if !configured.is_empty() {
            let inputs = inputs.get_or_insert_with(|| launch.bare_inputs());
            inputs.secrets.extend(configured);
        }
        // Authenticate actor and lineage even for public application inputs. A step's `secretEnv`
        // reads its secret's id from the launch record (#363), so a run that has one keeps that
        // record even when nothing else needs it.
        let selects_secrets = || {
            let steps = agent_instructions(&**launch.definition);
            steps.iter().any(|step| step.secret_env.is_some())
        };
        if inputs.is_none()
            && (options.actor.is_some()
                || given(&options.parent_run_id).is_some()
                || launch.generation.is_some()
                || options.checkpoint.is_some()
                || selects_secrets()
                || turn_limit.is_some())
        {
            inputs = Some(launch.bare_inputs());
        }
        match inputs {
            Some(inputs) => {
                let inputs = ExecutionInputs { turn_limit, ..inputs };
                self.stores.execution.put_inputs(inputs).await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn launch_workspace(
        &self,
        launch: &Launch<'_>,
        provider: Option<Rc<dyn WorkspaceProvider>>,
        git_ref_object: Option<String>,
    ) -> Result<Workspace> {
        let options = launch.options;
        let request = match given(&options.request_id) {
            Some(id) => self.stores.requests.get(id).await?,
            None => None,
        };
        let work_item = match given(&options.work_item_id) {
            Some(id) => self.stores.work_items.get(id).await?,
            None => None,
        };
        let workspace = match (&options.workspace, provider) {
            (Some(workspace), _) => workspace.clone(),
            (None, provider) => {
                let provider = provider.unwrap_or_else(|| self.workspace_provider.get());
                let parent = match given(&options.parent_run_id) {
                    Some(parent) => Some(self.execution_state(parent).await?.run.workspace),
                    None => None,
                };
                let input = ProvisionInput {
                    run_id: launch.run_id.to_owned(),
                    workflow_id: launch.definition.id.clone(),
                    request,
                    work_item,
                    parent,
                    git_ref: options.git_ref.clone(),
                    git_ref_object: git_ref_object.clone(),
                    allowed_git_ref: options.allowed_git_ref.clone(),
                    base_commit: options.base_commit.clone(),
                };
                provider.provision(input).await?
            }
        };
        if let Some(pinned) = &options.base_commit {
            let made = workspace.root_provisioning.as_ref();
            if made.is_none_or(|made| made.base_commit != *pinned) {
                let message = "the workspace provider did not check out the commit this run was pinned to";
                return Err(OrreryError::new(ErrorCode::RunState, message));
            }
        }
        // A provider that ignored the ref, or the pin, must not leave the run on some other checkout.
        if let Some(git_ref) = &options.git_ref {
            let made = workspace.root_provisioning.as_ref();
            let checked_out =
                made.is_some_and(|made| made.r#ref.as_ref() == Some(git_ref) && made.ref_object == git_ref_object);
            if !checked_out {
                let why = "the workspace provider did not check it out";
                return Err(git_ref_refusal(git_ref, why));
            }
        }
        Ok(workspace)
    }

    /// The `run.admit` gate (#1940, docs/hooks.md): asked once a launch has passed every check and
    /// before anything of the run is written, only when a gate is registered there. A `block`, or a
    /// gate's failure that counts as one, refuses the launch `HOOK_REFUSED`: no `run.created`, no
    /// inputs record, no workspace, no stored definition. The refusal names the gate and the failure's
    /// fixed code, and keeps a reason only for a gate that opted in, redacted by the launch's own
    /// protected values (the run's redaction, before the run exists) and bounded. The daemon log
    /// records it with the gate's id; a durable admission records it as its final refusal.
    async fn run_admit_gate(&self, launch: &Launch<'_>) -> Result<()> {
        let gates = self.lifecycle_gates.get();
        let Some(gates) = gates.filter(|gates| gates.has(HookEventName::RunAdmit)) else {
            return Ok(());
        };
        let options = launch.options;
        let secrets = launch
            .protected_inputs()?
            .map_or_else(Vec::new, |inputs| inputs.secrets);
        let redact: Rc<dyn Fn(Json) -> Json> = Rc::new(move |value| {
            if secrets.is_empty() {
                return value;
            }
            redact_execution_value(&value, &secrets, true)
        });
        let names: Vec<&String> = launch.names.iter().filter(|name| !name.is_empty()).collect();
        let mut asked = JsonObject::from_iter([
            ("inputNames".to_owned(), json!(names)),
            (
                "origin".to_owned(),
                json!(if options.origin.is_some() { "delegated" } else { "local" }),
            ),
        ]);
        if let Some(actor) = &options.actor {
            asked.insert("actorPrincipalId".to_owned(), json!(actor.principal_id));
        }
        let parent_run_id = given(&options.parent_run_id).map(str::to_owned);
        if let Some(parent) = &parent_run_id {
            asked.insert("parentRunId".to_owned(), json!(parent));
        }
        let ids = LifecycleEventIds::run(launch.run_id);
        let event = gate_event(HookEventName::RunAdmit, &self.clock.iso_now(), ids, asked);
        // What a hook gate asks about the launch while it decides (`hook_run`): the run is not
        // written yet.
        let admitting = HookAdmittingRun {
            definition: launch.definition.clone(),
            generation: launch.generation.cloned(),
            parent_run_id,
            redact_secrets: redact.clone(),
        };
        self.admitting.borrow_mut().insert(launch.run_id.to_owned(), admitting);
        let verdict = gates.decide(event, HookDecisionValue::Continue, None).await;
        self.admitting.borrow_mut().shift_remove(launch.run_id);
        let verdict = verdict?;
        if verdict.decision != HookDecisionValue::Block {
            return Ok(());
        }
        let redact_text = |text: &str| match redact(Json::String(text.to_owned())) {
            Json::String(text) => text,
            _ => String::new(),
        };
        let words = GateRefusalWords {
            decided: "refused the run",
            counts_as: "a refusal",
        };
        let decided_by = verdict.decided_by.as_ref();
        let refusal = gate_refusal(HookEventName::RunAdmit, decided_by, &redact_text, words);
        let workflow_id = &launch.definition.id;
        let mut line = json!({
            "runId": launch.run_id,
            "workflowId": workflow_id,
            "gate": refusal.details.gate,
            "failed": refusal.details.failed,
        });
        if let Some(failure) = &refusal.details.failure {
            line["failure"] = json!(failure);
        }
        self.logger.warn("run refused at run.admit", line);
        let mut details = to_value(&refusal.details);
        details["workflowId"] = json!(workflow_id);
        Err(OrreryError::new(ErrorCode::HookRefused, refusal.message).with_details(details))
    }
}
