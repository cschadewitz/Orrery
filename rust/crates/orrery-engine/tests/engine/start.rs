//! Admitting a run, without driving it. The first tests are packages/engine/test/launch-selection-validation.test.ts.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_admission::configuration_provenance::launch_provenance;
use orrery_base::{ErrorCode, Json, JsonObject, json};
use orrery_core::template::{TemplateRegistry, parse_prompt_template};
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::{stringify, to_value};
use orrery_model::{
    MutationActor, ORRERY_CONFIG_SCHEMA, OrreryConfig, OrreryEventPayload, RUN_PROVENANCE_SCHEMA, RunOverrides,
    WorkflowDefinition,
};
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{InlineWorkflow, Orchestrator as _, StartRunOptions, run_lease_resource};
use orrery_schema::Parse as _;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Engine, definition, plain};

fn templates(sources: &[&str]) -> Rc<TemplateRegistry> {
    let mut registry = TemplateRegistry::default();
    for source in sources {
        registry.register(parse_prompt_template(source, None).unwrap());
    }
    Rc::new(registry)
}

fn flow() -> WorkflowDefinition {
    plain("flow", "1")
}

fn fixture() -> Engine {
    Engine::with([flow()], |options| {
        options.templates = templates(&["---\nid: review\n---\nBase", "---\nid: strict/review\n---\nStrict"]);
    })
}

fn material(orchestrator: &Orchestrator) -> Rc<GenerationMaterial> {
    let config = ORRERY_CONFIG_SCHEMA.parse(&json!({})).unwrap();
    Rc::new(GenerationMaterial {
        snapshot: Rc::new(GenerationSnapshot {
            id: "captured".to_owned(),
            saved_revision: "saved".to_owned(),
            config: OrreryConfig::parse(&config).unwrap(),
            workflows: Vec::new(),
            workflow_definitions: None,
            templates: Vec::new(),
            workspace_inputs: None,
            runtime_binding: None,
            runtime_fingerprint: None,
            runtime_bootstrap_bound: None,
            runtime_hosts: None,
            effective_agents: None,
            effective_roles: None,
            plugin_restoration: None,
        }),
        agents: orchestrator.agents.clone(),
        workflows: orchestrator.workflows.clone(),
        templates: orchestrator.templates.clone(),
        executors: None,
    })
}

fn selecting(item_workflow: Option<&str>, template_pack: Option<&str>) -> StartRunOptions {
    StartRunOptions {
        workflow_id: Some("flow".to_owned()),
        overrides: Some(RunOverrides {
            item_workflow: item_workflow.map(str::to_owned),
            template_pack: template_pack.map(str::to_owned),
            ..RunOverrides::default()
        }),
        ..StartRunOptions::default()
    }
}

fn object(value: Json) -> JsonObject {
    match value {
        Json::Object(object) => object,
        other => panic!("not an object: {other}"),
    }
}

#[test]
fn refuses_unavailable_item_workflows_and_packs_before_writing_a_run_or_workflow_version() {
    local(async {
        let engine = fixture();
        let orchestrator = &engine.orchestrator;
        for (options, code) in [
            (selecting(Some("missing"), None), ErrorCode::WorkflowNotFound),
            (selecting(None, Some("missing")), ErrorCode::TemplateNotFound),
        ] {
            assert!(orchestrator.start_run(options, None).await.unwrap_err().is(code));
        }
        let stores = orchestrator.stores();
        assert!(stores.events.list_runs().await.unwrap().is_empty());
        assert!(stores.workflows.get("flow", "1").await.unwrap().is_none());
    });
}

#[test]
fn accepts_supported_selections() {
    local(async {
        let engine = fixture();
        let orchestrator = &engine.orchestrator;
        let options = selecting(Some("flow"), Some("strict"));
        orchestrator.validate_start_run(&options, None).await.unwrap();
        assert!(orchestrator.stores().events.list_runs().await.unwrap().is_empty());
    });
}

#[test]
fn uses_captured_selections_even_when_the_current_registries_no_longer_contain_them() {
    local(async {
        let material = material(&fixture().orchestrator);
        let current = Engine::with([], |options| options.workflows = Rc::new(WorkflowRegistry::default()));
        let check = async |options: StartRunOptions| {
            let checked = current
                .orchestrator
                .validate_start_run(&options, Some(material.clone()))
                .await;
            checked.map(|_| ())
        };
        check(selecting(Some("flow"), Some("strict"))).await.unwrap();
        let missing = check(selecting(Some("missing"), None)).await.unwrap_err();
        assert!(missing.is(ErrorCode::WorkflowNotFound));
    });
}

#[test]
fn persists_the_effective_item_workflow_source_without_storing_input_values() {
    let material = material(&fixture().orchestrator);
    let vars = object(json!({ "itemWorkflow": "flow", "privateInput": "PRIVATE" }));
    let other = RunOverrides {
        item_workflow: Some("other".to_owned()),
        ..RunOverrides::default()
    };
    for (supplied, overrides, from_config, source) in [
        (&JsonObject::new(), None, false, "workflow.vars.itemWorkflow"),
        (&vars, None, false, "caller.vars.itemWorkflow"),
        (&vars, None, true, "config.program.itemWorkflow"),
        (&vars, Some(&other), true, "run.overrides.itemWorkflow"),
    ] {
        let provenance = launch_provenance(&material, &flow(), &vars, supplied, overrides, from_config).unwrap();
        let provenance = RUN_PROVENANCE_SCHEMA.parse(&to_value(&provenance)).unwrap();
        let value = overrides.map_or("flow", |_| "other");
        assert_eq!(provenance["itemWorkflow"], json!({ "value": value, "source": source }));
        assert!(!stringify(&provenance).contains("PRIVATE"));
    }
}

#[test]
fn a_run_starts_with_its_definition_its_sealed_inputs_and_one_event() {
    local(async {
        let mut workflow = plain("flow", "2");
        workflow.vars = IndexMap::from_iter([("size".to_owned(), json!("small"))]);
        let engine = Engine::new([workflow]);
        let orchestrator = &engine.orchestrator;
        let stores = orchestrator.stores();
        let start = |vars: Json, actor: Option<MutationActor>| StartRunOptions {
            workflow_id: Some("flow".to_owned()),
            vars: Some(object(vars)),
            actor,
            ..StartRunOptions::default()
        };
        let created = async |run_id: &str| {
            let events = stores.events.read(run_id).await.unwrap();
            assert_eq!(events.len(), 1);
            match &events[0].payload {
                OrreryEventPayload::RunCreated(created) => created.clone(),
                other => panic!("not a creation: {other:?}"),
            }
        };
        let plain = orchestrator
            .start_run(start(json!({ "title": "x" }), None), None)
            .await
            .unwrap();
        assert!(plain.starts_with("run_"));
        let event = created(&plain).await;
        assert_eq!(to_value(&event.vars), json!({ "size": "small", "title": "x" }));
        assert!(event.workflow_stored && !event.execution_inputs_stored);
        assert!(stores.workflows.get("flow", "2").await.unwrap().is_some());
        assert!(stores.execution.get_inputs(&plain).await.unwrap().is_none());

        // An actor is authenticated by the private record, even when no input is sensitive.
        let actor = MutationActor::new("operator".to_owned());
        let owned = orchestrator
            .start_run(start(json!({}), Some(actor)), None)
            .await
            .unwrap();
        assert!(created(&owned).await.execution_inputs_stored);
        let inputs = stores.execution.get_inputs(&owned).await.unwrap().unwrap();
        assert_eq!(to_value(&inputs.vars), json!({ "size": "small" }));

        // A child validates its parent's inputs and starts where the parent works.
        let child = StartRunOptions {
            inline: Some(InlineWorkflow {
                graph: Rc::new(orrery_model::WorkflowGraph::new(
                    "end".to_owned(),
                    definition(json!({
                        "id": "x", "name": "x", "version": "1", "vars": {}, "inputs": {}, "edges": [], "start": "end", "nodes": { "end": { "type": "end", "outcome": "success" } }
                    }))
                    .nodes,
                )),
                id: "flow::loop".to_owned(),
                version: Some("2".to_owned()),
                capabilities: None,
            }),
            parent_run_id: Some(owned.clone()),
            parent_step_run_id: Some("step_1".to_owned()),
            ..StartRunOptions::default()
        };
        let child = orchestrator.start_run(child, None).await.unwrap();
        let event = created(&child).await;
        assert_eq!(
            (event.parent_run_id, event.workflow_id),
            (Some(owned), "flow::loop".to_owned())
        );
        assert!(event.workflow_stored && event.execution_inputs_stored);
        assert!(stores.leases.get(&run_lease_resource(&child)).await.unwrap().is_none());
    });
}

#[test]
fn a_launch_that_names_something_it_may_not_leaves_nothing_behind() {
    local(async {
        let engine = Engine::new([flow()]);
        let orchestrator = &engine.orchestrator;
        let refusal = async |change: &dyn Fn(&mut StartRunOptions)| {
            let mut options = StartRunOptions {
                workflow_id: Some("flow".to_owned()),
                ..StartRunOptions::default()
            };
            change(&mut options);
            let error = orchestrator.start_run(options, None).await.unwrap_err();
            format!("{}: {}", error.code().as_str(), error.message())
        };
        let id = "run_0000000a-0000-4000-8000-000000000000";
        for (change, expected) in [
            (
                &(|options: &mut StartRunOptions| options.request_id = Some("req_1".to_owned()))
                    as &dyn Fn(&mut StartRunOptions),
                "RUN_STATE: associated Request is unavailable",
            ),
            (
                &|options: &mut StartRunOptions| options.work_item_id = Some("wi_1".to_owned()),
                "RUN_STATE: associated work item is unavailable",
            ),
            (
                &|options: &mut StartRunOptions| options.request_admission_id = Some(String::new()),
                "RUN_STATE: request admission correlation is unavailable",
            ),
            (
                &|options: &mut StartRunOptions| options.expected_workflow_revision = Some("sha256:0".to_owned()),
                "WORKFLOW_INVALID: workflow 'flow' changed since its inputs were validated; validate them again before starting",
            ),
            (
                &|options: &mut StartRunOptions| options.git_ref_object = Some("a".repeat(40)),
                "RUN_STATE: a pinned git ref object needs its ref",
            ),
            (
                &|options: &mut StartRunOptions| options.git_ref = Some("refs/heads/main".to_owned()),
                "NOT_SUPPORTED: git ref 'refs/heads/main' cannot be used: the 'local' workspace does not give runs a checkout of a ref",
            ),
            (
                &|options: &mut StartRunOptions| options.admission_run_id = Some(id.to_owned()),
                "RUN_STATE: Invalid reserved admission identity",
            ),
            (
                &|options: &mut StartRunOptions| options.workflow_version = Some("7".to_owned()),
                "WORKFLOW_VERSION_NOT_FOUND: workflow 'flow' version 7 is neither stored nor on disk; available: 1",
            ),
        ] {
            assert_eq!(refusal(change).await, expected);
        }
        assert!(orchestrator.stores().events.list_runs().await.unwrap().is_empty());
        assert!(
            orchestrator
                .stores()
                .workflows
                .get("flow", "1")
                .await
                .unwrap()
                .is_none()
        );
    });
}
