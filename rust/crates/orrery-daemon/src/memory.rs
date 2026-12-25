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

#[cfg(test)]
mod tests {
    use orrery_base::{AbortSignal, silent_logger};
    use orrery_memory::{MemoryPeople, MemoryWrite, MemoryWriteOwner, ProposeArgs};
    use orrery_model::{MemoryKind, MemoryPlaceProject, MemoryVisibility, MutationActor};
    use orrery_schema::Parse as _;
    use orrery_store::{ExecutionInputs, StoreBackend};
    use orrery_testkit::{TempWorkspace, local};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::bootstrap::bootstrap;
    use crate::config_file::{LoadedConfig, parse_config};
    use crate::launch::Launch;
    use crate::store_opening::StoreOpening;

    const WORKSPACE: &str = "0b8d5c2e-5a3f-4c4e-9f1a-2d6b7e8c9a01";
    const ON: fn() -> Json = || json!({ "privateEntries": true, "search": true, "marks": true });

    fn actor(principal: &str) -> MutationActor {
        MutationActor {
            principal_id: principal.to_owned(),
            credential_id: None,
            via: None,
        }
    }

    /// The owner is a person; nobody else is.
    struct Owner;

    impl MemoryPeople for Owner {
        fn person_for(&self, actor: &MutationActor) -> Option<String> {
            (actor.principal_id == "local-owner").then(|| DAEMON_OWNER_PERSON.to_owned())
        }
    }

    /// A daemon whose live configuration has these memory settings.
    struct Daemon {
        app: App,
        _dir: TempWorkspace,
    }

    impl Daemon {
        async fn new(memory: Json) -> Self {
            let dir = TempWorkspace::new();
            let config = json!({ "workflows": [], "templates": [], "memory": memory });
            let loaded = LoadedConfig {
                config: parse_config(&config).unwrap(),
                config_dir: dir.path().to_string_lossy().into_owned(),
                config_file: None,
            };
            let store = StoreOpening {
                backend: StoreBackend::File,
                read_only: false,
                writer: None,
                registration: None,
                status: None,
            };
            let app = bootstrap(&loaded, &Launch::default(), &store, silent_logger()).await;
            Daemon {
                app: app.unwrap(),
                _dir: dir,
            }
        }

        fn settings(&self) -> Settings {
            Settings(self.app.generations.clone())
        }

        /// Its project memory, without the user-memory home of whoever runs the tests.
        fn memory(&self) -> ProjectMemory {
            let stores = self.app.orchestrator.stores();
            let options = MemoryServiceOptions {
                events: stores.events.clone(),
                execution: stores.execution.clone(),
                workspace: WORKSPACE.to_owned(),
                repo: None,
                people: Rc::new(Owner),
                home: None,
                clock: None,
            };
            ProjectMemory {
                service: MemoryService::new(stores.memory.clone().unwrap(), options).unwrap(),
                workspace: WORKSPACE.into(),
                settings: self.settings(),
            }
        }

        /// A run that `principal` started: the actor counts only with the sealed inputs beside it.
        async fn run(&self, run_id: &str, principal: &str) {
            let stores = self.app.orchestrator.stores();
            let inputs = json!({
                "runId": run_id, "workflowId": "wf", "workflowVersion": "1", "vars": {},
                "sensitiveNames": [], "secrets": [],
            });
            let inputs = ExecutionInputs::parse(&inputs).unwrap();
            stores.execution.put_inputs(inputs).await.unwrap();
            let created = json!({ "type": "run.created", "runId": run_id, "payload": {
                "workflowId": "wf", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/w" },
                "vars": {}, "actor": { "principalId": principal },
            } });
            let created = orrery_js::json::from_value(created).unwrap();
            stores.events.append(created).await.unwrap();
        }
    }

    fn admitted(memory: Json) -> Option<MemoryBriefConfig> {
        let config = parse_config(&json!({ "memory": memory })).unwrap();
        config.memory.as_ref().map(MemoryBriefConfig::from)
    }

    /// A shared note that any session may be told, and a private one of the owner's.
    async fn notes(memory: &ProjectMemory) {
        let write = |text: &str| {
            let workspace = WORKSPACE.to_owned();
            MemoryWrite::new(MemoryKind::Preference, text, MemoryPlaceProject { workspace }.into())
        };
        let shareable = MemoryWrite {
            visibility: Some(MemoryVisibility::Shareable),
            ..write("the build likes a warm cache")
        };
        let private = MemoryWrite {
            owner: MemoryWriteOwner::User,
            visibility: Some(MemoryVisibility::Private),
            ..write("the build likes a cold cache")
        };
        for note in [shareable, private] {
            let options = MemoryAppendOptions::default();
            memory.service.add(&actor("local-owner"), note, options).await.unwrap();
        }
    }

    fn search(run: Option<MemoryBriefConfig>) -> MemorySearchCall {
        MemorySearchCall {
            run_id: "run_owner".to_owned(),
            run,
            query: "cache".to_owned(),
            limit: None,
            signal: AbortSignal::never(),
        }
    }

    fn proposal(run_id: &str, run: Option<MemoryBriefConfig>) -> MemoryProposeCall {
        MemoryProposeCall {
            run_id: run_id.to_owned(),
            run,
            agent_id: "claude-code".to_owned(),
            note: ProposeArgs::new(MemoryKind::Lesson, "the lint step needs node 24".to_owned()),
            guard: Rc::new(|| Ok(())),
        }
    }

    #[test]
    fn tells_a_step_private_entries_only_where_its_run_and_the_workspace_both_allow_them() {
        local(async {
            let (on, shared) = (Daemon::new(ON()).await, Daemon::new(json!({ "search": true })).await);
            let memory = on.memory();
            on.run("run_owner", "local-owner").await;
            notes(&memory).await;
            let narrowed = ProjectMemory {
                settings: shared.settings(),
                ..memory.clone()
            };
            let told = async |memory: &ProjectMemory, run: Json| {
                let step = MemoryBriefStep {
                    run_id: "run_owner".to_owned(),
                    step_run_id: "step_1".to_owned(),
                    node_id: "work".to_owned(),
                    run: admitted(run.clone()),
                };
                let brief = memory.brief(step).await.unwrap().unwrap().text;
                let found = memory.search(search(admitted(run))).await.unwrap().unwrap().text;
                [brief, found].map(|text| ["warm cache", "cold cache"].map(|note| text.contains(note)))
            };
            assert_eq!(told(&memory, ON()).await, [[true, true]; 2]);
            // Admitted before the owner allowed them, and taken back since it was admitted.
            assert_eq!(told(&memory, json!({ "search": true })).await, [[true, false]; 2]);
            assert_eq!(told(&narrowed, ON()).await, [[true, false]; 2]);
        });
    }

    #[test]
    fn each_tool_is_off_for_a_run_admitted_without_it_and_once_the_workspace_turned_it_off() {
        local(async {
            let (on, off) = (Daemon::new(ON()).await, Daemon::new(json!({})).await);
            let memory = on.memory();
            on.run("run_owner", "local-owner").await;
            notes(&memory).await;
            let turned_off = ProjectMemory {
                settings: off.settings(),
                ..memory.clone()
            };
            let both = MemoryToolsOffered {
                search: true,
                marks: true,
            };
            assert_eq!(memory.offered(admitted(ON()).as_ref()), both);
            for (memory, run) in [
                (&memory, None),
                (&memory, admitted(json!({}))),
                (&turned_off, admitted(ON())),
            ] {
                assert_eq!(memory.offered(run.as_ref()), MemoryToolsOffered::default());
                assert!(memory.search(search(run.clone())).await.unwrap().is_none());
                let proposed = memory.propose(proposal("run_owner", run)).await.unwrap();
                assert_eq!(proposed, MemoryProposed::Off);
            }
            assert_eq!(memory.service.list(&actor("local-owner")).await.unwrap().len(), 2);
        });
    }

    #[test]
    fn a_run_that_works_for_a_person_may_propose_and_one_that_works_for_nobody_is_told_why_not() {
        local(async {
            let on = Daemon::new(ON()).await;
            let memory = on.memory();
            on.run("run_owner", "local-owner").await;
            on.run("run_bot", "adapter-bot").await;
            let proposed = memory.propose(proposal("run_owner", admitted(ON()))).await.unwrap();
            let MemoryProposed::Proposed { id } = proposed else {
                panic!("{proposed:?}");
            };
            let entries = memory.service.list(&actor("local-owner")).await.unwrap();
            assert_eq!(entries.iter().map(|entry| &entry.id).collect::<Vec<_>>(), [&id]);

            let refused = memory.propose(proposal("run_bot", admitted(ON()))).await.unwrap();
            let why = "only a run working for a person may propose a note";
            assert_eq!(refused, MemoryProposed::Refused(why.to_owned()));
            // Any other failure is a failure: the step's guard, here.
            let mut late = proposal("run_owner", admitted(ON()));
            late.guard = Rc::new(|| Err(OrreryError::new(ErrorCode::RunState, "the step has ended")));
            assert_eq!(memory.propose(late).await.unwrap_err().message(), "the step has ended");
            assert_eq!(memory.service.list(&actor("local-owner")).await.unwrap().len(), 1);
        });
    }
}
