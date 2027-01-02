//! Experiments over real runs (#2471): the scripted agent, a real repository, a file store and restarts.
//! From packages/engine/test/evals-experiment-2471.test.ts.
//!
//! Where the original replaces a method of the orchestrator, the store or the launches it stands on do the
//! same from below: a cancel is slow or refused because its lease is.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions,
};
use orrery_admission::launch::{CapturedLaunch, LaunchCheck, LaunchSelection, Launches, RecordedLaunch};
use orrery_base::{
    AbortController, AbortSignal, ErrorCode, Json, LocalBoxFuture, OrreryError, Promise, Result, Work, json,
    system_clock,
};
use orrery_contracts::agents::HostSpec;
use orrery_contracts::agents::registry::{AgentRegistry, AgentRegistryConfig};
use orrery_core::config::parse_orrery_config;
use orrery_core::evals::{EvalEventInput, EvalJudgeAnswer, EvalJudgeAsk, EvalJudgeReply, parse_eval_suite};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::template::TemplateRegistry;
use orrery_engine::evals::experiment::{
    EvalEngine, EvalGenerations, PreparedJudge, WriteWorkflow, cancel_eval_experiment, create_experiment,
    prepare_experiment, regrade_eval_trial, run_eval_experiment,
};
use orrery_engine::evals::runner::TrialSignals;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_engine::workspace::{GitWorktreeProvider, GitWorktreeProviderOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::to_value;
use orrery_model::evals::{Cost, EvalTrialState, ExperimentState};
use orrery_model::{
    EvalEvent, EvalEventExperimentEndedOutcome as Ended, EvalGradeVerdict as Verdict, EvalSuite, EvalTrialOutcome,
    EvalTrialStatus as Status, EvalUsage, MutationActor, OrreryEventType, PermissionDecision, PermissionPolicy,
    RunStatus, WorkflowDefinition,
};
use orrery_run::generation::{GenerationMaterial, Generations, WorkflowIdentity};
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort, HumanInputQuery};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as OrchestratorSurface, OrchestratorControl as _, StartRunOptions};
use orrery_run::workspace::{LocalWorkspaceProvider, WorkspaceProvider};
use orrery_store::{
    ExecutionInputs, ExperimentAppend, ExperimentJournal, JsonlExperimentJournal, Lease, LeaseRequest, LeaseStore,
    Stores, file_stores,
};
use orrery_testkit::{ScriptedAgent, ScriptedAgents, TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::harness::Acp;
use crate::support::workflow;

pub fn on() -> OnlyFeatures {
    only_features(&["evals"])
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let author = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let output = Command::new("git")
        .args(author)
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn person(principal_id: &str) -> MutationActor {
    MutationActor::new(principal_id.to_owned())
}

pub fn owner() -> MutationActor {
    person("owner")
}

const GATED_WORKFLOW: &str = r#"
id: gated
name: Gated
version: '1'
start: start
nodes:
  start: { type: start }
  ok: { type: gate, question: Go on?, options: [go, halt] }
  done: { type: end }
  no: { type: end, outcome: failure }
edges:
  - { from: start, to: ok }
  - { from: ok, to: done, when: "choice == 'go'" }
  - { from: ok, to: no, when: "choice == 'halt'" }
"#;
/// Its gate is asked by a child run.
const NESTED_WORKFLOW: &str = r#"
id: nested
name: Nested
version: '1'
start: start
nodes:
  start: { type: start }
  child: { type: subworkflow, workflow: gated }
  done: { type: end }
edges:
  - { from: start, to: child }
  - { from: child, to: done }
"#;
const WRITES_WORKFLOW: &str = r#"
id: writes
name: Writes
version: '1'
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: Write the note.
    completion: { maxAttempts: 1 }
    produces: [{ kind: note, path: ".orrery/note.md" }]
  done: { type: end }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

// ------------------------------------------------------------------- a world

/// A person at the inbox, who should never be asked.
#[derive(Default)]
struct Person(RefCell<Vec<HumanInputKind>>);

impl HumanInputPort for Person {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        self.0.borrow_mut().push(query.kind);
        Ok(Promise::resolved(Ok(query
            .options
            .first()
            .map(|option| option.id.clone()))))
    }
}

type AfterAcquire = RefCell<Option<Box<dyn Fn(&LeaseRequest) -> Option<Duration>>>>;

/// The store's leases, whose answers can be held back.
struct Leases {
    inner: Rc<dyn LeaseStore>,
    /// How long a cancel waits before it asks for its run.
    slow_cancel: Cell<Duration>,
    after_acquire: AfterAcquire,
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.inner.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        if request.note.as_deref() == Some("cancel") {
            tokio::time::sleep(self.slow_cancel.get()).await;
        }
        let lease = self.inner.acquire(request.clone()).await?;
        let hold = self.after_acquire.borrow().as_ref().and_then(|after| after(&request));
        if let Some(hold) = hold {
            tokio::time::sleep(hold).await;
        }
        Ok(lease)
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.inner.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.inner.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.inner.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.force_release(resource).await
    }
}

/// Starts runs as the orchestrator does, or fails part way.
pub struct Admission {
    pub orchestrator: Rc<Orchestrator>,
    /// The private inputs are written, and then there is no room for the rest.
    pub no_room: Cell<bool>,
}

#[async_trait(?Send)]
impl GenerationAdmission for Admission {
    async fn validate_start_run(
        &self,
        options: StartRunOptions,
        generation: Rc<GenerationMaterial>,
    ) -> Result<LaunchCheck> {
        let own: Rc<dyn OrchestratorSurface> = self.orchestrator.clone();
        Rc::downgrade(&own).validate_start_run(options, generation).await
    }
    async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String> {
        if self.no_room.get() {
            put_inputs(&self.orchestrator, options.admission_run_id.as_deref().unwrap()).await;
            return Err(OrreryError::plain("no room"));
        }
        self.orchestrator.start_run(options, Some(generation)).await
    }
}

/// What a start leaves that got no further than its private inputs.
async fn put_inputs(orchestrator: &Orchestrator, run_id: &str) {
    let (run, workflow, version) = (run_id.to_owned(), "writes".to_owned(), "1".to_owned());
    let inputs = ExecutionInputs::new(Vec::new(), Vec::new(), run, workflow, version, Default::default());
    orchestrator.stores().execution.put_inputs(inputs).await.unwrap();
}

#[derive(Clone)]
struct Setting {
    isolated: bool,
    playbook: Json,
    judge: Option<EvalJudgeAsk>,
    dir: Rc<TempWorkspace>,
    store: &'static str,
}

struct World {
    engine: EvalEngine,
    asked: Rc<Person>,
    leases: Rc<Leases>,
    admission: Rc<Admission>,
    setting: Setting,
}

fn good_note() -> Json {
    json!({ "kinds": { "note": [{ "body": "good note" }] } })
}

fn slow() -> Json {
    json!({ "kinds": { "note": [{ "body": "good note", "delayMs": 60_000 }] } })
}

/// Each trial in a checkout of its own.
async fn isolated() -> World {
    World::new(true, good_note(), None).await
}

/// Trials in the workspace itself.
async fn shared(playbook: Json) -> World {
    World::new(false, playbook, None).await
}

async fn judged(judge: EvalJudgeAsk) -> World {
    World::new(false, good_note(), Some(judge)).await
}

impl World {
    async fn new(isolated: bool, playbook: Json, judge: Option<EvalJudgeAsk>) -> Self {
        let dir = TempWorkspace::new();
        let repo = dir.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        dir.write("repo/seed.txt", "one");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "one"]);
        Self::open(Setting {
            isolated,
            playbook,
            judge,
            dir: Rc::new(dir),
            store: "store",
        })
        .await
    }

    /// The same store and repository, as another process would open them.
    async fn restart(&self) -> Self {
        Self::open(self.setting.clone()).await
    }

    async fn restart_with(&self, change: impl FnOnce(&mut Setting)) -> Self {
        let mut setting = self.setting.clone();
        change(&mut setting);
        Self::open(setting).await
    }

    async fn open(setting: Setting) -> Self {
        let dir = setting.dir.clone();
        let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
        let spec = |id: &str, playbook: &Json| {
            to_value(
                &ScriptedAgent {
                    id: Some(id.to_owned()),
                    state_file: Some(dir.join(&format!("{id}.json"))),
                    prompt_log: Some(dir.join(&format!("{id}.log"))),
                    permissions: PermissionPolicy {
                        default: Some(PermissionDecision::Ask),
                        ..Default::default()
                    },
                    ..ScriptedAgent::new(playbook.clone())
                }
                .spec(),
            )
        };
        let poor = json!({ "kinds": { "note": [{ "body": "poor note" }] } });
        let config = parse_orrery_config(&json!({
            "hosts": [{ "id": "local", "type": "local" }],
            "remotes": [{ "id": "other", "destination": "other.invalid" }],
            "agents": [
                spec("first", &setting.playbook),
                spec("second", &poor),
                { "id": "elsewhere", "type": "orrery-daemon", "profile": "other", "workflow": "writes" },
                { "id": "missing", "command": path("no-such-agent"), "hostId": "local" },
            ],
            "roles": { "builder": "first" },
        }))
        .unwrap();
        let registry = AgentRegistryConfig {
            hosts: config.hosts.clone(),
            agents: config.agents.clone(),
            roles: config.roles.clone(),
            capabilities: config.capabilities.clone(),
            secrets: config.secrets.clone(),
        };
        let agents = AgentRegistry::from_config(registry, system_clock(), None, |spec| match spec {
            HostSpec::Local(local) => ScriptedAgents::on(LocalHost::new(local)),
            HostSpec::Ssh(_) => unreachable!("only this computer"),
        });
        let agents = Rc::new(agents.unwrap());

        let stores = file_stores(&path(setting.store), None, None).unwrap();
        let leases = Rc::new(Leases {
            inner: stores.leases.clone(),
            slow_cancel: Cell::default(),
            after_acquire: RefCell::default(),
        });
        let definitions = [GATED_WORKFLOW, NESTED_WORKFLOW, WRITES_WORKFLOW].map(workflow);
        let mut workflows = WorkflowRegistry::default();
        for definition in definitions.clone() {
            workflows.register(definition);
        }
        let mut options = OrchestratorOptions::new(
            Stores {
                leases: leases.clone(),
                ..stores
            },
            agents.clone(),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(Acp),
        );
        let asked = Rc::new(Person::default());
        options.human_input = Some(asked.clone());
        let provider: Rc<dyn WorkspaceProvider> = if setting.isolated {
            let here = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
            Rc::new(GitWorktreeProvider::new(GitWorktreeProviderOptions {
                worktree_root: Some(path("trees")),
                isolate_roots: true,
                allowed_refs: vec!["refs/heads/*".to_owned()],
                ..GitWorktreeProviderOptions::new(Rc::new(here), path("repo"))
            }))
        } else {
            Rc::new(LocalWorkspaceProvider::new(path("repo")))
        };
        options.workspace_provider = Some(provider);
        let orchestrator = Orchestrator::new(options);

        let admission = Rc::new(Admission {
            orchestrator: orchestrator.clone(),
            no_room: Cell::default(),
        });
        let assets = GenerationAssets {
            workflows: definitions.to_vec(),
            // The scripted agents play on this host. Another process has the same ones.
            agents: Some(agents),
            runtime_fingerprint: Some("scripted agents".to_owned()),
            ..Default::default()
        };
        let options = GenerationOptions {
            store: Rc::new(orchestrator.stores().execution.clone()),
            workflows: orchestrator.stores().workflows.clone(),
            load_assets: Rc::new(|_| unreachable!("the assets were given")),
            admission: admission.clone(),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let generations = ConfigurationGenerations::boot(options, &config, "test", Some(assets));
        let generations = Rc::new(generations.await.unwrap());
        orchestrator.generations.set(Some(generations.clone()));
        let nobody: EvalJudgeAsk = Rc::new(|_, _, _| panic!("nobody is judged here"));
        let judge = setting.judge.clone().unwrap_or(nobody);
        let engine = EvalEngine {
            orchestrator,
            generations,
            journal: Rc::new(JsonlExperimentJournal::new(&path(setting.store), Default::default())),
            judge: Rc::new(move |_| judge.clone()),
            patterns: None,
            on_trial_run: None,
        };
        World {
            engine,
            asked,
            leases,
            admission,
            setting,
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.setting.dir.join(name)
    }

    async fn create(&self, suite: EvalSuite) -> ExperimentState {
        let prepared = prepare_experiment(&self.engine, suite, owner()).await.unwrap();
        create_experiment(&self.engine, prepared, None).await.unwrap()
    }

    async fn go_on(&self, experiment_id: &str, signals: TrialSignals) -> Result<ExperimentState> {
        run_eval_experiment(&self.engine, experiment_id, signals).await
    }

    async fn run(&self, suite: EvalSuite) -> ExperimentState {
        let id = self.create(suite).await.experiment_id;
        self.go_on(&id, uninterrupted()).await.unwrap()
    }

    /// The same as a promise, which goes on while the test does other things.
    fn going(&self, experiment_id: &str, signals: TrialSignals) -> Promise<Result<ExperimentState>> {
        let (engine, id) = (self.engine.clone(), experiment_id.to_owned());
        Promise::start(async move { run_eval_experiment(&engine, &id, signals).await })
    }

    async fn state(&self, experiment_id: &str) -> ExperimentState {
        self.engine.journal.state(experiment_id).await.unwrap().unwrap()
    }

    async fn events(&self, experiment_id: &str) -> Vec<EvalEvent> {
        self.engine.journal.read(experiment_id).await.unwrap()
    }

    async fn cancel(&self, experiment_id: &str, actor: MutationActor) -> ExperimentState {
        cancel_eval_experiment(&self.engine.journal, experiment_id, actor)
            .await
            .unwrap()
    }

    async fn run_status(&self, run_id: &str) -> RunStatus {
        self.engine.orchestrator.get_state(run_id).await.unwrap().run.status
    }

    async fn runs(&self) -> Vec<String> {
        self.engine.orchestrator.list_runs().await.unwrap()
    }

    async fn turns(&self, run_id: &str) -> usize {
        let started = [OrreryEventType::AgentTurnStarted];
        let events = &self.engine.orchestrator.stores().events;
        events.read_types(run_id, &started).await.unwrap().len()
    }

    /// The run of the first trial, once its agent is at work.
    async fn working(&self, experiment_id: &str) -> String {
        loop {
            if let Some(run_id) = &self.state(experiment_id).await.trials[0].run_id
                && self.turns(run_id).await > 0
            {
                return run_id.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Runs `then` right after a trial's run is made, before the launch answers.
    fn after_admission(&mut self, then: impl Fn() + 'static) {
        self.engine.generations = Rc::new(After {
            inner: self.engine.generations.clone(),
            then: Rc::new(then),
        });
    }
}

struct After {
    inner: Rc<dyn EvalGenerations>,
    then: Rc<dyn Fn()>,
}

#[async_trait(?Send)]
impl Generations for After {
    fn current(&self) -> Rc<GenerationMaterial> {
        self.inner.current()
    }
    async fn restore(&self, id: &str) -> Result<Rc<GenerationMaterial>> {
        self.inner.restore(id).await
    }
}

#[async_trait(?Send)]
impl Launches for After {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        self.inner.capture_launch(selection).await
    }
    async fn restore_launch(&self, recorded: RecordedLaunch, request_id: &str) -> Result<Rc<dyn CapturedLaunch>> {
        self.inner.restore_launch(recorded, request_id).await
    }
    async fn restore_direct_launch(&self, recorded: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>> {
        Ok(Rc::new(LaunchedAfter {
            inner: self.inner.restore_direct_launch(recorded).await?,
            then: self.then.clone(),
        }))
    }
}

#[async_trait(?Send)]
impl EvalGenerations for After {
    async fn capture_unlisted(
        &self,
        write: WriteWorkflow<'_>,
    ) -> Result<(Arc<WorkflowDefinition>, Rc<dyn CapturedLaunch>)> {
        self.inner.capture_unlisted(write).await
    }
}

struct LaunchedAfter {
    inner: Rc<dyn CapturedLaunch>,
    then: Rc<dyn Fn()>,
}

#[async_trait(?Send)]
impl CapturedLaunch for LaunchedAfter {
    fn generation_id(&self) -> &str {
        self.inner.generation_id()
    }
    fn workflow(&self) -> &WorkflowIdentity {
        self.inner.workflow()
    }
    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck> {
        self.inner.validate_start_run(options).await
    }
    async fn start_run(&self, options: StartRunOptions) -> Result<String> {
        let run_id = self.inner.start_run(options).await?;
        (self.then)();
        Ok(run_id)
    }
}

pub fn uninterrupted() -> TrialSignals {
    cancelled_by(AbortSignal::never())
}

fn cancelled_by(cancel: AbortSignal) -> TrialSignals {
    TrialSignals { cancel, stop: None }
}

pub fn stopped_by(stop: &AbortController) -> TrialSignals {
    TrialSignals {
        cancel: AbortSignal::never(),
        stop: Some(stop.signal()),
    }
}

fn suite(text: &str) -> EvalSuite {
    parse_eval_suite(&format!("id: s\n{text}"), "suite").unwrap()
}

const GATED: &str = "
target: { workflow: gated }
cases: [{ id: a }]
repeats: 1
";
const WRITES: &str = "
target: { workflow: writes }
cases: [{ id: a }]
";

/// One trial in the workspace itself, by the scripted agent.
fn one() -> EvalSuite {
    suite(&format!(
        "{WRITES}repeats: 1\nworkspace: shared\ngraders: [{{ id: ended, type: outcome }}]"
    ))
}

fn verdicts(trial: &EvalTrialState) -> Vec<Verdict> {
    trial.grades.iter().map(|grade| grade.verdict).collect()
}

fn ended(state: &ExperimentState) -> Option<Ended> {
    state.ended.as_ref().map(|ended| ended.outcome)
}

fn is_finished(trial: &EvalTrialState, outcome: EvalTrialOutcome) {
    assert_eq!(
        (trial.status, trial.outcome),
        (Some(Status::Finished), Some(outcome)),
        "{trial:?}"
    );
}

// --------------------------------------------------- an experiment over real runs

#[cfg(target_os = "linux")]
mod over_real_runs {
    use std::collections::HashSet;

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn runs_two_variants_three_cases_and_two_repeats_to_a_complete_set_of_grades() {
        let _on = on();
        local(async {
            let world = isolated().await;
            let state = world
                .run(suite(
                    "
target: { workflow: writes }
cases: [{ id: a }, { id: b }, { id: c }]
variants: [{ id: old }, { id: new, overrides: { roles: { builder: second } } }]
repeats: 2
graders:
  - { id: ended, type: outcome }
  - { id: good, type: text, artifact: note, contains: good }
limits: { concurrency: 3 }
",
                ))
                .await;
            assert_eq!(ended(&state), Some(Ended::Completed));
            assert_eq!(state.trials.len(), 12);
            let mut checkouts = HashSet::new();
            for trial in &state.trials {
                is_finished(trial, EvalTrialOutcome::Success);
                let usage = trial.usage.as_ref().unwrap();
                assert_eq!((usage.turns, usage.cost_complete), (Some(1), false));
                let good = if trial.plan.variant_id == "old" {
                    Verdict::Pass
                } else {
                    Verdict::Fail
                };
                assert_eq!(verdicts(trial), [Verdict::Pass, good]);
                let run = world
                    .engine
                    .orchestrator
                    .get_state(trial.run_id.as_ref().unwrap())
                    .await
                    .unwrap()
                    .run;
                checkouts.insert(run.workspace.cwd.clone());
                let mark = run.eval_trial.as_ref().unwrap();
                assert_eq!(mark.experiment_id, state.experiment_id);
                assert_eq!(mark.trial_id, trial.plan.trial_id);
            }
            assert_eq!(checkouts.len(), 12);
            assert_eq!(state.trials[0].plan.trial_id, "a.old.1");
        });
    }

    #[test]
    fn keeps_every_trial_on_the_commit_and_configuration_it_began_with() {
        let _on = on();
        local(async {
            let world = isolated().await;
            let text = format!("{WRITES}repeats: 1\ngraders: [{{ id: ended, type: outcome }}]");
            let ExperimentState {
                experiment_id, pins, ..
            } = world.create(suite(&text)).await;
            let repo = world.dir("repo");
            world.setting.dir.write("repo/seed.txt", "two");
            git(&repo, &["commit", "-qam", "two"]);
            // The same store under a configuration whose builder is now somebody else.
            let changed = json!({ "kinds": { "note": [{ "body": "changed" }] } });
            let later = world.restart_with(|setting| setting.playbook = changed).await;
            let state = later.go_on(&experiment_id, uninterrupted()).await.unwrap();
            let run_id = state.trials[0].run_id.as_ref().unwrap();
            let made = later.engine.orchestrator.get_state(run_id).await.unwrap().run;
            let base = pins.commits.unwrap().base.unwrap();
            assert_eq!(made.workspace.root_provisioning.unwrap().base_commit, base);
            assert_ne!(git(&repo, &["rev-parse", "HEAD"]), base);
            assert_eq!(Some(made.provenance.unwrap().config_generation), pins.config_generation);
        });
    }

    #[test]
    fn records_an_experiment_once_under_an_id_its_caller_chose() {
        let _on = on();
        local(async {
            let world = isolated().await;
            let journal = &world.engine.journal;
            let first = suite(&format!("{GATED}graders: [{{ id: e, type: outcome }}]"));
            let prepared = prepare_experiment(&world.engine, first, owner()).await.unwrap();
            let id = create_experiment(&world.engine, prepared.clone(), None)
                .await
                .unwrap()
                .experiment_id;
            create_experiment(&world.engine, prepared.clone(), Some(id.clone()))
                .await
                .unwrap();
            assert_eq!(world.events(&id).await.len(), 1);
            let mut other = prepared;
            other.suite = suite(&format!("{GATED}graders: [{{ id: f, type: outcome }}]"));
            let refused = create_experiment(&world.engine, other, Some(id.clone()))
                .await
                .unwrap_err();
            assert!(refused.is(ErrorCode::ExperimentInvalid), "{refused:?}");
            assert_eq!(journal.list().await.unwrap(), [id]);
        });
    }

    #[test]
    fn refuses_before_recording_anything_when_trials_cannot_each_have_a_checkout() {
        let _on = on();
        local(async {
            let world = shared(good_note()).await;
            let wanted = suite(&format!("{GATED}graders: [{{ id: e, type: outcome }}]"));
            let refused = prepare_experiment(&world.engine, wanted, owner()).await.unwrap_err();
            assert!(refused.is(ErrorCode::EvalInvalid), "{refused:?}");
            assert_eq!(refused.details().unwrap()["issues"][0]["path"], "workspace");
            assert_eq!(world.engine.journal.list().await.unwrap(), Vec::<String>::new());
        });
    }

    #[test]
    fn the_owner_of_a_trials_run_is_recorded_before_any_of_it_executes() {
        let _on = on();
        local(async {
            let mut world = isolated().await;
            let seen = Rc::<RefCell<Vec<String>>>::default();
            let (told, orchestrator) = (seen.clone(), world.engine.orchestrator.clone());
            world.engine.on_trial_run = Some(Rc::new(move |run_id| {
                let (told, orchestrator) = (told.clone(), orchestrator.clone());
                Box::pin(async move {
                    let status = orchestrator.get_state(&run_id).await?.run.status;
                    told.borrow_mut().push(format!("{run_id} {status}"));
                    Ok(())
                })
            }));
            let state = world.run(owned()).await;
            is_finished(&state.trials[0], EvalTrialOutcome::Success);
            let run_id = state.trials[0].run_id.as_ref().unwrap();
            assert_eq!(*seen.borrow(), [format!("{run_id} created")]);
        });
    }

    #[test]
    fn a_trial_whose_owner_cannot_be_recorded_is_left_to_be_tried_again() {
        let _on = on();
        local(async {
            let mut world = isolated().await;
            world.engine.on_trial_run = Some(Rc::new(|_| Box::pin(async { Err(OrreryError::plain("no room")) })));
            let state = world.run(owned()).await;
            let trial = &state.trials[0];
            assert_eq!((trial.status, trial.attempt), (Some(Status::NotRun), 2));
            assert!(trial.reason.as_ref().unwrap().contains("no room"), "{trial:?}");
            assert_eq!(
                world.run_status(trial.run_id.as_ref().unwrap()).await,
                RunStatus::Cancelled
            );
        });
    }

    #[test]
    fn access_lost_at_a_launch_holds_the_trial_until_it_is_back_when_orrery_is_told_to_stop_there() {
        let _on = on();
        local(async {
            let mut world = isolated().await;
            let stop = AbortController::new();
            let stopping = stop.clone();
            world.engine.on_trial_run = Some(Rc::new(move |_| {
                stopping.abort_default();
                Box::pin(async { Err(OrreryError::plain("no access")) })
            }));
            let id = world.create(owned()).await.experiment_id;
            let held = world.go_on(&id, stopped_by(&stop)).await.unwrap();
            assert_eq!(ended(&held), None);
            assert_eq!(
                (held.trials[0].status, held.trials[0].attempt),
                (Some(Status::NotRun), 1)
            );
            world.engine.on_trial_run = None;
            let state = world.go_on(&id, uninterrupted()).await.unwrap();
            is_finished(&state.trials[0], EvalTrialOutcome::Success);
            assert_eq!(state.trials[0].attempt, 2);
        });
    }

    fn owned() -> EvalSuite {
        suite(&format!(
            "{GATED}answers: {{ ok: go }}\ngraders: [{{ id: ended, type: outcome }}]"
        ))
    }
}

// ------------------------------------------------------------ what a trial may ask

fn in_the_workspace(workflow: &str, answers: &str) -> EvalSuite {
    let gated = GATED.replace("workflow: gated", &format!("workflow: {workflow}"));
    suite(&format!(
        "{gated}workspace: shared\ngraders: [{{ id: ended, type: outcome }}]\n{answers}"
    ))
}

#[test]
fn answers_a_gate_as_the_suite_says_and_asks_nobody() {
    let _on = on();
    local(async {
        let world = shared(good_note()).await;
        let go = world.run(in_the_workspace("gated", "answers: { ok: go }")).await;
        is_finished(&go.trials[0], EvalTrialOutcome::Success);
        assert_eq!(verdicts(&go.trials[0]), [Verdict::Pass]);
        let halt = world.run(in_the_workspace("gated", "answers: { ok: halt }")).await;
        is_finished(&halt.trials[0], EvalTrialOutcome::Failure);
        assert_eq!(verdicts(&halt.trials[0]), [Verdict::Fail]);
        assert!(world.asked.0.borrow().is_empty());
    });
}

#[test]
fn stops_at_a_gate_the_suite_does_not_answer_and_leaves_no_run_going() {
    let _on = on();
    local(async {
        let world = shared(good_note()).await;
        let state = world.run(in_the_workspace("gated", "")).await;
        let trial = &state.trials[0];
        assert_eq!(
            (trial.status, trial.attempt, trial.round),
            (Some(Status::NeedsPerson), 1, 0)
        );
        assert!(trial.reason.as_ref().unwrap().contains("\"ok\""), "{trial:?}");
        assert_eq!(
            world.run_status(trial.run_id.as_ref().unwrap()).await,
            RunStatus::Cancelled
        );
        assert!(world.asked.0.borrow().is_empty());
    });
}

#[test]
fn holds_to_the_same_in_a_child_run() {
    let _on = on();
    local(async {
        let world = shared(good_note()).await;
        let go = world.run(in_the_workspace("nested", "answers: { ok: go }")).await;
        is_finished(&go.trials[0], EvalTrialOutcome::Success);
        let left = world.run(in_the_workspace("nested", "")).await;
        assert_eq!(left.trials[0].status, Some(Status::NeedsPerson));
        assert!(world.asked.0.borrow().is_empty());
    });
}

#[test]
fn stops_when_an_agent_asks_for_permission_whatever_the_suite_answers() {
    let _on = on();
    local(async {
        let asks = json!({ "kinds": { "note": [{ "body": "good note", "askPermission": true }] } });
        let world = shared(asks).await;
        let state = world.run(one()).await;
        let trial = &state.trials[0];
        assert_eq!(trial.status, Some(Status::NeedsPerson));
        assert_eq!(
            trial.reason.as_deref(),
            Some("an agent asked for permission to use a tool")
        );
        assert!(world.asked.0.borrow().is_empty());
    });
}

#[test]
fn a_trial_whose_agent_cannot_be_used_is_tried_once_more_and_counts_for_nobody() {
    let _on = on();
    local(async {
        let world = shared(good_note()).await;
        let state = world
            .run(suite(&format!(
                "{WRITES}repeats: 1
workspace: shared
variants: [{{ id: old, overrides: {{ roles: {{ builder: missing }} }} }}]
graders: [{{ id: ended, type: outcome }}]"
            )))
            .await;
        let trial = &state.trials[0];
        assert_eq!(
            (trial.status, trial.attempt, trial.round),
            (Some(Status::NotRun), 2, 0),
            "{trial:?}"
        );
        assert_eq!(ended(&state), Some(Ended::Completed));
    });
}

// ---------------------------------------------------------- stopping and starting again

fn by_the_owner(event: Option<&EvalEvent>) {
    let Some(EvalEvent::ExperimentEnded(ended)) = event else {
        panic!("not ended: {event:?}");
    };
    assert_eq!(ended.actor, Some(owner()));
}

#[test]
fn cancelling_ends_the_run_that_was_going() {
    let _on = on();
    local(async {
        let world = shared(slow()).await;
        let id = world.create(one()).await.experiment_id;
        let cancel = AbortController::new();
        let going = world.going(&id, cancelled_by(cancel.signal()));
        let run_id = world.working(&id).await;
        world.cancel(&id, owner()).await;
        cancel.abort_default();
        let state = going.await.unwrap();
        assert_eq!(state.trials[0].status, Some(Status::Cancelled));
        assert_eq!(ended(&state), Some(Ended::Cancelled));
        by_the_owner(world.events(&id).await.last());
        assert_eq!(world.run_status(&run_id).await, RunStatus::Cancelled);
    });
}

/// Without its leases and locks: they come and go while it is copied, and one that is copied is never let go.
fn copy_store(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    std::fs::set_permissions(to, std::fs::metadata(from).unwrap().permissions()).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if name == "leases" || name.ends_with(".lock") {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_store(&entry.path(), &to.join(name));
        } else {
            std::fs::copy(entry.path(), to.join(name)).unwrap();
        }
    }
}

#[test]
fn records_a_trial_cut_off_in_the_middle_of_a_step_as_unknown_and_ends_its_run() {
    let _on = on();
    local(async {
        let world = shared(slow()).await;
        let id = world.create(one()).await.experiment_id;
        let stop = AbortController::new();
        let going = world.going(&id, stopped_by(&stop));
        let run_id = world.working(&id).await;
        // What a killed process leaves: a store in which the step started and never ended, and an old lease.
        copy_store(&world.dir("store"), &world.dir("left"));
        stop.abort_default();
        assert_eq!(ended(&going.await.unwrap()), None);
        world
            .engine
            .orchestrator
            .cancel(&run_id, None, None, None)
            .await
            .unwrap();
        let later = world.restart_with(|setting| setting.store = "left").await;
        let state = later.go_on(&id, uninterrupted()).await.unwrap();
        let trial = &state.trials[0];
        assert_eq!(trial.run_id.as_ref(), Some(&run_id));
        assert_eq!(
            (trial.status, trial.attempt, trial.round),
            (Some(Status::Unknown), 1, 0)
        );
        assert_eq!(later.run_status(&run_id).await, RunStatus::Cancelled);
        assert_eq!(ended(&state), Some(Ended::Completed));
    });
}

async fn a_cancel_while_starting(world: World, id: &str, cancel: &AbortController) {
    // Slow enough that a run handed over meanwhile would have asked its agent.
    world.leases.slow_cancel.set(Duration::from_secs(1));
    let state = world.go_on(id, cancelled_by(cancel.signal())).await.unwrap();
    let trial = &state.trials[0];
    assert_eq!((trial.status, trial.attempt), (Some(Status::Cancelled), 1));
    let run_id = trial.run_id.as_ref().unwrap();
    assert_eq!(world.run_status(run_id).await, RunStatus::Cancelled);
    assert_eq!(world.turns(run_id).await, 0);
    assert!(!world.dir("first.log").exists());
}

#[test]
fn a_cancel_that_arrives_while_the_run_is_made_stops_it_before_any_agent_is_asked() {
    let _on = on();
    local(async {
        let mut world = shared(slow()).await;
        let id = world.create(one()).await.experiment_id;
        let cancel = AbortController::new();
        let then = cancel.clone();
        world.after_admission(move || then.abort_default());
        a_cancel_while_starting(world, &id, &cancel).await;
    });
}

#[test]
fn a_cancel_that_arrives_while_its_owner_is_recorded_stops_it_before_any_agent_is_asked() {
    let _on = on();
    local(async {
        let mut world = shared(slow()).await;
        let id = world.create(one()).await.experiment_id;
        let cancel = AbortController::new();
        let then = cancel.clone();
        world.engine.on_trial_run = Some(Rc::new(move |_| {
            then.abort_default();
            Box::pin(async { Ok(()) })
        }));
        a_cancel_while_starting(world, &id, &cancel).await;
    });
}

#[test]
fn a_cancel_refused_because_the_run_is_just_being_handed_over_is_not_lost() {
    let _on = on();
    local(async {
        let world = shared(slow()).await;
        let id = world.create(one()).await.experiment_id;
        let cancel = AbortController::new();
        let cancels = Rc::<Cell<usize>>::default();
        // The run has its lease and is not live yet when the cancel comes, so it is refused.
        *world.leases.after_acquire.borrow_mut() = Some(Box::new({
            let (cancel, cancels) = (cancel.clone(), cancels.clone());
            move |request| {
                if request.note.as_deref() == Some("cancel") {
                    cancels.set(cancels.get() + 1);
                    return None;
                }
                // Who drives a run names its workflow.
                if request.note.as_deref() != Some("writes") {
                    return None;
                }
                cancel.abort_default();
                Some(Duration::from_millis(200))
            }
        }));
        let state = world.go_on(&id, cancelled_by(cancel.signal())).await.unwrap();
        // Refused once. The engine then waits for the run to be live and stops it there (#2665).
        assert_eq!(cancels.get(), 1);
        assert_eq!(state.trials[0].status, Some(Status::Cancelled));
        let run_id = state.trials[0].run_id.as_ref().unwrap();
        assert_eq!(world.run_status(run_id).await, RunStatus::Cancelled);
    });
}

async fn held_elsewhere(cancelled: bool) {
    let mut world = shared(good_note()).await;
    let id = world.create(one()).await.experiment_id;
    let stop = AbortController::new();
    let then = stop.clone();
    world.after_admission(move || then.abort_default());
    let left = world.go_on(&id, stopped_by(&stop)).await.unwrap();
    let run_id = left.trials[0].run_id.clone().unwrap();
    let leases = &world.engine.orchestrator.stores().leases;
    let request = LeaseRequest {
        resource: format!("run:{run_id}"),
        holder: "someone-else".to_owned(),
        ttl_ms: Some(600_000),
        note: None,
    };
    let lease = leases.acquire(request).await.unwrap();
    if cancelled {
        world.cancel(&id, owner()).await;
    }

    let later = world.restart().await;
    let refused = later.go_on(&id, uninterrupted()).await.unwrap_err();
    assert!(refused.is(ErrorCode::RunLeased), "{refused:?}");
    let held = later.state(&id).await;
    assert_eq!(ended(&held), None);
    let trial = &held.trials[0];
    assert_eq!(
        (trial.run_id.as_ref(), trial.attempt, trial.status),
        (Some(&run_id), 1, None)
    );
    assert_eq!(later.runs().await, std::slice::from_ref(&run_id));

    leases.release(&lease).await.unwrap();
    let state = later.go_on(&id, uninterrupted()).await.unwrap();
    let trial = &state.trials[0];
    let status = if cancelled { Status::Cancelled } else { Status::Finished };
    assert_eq!(
        (trial.run_id.as_ref(), trial.attempt, trial.status),
        (Some(&run_id), 1, Some(status))
    );
}

#[test]
fn says_a_run_leased_elsewhere_is_held_when_cancelled_records_no_end_and_starts_no_other() {
    let _on = on();
    local(held_elsewhere(true));
}

#[test]
fn says_a_run_leased_elsewhere_is_held_when_continued_records_no_end_and_starts_no_other() {
    let _on = on();
    local(held_elsewhere(false));
}

#[test]
fn leaves_a_run_made_while_orrery_stops_for_the_next_start_unexecuted() {
    let _on = on();
    local(async {
        let mut world = shared(good_note()).await;
        let id = world.create(one()).await.experiment_id;
        let stop = AbortController::new();
        let then = stop.clone();
        world.after_admission(move || then.abort_default());
        let held = world.go_on(&id, stopped_by(&stop)).await.unwrap();
        let run_id = held.trials[0].run_id.clone().unwrap();
        assert_eq!(world.run_status(&run_id).await, RunStatus::Created);
        let later = world.restart().await;
        let state = later.go_on(&id, uninterrupted()).await.unwrap();
        is_finished(&state.trials[0], EvalTrialOutcome::Success);
        assert_eq!(
            (state.trials[0].run_id.as_ref(), state.trials[0].attempt),
            (Some(&run_id), 1)
        );
    });
}

async fn started(world: &World, id: &str, run_id: &str) {
    let started = EvalEventInput::TrialStarted {
        trial_id: "a.baseline.1".to_owned(),
        attempt: 1,
        run_id: run_id.to_owned(),
    };
    world.engine.journal.append(id, started).await.unwrap();
}

#[test]
fn never_tries_a_second_run_after_a_start_that_was_refused_or_killed_part_way() {
    let _on = on();
    for killed in [false, true] {
        local(async {
            let world = shared(good_note()).await;
            let id = world.create(one()).await.experiment_id;
            // Its private inputs were written and its first event was not.
            if killed {
                let run_id = "run_00000000-0000-4000-8000-000000000002";
                started(&world, &id, run_id).await;
                put_inputs(&world.engine.orchestrator, run_id).await;
            } else {
                world.admission.no_room.set(true);
            }
            let state = world.go_on(&id, uninterrupted()).await.unwrap();
            assert_eq!(
                (state.trials[0].attempt, state.trials[0].status),
                (1, Some(Status::Unknown))
            );
            assert_eq!(world.runs().await, Vec::<String>::new());
        });
    }
}

#[test]
fn stays_cancelled_after_a_restart() {
    let _on = on();
    local(async {
        let world = shared(good_note()).await;
        let mut two = one();
        two.repeats = 2;
        let id = world.create(two).await.experiment_id;
        let asked = world.cancel(&id, owner()).await;
        // Asked again, by anyone: the first stands.
        assert_eq!(world.cancel(&id, person("other")).await, asked);
        let later = world.restart().await;
        let state = later.go_on(&id, uninterrupted()).await.unwrap();
        assert_eq!(ended(&state), Some(Ended::Cancelled));
        by_the_owner(later.events(&id).await.last());
        assert_eq!(later.runs().await, Vec::<String>::new());
    });
}

#[test]
fn starts_the_reserved_run_after_a_crash_between_the_record_and_the_launch() {
    let _on = on();
    local(async {
        let world = shared(good_note()).await;
        let id = world.create(one()).await.experiment_id;
        let run_id = "run_00000000-0000-4000-8000-000000000001";
        started(&world, &id, run_id).await;
        let later = world.restart().await;
        let state = later.go_on(&id, uninterrupted()).await.unwrap();
        is_finished(&state.trials[0], EvalTrialOutcome::Success);
        assert_eq!(
            (state.trials[0].run_id.as_deref(), state.trials[0].attempt),
            (Some(run_id), 1)
        );
        assert_eq!(later.runs().await, [run_id]);
    });
}

/// A journal that dies as a trial's end is written.
struct Dies(Rc<dyn ExperimentJournal>);

#[async_trait(?Send)]
impl ExperimentJournal for Dies {
    async fn append(&self, experiment_id: &str, input: EvalEventInput) -> Result<ExperimentAppend> {
        if matches!(input, EvalEventInput::TrialFinished { .. }) {
            return Err(OrreryError::plain("the process died"));
        }
        self.0.append(experiment_id, input).await
    }
    async fn read(&self, experiment_id: &str) -> Result<Vec<EvalEvent>> {
        self.0.read(experiment_id).await
    }
    async fn state(&self, experiment_id: &str) -> Result<Option<ExperimentState>> {
        self.0.state(experiment_id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.0.list().await
    }
}

#[test]
fn does_no_work_twice_after_a_crash_that_followed_the_launch() {
    let _on = on();
    local(async {
        let mut world = shared(good_note()).await;
        let id = world.create(one()).await.experiment_id;
        // Its run is over and nothing says so.
        world.engine.journal = Rc::new(Dies(world.engine.journal.clone()));
        let died = world.go_on(&id, uninterrupted()).await.unwrap_err();
        assert_eq!(died.message(), "the process died");
        let later = world.restart().await;
        let state = later.go_on(&id, uninterrupted()).await.unwrap();
        let trial = &state.trials[0];
        assert_eq!(
            (trial.attempt, trial.status, trial.round),
            (1, Some(Status::Finished), 1)
        );
        let run_id = trial.run_id.clone().unwrap();
        assert_eq!(later.runs().await, std::slice::from_ref(&run_id));
        assert_eq!(later.turns(&run_id).await, 1);
    });
}

#[test]
fn is_run_by_one_caller_at_a_time() {
    let _on = on();
    local(async {
        let world = shared(slow()).await;
        let id = world.create(one()).await.experiment_id;
        let cancel = AbortController::new();
        let going = world.going(&id, cancelled_by(cancel.signal()));
        world.working(&id).await;
        let refused = world.go_on(&id, uninterrupted()).await.unwrap_err();
        assert!(refused.is(ErrorCode::RunLeased), "{refused:?}");
        cancel.abort_default();
        going.await.unwrap();
    });
}

#[test]
fn a_step_another_daemon_would_run_is_refused_before_anything_is_recorded() {
    let _on = on();
    local(async {
        let world = shared(good_note()).await;
        let far = suite(&format!(
            "{WRITES}workspace: shared
variants: [{{ id: near }}, {{ id: far, overrides: {{ roles: {{ builder: elsewhere }} }} }}]
graders: [{{ id: ended, type: outcome }}]"
        ));
        let refused = prepare_experiment(&world.engine, far, owner()).await.unwrap_err();
        assert!(refused.is(ErrorCode::EvalInvalid), "{refused:?}");
        let issues = &refused.details().unwrap()["issues"];
        assert_eq!(issues.as_array().unwrap().len(), 1, "{issues}");
        assert_eq!(issues[0]["path"], "variants.1");
        assert!(issues[0]["message"].as_str().unwrap().contains("\"build\""), "{issues}");
    });
}

// ------------------------------------------------------------------ judges

#[test]
fn judges_are_named_before_anything_is_recorded_by_the_agent_the_configuration_gives_them() {
    let _on = on();
    local(async {
        let world = shared(good_note()).await;
        let asks = suite(
            "
target: { workflow: writes }
cases:
  - id: a
    graders: [{ id: own, type: judge, agent: second, rubric: Is it short?, artifacts: [note] }]
variants: [{ id: old, overrides: { roles: { builder: second } } }]
workspace: shared
graders: [{ id: kind, type: judge, agent: { role: builder }, rubric: Is it kind?, artifacts: [note] }]
",
        );
        let prepared = prepare_experiment(&world.engine, asks, owner()).await.unwrap();
        let judge = |grader_id: &str, case_id: Option<&str>, agent_id: &str| PreparedJudge {
            grader_id: grader_id.to_owned(),
            case_id: case_id.map(str::to_owned),
            agent_id: agent_id.to_owned(),
            model: None,
            artifacts: vec!["note".to_owned()],
        };
        assert_eq!(
            prepared.judges,
            [judge("kind", None, "first"), judge("own", Some("a"), "second")]
        );
        assert_eq!(world.engine.journal.list().await.unwrap(), Vec::<String>::new());
    });
}

fn half_a_dollar(verdict: &str) -> EvalJudgeReply {
    EvalJudgeReply {
        agent_id: Some("first".to_owned()),
        model: None,
        usage: EvalUsage {
            turns: None,
            costs: vec![usd(0.5)],
            cost_complete: true,
        },
        answer: EvalJudgeAnswer::Text(json!({ "verdict": verdict, "score": null, "reason": "because" }).to_string()),
    }
}

fn usd(amount: f64) -> Cost {
    Cost {
        currency: "USD".to_owned(),
        amount,
    }
}

#[test]
fn sends_a_judge_only_the_artifacts_its_grader_names_and_grades_again_without_a_run() {
    let _on = on();
    local(async {
        let sent = Rc::<RefCell<Vec<String>>>::default();
        let verdict = Rc::new(Cell::new("fail"));
        let on_asked = Rc::<RefCell<Option<AbortController>>>::default();
        let judge: EvalJudgeAsk = Rc::new({
            let (sent, verdict, on_asked) = (sent.clone(), verdict.clone(), on_asked.clone());
            move |_, question, _| {
                sent.borrow_mut().push(question.text);
                if let Some(stop) = &*on_asked.borrow() {
                    stop.abort_default();
                }
                let reply = half_a_dollar(verdict.get());
                Box::pin(async { Ok(reply) })
            }
        });
        let world = judged(judge).await;
        let state = world
            .run(suite(&format!(
                "{WRITES}repeats: 1
workspace: shared
graders:
  - {{ id: kind, type: judge, agent: {{ role: builder }}, rubric: Is it kind?, artifacts: [note] }}
  - {{ id: ended, type: outcome }}"
            )))
            .await;
        let ids: Vec<&str> = state.trials[0].grades.iter().map(|grade| &*grade.grader_id).collect();
        assert_eq!(ids, ["kind", "ended"]);
        assert_eq!(verdicts(&state.trials[0]), [Verdict::Fail, Verdict::Pass]);
        assert!(sent.borrow()[0].contains("good note"));
        // Only what trials spent and judges cost: half a dollar for the one question so far.
        assert_eq!(state.spent, [usd(0.5)]);
        verdict.set("pass");
        let id = &state.experiment_id;
        let again = regrade_eval_trial(&world.engine, id, "a.baseline.1", uninterrupted())
            .await
            .unwrap();
        assert_eq!(again.trials[0].round, 2);
        assert_eq!(verdicts(&again.trials[0]), [Verdict::Pass, Verdict::Pass]);
        assert_eq!(world.runs().await.len(), 1);

        // Cancelled while its judge was answering: the grades stand, and what it cost still counts.
        verdict.set("fail");
        let stop = AbortController::new();
        *on_asked.borrow_mut() = Some(stop.clone());
        let cancelled = || cancelled_by(stop.signal());
        let stopped = regrade_eval_trial(&world.engine, id, "a.baseline.1", cancelled())
            .await
            .unwrap();
        assert_eq!(stopped.trials[0].round, 3);
        assert_eq!(verdicts(&stopped.trials[0]), [Verdict::Pass, Verdict::Pass]);
        assert_eq!(stopped.spent, [usd(1.5)]);
        // Cancelled before anything was asked: nothing to record.
        let nothing = regrade_eval_trial(&world.engine, id, "a.baseline.1", cancelled())
            .await
            .unwrap();
        assert_eq!(nothing.seq, stopped.seq);
    });
}

/// Judges that answer `verdict` when let go, whatever is aborted meanwhile.
struct SlowJudge {
    ask: EvalJudgeAsk,
    sent: Rc<Cell<usize>>,
    released: AbortController,
    both_sent: AbortController,
}

impl SlowJudge {
    fn new(verdict: &'static str) -> Self {
        let sent = Rc::<Cell<usize>>::default();
        let (released, both_sent) = (AbortController::new(), AbortController::new());
        let (count, let_go, busy) = (sent.clone(), released.signal(), both_sent.clone());
        let ask: EvalJudgeAsk = Rc::new(move |_, _, options| {
            let (count, let_go, busy) = (count.clone(), let_go.clone(), busy.clone());
            Box::pin(async move {
                if let Some(before_send) = &options.before_send {
                    before_send().await?;
                }
                count.set(count.get() + 1);
                if count.get() == 2 {
                    busy.abort_default();
                }
                let_go.wait().await;
                Ok(half_a_dollar(verdict))
            }) as LocalBoxFuture<'static, _>
        });
        SlowJudge {
            ask,
            sent,
            released,
            both_sent,
        }
    }

    fn let_go(&self) {
        self.released.abort_default();
    }

    async fn busy(&self) {
        self.both_sent.signal().wait().await;
    }
}

/// Two are asked at once, so the third is still waiting when the lease goes.
fn three() -> EvalSuite {
    let judges = ["one", "two", "three"].map(|id| {
        format!("  - {{ id: {id}, type: judge, agent: {{ role: builder }}, rubric: Is it {id}?, artifacts: [note] }}\n")
    });
    suite(&format!(
        "{WRITES}repeats: 1\nworkspace: shared\ngraders:\n{}",
        judges.concat()
    ))
}

#[test]
fn judges_are_asked_nothing_more_and_grade_nothing_for_a_process_that_lost_the_experiment() {
    let _on = on();
    local(async {
        let old = SlowJudge::new("fail");
        let world = judged(old.ask.clone()).await;
        let id = world.create(three()).await.experiment_id;
        let going = world.going(&id, uninterrupted());
        old.busy().await;
        let leases = &world.engine.orchestrator.stores().leases;
        leases.force_release(&format!("experiment:{id}")).await.unwrap();

        // The next owner is at the same trial, with its judges asked, when the first ones answer.
        let next = SlowJudge::new("pass");
        let later = world
            .restart_with(|setting| setting.judge = Some(next.ask.clone()))
            .await;
        let going_on = later.going(&id, uninterrupted());
        next.busy().await;
        old.let_go();
        let lost = going.await.unwrap_err();
        assert!(lost.is(ErrorCode::RunLeased), "{lost:?}");
        assert_eq!(old.sent.get(), 2);
        assert_eq!(later.state(&id).await.trials[0].round, 0);

        next.let_go();
        let state = going_on.await.unwrap();
        assert_eq!(ended(&state), Some(Ended::Completed));
        assert_eq!(verdicts(&state.trials[0]), [Verdict::Pass; 3]);
        assert_eq!(next.sent.get(), 3);
        assert_eq!(state.spent, [usd(1.5)]);
        let events = later.events(&id).await;
        let last = |event: &&EvalEvent| matches!(event, EvalEvent::TrialGraded(_) | EvalEvent::ExperimentEnded(_));
        assert_eq!(events.iter().filter(last).count(), 2);
        assert_eq!(later.runs().await.len(), 1);
    });
}

#[test]
fn judges_add_no_round_to_a_trial_graded_again_by_a_process_that_lost_the_experiment() {
    let _on = on();
    local(async {
        let first = SlowJudge::new("pass");
        first.let_go();
        let world = judged(first.ask.clone()).await;
        let ExperimentState {
            experiment_id: id, seq, ..
        } = world.run(three()).await;

        let old = SlowJudge::new("fail");
        let again = world
            .restart_with(|setting| setting.judge = Some(old.ask.clone()))
            .await;
        let (engine, own) = (again.engine.clone(), id.clone());
        let going =
            Promise::start(async move { regrade_eval_trial(&engine, &own, "a.baseline.1", uninterrupted()).await });
        old.busy().await;
        let leases = &world.engine.orchestrator.stores().leases;
        leases.force_release(&format!("experiment:{id}")).await.unwrap();
        old.let_go();
        let lost = going.await.unwrap_err();
        assert!(lost.is(ErrorCode::RunLeased), "{lost:?}");
        assert_eq!(old.sent.get(), 2);
        assert_eq!(world.state(&id).await.seq, seq);
    });
}

#[test]
fn judges_are_left_for_the_next_start_when_orrery_stops_and_nothing_is_recorded() {
    let _on = on();
    local(async {
        let stop = AbortController::new();
        let asked = Rc::<Cell<usize>>::default();
        // As the agent's own asker does: it settles without an answer once it is aborted.
        let judge: EvalJudgeAsk = Rc::new({
            let (stop, asked) = (stop.clone(), asked.clone());
            move |_, _, options| {
                asked.set(asked.get() + 1);
                stop.abort_default();
                assert!(options.signal.aborted());
                let reply = EvalJudgeReply {
                    agent_id: Some("first".to_owned()),
                    model: None,
                    usage: EvalUsage {
                        turns: None,
                        costs: Vec::new(),
                        cost_complete: false,
                    },
                    answer: EvalJudgeAnswer::Failed("It was stopped.".to_owned()),
                };
                Box::pin(async { Ok(reply) })
            }
        });
        let world = judged(judge).await;
        let id = world.create(three()).await.experiment_id;
        let state = world.go_on(&id, stopped_by(&stop)).await.unwrap();
        assert_eq!(ended(&state), None);
        assert_eq!(
            (state.trials[0].status, state.trials[0].round),
            (Some(Status::Finished), 0)
        );
        assert_eq!(asked.get(), 1);

        let next = SlowJudge::new("pass");
        next.let_go();
        let later = world
            .restart_with(|setting| setting.judge = Some(next.ask.clone()))
            .await;
        let done = later.go_on(&id, uninterrupted()).await.unwrap();
        assert_eq!(verdicts(&done.trials[0]), [Verdict::Pass; 3]);
        assert_eq!(later.runs().await.len(), 1);
    });
}
