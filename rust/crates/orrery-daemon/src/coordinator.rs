//! The coordinator (#1880, #1881) as `serve` makes it, only with the `coordinator` flag on: the thread
//! journal under the store, and the host session opened through the engine's session factory in a slot
//! reserved for it. `coordinator:` is restart-required, so the active generation's section holds. From
//! `serveDaemon` in packages/cli/src/commands/index.ts.

use std::rc::Rc;

use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::{Logger, json, node_path as path};
use orrery_coordinator::gateway::{ActionApproval, CoordinatorApprovals, CoordinatorMandateLimits, ReadApproval};
use orrery_coordinator::host::{CoordinatorHostConfig, CoordinatorHostOptions};
use orrery_coordinator::linked_daemons::{LinkedDaemonsConfig, LinkedDaemonsOptions};
use orrery_coordinator::one_off::CoordinatorOneOffSource;
use orrery_coordinator::service::CoordinatorServiceConfig;
use orrery_coordinator::transport::in_process_tool_transport;
use orrery_core::features::{feature_enabled, feature_turn_on};
use orrery_guards::permissions::permission_policy_path;
use orrery_model::features::FeatureContext;
use orrery_model::one_off::one_off_workflows_enabled;
use orrery_model::{
    OrreryConfigCoordinator, OrreryConfigCoordinatorApprovalsMessage, OrreryConfigCoordinatorApprovalsMutate,
    OrreryConfigCoordinatorApprovalsRead, OrreryConfigCoordinatorApprovalsRun,
};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::{CoordinatorSection, CoordinatorServiceSource, CoordinatorSource, OneOffLaunch};
use orrery_store::{CoordinatorJournalOptions, JsonlCoordinatorJournal};

use crate::bootstrap::App;
use crate::config_file::LoadedConfig;
use crate::memory::ProjectMemory;

/// The coordinator's parts for the server. A read-only daemon writes nothing: it never purges a closed
/// thread past retention (#1906), nor runs watches or the turns they start (#1895).
pub fn coordinator(
    app: &App,
    loaded: &LoadedConfig,
    workspace_id: &str,
    memory: Option<&ProjectMemory>,
    read_only: bool,
) -> Option<CoordinatorSource> {
    if !feature_enabled("coordinator") {
        return None;
    }
    let store_dir = loaded.store_dir();
    let journal = JsonlCoordinatorJournal::on_disk(&store_dir, CoordinatorJournalOptions::default());
    let config = app.generations.clone();
    let agents = app.generations.clone();
    let host = CoordinatorHostOptions {
        session_factory: app.orchestrator.session_factory.get(),
        agents: Rc::new(move || agents.current().agents.clone()),
        slots: app.orchestrator.session_slots.clone(),
        scratch_root: path::join(&[&store_dir, "private-execution", "coordinator-scratch"]),
        transport: in_process_tool_transport(),
        logger: None,
    };
    Some(CoordinatorSource::Service(Box::new(CoordinatorServiceSource {
        host: Some(host),
        retention: !read_only,
        watches: !read_only,
        linked_daemons: linked_daemons(app, loaded, workspace_id),
        memory: memory.map(ProjectMemory::for_coordinator),
        one_off: one_off(app, loaded).filter(|_| !read_only),
        one_off_launch: Some(OneOffLaunch {
            generations: app.generations.clone(),
            workflows: app.orchestrator.stores().workflows.clone(),
        }),
        ..CoordinatorServiceSource::new(Rc::new(journal), Rc::new(move || section(&config)))
    })))
}

/// One-off workflows (#2440), checked against the generation in force. A read-only daemon starts nothing,
/// so it checks none either.
fn one_off(app: &App, loaded: &LoadedConfig) -> Option<CoordinatorOneOffSource> {
    if !one_off_workflows_enabled(&FeatureContext::default()) {
        return None;
    }
    let (material, context) = (app.generations.clone(), app.generations.clone());
    Some(CoordinatorOneOffSource {
        material: Rc::new(move || material.current()),
        context: Rc::new(move |material| context.one_off_context(material)),
        permission_files: vec![permission_policy_path(&loaded.config_dir)],
        start: None,
    })
}

/// Linked daemons (#1898): the remotes enrolled for the coordinator that its configuration names, read with
/// the credential each remote issued. Remote use stays behind the incubating `coordinator-remote` flag
/// (#1908) until #1902 passes.
fn linked_daemons(app: &App, loaded: &LoadedConfig, workspace_id: &str) -> Option<LinkedDaemonsOptions> {
    if !feature_enabled("coordinator-remote") {
        return None;
    }
    let generations = app.generations.clone();
    let config = move || {
        let current = generations.current();
        let config = &current.snapshot.config;
        LinkedDaemonsConfig {
            linked: (config.coordinator.as_ref())
                .map(|coordinator| coordinator.linked_daemons.clone())
                .unwrap_or_default(),
            remotes: config.remotes.iter().cloned().map(Rc::new).collect(),
        }
    };
    let workspace_id = workspace_id.to_owned();
    Some(LinkedDaemonsOptions::new(
        &loaded.config_dir,
        Rc::new(config),
        Rc::new(move || {
            let workspace_id = workspace_id.clone();
            Box::pin(async move { Ok(workspace_id) })
        }),
    ))
}

/// A configuration that names linked daemons with their flag off starts with this daemon alone, and says
/// so.
pub fn warn_of_linked_daemons(loaded: &LoadedConfig, logger: &dyn Logger) {
    let named = (loaded.config.coordinator.as_ref()).is_some_and(|coordinator| !coordinator.linked_daemons.is_empty());
    if named && feature_enabled("coordinator") && !feature_enabled("coordinator-remote") {
        logger.warn(
            &format!(
                "coordinator.linkedDaemons is set, but linked daemons need {}; the coordinator reaches this daemon only",
                feature_turn_on("coordinator-remote")
            ),
            json!({ "feature": "coordinator-remote" }),
        );
    }
}

/// The `coordinator:` section in force.
fn section(generations: &ConfigurationGenerations) -> Option<CoordinatorSection> {
    let current = generations.current();
    let config: &OrreryConfigCoordinator = current.snapshot.config.coordinator.as_ref()?;
    let ask = |ask| if ask { ActionApproval::Ask } else { ActionApproval::Deny };
    let approvals = &config.approvals;
    Some(CoordinatorSection {
        service: CoordinatorServiceConfig {
            host: CoordinatorHostConfig {
                agent: config.agent.clone(),
                max_live_sessions: config.max_live_sessions,
                idle_close_minutes: config.idle_close_minutes,
            },
            summary_after_chars: Some(config.summary_after_chars),
            retention_days: Some(config.retention_days),
            action_expiry_minutes: Some(config.action_expiry_minutes),
            mandates: Some(CoordinatorMandateLimits {
                max_actions: config.mandates.max_actions,
                max_hours: config.mandates.max_hours,
            }),
            one_off_max_turns: config.one_off_max_turns,
        },
        approvals: Some(CoordinatorApprovals {
            read: match approvals.read {
                OrreryConfigCoordinatorApprovalsRead::Allow => ReadApproval::Allow,
                OrreryConfigCoordinatorApprovalsRead::Deny => ReadApproval::Deny,
            },
            message: Some(ask(approvals.message == OrreryConfigCoordinatorApprovalsMessage::Ask)),
            mutate: Some(ask(approvals.mutate == OrreryConfigCoordinatorApprovalsMutate::Ask)),
            run: Some(ask(approvals.run == OrreryConfigCoordinatorApprovalsRun::Ask)),
        }),
    })
}
