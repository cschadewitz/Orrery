//! Runs as their logs, read by the engine's orchestrator.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::admission_execution::{
    AdmissionExecutionBinding, AdmissionExecutionBindingActor, AdmissionExecutionBindingKind, Identity,
    publish_admission_execution_policy,
};
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions,
};
use orrery_admission::configuration_provenance::launch_provenance;
use orrery_admission::launch::{LaunchCheck, LaunchSelection, Launches};
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_model::{MutationActor, RunCreated, RunStarted, Workspace};
use orrery_run::generation::GenerationMaterial;
use orrery_run::model::{EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_store::{ExecutionInputs, Stores, memory_stores};

use crate::testing::lanes::{AT, clock_at};

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

pub struct Runs {
    pub orchestrator: Rc<Orchestrator>,
    pub clock: FakeClock,
}

impl Runs {
    pub fn new() -> Self {
        let clock = clock_at(AT);
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let mut options = OrchestratorOptions::new(
            memory_stores(Some(shared.clone())),
            Rc::new(AgentRegistry::new(shared.clone())),
            Rc::new(WorkflowRegistry::default()),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        );
        options.clock = Some(shared);
        Runs {
            orchestrator: Orchestrator::new(options),
            clock,
        }
    }

    pub fn stores(&self) -> &Rc<Stores> {
        self.orchestrator.stores()
    }

    pub async fn record(&self, run_id: &str, event: impl Into<EventDraft>) {
        let event = event.into().for_run(run_id);
        self.stores().events.append(event).await.unwrap();
    }

    /// A run that was started, and that no admission started.
    pub async fn started(&self, run_id: &str) {
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let created = RunCreated::new(
            "address-feedback".to_owned(),
            "1".to_owned(),
            workspace,
            IndexMap::new(),
        );
        self.record(run_id, created).await;
        self.record(run_id, RunStarted {}).await;
    }

    /// A run that an admission created, with its policy, and that was never driven: `admit` of
    /// packages/engine/test/admission-execution-fixture.ts.
    pub async fn admitted(&self, run_id: &str) {
        let stores = self.stores();
        let text = "
id: address-feedback
name: Address feedback
version: '1'
start: s
nodes:
  s: {type: start}
  done: {type: end}
edges:
  - {from: s, to: done}
";
        let definition = parse_workflow(text, "<inline>").unwrap();
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: Rc::new(move |_| {
                let assets = GenerationAssets {
                    workflows: vec![definition.clone()],
                    ..GenerationAssets::default()
                };
                Box::pin(async move { Ok(assets) })
            }),
            admission: Rc::new(Creates(stores.clone())),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let program = json!({ "workflow": "address-feedback", "itemWorkflow": "address-feedback" });
        let config = parse_orrery_config(&json!({ "program": program })).unwrap();
        let generations = ConfigurationGenerations::boot(options, &config, "fixture-revision", None);
        let generations = generations.await.unwrap();
        let selection = LaunchSelection::workflow("address-feedback");
        let launch = generations.capture_launch(selection).await.unwrap();
        let (principal, credential) = ("feedback-trigger.fb-1".to_owned(), "cred_1".to_owned());
        let start = StartRunOptions {
            actor: Some(MutationActor {
                credential_id: Some(credential.clone()),
                ..MutationActor::new(principal.clone())
            }),
            admission_run_id: Some(run_id.to_owned()),
            direct_admission_id: Some("adm_1".to_owned()),
            ..StartRunOptions::default()
        };
        launch.start_run(start).await.unwrap();
        let workflow = launch.workflow().clone();
        let binding = AdmissionExecutionBinding {
            kind: AdmissionExecutionBindingKind::Direct,
            admission_id: "adm_1".to_owned(),
            run_id: run_id.to_owned(),
            workspace_id: "ws_1".to_owned(),
            actor: AdmissionExecutionBindingActor {
                principal_id: principal,
                credential_id: Some(credential),
            },
            generation_id: launch.generation_id().to_owned(),
            workflow: Identity {
                id: workflow.id,
                version: workflow.version,
                revision: workflow.revision,
            },
            request_id: None,
            work_item_id: None,
            origin: None,
            coordinator: None,
            collaboration: None,
            git_ref: None,
            git_ref_object: None,
        };
        publish_admission_execution_policy(stores, &binding).await.unwrap();
    }
}

/// What the engine writes of a run before anything drives it.
struct Creates(Rc<Stores>);

#[async_trait(?Send)]
impl GenerationAdmission for Creates {
    async fn validate_start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<LaunchCheck> {
        Ok(LaunchCheck::default())
    }

    async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String> {
        let run_id = options.admission_run_id.unwrap();
        let definition = generation.workflows.get(&options.workflow_id.unwrap()).unwrap();
        let vars = options.vars.unwrap_or_default();
        let provenance = launch_provenance(&generation, definition, &vars, &vars, None, false)?;
        self.0.workflows.put(definition).await?;
        let (id, version) = (definition.id.clone(), definition.version.clone());
        let vars: IndexMap<String, Json> = vars.into_iter().collect();
        let (own, kept) = ((id.clone(), version.clone()), vars.clone());
        let inputs = ExecutionInputs::new(vec![], vec![], run_id.clone(), own.0, own.1, kept);
        self.0.execution.put_inputs(inputs).await?;
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let created = RunCreated {
            actor: options.actor,
            direct_admission_id: options.direct_admission_id,
            provenance: Some(provenance),
            workflow_stored: true,
            execution_inputs_stored: true,
            ..RunCreated::new(id, version, workspace, vars)
        };
        let created = EventDraft::from(created).for_run(&run_id);
        self.0.events.append(created).await?;
        Ok(run_id)
    }
}
