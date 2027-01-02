//! One daemon over a world's store, composed from the production components as `serve` composes them.
//! Nothing here decides anything that a component decides: this file only connects them, and names the
//! points of their writes where a test's process can die (`at`).
//!
//! - Intake: `create_feedback_intake`, driven with `tick`. The token read is the production
//!   `feedback_secrets`: the secret catalog (pinned to the fake GitHub) and the token grant enrollment
//!   issues on the trigger principal, checked at every read. Only the value reader is a stand-in, so
//!   nothing reads the environment.
//! - Batcher, dispatcher, recovery sweep and publishing sweep over file-backed lanes, under one
//!   `feedback-dispatch` lease, with the next durable fence or the one the caller gives (a restarted
//!   daemon gives a higher one).
//! - Admission: the production `AdmissionRetryModel` from `bootstrap`, with the execution runtime as
//!   `serve` wires it, as the binding's trigger principal.
//! - The run: the shipped `address-feedback` workflow and templates, an owned root worktree of the
//!   workspace clone, and the trusted nodes bound to a source that reads the sealed batch and its
//!   protected payloads. The agent is scripted in process (`session`).
//! - Verify inputs: with `bound`, the pipeline is given what this host offers, so verify runs on bound
//!   inputs and records `input-bound` evidence itself. Without it verify is provisional, as under `serve`.
//! - Publication: `FeedbackPublication`, with the run's evidence read as the daemon reads it. Nothing here
//!   marks evidence: a push leaves the `verify-provisional` hold only on what the run's own steps recorded.
//!
//! Every store lives under the daemon's directory, so a second daemon over it (in this process or in a
//! child) is the same daemon restarted.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::EngineSource;
use orrery_auth::bootstrap::{AuthDirectory, open_auth_directory};
use orrery_auth::feedback_secret::{FeedbackSecretsOptions, feedback_secrets};
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_base::{Clock, Json, Result, Subscription, SystemClock, Work, json, silent_logger};
use orrery_control::admission_retry::{AdmissionAuthorities, AdmissionRetryModel, AdmissionRetryOptions};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::request_submission::ExecuteRun;
use orrery_daemon::bootstrap::{App, bootstrap_on};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::launch::Launch;
use orrery_daemon::models::execution_runtime;
use orrery_daemon::store_opening::settle_store;
use orrery_daemon::update_bootstrap::UpdateBootstrap;
use orrery_model::admission_retry::{RetryLookup, RetryOptions, RetryResult};
use orrery_model::submission::{DirectAdmissionAuthority, DirectAdmissionCommand, DirectAdmissionResult};
use orrery_model::{
    FeedbackBatch, FeedbackBinding, FeedbackEffectIntent, FeedbackEffectOutcome, FeedbackEvent, FeedbackEventKind,
    FeedbackEventState, FeedbackLaneKey, OrreryEvent, OrreryEventInput, OrreryEventType,
};
use orrery_protocol::generated::{HelloResultIdentity, RuntimeActivityReason};
use orrery_run::live_input::LiveExecution as _;
use orrery_run::model::RunSummary;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_store::*;
use orrery_testkit::local;
use orrery_triggers::address_feedback_candidate::FeedbackCandidateExecutor;
use orrery_triggers::batcher::FeedbackSealOutcome;
use orrery_triggers::dispatcher::FeedbackDispatchOutcome;
use orrery_triggers::feedback_control::{EngineRuns, FeedbackControlWiring};
use orrery_triggers::feedback_files::{feedback_batches, feedback_intents, feedback_lane_files, feedback_outbox_inbox};
use orrery_triggers::feedback_intake::{FeedbackIntakeWiring, create_feedback_intake};
use orrery_triggers::feedback_pipeline::{
    FeedbackPipeline, FeedbackPipelineCycle, FeedbackPipelineOptions, FeedbackPipelineWiring, FeedbackStages,
    create_feedback_pipeline,
};
use orrery_triggers::feedback_reads::{FeedbackReads, FeedbackReadsWiring};
use orrery_triggers::github::{FeedbackIntakePoller, IntakeTick};
use orrery_triggers::publish::comment_publisher::{
    CommentCreateResult, CommentListResult, CommentTarget, FeedbackCommentPort,
};
use orrery_triggers::publish::git_publisher::{GitRunner, spawn_git};
use orrery_triggers::publish::publishing_sweep::FeedbackPublishingOutcome;
use orrery_triggers::recovery::FeedbackRecoveryOutcome;
use orrery_triggers::trigger_admission::{NewAdmission, TriggerAdmissions};
use orrery_triggers::triggers_model::TriggerChange;
use orrery_triggers::verify_inputs::{FeedbackVerifyIsolation, system_feedback_verify_isolation};

use crate::session::{ObservedCandidate, ScriptedEdit, ScriptedSessions};
use crate::world::{BINDING_ID, FeedbackWorldFacts, WORKFLOW_ID, WORKSPACE_ID, feedback_catalog, token};

/// Called at named points, so a child process can die exactly there.
pub type At = Rc<dyn Fn(&str)>;

#[derive(Clone, Default)]
pub struct FeedbackDaemonOptions {
    /// The fence token of this daemon's `feedback-dispatch` lease, instead of the next one from the
    /// store's durable counter (the production default); a restart takes a higher one.
    pub fence: Option<i64>,
    /// `daemon-<fence>` when absent.
    pub holder: Option<String>,
    /// Give the trusted nodes this host's bound verify inputs (see the module comment); it must offer them.
    pub is_bound: bool,
    /// The directories bound verify inputs hold beside the system's. This world's verify vector needs none.
    pub toolchain: Vec<String>,
    pub agent: ScriptedEdit,
    /// The profile digest as the daemon would compute it now (a changed one suspends the binding).
    pub profile_digest: Option<Rc<dyn Fn() -> String>>,
    /// Added to the real time for the batcher's debounce, so a test seals without sleeping.
    pub skew_ms: i64,
    /// Whether the next comment's post gets no answer, with nothing posted: its outcome is never known.
    pub lose_comment: Option<Rc<dyn Fn() -> bool>>,
    pub at: Option<At>,
    /// The catalog value reader behind the secret-value gate (`read_secret` of the pipeline), in place of
    /// the one the token reads use; every call is counted (`catalog_reads`).
    pub catalog_value: Option<Rc<dyn Fn(&str) -> Result<String>>>,
}

/// The real time and what the test moved on from it.
struct SkewedClock(Cell<i64>);

impl Clock for SkewedClock {
    fn now(&self) -> i64 {
        SystemClock.now() + self.0.get()
    }
}

/// What the stages did in one cycle; nothing when it did not run.
#[derive(Default)]
struct Passed {
    sealed: Vec<FeedbackSealOutcome>,
    dispatched: Vec<FeedbackDispatchOutcome>,
    recovered: Vec<FeedbackRecoveryOutcome>,
    published: Vec<FeedbackPublishingOutcome>,
}

/// What each stage did at the point of the cycle a single pass would have reached it.
#[derive(Clone, Debug)]
pub struct Cycled {
    pub tick: IntakeTick,
    pub sealed: Vec<FeedbackSealOutcome>,
    pub dispatched: Vec<FeedbackDispatchOutcome>,
    pub recovered: Vec<FeedbackRecoveryOutcome>,
    pub published: Vec<FeedbackPublishingOutcome>,
}

impl Cycled {
    /// The batches this cycle sealed.
    pub fn batches(&self) -> Vec<&FeedbackBatch> {
        let sealed = self.sealed.iter().filter_map(|outcome| match outcome {
            FeedbackSealOutcome::Sealed(batch) => Some(&**batch),
            _ => None,
        });
        sealed.collect()
    }
}

pub struct FeedbackDaemon {
    pub app: App,
    pub auth: AuthDirectory,
    pub bindings: Rc<FileFeedbackBindingStore>,
    pub journal: Rc<dyn IntakeJournal>,
    pub lanes: Rc<FeedbackLaneStore>,
    pub outbox: FeedbackEffectOutbox,
    pub outbox_id: String,
    /// Whether it held the dispatch lease once composed.
    pub leased: bool,
    pub intake: FeedbackIntakePoller,
    pub pipeline: FeedbackPipeline,
    /// What `pipeline` was made with.
    pub wiring: FeedbackPipelineWiring,
    /// The trigger reads over this daemon's stores.
    pub reads: FeedbackReads,
    /// What pauses, resumes and cancels over them, for a test to change a part of.
    pub control: FeedbackControlWiring,
    /// The changes its pipeline announced.
    pub changes: Rc<RefCell<Vec<TriggerChange>>>,
    /// Runs whose execution could not be attached or failed to start: a test asserts there is none.
    pub failed_executions: Rc<RefCell<Vec<String>>>,
    facts: FeedbackWorldFacts,
    clock: Rc<SkewedClock>,
    catalog_reads: Rc<Cell<usize>>,
    executing: Rc<Cell<usize>>,
    runtime: Rc<DaemonExecutionRuntime>,
    admissions: Rc<AdmissionRetryModel>,
    /// As a writer of the store.
    registration: StoreWriterHold,
    _listening: Subscription,
}

fn loaded_config(world: &FeedbackWorldFacts) -> LoadedConfig {
    let config = json!({
        "storeDir": "store",
        "secrets": feedback_catalog(&world.github_url),
        "workflows": ["workflows/*.yaml"],
        "templates": ["templates/feedback/*.md"],
        "agents": [{ "id": "codex", "command": "unused", "roles": ["builder"] }],
        "workspace": {
            "provider": "git-worktree",
            "repo": world.repo,
            "worktreeRoot": world.root.join("trees"),
            "isolateRoots": true,
            "allowedRefs": ["refs/heads/main"],
        },
    });
    LoadedConfig {
        config: parse_config(&config).unwrap(),
        config_dir: world.config_dir.clone(),
        config_file: None,
    }
}

impl FeedbackDaemon {
    pub async fn open(world: &FeedbackWorldFacts, options: FeedbackDaemonOptions) -> Self {
        // On the heap: a test's thread has a small stack.
        Box::pin(Self::compose(world, options)).await
    }

    async fn compose(world: &FeedbackWorldFacts, options: FeedbackDaemonOptions) -> Self {
        let at = options.at.clone().unwrap_or_else(|| Rc::new(|_| {}));
        let fence = options
            .fence
            .map_or_else(|| "next".to_owned(), |fence| fence.to_string());
        let holder = options.holder.clone().unwrap_or_else(|| format!("daemon-{fence}"));
        let loaded = loaded_config(world);
        let store_dir = loaded.store_dir();
        let launch = Launch::default();
        let update = UpdateBootstrap::new(&launch);
        let opening = settle_store(&loaded, &launch, &update, &*silent_logger())
            .await
            .unwrap();
        assert_eq!(opening.backend, StoreBackend::File);
        let open = || {
            let stores = file_stores(&store_dir, None, Some(silent_logger()))?;
            Ok(observed_stores(stores, &at))
        };
        let app = bootstrap_on(open, &loaded, &launch, silent_logger()).await.unwrap();
        let auth = open_auth_directory(Path::new(&world.auth_dir())).unwrap();
        let bindings = Rc::new(FileFeedbackBindingStore::for_config_dir(&world.config_dir));
        let identity = HelloResultIdentity {
            workspace_id: WORKSPACE_ID.to_owned(),
            instance_id: holder.clone(),
        };
        let runtime = execution_runtime(&app, &auth, &identity).unwrap();
        let executing = Rc::new(Cell::new(0));
        let failed_executions: Rc<RefCell<Vec<String>>> = Rc::default();
        let failed = failed_executions.clone();
        let admissions = Rc::new(AdmissionRetryModel::new(AdmissionRetryOptions {
            runtime_activity: Some(runtime.activity().clone()),
            claims: app.retries.clone(),
            requests: app.program.submissions().unwrap().clone(),
            direct: app.direct_admissions.clone(),
            checkpoints: None,
            orchestrator: app.orchestrator.clone(),
            execute: execute(&app, &runtime, &executing),
            check_resume_authority: Some(check_resume_authority(&runtime)),
            execution_failed: Rc::new(move |run_id, _| failed.borrow_mut().push(run_id.to_owned())),
        }));

        // Stores, all under the daemon's directory, observed at the named points of the write order:
        // payload, journal record, checkpoint.
        let journal: Rc<dyn IntakeJournal> =
            Rc::new(jsonl_intake_journal(&store_dir, JsonlDurableInboxOptions::default()));
        let payloads: Rc<dyn IntakePayloadStore> = Rc::new(ProtectedIntakePayloadStore::new(&store_dir));
        let stored: Stored = Rc::default();
        let lanes = Rc::new(observed_lanes(&store_dir, &stored));
        let outbox = FeedbackEffectOutbox::new(Rc::new(ObservedOutbox {
            inbox: feedback_outbox_inbox(&store_dir),
            at: at.clone(),
        }));

        let leases = app.orchestrator.stores().leases.clone();
        let clock = Rc::new(SkewedClock(Cell::new(options.skew_ms)));
        // The production token service: the catalog and the trigger principal's grant, checked at every
        // read. Only the value comes from here rather than the daemon's environment.
        let config = Rc::new(loaded.config.clone());
        let (catalog, hosts, credentials) = (config.clone(), config.clone(), auth.credentials.clone());
        let secrets = feedback_secrets(FeedbackSecretsOptions {
            secrets: Rc::new(move || catalog.secrets.clone()),
            host: Rc::new(move |id| hosts.hosts.iter().find(|host| host.id() == id).cloned()),
            principals: Rc::new(move |id| credentials.current_for_principal(id)),
            read: Some(Rc::new(|id, _, _| Box::pin(async move { Ok(token(&id).to_owned()) }))),
            audit: None,
            enabled: Some(Rc::new(|| true)),
        });
        let current = config.clone();
        let configuration = Rc::new(move || current.clone());
        let now = clock.clone();
        // Intake: the poller `serve` starts, its source secret read for the trigger principal.
        let intake = create_feedback_intake(&FeedbackIntakeWiring {
            config_dir: world.config_dir.clone(),
            store_dir: store_dir.clone(),
            workspace_id: WORKSPACE_ID.to_owned(),
            config: configuration.clone(),
            credentials: auth.credentials.clone(),
            audit: None,
            leases: leases.clone(),
            holder: holder.clone(),
            logger: silent_logger(),
            enabled: Some(Rc::new(|| true)),
            store: Some(bindings.clone()),
            secrets: Some(secrets.clone()),
            base_url: Some(world.github_url.clone()),
            fetch: None,
            own_effects: None,
            now: Some(Rc::new(move || now.now())),
            journal: Some(Rc::new(ObservedJournal {
                journal: journal.clone(),
                at: at.clone(),
            })),
            payloads: Some(Rc::new(ObservedPayloads {
                payloads: payloads.clone(),
                at: at.clone(),
            })),
        })
        .unwrap();

        // The trigger reads `serve` answers, over the same stores, with the poller's health.
        let reads = FeedbackReads::new(FeedbackReadsWiring {
            store_dir: store_dir.clone(),
            workspace_id: WORKSPACE_ID.to_owned(),
            bindings: bindings.clone(),
            journal: journal.clone(),
            payloads: payloads.clone(),
        });
        // Pause, resume and cancel over the same stores, as `serve` composes them.
        let control = FeedbackControlWiring {
            workspace_id: WORKSPACE_ID.to_owned(),
            bindings: bindings.clone(),
            credentials: auth.credentials.clone(),
            runs: Rc::new(EngineRuns(app.orchestrator.clone())),
            reads: reads.clone(),
            clock: None,
            confirm_ms: None,
        };
        let polling = intake.clone();
        reads.attach_health(Rc::new(move || polling.health()));
        let changes: Rc<RefCell<Vec<TriggerChange>>> = Rc::default();
        let heard = changes.clone();
        let listening = reads
            .source()
            .on_change(Rc::new(move |change| heard.borrow_mut().push(change.clone())));

        // The stages after intake, as `serve` composes them.
        let (digest, changed) = (options.profile_digest.clone(), reads.clone());
        let enrolled_digest = world.profile_digest.clone();
        let (repo, remote_url) = (world.repo.clone(), world.remote_url.clone());
        let catalog_reads = Rc::new(Cell::new(0));
        let wiring = FeedbackPipelineWiring {
            store_dir: store_dir.clone(),
            workspace_id: WORKSPACE_ID.to_owned(),
            orchestrator: app.orchestrator.clone(),
            admissions: Rc::new(ObservedAdmissions {
                admissions: admissions.clone(),
                at: at.clone(),
            }),
            authorizer: Authorizer::new(AuthorizerOptions::new(
                EngineSource::new(app.orchestrator.clone()),
                auth.ownership.clone(),
            )),
            credentials: auth.credentials.clone(),
            bindings: bindings.clone(),
            intake: intake.clone(),
            journal: journal.clone(),
            payloads,
            secrets,
            catalog: configuration,
            profile_digest: Rc::new(move |_| {
                let digest = digest
                    .as_ref()
                    .map_or_else(|| enrolled_digest.clone(), |digest| digest());
                Box::pin(async { Ok(Some(digest)) })
            }),
            auth_dir: world.auth_dir(),
            workspace_repo: Rc::new(move || Some(repo.clone())),
            leases: Rc::new(ObservedLeases {
                leases,
                stored,
                at: at.clone(),
            }),
            holder,
            logger: silent_logger(),
            options: FeedbackPipelineOptions {
                enabled: Some(Rc::new(|| true)),
                changed: Some(Rc::new(move |change| changed.changed(change))),
                // What binds verify inputs on this host, which `serve` gives only where it is configured.
                verify_isolation: match options.is_bound {
                    true => Some(Rc::new(bound_verify_inputs(&options.toolchain).await)),
                    false => None,
                },
                base_url: Some(world.github_url.clone()),
                push_remote: Some(Rc::new(move |_| {
                    let url = remote_url.clone();
                    Box::pin(async { Ok(url) })
                })),
                read_secret: Some(counted_catalog(options.catalog_value.clone(), &catalog_reads)),
                clock: Some(clock.clone()),
                lanes: Some(lanes.clone()),
                outbox: Some(outbox.clone()),
                fence: options.fence,
                comments: Some(observed_comments(&at, options.lose_comment.clone())),
                git: Some(observed_git(&at)),
                ..FeedbackPipelineOptions::default()
            },
        };
        let pipeline = create_feedback_pipeline(wiring.clone()).unwrap();
        let leased = pipeline.hold().await.unwrap();

        app.orchestrator.executors.register(Rc::new(ObservedCandidate {
            node: FeedbackCandidateExecutor {
                source: Some(pipeline.node_source()),
            },
            at: at.clone(),
        }));
        app.orchestrator.session_factory.set(Rc::new(ScriptedSessions {
            edit: options.agent,
            at,
            opened: Cell::new(0),
        }));
        FeedbackDaemon {
            app,
            auth,
            bindings,
            journal,
            lanes,
            outbox,
            outbox_id: feedback_outbox_id(world.repository_id).unwrap(),
            leased,
            intake,
            pipeline,
            wiring,
            reads,
            control,
            changes,
            failed_executions,
            facts: world.clone(),
            clock,
            catalog_reads,
            executing,
            runtime,
            admissions,
            registration: opening.registration.unwrap(),
            _listening: listening,
        }
    }

    /// The stages of this tenure, one at a time.
    #[track_caller]
    pub fn stages(&self) -> Rc<FeedbackStages> {
        self.pipeline.stages().unwrap()
    }

    pub async fn binding(&self) -> FeedbackBinding {
        self.bindings.get(BINDING_ID).await.unwrap().unwrap()
    }

    /// Every sealed batch in the store, read from the batch documents (readers only).
    pub async fn batches(&self) -> Vec<FeedbackBatch> {
        let stored = feedback_batches(&self.facts.store_dir()).list().await.unwrap();
        stored.into_iter().map(|stored| stored.batch).collect()
    }

    /// The lane of the world's pull request.
    pub fn key(&self) -> FeedbackLaneKey {
        self.facts.lane(self.facts.pr_number)
    }

    pub async fn events(&self) -> Vec<FeedbackEvent> {
        let query = IntakeQuery::default();
        let entries = self.journal.events(self.facts.repository_id, query).await.unwrap();
        entries.into_iter().map(|entry| entry.event).collect()
    }

    /// How many catalog values the secret-value gate has read.
    pub fn catalog_reads(&self) -> usize {
        self.catalog_reads.get()
    }

    /// Move the batcher's clock on, as time passing would.
    pub fn advance(&self, ms: i64) {
        self.clock.0.set(self.clock.0.get() + ms);
    }

    /// Wait until this daemon has nothing in flight: no admission still attaching a run's execution (it
    /// does so on a later turn, under the runtime's `dispatch` activity) and no run executing. A run that
    /// is never attached, or whose process died, stays as it is, for the recovery sweep to find.
    pub async fn settle_runs(&self) {
        let busy = || {
            let attaching = |reason: &RuntimeActivityReason| {
                matches!(
                    reason,
                    RuntimeActivityReason::Dispatch | RuntimeActivityReason::Execution
                )
            };
            self.executing.get() > 0 || self.runtime.activity().snapshot().active.iter().any(attaching)
        };
        let mut quiet = 0;
        // At most a minute.
        for _ in 0..3000 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            quiet = if busy() { 0 } else { quiet + 1 };
            if quiet == 3 {
                return;
            }
        }
    }

    async fn pass(&self) -> Passed {
        // On the heap, as in `open`: what a run needs of the stack comes on top of this.
        match Box::pin(self.pipeline.cycle()).await.unwrap() {
            FeedbackPipelineCycle::Ran {
                sealed,
                dispatched,
                recovered,
                published,
            } => Passed {
                sealed,
                dispatched,
                recovered,
                published,
            },
            _ => Passed::default(),
        }
    }

    /// One daemon cycle: intake, then the production pipeline's cycles around the debounce and the run.
    /// The first moves the new observations into lanes; past the debounce the second seals and
    /// dispatches; once the run settled the third recovers its lane to publishing and publishes it.
    pub async fn cycle(&self) -> Cycled {
        let tick = Box::pin(self.intake.tick()).await.unwrap();
        self.pass().await;
        // Past the debounce, and past the poller's next scan of the source.
        self.advance(120_000);
        let second = self.pass().await;
        self.settle_runs().await;
        let third = self.pass().await;
        Cycled {
            tick,
            sealed: second.sealed,
            dispatched: second.dispatched,
            recovered: third.recovered,
            published: third.published,
        }
    }

    /// The runs of the `address-feedback` workflow in the store.
    pub async fn runs(&self) -> Vec<RunSummary> {
        let mut runs = self.app.orchestrator.list_run_summaries().await.unwrap();
        runs.retain(|run| run.workflow_id == WORKFLOW_ID);
        runs
    }

    pub async fn close(&self) {
        self.intake.close().await;
        self.settle_runs().await;
        self.pipeline.close().await;
        self.admissions.close().await;
        self.runtime.close();
        self.registration.release().unwrap();
    }
}

/// Holds one count while a run is driven.
struct InFlight(Rc<Cell<usize>>);

impl InFlight {
    fn enter(count: &Rc<Cell<usize>>) -> Self {
        count.set(count.get() + 1);
        InFlight(count.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

fn execute(app: &App, runtime: &Rc<DaemonExecutionRuntime>, executing: &Rc<Cell<usize>>) -> ExecuteRun {
    let (orchestrator, runtime, executing) = (app.orchestrator.clone(), runtime.clone(), executing.clone());
    Rc::new(move |run_id, authority| {
        let (orchestrator, runtime) = (orchestrator.clone(), runtime.clone());
        let in_flight = InFlight::enter(&executing);
        Box::pin(async move {
            let run = Box::new(|| Box::pin(orchestrator.run(&run_id)) as _);
            let ended = runtime.with_resume_authority(&run_id, authority, run).await;
            drop(in_flight);
            ended.map(drop)
        })
    })
}

fn check_resume_authority(runtime: &Rc<DaemonExecutionRuntime>) -> ExecuteRun {
    let runtime = runtime.clone();
    Rc::new(move |run_id, authority| {
        let runtime = runtime.clone();
        Box::pin(async move { runtime.check_resume_authority(&run_id, authority).await })
    })
}

/// What this host offers to bind verify inputs, through the production function; `None` when nothing.
pub async fn feedback_verify_offer(toolchain: &[String]) -> Option<FeedbackVerifyIsolation> {
    system_feedback_verify_isolation(toolchain, &[]).await.unwrap()
}

/// Whether the cases that push run here: the host offers bound verify inputs, or the run requires them.
/// Asked once, on a thread of its own, so that a test may ask inside its runtime or before it.
pub fn pushes_here() -> bool {
    static OFFERED: OnceLock<bool> = OnceLock::new();
    let ask = || std::thread::spawn(|| local(feedback_verify_offer(&[])).is_some()).join();
    let is_offered = *OFFERED.get_or_init(|| ask().unwrap());
    let is_required = std::env::var("ORRERY_REQUIRE_VERIFY_ISOLATION").is_ok_and(|required| required == "1");
    if !is_offered && !is_required {
        eprintln!("not run: this host offers no bound verify inputs");
    }
    is_offered || is_required
}

async fn bound_verify_inputs(toolchain: &[String]) -> FeedbackVerifyIsolation {
    let offer = feedback_verify_offer(toolchain).await;
    offer.expect("this host offers no bound verify inputs (Linux with a usable system bubblewrap)")
}

fn counted_catalog(
    value: Option<Rc<dyn Fn(&str) -> Result<String>>>,
    reads: &Rc<Cell<usize>>,
) -> orrery_auth::feedback_secret::ReadFeedbackSecret {
    let reads = reads.clone();
    Rc::new(move |id, _, _| {
        reads.set(reads.get() + 1);
        let value = value
            .as_ref()
            .map_or_else(|| Ok(token(&id).to_owned()), |value| value(&id));
        Box::pin(async { value })
    })
}

fn observed_git(at: &At) -> GitRunner {
    let (at, spawn) = (at.clone(), spawn_git());
    Rc::new(move |call| {
        let (at, spawn) = (at.clone(), spawn.clone());
        let is_push = call.args.first().is_some_and(|command| command == "push");
        Box::pin(async move {
            if is_push {
                at("before-push");
            }
            let result = spawn(call).await;
            if is_push {
                at("after-push");
            }
            result
        })
    })
}

fn observed_comments(
    at: &At,
    lose: Option<Rc<dyn Fn() -> bool>>,
) -> orrery_triggers::feedback_pipeline::FeedbackCommentObserver {
    let at = at.clone();
    Rc::new(move |port| {
        Rc::new(ObservedComments {
            port,
            lose: lose.clone(),
            at: at.clone(),
        })
    })
}

struct ObservedComments {
    port: Rc<dyn FeedbackCommentPort>,
    lose: Option<Rc<dyn Fn() -> bool>>,
    at: At,
}

#[async_trait(?Send)]
impl FeedbackCommentPort for ObservedComments {
    async fn create(&self, target: CommentTarget, body: &str) -> Result<CommentCreateResult> {
        if self.lose.as_ref().is_some_and(|lose| lose()) {
            return Ok(CommentCreateResult::Unknown);
        }
        let created = self.port.create(target, body).await?;
        (self.at)("after-comment");
        Ok(created)
    }
    async fn list(&self, target: CommentTarget) -> Result<CommentListResult> {
        self.port.list(target).await
    }
}

/// Around the dispatcher's admission call.
struct ObservedAdmissions {
    admissions: Rc<AdmissionRetryModel>,
    at: At,
}

#[async_trait(?Send)]
impl TriggerAdmissions for ObservedAdmissions {
    async fn admit_retry(
        &self,
        command: &DirectAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<RetryResult<DirectAdmissionResult>> {
        (self.at)("before-admission");
        let answer = self.admissions.admit_retry(command, retry, authority).await?;
        (self.at)("after-admission");
        Ok(answer)
    }
    async fn find(
        &self,
        idempotency_key: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
    ) -> Result<RetryLookup<Json>> {
        TriggerAdmissions::find(&*self.admissions, idempotency_key, authorities).await
    }
    async fn reconcile(
        &self,
        operation_id: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
        new_admission: NewAdmission,
    ) -> Result<RetryResult<Json>> {
        TriggerAdmissions::reconcile(&*self.admissions, operation_id, authorities, new_admission).await
    }
    async fn fence(
        &self,
        idempotency_key: &str,
        workflow_id: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
    ) -> Result<RetryLookup<Json>> {
        TriggerAdmissions::fence(&*self.admissions, idempotency_key, workflow_id, authorities).await
    }
}

struct ObservedJournal {
    journal: Rc<dyn IntakeJournal>,
    at: At,
}

#[async_trait(?Send)]
impl IntakeJournal for ObservedJournal {
    async fn observe(&self, observation: IntakeObservation, options: IntakeWriteOptions) -> Result<IntakeObserved> {
        let written = self.journal.observe(observation, options).await?;
        if written.fresh && written.event.state == FeedbackEventState::Accepted {
            (self.at)("after-record");
        }
        Ok(written)
    }
    async fn tombstone(&self, target: IntakeTombstone, options: IntakeWriteOptions) -> Result<Option<IntakeObserved>> {
        self.journal.tombstone(target, options).await
    }
    async fn events(&self, repository_id: i64, query: IntakeQuery) -> Result<Vec<IntakeEntry>> {
        self.journal.events(repository_id, query).await
    }
    async fn pending(&self, repository_id: i64, consumer: &str, limit: Option<i64>) -> Result<Vec<IntakeEntry>> {
        self.journal.pending(repository_id, consumer, limit).await
    }
    async fn advance(&self, repository_id: i64, consumer: &str, seq: i64, options: IntakeWriteOptions) -> Result<()> {
        self.journal.advance(repository_id, consumer, seq, options).await
    }
    async fn history(
        &self,
        repository_id: i64,
        kind: FeedbackEventKind,
        native_id: i64,
        binding_id: Option<&str>,
    ) -> Result<Vec<FeedbackEvent>> {
        self.journal.history(repository_id, kind, native_id, binding_id).await
    }
    async fn checkpoint(&self, repository_id: i64) -> Result<Option<IntakeCheckpoint>> {
        self.journal.checkpoint(repository_id).await
    }
    async fn write_checkpoint(
        &self,
        scan: IntakeScan,
        expected_generation: i64,
        options: IntakeWriteOptions,
    ) -> Result<IntakeCheckpoint> {
        let written = self
            .journal
            .write_checkpoint(scan, expected_generation, options)
            .await?;
        (self.at)("after-checkpoint");
        Ok(written)
    }
    async fn baseline(&self, repository_id: i64, binding_id: &str) -> Result<Option<IntakeBaselineView>> {
        self.journal.baseline(repository_id, binding_id).await
    }
    async fn write_baseline(&self, baseline: IntakeBaseline, options: IntakeWriteOptions) -> Result<IntakeBaselined> {
        self.journal.write_baseline(baseline, options).await
    }
    async fn adopt(&self, target: IntakeAdoption, options: IntakeWriteOptions) -> Result<bool> {
        self.journal.adopt(target, options).await
    }
    async fn acquire_fence(&self, repository_id: i64, holder: &str, guard: Option<InboxGuard>) -> Result<InboxFence> {
        self.journal.acquire_fence(repository_id, holder, guard).await
    }
    async fn state(&self, repository_id: i64) -> Result<IntakeState> {
        self.journal.state(repository_id).await
    }
    async fn sources(&self) -> Result<Vec<i64>> {
        self.journal.sources().await
    }
}

struct ObservedPayloads {
    payloads: Rc<dyn IntakePayloadStore>,
    at: At,
}

#[async_trait(?Send)]
impl IntakePayloadStore for ObservedPayloads {
    async fn put(&self, repository_id: i64, payload: &FeedbackPayload) -> Result<StoredIntakePayload> {
        let written = self.payloads.put(repository_id, payload).await?;
        (self.at)("after-payload");
        Ok(written)
    }
    async fn get(&self, event: &FeedbackEvent) -> Result<Option<FeedbackPayload>> {
        self.payloads.get(event).await
    }
}

/// The points of the lane documents written since the last look: each is named once the lane store's
/// write has ended, which is when the lease's ownership is let go.
type Stored = Rc<RefCell<Vec<&'static str>>>;

/// The production lane store over `store_dir`, observed where it stores a batch and an intent.
fn observed_lanes(store_dir: &str, stored: &Stored) -> FeedbackLaneStore {
    let lanes = JsonFileDocumentStore::new(feedback_lane_files(store_dir).lanes, stored_feedback_lane_schema);
    let batches = ObservedDocuments {
        documents: Rc::new(feedback_batches(store_dir)),
        point_of: |_: &StoredFeedbackBatch| Some("after-batch"),
        stored: stored.clone(),
    };
    let intents = ObservedDocuments {
        documents: Rc::new(feedback_intents(store_dir)),
        // Its receipt is recorded later, on the stored intent.
        point_of: |stored: &StoredFeedbackIntent| stored.intent.receipt.is_none().then_some("after-intent"),
        stored: stored.clone(),
    };
    FeedbackLaneStore::new(Rc::new(lanes), Rc::new(batches), Some(Rc::new(intents)))
}

/// The pipeline's leases, under which every lane write runs.
struct ObservedLeases {
    leases: Rc<dyn LeaseStore>,
    stored: Stored,
    at: At,
}

#[async_trait(?Send)]
impl LeaseStore for ObservedLeases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.leases.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        let written = self.leases.with_ownership(lease, write).await;
        let stored = self.stored.take();
        written?;
        stored.into_iter().for_each(&*self.at);
        Ok(())
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.leases.acquire(request).await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.leases.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.leases.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.leases.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.leases.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.leases.force_release(resource).await
    }
}

/// A collection that notes the point of each conditional write.
struct ObservedDocuments<T> {
    documents: Rc<dyn VersionedDocumentStore<T>>,
    point_of: fn(&T) -> Option<&'static str>,
    stored: Stored,
}

#[async_trait(?Send)]
impl<T: Document> DocumentStore<T> for ObservedDocuments<T> {
    async fn get(&self, id: &str) -> Result<Option<T>> {
        self.documents.get(id).await
    }
    async fn put(&self, doc: T) -> Result<()> {
        self.documents.put(doc).await
    }
    async fn put_many(&self, docs: Vec<T>) -> Result<()> {
        self.documents.put_many(docs).await
    }
    async fn delete(&self, id: &str) -> Result<()> {
        self.documents.delete(id).await
    }
    async fn list(&self) -> Result<Vec<T>> {
        self.documents.list().await
    }
}

#[async_trait(?Send)]
impl<T: Document> VersionedDocumentStore<T> for ObservedDocuments<T> {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<T>>> {
        self.documents.get_versioned(id).await
    }
    async fn put_if_version(&self, doc: T, expected: Option<&str>) -> Result<ConditionalWriteResult<T>> {
        let point = (self.point_of)(&doc);
        let result = self.documents.put_if_version(doc, expected).await?;
        self.stored.borrow_mut().extend(point);
        Ok(result)
    }
    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<ConditionalWriteResult<T>> {
        self.documents.delete_if_version(id, expected).await
    }
    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<T>> {
        self.documents.query(query).await
    }
}

/// The effect outbox's log, observed at the intent and the outcome of each effect.
struct ObservedOutbox {
    inbox: Rc<dyn DurableInbox<FeedbackEffectRecord>>,
    at: At,
}

fn effect_point(record: &FeedbackEffectRecord) -> &'static str {
    match record {
        EffectRecord::Intent(FeedbackEffectIntent::Push(_)) => "after-push-intent",
        EffectRecord::Intent(FeedbackEffectIntent::Comment(_)) => "after-comment-intent",
        EffectRecord::Outcome(FeedbackEffectOutcome::Push(_)) => "after-push-outcome",
        EffectRecord::Outcome(FeedbackEffectOutcome::Comment(_)) => "after-comment-outcome",
    }
}

#[async_trait(?Send)]
impl DurableInbox<FeedbackEffectRecord> for ObservedOutbox {
    async fn append(
        &self,
        inbox_id: &str,
        input: InboxAppend<FeedbackEffectRecord>,
        options: InboxWriteOptions,
    ) -> Result<InboxAppended<FeedbackEffectRecord>> {
        let point = effect_point(&input.body);
        let appended = self.inbox.append(inbox_id, input, options).await?;
        (self.at)(point);
        Ok(appended)
    }
    async fn advance(
        &self,
        inbox_id: &str,
        consumer: &str,
        after: i64,
        options: InboxWriteOptions,
    ) -> Result<InboxAdvanced> {
        self.inbox.advance(inbox_id, consumer, after, options).await
    }
    async fn acquire_fence(&self, inbox_id: &str, holder: &str, options: InboxFenceOptions) -> Result<InboxFence> {
        self.inbox.acquire_fence(inbox_id, holder, options).await
    }
    async fn settle_tail(
        &self,
        inbox_id: &str,
        options: InboxSettleOptions,
    ) -> Result<Option<InboxRecord<FeedbackEffectRecord>>> {
        self.inbox.settle_tail(inbox_id, options).await
    }
    async fn get(&self, inbox_id: &str, key: &str) -> Result<Option<InboxItem<FeedbackEffectRecord>>> {
        self.inbox.get(inbox_id, key).await
    }
    async fn items(&self, inbox_id: &str, query: InboxItemQuery) -> Result<Vec<InboxItem<FeedbackEffectRecord>>> {
        self.inbox.items(inbox_id, query).await
    }
    async fn pending(
        &self,
        inbox_id: &str,
        consumer: &str,
        query: InboxItemQuery,
    ) -> Result<Vec<InboxItem<FeedbackEffectRecord>>> {
        self.inbox.pending(inbox_id, consumer, query).await
    }
    async fn state(&self, inbox_id: &str) -> Result<InboxState> {
        self.inbox.state(inbox_id).await
    }
    async fn read(&self, inbox_id: &str) -> Result<Vec<InboxRecord<FeedbackEffectRecord>>> {
        self.inbox.read(inbox_id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.inbox.list().await
    }
}

/// The engine's stores, observed inside admission before any run exists (its claim bound and its material
/// stored, then its run's execution policy reserved), and where the run is created.
fn observed_stores(stores: Stores, at: &At) -> Stores {
    Stores {
        events: Rc::new(ObservedEvents {
            events: stores.events,
            at: at.clone(),
        }),
        execution: Rc::new(ObservedExecution {
            execution: stores.execution,
            at: at.clone(),
        }),
        ..stores
    }
}

struct ObservedEvents {
    events: Rc<dyn EventStore>,
    at: At,
}

#[async_trait(?Send)]
impl EventStore for ObservedEvents {
    fn protects(&self) -> bool {
        self.events.protects()
    }
    fn observations(&self) -> Option<&dyn EventObservations> {
        self.events.observations()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.events.event_sync()
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        self.events.journal()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let appended = self.events.append(input).await?;
        if appended.event_type() == OrreryEventType::RunCreated {
            (self.at)("after-run-created");
        }
        Ok(appended)
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.events.read(run_id).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.events.read_types(run_id, types).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.events.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.events.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.events.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.events.subscribe(listener, filter)
    }
}

struct ObservedExecution {
    execution: Rc<dyn ExecutionStore>,
    at: At,
}

#[async_trait(?Send)]
impl ExecutionStore for ObservedExecution {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        self.execution.observer()
    }
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        self.execution.retry_snapshots()
    }
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.execution.get_generation(id).await
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.execution.put_generation(id, snapshot).await?;
        if id.starts_with("direct-material-") {
            (self.at)("after-admission-material");
        }
        if id.starts_with("admission-execution-intent:") {
            (self.at)("after-policy-reserved");
        }
        Ok(())
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.execution.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.execution.put_inputs(inputs).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.execution.add_sensitivity(run_id, sensitivity).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.execution.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.execution.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.execution.put_payload(r#ref, input).await
    }
}
