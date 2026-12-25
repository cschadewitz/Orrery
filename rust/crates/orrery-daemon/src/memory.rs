//! Project memory (#1395, experimental flag `project-memory`; ADR 0012): this daemon's one memory
//! writer and what `serve` gives its steps, its methods and its coordinator from it. From `serveDaemon`
//! in packages/cli/src/commands/index.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_admission::configuration_provenance::configured_generation_secrets;
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_auth::bootstrap::AuthDirectory;
use orrery_base::{ErrorCode, Json, OrreryError, Result, Subscription, json, spawn, system_clock};
use orrery_core::memory::{MemoryBrief, MemorySearchResult, repo_identity};
use orrery_engine::orchestrator::MemoryBriefStep;
use orrery_hooks::lifecycle::{LifecycleGateRunner, LifecycleMemorySource};
use orrery_memory::{
    ConsolidationLaunch, ConsolidationLaunched, MemoryBriefConfig, MemoryBriefLimits, MemoryBriefScope,
    MemoryConsolidationSource, MemoryConsolidator, MemoryConsolidatorOptions, MemoryNote, MemoryProposeCall,
    MemoryProposed, MemorySearchCall, MemorySearchQuery, MemoryService, MemoryServiceOptions, MemoryToolsOffered,
    MemoryToolsSource, bind_memory_consolidation, brief_scope, consolidation_place, consolidation_settings,
    create_memory_service, narrower_promotion, promotion_of,
};
use orrery_model::{MEMORY_BRIEF_BUDGET_TOKENS, OrreryConfigMemory};
use orrery_run::live_input::ExecutionActivityReason;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_server::CoordinatorMemorySource;
use orrery_store::{MemoryAppendOptions, MemoryJournal};
use orrery_ui::memory_model::{MemoryModel, MemoryModelOptions, memory_model};
use orrery_ui::memory_people::{DAEMON_OWNER_PERSON, memory_people};

use crate::bootstrap::App;
use crate::store_privacy::daemon_memory_home;

/// The live `memory:` settings.
#[derive(Clone)]
struct Settings(Rc<ConfigurationGenerations>);

impl Settings {
    fn read<T>(&self, read: impl FnOnce(Option<&OrreryConfigMemory>) -> T) -> T {
        read(self.0.current().snapshot.config.memory.as_ref())
    }

    /// The repository only as the owner's configuration names it, never the checkout's remote.
    fn repo(&self) -> Option<String> {
        self.read(|memory| repo_identity(memory.and_then(|memory| memory.repo.as_deref())))
    }

    fn brief(&self) -> Option<MemoryBriefConfig> {
        self.read(|memory| memory.map(MemoryBriefConfig::from))
    }

    fn secrets(&self) -> Vec<String> {
        configured_generation_secrets(&self.0.current())
    }
}

/// Project memory, on this daemon. Every clone is the same.
#[derive(Clone)]
pub struct ProjectMemory {
    pub service: MemoryService,
    /// The workspace identity: the place of every entry here.
    workspace: Rc<str>,
    settings: Settings,
}

/// The memory service, only with the flag on and a store that keeps a memory journal. The daemon owner's
/// user-memory home is opened on first use.
pub fn project_memory(
    app: &App,
    auth_dir: Option<&AuthDirectory>,
    workspace_id: &str,
) -> Result<Option<ProjectMemory>> {
    let stores = app.orchestrator.stores();
    let settings = Settings(app.generations.clone());
    let configured = settings.clone();
    let options = MemoryServiceOptions {
        events: stores.events.clone(),
        execution: stores.execution.clone(),
        workspace: workspace_id.to_owned(),
        repo: Some(Rc::new(move || configured.repo())),
        people: memory_people(auth_dir.map(|auth_dir| auth_dir.credentials.clone())),
        home: daemon_memory_home(DAEMON_OWNER_PERSON)?,
        clock: None,
    };
    let service = create_memory_service(stores.memory.clone(), options)?;
    Ok(service.map(|service| ProjectMemory {
        service,
        workspace: workspace_id.into(),
        settings,
    }))
}

/// The lifecycle bus (#1932, experimental flag `hooks`) reads project memory's journal when memory says
/// that it changed. Both exist only with their flags on.
pub fn attach_lifecycle(app: &App, memory: &ProjectMemory) {
    struct Changes {
        journal: Rc<dyn MemoryJournal>,
        service: MemoryService,
    }

    impl LifecycleMemorySource for Changes {
        fn journal(&self) -> Rc<dyn MemoryJournal> {
            self.journal.clone()
        }

        fn on_change(&self, listener: Rc<dyn Fn()>) -> Subscription {
            self.service.on_change(move |_| listener())
        }
    }

    let (Some(bus), Some(journal)) = (app.lifecycle.clone(), app.orchestrator.stores().memory.clone()) else {
        return;
    };
    let service = memory.service.clone();
    let logger = app.logger.clone();
    spawn(async move {
        if let Err(error) = bus.attach_memory(Rc::new(Changes { journal, service })).await {
            logger.warn(
                "lifecycle bus: project memory not attached",
                json!({ "error": error.message() }),
            );
        }
    });
}

impl ProjectMemory {
    /// What a step may be told: never wider than its run was admitted with, nor than the workspace allows
    /// now.
    fn scope(&self, run: Option<&MemoryBriefConfig>) -> MemoryBriefScope {
        let live = self.settings.brief();
        brief_scope(&self.workspace, run, live.as_ref(), MEMORY_BRIEF_BUDGET_TOKENS)
    }

    /// Gives the engine's steps their brief and their tools.
    pub fn serve_steps(&self, app: &App) {
        let memory = self.clone();
        app.orchestrator.memory_brief.set(Some(Rc::new(move |step| {
            let memory = memory.clone();
            Box::pin(async move { memory.brief(step).await })
        })));
        app.orchestrator.memory_tools.set(Some(Rc::new(self.clone())));
    }

    /// A step's brief (#1396).
    async fn brief(&self, step: MemoryBriefStep) -> Result<Option<MemoryBrief>> {
        let scope = self.scope(step.run.as_ref());
        let limits = MemoryBriefLimits {
            allow_private: scope.allow_private,
            budget_tokens: Some(scope.budget_tokens),
            ..MemoryBriefLimits::default()
        };
        self.service.brief_for_run(&step.run_id, &scope.place, limits).await
    }

    /// What answers the `memory.*` methods (#1397). Writes are redacted with the configured secrets.
    pub fn model(&self) -> MemoryModel {
        let (repo, secrets, promotion) = (self.settings.clone(), self.settings.clone(), self.settings.clone());
        memory_model(MemoryModelOptions {
            secrets: Some(Rc::new(move || {
                secrets.secrets().into_iter().map(Json::String).collect()
            })),
            // The pin suggestions a digest lists (#1404 part 2), under the live rules.
            promotion: Some(Rc::new(move || {
                let live = promotion.read(|memory| memory.map(|memory| promotion_of(&memory.promotion)));
                narrower_promotion(live.as_ref(), live.as_ref())
            })),
            ..MemoryModelOptions::new(self.service.clone(), &*self.workspace, Rc::new(move || repo.repo()))
        })
    }

    /// This memory for the coordinator (#1905).
    pub fn for_coordinator(&self) -> CoordinatorMemorySource {
        let (settings, secrets) = (self.settings.clone(), self.settings.clone());
        CoordinatorMemorySource {
            service: Rc::new(self.service.clone()),
            workspace: self.workspace.to_string(),
            settings: Rc::new(move || settings.brief()),
            secrets: Some(Rc::new(move || secrets.secrets())),
        }
    }

    /// Consolidation (#1402): after each request ends, and now for those that ended while this daemon was
    /// down or whose consolidation did not finish. Only for a daemon that may write its store; it does
    /// nothing while the owner has not opted in (`memory.consolidate.enabled`).
    ///
    /// `gates`: what `memory.admitting` asks (#1941), only where live hook dispatch is wired.
    pub fn consolidate(&self, app: &App, gates: Option<Rc<dyn LifecycleGateRunner>>) -> MemoryConsolidator {
        let (place, settings) = (self.settings.clone(), self.settings.clone());
        let workspace = self.workspace.clone();
        let source = MemoryConsolidationSource {
            memory: self.service.clone(),
            // The live configuration, and for a running consolidation the one it was admitted under too.
            place: Rc::new(move |admitted| place.read(|live| consolidation_place(&workspace, live, admitted))),
            settings: Rc::new(move |admitted| settings.read(|live| consolidation_settings(live, admitted))),
            admission_gates: gates.map(|gates| -> Rc<dyn Fn() -> Option<Rc<dyn LifecycleGateRunner>>> {
                Rc::new(move || Some(gates.clone()))
            }),
        };
        let engine = Rc::downgrade(&app.orchestrator);
        let generations = app.generations.clone();
        let consolidator = MemoryConsolidator::new(MemoryConsolidatorOptions {
            source,
            stores: app.orchestrator.stores().clone(),
            // A run nobody started by hand, admitted under the active configuration like `runs.start`.
            launch: Rc::new(move |launch| {
                let (engine, generations) = (engine.clone(), generations.clone());
                Box::pin(async move {
                    let stopped = || OrreryError::new(ErrorCode::RunState, "this daemon has stopped");
                    let engine = engine.upgrade().ok_or_else(stopped)?;
                    let activity = engine.runtime_activity.get();
                    let _active = activity
                        .map(|activity| activity.enter(ExecutionActivityReason::Dispatch, true))
                        .transpose()?;
                    let ConsolidationLaunch {
                        workflow_id,
                        vars,
                        overrides,
                    } = launch;
                    let captured = generations
                        .capture_launch(LaunchSelection::workflow(workflow_id.clone()))
                        .await?;
                    let run_id = captured
                        .start_run(StartRunOptions {
                            workflow_id: Some(workflow_id),
                            vars: Some(vars),
                            overrides,
                            ..StartRunOptions::default()
                        })
                        .await?;
                    let state = engine.run(&run_id).await?;
                    Ok(ConsolidationLaunched {
                        run_id,
                        status: state.run.status.as_str().to_owned(),
                    })
                })
            }),
            logger: app.logger.clone(),
            catch_up_limit: None,
            catch_up_window_ms: None,
            clock: system_clock(),
        });
        bind_memory_consolidation(
            &app.orchestrator.executors,
            consolidator.source(),
            Some(app.logger.clone()),
        );
        // The per-request spend cap (`memory.consolidate.maxBudgetUsd`) on each agent step of a
        // consolidation.
        let budget = consolidator.clone();
        app.orchestrator.consolidation_budget.set(Some(Rc::new(move |asked| {
            let budget = budget.clone();
            Box::pin(async move { budget.budget(asked).await })
        })));
        let settled = consolidator.clone();
        app.program
            .set_on_settled(Some(Rc::new(move |request| settled.settled(request))));
        let (behind, logger) = (consolidator.clone(), app.logger.clone());
        spawn(async move {
            if let Err(error) = behind.catch_up().await {
                logger.warn(
                    "memory consolidation could not catch up",
                    json!({ "error": error.message() }),
                );
            }
        });
        consolidator
    }
}

/// A step's project memory tools (#1398, #1401): each opted in by both the run's admitted settings and
/// the live ones, or not at all; checked at the session's open and at every call.
#[async_trait(?Send)]
impl MemoryToolsSource for ProjectMemory {
    fn offered(&self, run: Option<&MemoryBriefConfig>) -> MemoryToolsOffered {
        let scope = self.scope(run);
        MemoryToolsOffered {
            search: scope.search,
            marks: scope.marks,
        }
    }

    async fn search(&self, call: MemorySearchCall) -> Result<Option<MemorySearchResult>> {
        let scope = self.scope(call.run.as_ref());
        if !scope.search {
            return Ok(None);
        }
        let query = MemorySearchQuery {
            query: call.query,
            allow_private: scope.allow_private,
            limit: call.limit,
            ..MemorySearchQuery::default()
        };
        self.service
            .search_for_run(&call.run_id, &scope.place, &query)
            .await
            .map(Some)
    }

    async fn propose(&self, call: MemoryProposeCall) -> Result<MemoryProposed> {
        let scope = self.scope(call.run.as_ref());
        if !scope.marks {
            return Ok(MemoryProposed::Off);
        }
        let note = MemoryNote {
            kind: call.note.kind,
            text: call.note.text,
            why: call.note.why,
            topic: call.note.topic,
        };
        let options = MemoryAppendOptions {
            guard: Some(call.guard),
            ..MemoryAppendOptions::default()
        };
        let proposed = self
            .service
            .propose_from_run(&call.run_id, &call.agent_id, &scope.place, note, options)
            .await;
        match proposed {
            Ok(entry) => Ok(MemoryProposed::Proposed { id: entry.id }),
            Err(error) if error.detail("reason").and_then(Json::as_str) == Some("not-a-person") => Ok(
                MemoryProposed::Refused("only a run working for a person may propose a note".to_owned()),
            ),
            Err(error) => Err(error),
        }
    }
}
