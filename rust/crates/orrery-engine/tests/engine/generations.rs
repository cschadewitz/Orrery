//! Configuration generations over an engine, as the daemon wires them.

use std::rc::Rc;

use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_base::Json;
use orrery_core::config::parse_orrery_config;
use orrery_engine::executors::builtin_executors;
use orrery_model::WorkflowDefinition;
use orrery_run::orchestrator::Orchestrator as OrchestratorSurface;

use crate::support::Engine;

/// Give the engine the generations of this configuration and of `workflows`. A run that
/// `capture_launch` starts is then bound to one, and records its provenance.
pub async fn boot(
    engine: &Engine,
    workflows: &[WorkflowDefinition],
    config: &Json,
    revision: &str,
) -> Rc<ConfigurationGenerations> {
    let orchestrator: Rc<dyn OrchestratorSurface> = engine.orchestrator.clone();
    let assets = GenerationAssets {
        workflows: workflows.to_vec(),
        ..GenerationAssets::default()
    };
    let executors = builtin_executors();
    let loaded = assets.clone();
    let stores = orchestrator.stores();
    let options = GenerationOptions {
        store: Rc::new(stores.execution.clone()),
        workflows: stores.workflows.clone(),
        load_assets: Rc::new(move |_| {
            let assets = loaded.clone();
            Box::pin(async move { Ok(assets) })
        }),
        admission: Rc::new(Rc::downgrade(&orchestrator)),
        validate_custom_node: Some(Rc::new(move |node| executors.validate_node(node))),
        node_types: None,
        restore_plugin_executors: None,
    };
    let config = parse_orrery_config(config).unwrap();
    let generations = ConfigurationGenerations::boot(options, &config, revision, Some(assets));
    let generations = Rc::new(generations.await.unwrap());
    engine.orchestrator.generations.set(Some(generations.clone()));
    generations
}
