//! A prompt template tested by itself (#2472), over real runs of the scripted agent. From
//! packages/engine/test/evals-prompt-2472.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_admission::launch::{LaunchPurpose, LaunchSelection, Launches as _};
use orrery_base::{AbortController, ErrorCode, Json, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::HostSpec;
use orrery_contracts::agents::registry::{AgentRegistry, AgentRegistryConfig};
use orrery_core::config::parse_orrery_config;
use orrery_core::evals::{EvalJudgeAnswer, EvalJudgeAsk, EvalJudgeReply, parse_eval_suite};
use orrery_core::template::{TemplateRegistry, parse_prompt_template};
use orrery_engine::evals::experiment::{
    EvalEngine, PreparedExperiment, create_experiment, prepare_experiment, regrade_eval_trial, run_eval_experiment,
};
use orrery_engine::evals::runner::TrialSignals;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, parse, to_value};
use orrery_model::admission_retry::{AdmissionRetryFaults, RetryOptions};
use orrery_model::evals::ExperimentState;
use orrery_model::submission::{DirectAdmissionAuthority, DirectAdmissionCommand};
use orrery_model::{
    EvalEventExperimentEndedOutcome as Ended, EvalGradeVerdict as Verdict, EvalSuite, EvalTarget, EvalTargetWorkflow,
    EvalTrial, EvalTrialOutcome, EvalTrialStatus, EvalUsage, MutationActor, PromptTemplate, RunOrigin, RunOutcome,
    RunStatus, WorkflowDefinition,
};
use orrery_run::generation::GenerationSnapshot;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{
    FileRetryClaimStore, JsonlExperimentJournal, RetryClaimStoreOptions, WorkflowVersionStore, file_stores,
};
use orrery_testkit::{ScriptedAgent, ScriptedAgents, TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::evals_experiment::{Admission, on, owner, stopped_by, uninterrupted};
use crate::harness::Acp;
use crate::support::workflow;

/// A person's own workflow around the same template.
const BY_HAND: &str = "
id: by-hand
name: By hand
start: start
nodes:
  start: { type: start }
  check:
    type: agent
    agent: { role: reviewer }
    template: review
    produces: [{ kind: review, path: .orrery/evals/review.md }]
  done: { type: end }
edges:
  - { from: start, to: check }
  - { from: check, to: done }
";

fn templates() -> Vec<PromptTemplate> {
    let template = |id: &str, body: &str| {
        let text = format!("---\nid: {id}\nproduces: review\n---\n{body}\n{{{{> about }}}}");
        parse_prompt_template(&text, None).unwrap()
    };
    let about = "---\nid: about\n---\nWork in {{ workspace.cwd }}. {{ memory }}";
    let against = "---\nid: against\nproduces: review\n---\n{{#if artifacts.spec}}{{ artifacts.spec.data.risk }}|\
                   {{ artifacts.spec.content }}|{{ inputs.testReport.content }}|{{else}}no spec|{{/if}}END";
    vec![
        template("review", "Review this change: {{ vars.diff }}"),
        parse_prompt_template(against, None).unwrap(),
        template(
            "strict/review",
            "Review this change as strictly as you can: {{ vars.diff }}",
        ),
        parse_prompt_template(about, None).unwrap(),
    ]
}

struct World {
    dir: Rc<TempWorkspace>,
    engine: EvalEngine,
    generations: Rc<ConfigurationGenerations>,
    kept: Rc<Kept>,
}

async fn world() -> World {
    world_with(Own::default()).await
}

async fn world_with(own: Own) -> World {
    let dir = TempWorkspace::new();
    std::fs::create_dir(dir.join("work")).unwrap();
    open_with(Rc::new(dir), own).await.unwrap()
}

fn finding() -> Json {
    json!({ "body": "a finding" })
}

/// The daemon's configuration of `dir`, as another process would open it, with these workflows too.
async fn open(dir: Rc<TempWorkspace>, extra: Vec<WorkflowDefinition>) -> Result<World> {
    let own = Own {
        extra,
        ..Own::default()
    };
    open_with(dir, own).await
}

/// What one world has of its own.
struct Own {
    extra: Vec<WorkflowDefinition>,
    /// Known to the engine only, not to the configuration.
    unlisted: Option<WorkflowDefinition>,
    /// What the agent does when it is asked for a review.
    makes: Json,
    judge: Option<EvalJudgeAsk>,
}

impl Default for Own {
    fn default() -> Self {
        Own {
            extra: Vec::new(),
            unlisted: None,
            makes: finding(),
            judge: None,
        }
    }
}

type Answer = Box<dyn Fn() -> Result<Option<WorkflowDefinition>>>;

/// The recorded workflows, until `answer` is set: then every read gets that.
struct Kept {
    recorded: Rc<dyn WorkflowVersionStore>,
    answer: RefCell<Option<Answer>>,
}

#[async_trait(?Send)]
impl WorkflowVersionStore for Kept {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        if let Some(answer) = &*self.answer.borrow() {
            return answer();
        }
        self.recorded.get(id, version).await
    }

    async fn put(&self, def: &WorkflowDefinition) -> Result<bool> {
        self.recorded.put(def).await
    }

    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        self.recorded.versions(id).await
    }
}

async fn open_with(dir: Rc<TempWorkspace>, own: Own) -> Result<World> {
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let first = ScriptedAgent {
        id: Some("first".to_owned()),
        state_file: Some(dir.join("agent.json")),
        prompt_log: Some(dir.join("prompts.log")),
        ..ScriptedAgent::new(json!({ "kinds": { "review": [own.makes] } }))
    };
    let config = parse_orrery_config(&json!({
        "hosts": [{ "id": "local", "type": "local" }],
        "remotes": [{ "id": "other", "destination": "other.invalid" }],
        "agents": [
            to_value(&first.spec()),
            { "id": "elsewhere", "type": "orrery-daemon", "profile": "other", "workflow": "by-hand" },
        ],
        "roles": { "reviewer": "first" },
    }))?;
    let registry = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    let agents = Rc::new(AgentRegistry::from_config(
        registry,
        system_clock(),
        None,
        |spec| match spec {
            HostSpec::Local(local) => ScriptedAgents::on(LocalHost::new(local)),
            HostSpec::Ssh(_) => unreachable!("only this computer"),
        },
    )?);
    let mut definitions = vec![workflow(BY_HAND)];
    definitions.extend(own.extra);
    let mut workflows = WorkflowRegistry::default();
    for definition in definitions.iter().cloned().chain(own.unlisted) {
        workflows.register(definition);
    }
    let mut stores = file_stores(&path("store"), None, None)?;
    let kept = Rc::new(Kept {
        recorded: stores.workflows.clone(),
        answer: RefCell::default(),
    });
    stores.workflows = kept.clone();
    let mut options = OrchestratorOptions::new(
        stores,
        agents.clone(),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(Acp),
    );
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(path("work"))));
    let orchestrator = Orchestrator::new(options);
    let assets = GenerationAssets {
        workflows: definitions,
        templates: templates(),
        // The scripted agents play on this host. Another process has the same ones.
        agents: Some(agents),
        runtime_fingerprint: Some("scripted agents".to_owned()),
        ..Default::default()
    };
    let options = GenerationOptions {
        store: Rc::new(orchestrator.stores().execution.clone()),
        workflows: orchestrator.stores().workflows.clone(),
        load_assets: Rc::new(|_| unreachable!("the assets were given")),
        admission: Rc::new(Admission {
            orchestrator: orchestrator.clone(),
            no_room: Cell::default(),
        }),
        validate_custom_node: None,
        node_types: Some(Rc::new({
            let orchestrator = orchestrator.clone();
            move || orchestrator.executors.types()
        })),
        restore_plugin_executors: None,
    };
    let generations = Rc::new(ConfigurationGenerations::boot(options, &config, "test", Some(assets)).await?);
    orchestrator.generations.set(Some(generations.clone()));
    let judge: EvalJudgeAsk = own
        .judge
        .unwrap_or_else(|| Rc::new(|_, _, _| panic!("nobody is judged here")));
    let engine = EvalEngine {
        orchestrator,
        generations: generations.clone(),
        journal: Rc::new(JsonlExperimentJournal::new(&path("store"), Default::default())),
        judge: Rc::new(move |_| judge.clone()),
        patterns: None,
        on_trial_run: None,
    };
    Ok(World {
        dir,
        engine,
        generations,
        kept,
    })
}

impl World {
    async fn prepare(&self, suite: EvalSuite) -> Result<PreparedExperiment> {
        prepare_experiment(&self.engine, suite, owner()).await
    }

    async fn create(&self, suite: EvalSuite) -> ExperimentState {
        let prepared = self.prepare(suite).await.unwrap();
        create_experiment(&self.engine, prepared, None).await.unwrap()
    }

    async fn run(&self, experiment_id: &str) -> ExperimentState {
        self.go_on(experiment_id, uninterrupted()).await
    }

    async fn go_on(&self, experiment_id: &str, signals: TrialSignals) -> ExperimentState {
        run_eval_experiment(&self.engine, experiment_id, signals).await.unwrap()
    }

    fn prompts(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.dir.join("prompts.log")).unwrap();
        let text = |line| parse(line).unwrap()["text"].as_str().unwrap().to_owned();
        log.lines().map(text).collect()
    }

    async fn runs(&self) -> Vec<String> {
        self.engine.orchestrator.list_runs().await.unwrap()
    }

    /// A launch as a person asks for it.
    async fn launch(
        &self,
        purpose: LaunchPurpose,
        id: &str,
        version: Option<&str>,
        options: StartRunOptions,
    ) -> Launched {
        let selection = LaunchSelection {
            workflow_version: version.map(str::to_owned),
            ..match purpose {
                LaunchPurpose::Request => LaunchSelection::request(),
                LaunchPurpose::Workflow => LaunchSelection::workflow(id),
            }
        };
        let selection = LaunchSelection {
            workflow_id: Some(id.to_owned()),
            ..selection
        };
        let launch = self.generations.capture_launch(selection).await.unwrap();
        Launched {
            checked: launch.validate_start_run(options.clone()).await.map(drop),
            started: launch.start_run(options).await,
        }
    }
}

struct Launched {
    checked: Result<()>,
    started: Result<String>,
}

fn suite(more: &str) -> EvalSuite {
    let text = format!(
        r#"
id: s
target: {{ template: review, agent: {{ role: reviewer }} }}
cases: [{{ id: a, vars: {{ diff: "+ one" }} }}]
workspace: shared
repeats: 1
graders: [{{ id: found, type: text, artifact: review, contains: finding }}]
{more}"#
    );
    parse_eval_suite(&text, "suite").unwrap()
}

const PACKS: &str = "variants: [{ id: plain }, { id: strict, overrides: { templatePack: strict } }]";

/// Started by a person, for this change.
fn vars(vars: Json) -> StartRunOptions {
    let Json::Object(vars) = vars else {
        panic!("not an object")
    };
    StartRunOptions {
        actor: Some(owner()),
        vars: Some(vars),
        ..StartRunOptions::default()
    }
}

fn succeeded(state: &ExperimentState) {
    let trial = &state.trials[0];
    let expected = (Some(EvalTrialStatus::Finished), Some(EvalTrialOutcome::Success));
    assert_eq!((trial.status, trial.outcome), expected, "{trial:?}");
}

mod an_experiment_on_a_prompt_template {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn runs_and_grades_both_of_two_packs_and_leaves_the_configuration_and_its_workflows_as_they_were() {
        let _on = on();
        local(async {
            let world = world().await;
            let before = GenerationSnapshot::clone(&world.generations.current().snapshot);
            let id = world.create(suite(PACKS)).await.experiment_id;
            let state = world.run(&id).await;

            assert_eq!(state.ended.as_ref().map(|ended| ended.outcome), Some(Ended::Completed));
            let mut told: Vec<_> = state.trials.iter().collect();
            told.sort_by_key(|trial| trial.plan.variant_id.clone());
            let told: Vec<_> = told
                .iter()
                .map(|trial| {
                    let verdicts: Vec<_> = trial.grades.iter().map(|grade| grade.verdict).collect();
                    (trial.plan.variant_id.as_str(), trial.outcome, verdicts)
                })
                .collect();
            let passed = || (Some(EvalTrialOutcome::Success), vec![Verdict::Pass]);
            assert_eq!(
                told,
                [("plain", passed().0, passed().1), ("strict", passed().0, passed().1)]
            );
            let sent = world.prompts();
            let starts = |with: &str| sent.iter().filter(|prompt| prompt.starts_with(with)).count();
            assert_eq!(starts("Review this change: + one"), 1);
            assert_eq!(starts("Review this change as strictly as you can: + one"), 1);

            let current = world.generations.current();
            assert_eq!(*current.snapshot, before);
            let made = &state.pins.workflows["plain"].id;
            assert!(!current.workflows.has(made));
            assert!(!world.engine.orchestrator.workflows.has(made));
        });
    }

    #[test]
    fn sends_what_a_workflow_step_using_the_template_sends() {
        let _on = on();
        local(async {
            let world = world().await;
            let id = world.create(suite("")).await.experiment_id;
            let trial = world.run(&id).await.trials.remove(0);
            let options = vars(json!({ "diff": "+ one" }));
            let hand = world
                .launch(LaunchPurpose::Workflow, "by-hand", None, options)
                .await
                .started
                .unwrap();
            let orchestrator = &world.engine.orchestrator;
            orchestrator.run(&hand).await.unwrap();
            // The only difference is each run's own output slot.
            let without = async |run_id: &str, text: &str| {
                let steps = orchestrator.get_state(run_id).await.unwrap().steps;
                let text = text.replace(run_id, "RUN");
                steps.keys().fold(text, |text, id| text.replace(id.as_str(), "STEP"))
            };
            let prompts = world.prompts();
            assert_eq!(prompts.len(), 2);
            let here = format!("Work in {}.", world.dir.join("work").display());
            assert!(prompts[0].contains(&here), "{}", prompts[0]);
            let by_trial = without(trial.run_id.as_deref().unwrap(), &prompts[0]).await;
            assert_eq!(by_trial, without(&hand, &prompts[1]).await);
        });
    }

    #[test]
    fn reports_a_value_a_case_leaves_out_and_records_nothing() {
        let _on = on();
        local(async {
            let world = world().await;
            let mut wanted = suite(PACKS);
            wanted.cases[0].vars.clear();
            let refused = world.prepare(wanted).await.unwrap_err();
            assert!(refused.is(ErrorCode::EvalInvalid), "{refused:?}");
            assert_eq!(paths(&refused), ["cases.0.vars.diff", "cases.0.vars.diff"]);
            assert_eq!(world.engine.journal.list().await.unwrap(), Vec::<String>::new());
            assert_eq!(world.runs().await, Vec::<String>::new());
        });
    }

    fn paths(refused: &OrreryError) -> Vec<String> {
        let issues = refused.detail("issues").unwrap().as_array().unwrap().clone();
        issues
            .iter()
            .map(|issue| issue["path"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn refuses_a_variant_whose_agent_is_another_daemon() {
        let _on = on();
        local(async {
            let world = world().await;
            let elsewhere = "variants: [{ id: a }, { id: b, overrides: { roles: { reviewer: elsewhere } } }]";
            let refused = world.prepare(suite(elsewhere)).await.unwrap_err();
            assert_eq!(paths(&refused), ["variants.1"]);
            let told = refused.detail("issues").unwrap()[0]["message"].to_string();
            assert!(told.contains("another Orrery daemon"), "{told}");
        });
    }

    #[test]
    fn writes_nothing_while_it_is_only_prepared_and_goes_on_in_another_process_once_created() {
        let _on = on();
        local(async {
            let first = world().await;
            let prepared = first.prepare(suite("")).await.unwrap();
            let pinned = prepared.pins.workflows["baseline"].clone();
            let kept = &first.engine.orchestrator.stores().workflows;
            assert_eq!(kept.versions(&pinned.id).await.unwrap(), Vec::<String>::new());
            let id = create_experiment(&first.engine, prepared.clone(), None)
                .await
                .unwrap()
                .experiment_id;
            let later = open(first.dir.clone(), Vec::new()).await.unwrap();
            succeeded(&later.run(&id).await);
            let kept = later
                .engine
                .orchestrator
                .stores()
                .workflows
                .get(&pinned.id, &pinned.version);
            assert_eq!(kept.await.unwrap().as_ref(), prepared.prompt_workflow.as_deref());
        });
    }
}

mod the_artifacts_a_case_gives {
    use pretty_assertions::assert_eq;

    use super::*;

    fn give(suite: &mut EvalSuite, artifacts: &[(&str, &str)]) {
        let owned = artifacts
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()));
        suite.cases[0].artifacts = Some(owned.collect());
    }

    #[test]
    fn reach_the_template_and_a_case_without_them_gives_none() {
        let _on = on();
        local(async {
            let world = world().await;
            let mut wanted = suite("");
            let EvalTarget::Template(target) = &mut wanted.target else {
                panic!("not a prompt")
            };
            target.template = "against".to_owned();
            let spec = "---\nrisk: low\n---\nDo it";
            give(&mut wanted, &[("spec", spec), ("testReport", "all pass")]);
            let mut without = wanted.cases[0].clone();
            without.id = "b".to_owned();
            without.artifacts = None;
            wanted.cases.push(without);
            let id = world.create(wanted).await.experiment_id;
            let state = world.run(&id).await;
            let verdicts: Vec<_> = state.trials.iter().map(|trial| trial.grades[0].verdict).collect();
            assert_eq!(verdicts, [Verdict::Pass, Verdict::Pass]);
            let sent = world.prompts();
            let sent: Vec<_> = sent.iter().map(|prompt| prompt.split("END").next().unwrap()).collect();
            assert_eq!(sent, [format!("low|{spec}|all pass|").as_str(), "no spec|"]);
        });
    }

    #[test]
    fn are_never_graded_as_the_prompts_own_result() {
        let _on = on();
        local(async {
            let made = (finding(), "an old one", Verdict::Pass);
            let made_none = (json!({ "skip": true }), "an old finding", Verdict::Fail);
            for (makes, given, verdict) in [made, made_none] {
                let own = Own {
                    makes: makes.clone(),
                    ..Own::default()
                };
                let world = world_with(own).await;
                let mut wanted = suite("");
                give(&mut wanted, &[("review", given)]);
                let id = world.create(wanted).await.experiment_id;
                let trial = world.run(&id).await.trials.remove(0);
                assert_eq!(trial.status, Some(EvalTrialStatus::Finished), "{makes}");
                let verdicts: Vec<_> = trial.grades.iter().map(|grade| grade.verdict).collect();
                assert_eq!(verdicts, [verdict], "{makes}");
            }
        });
    }

    fn judged() -> Json {
        json!({
            "id": "judged",
            "type": "judge",
            "required": true,
            "agent": { "role": "reviewer" },
            "rubric": "r",
            "artifacts": ["review"],
        })
    }

    /// Passes everything, and counts what it was asked.
    fn passes(asked: Rc<Cell<usize>>) -> EvalJudgeAsk {
        Rc::new(move |_, _, _| {
            asked.set(asked.get() + 1);
            Box::pin(async {
                Ok(EvalJudgeReply {
                    answer: EvalJudgeAnswer::Text(json!({ "verdict": "pass", "reason": "r" }).to_string()),
                    agent_id: Some("first".to_owned()),
                    model: None,
                    usage: EvalUsage {
                        turns: None,
                        costs: Vec::new(),
                        cost_complete: true,
                    },
                })
            })
        })
    }

    #[test]
    fn decide_nothing_when_the_trials_workflow_does_not_say_what_it_makes() {
        type Read = fn(&WorkflowDefinition) -> Result<Option<WorkflowDefinition>>;
        let reads: [(&str, Read); 3] = [
            ("is missing", |_| Ok(None)),
            ("cannot be read", |_| Err(OrreryError::plain("unreadable"))),
            ("does not say what it makes", |made| {
                let mut only_given = made.clone();
                only_given.nodes.retain(|id, _| id == "given");
                Ok(Some(only_given))
            }),
        ];
        let _on = on();
        local(async {
            for (told, read) in reads {
                for (makes, outcome) in [
                    (json!({ "skip": true }), EvalTrialOutcome::Failure),
                    (finding(), EvalTrialOutcome::Success),
                ] {
                    let asked = Rc::new(Cell::new(0));
                    let own = Own {
                        makes,
                        judge: Some(passes(asked.clone())),
                        ..Own::default()
                    };
                    let world = world_with(own).await;
                    let mut wanted = suite("");
                    wanted.graders.push(from_value(judged()).unwrap());
                    give(&mut wanted, &[("review", "an old finding")]);
                    let prepared = world.prepare(wanted).await.unwrap();
                    let made = prepared.prompt_workflow.clone().unwrap();
                    let id = create_experiment(&world.engine, prepared, None)
                        .await
                        .unwrap()
                        .experiment_id;
                    world.run(&id).await;

                    asked.set(0);
                    world.kept.answer.replace(Some(Box::new(move || read(&made))));
                    let again = regrade_eval_trial(&world.engine, &id, "a.baseline.1", uninterrupted());
                    let trial = again.await.unwrap().trials.remove(0);
                    assert_eq!(trial.outcome, Some(outcome), "{told}");
                    let grades: Vec<_> = trial
                        .grades
                        .iter()
                        .map(|grade| (grade.grader_id.as_str(), grade.verdict))
                        .collect();
                    assert_eq!(
                        grades,
                        [("found", Verdict::Ungraded), ("judged", Verdict::Ungraded)],
                        "{told}"
                    );
                    assert!(trial.grades[0].reason.contains("could not be read"), "{told}");
                    assert_eq!(asked.get(), 0, "{told}");
                }
            }
        });
    }

    const THEIRS: &str = "
id: theirs
name: Theirs
start: start
nodes:
  start: { type: start }
  given: { type: \"custom:eval-given\" }
  done: { type: end }
edges:
  - { from: start, to: given }
  - { from: given, to: done }
";

    #[test]
    fn are_recorded_by_a_step_no_workflow_of_a_person_may_have() {
        let _on = on();
        local(async {
            let theirs = workflow(THEIRS);
            let own = Own {
                unlisted: Some(theirs.clone()),
                ..Own::default()
            };
            let world = world_with(own).await;
            let orchestrator = &world.engine.orchestrator;
            let checked = orchestrator.executors.validate_node(&theirs.nodes["given"]).unwrap();
            assert_eq!(checked.errors.len(), 1);
            let step = "custom:eval-given".to_owned();
            assert!(orchestrator.executors.types().contains(&step));
            let listed = world.generations.custom_node_types();
            assert!(!listed.contains(&step), "{listed:?}");
            orchestrator.stores().workflows.put(&theirs).await.unwrap();
            let options = StartRunOptions {
                workflow_id: Some("theirs".to_owned()),
                workflow_version: Some("1".to_owned()),
                ..StartRunOptions::default()
            };
            let run_id = orchestrator.start_run(options, None).await.unwrap();
            assert_eq!(orchestrator.run(&run_id).await.unwrap().run.status, RunStatus::Failed);
        });
    }
}

mod the_workflow_made_for_a_prompt {
    use pretty_assertions::assert_eq;

    use super::*;

    fn starts_no_other_way<T: std::fmt::Debug>(answer: Result<T>) {
        let refused = answer.unwrap_err();
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        assert!(refused.message().contains("starts no other way"), "{refused:?}");
    }

    /// A person's own workflow, registered under the id Orrery gave to the one it made.
    fn lookalike(made: &WorkflowDefinition) -> WorkflowDefinition {
        WorkflowDefinition {
            id: made.id.clone(),
            version: "mine".to_owned(),
            ..workflow(BY_HAND)
        }
    }

    struct Recorded {
        world: World,
        definition: Rc<WorkflowDefinition>,
        experiment_id: String,
    }

    /// `alike`: while a person's workflow has its id.
    async fn recorded(alike: bool) -> Recorded {
        let mut world = world().await;
        let prepared = world.prepare(suite("")).await.unwrap();
        let definition = Rc::new(WorkflowDefinition::clone(prepared.prompt_workflow.as_ref().unwrap()));
        let experiment_id = create_experiment(&world.engine, prepared, None)
            .await
            .unwrap()
            .experiment_id;
        if alike {
            world = open(world.dir.clone(), vec![lookalike(&definition)]).await.unwrap();
        }
        Recorded {
            world,
            definition,
            experiment_id,
        }
    }

    impl Recorded {
        fn named(&self, options: StartRunOptions) -> StartRunOptions {
            StartRunOptions {
                workflow_id: Some(self.definition.id.clone()),
                workflow_version: Some(self.definition.version.clone()),
                ..options
            }
        }
    }

    #[test]
    fn does_not_start_by_its_id_and_version() {
        let _on = on();
        local(async {
            for alike in [false, true] {
                let made = recorded(alike).await;
                let options = vars(json!({ "diff": "x", "itemWorkflow": "by-hand" }));
                let engine = &made.world.engine;
                starts_no_other_way(engine.orchestrator.start_run(made.named(options.clone()), None).await);
                for purpose in [LaunchPurpose::Workflow, LaunchPurpose::Request] {
                    let (id, version) = (&made.definition.id, &made.definition.version);
                    let launched = made.world.launch(purpose, id, Some(version), options.clone()).await;
                    starts_no_other_way(launched.checked);
                    starts_no_other_way(launched.started);
                }
                assert_eq!(made.world.runs().await, Vec::<String>::new());
            }
        });
    }

    struct Admits(MutationActor);

    #[async_trait(?Send)]
    impl DirectAdmissionAuthority for Admits {
        fn workspace_id(&self) -> &str {
            "w"
        }
        fn actor(&self) -> &MutationActor {
            &self.0
        }
        async fn authorize(&self, _: &DirectAdmissionCommand) -> Result<()> {
            Ok(())
        }
        async fn on_run_admitted(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn does_not_start_as_a_delegated_run() {
        let _on = on();
        local(async {
            for alike in [false, true] {
                let made = recorded(alike).await;
                let stores = made.world.engine.orchestrator.stores();
                let store = FileRetryClaimStore::new(RetryClaimStoreOptions {
                    store_dir: made.world.dir.join("store").to_str().unwrap().to_owned(),
                    execution: stores.execution.clone(),
                    faults: Rc::new(AdmissionRetryFaults),
                    limits: None,
                    lock_timeout_ms: Some(2_000),
                });
                let claims = RegisteredRetryClaims::new(Rc::new(store.unwrap()), Rc::new(AdmissionRetryFaults));
                let launches = made.world.generations.clone();
                let service = DirectAdmissionService::new(stores.clone(), Rc::new(claims), launches).unwrap();
                let origin = RunOrigin::new(
                    "00000000-0000-4000-8000-000000000001".to_owned(),
                    "run_00000000-0000-4000-8000-000000000002".to_owned(),
                );
                let command = DirectAdmissionCommand {
                    workflow_id: made.definition.id.clone(),
                    workflow_version: Some(made.definition.version.clone()),
                    vars: vars(json!({ "diff": "x" })).vars,
                    origin: Some(origin),
                    ..DirectAdmissionCommand::default()
                };
                let admits = Rc::new(Admits(owner()));
                starts_no_other_way(service.admit_run(&command, RetryOptions::keyed("one"), admits).await);
                assert_eq!(made.world.runs().await, Vec::<String>::new());
            }
        });
    }

    #[test]
    fn does_not_start_as_a_step_of_another_workflow_a_trial_of_one_included() {
        let _on = on();
        local(async {
            let made = recorded(false).await;
            let calls = workflow(&format!(
                "
id: calls
name: Calls
start: start
nodes:
  start: {{ type: start }}
  child: {{ type: subworkflow, workflow: {} }}
  done: {{ type: end }}
edges:
  - {{ from: start, to: child }}
  - {{ from: child, to: done }}
",
                made.definition.id
            ));
            // No configuration can name it: nothing registers it.
            let refused = open(made.world.dir.clone(), vec![calls.clone()]).await.err().unwrap();
            assert!(refused.is(ErrorCode::ConfigInvalid), "{refused:?}");
            // One recorded some other way still meets the refusal when its step starts the child.
            let orchestrator = &made.world.engine.orchestrator;
            orchestrator.stores().workflows.put(&calls).await.unwrap();
            let trial = EvalTrial {
                experiment_id: "exp_1".to_owned(),
                trial_id: "a.b.1".to_owned(),
                case_id: "a".to_owned(),
                variant_id: "b".to_owned(),
                repeat: 1,
            };
            let changed = || vars(json!({ "diff": "x" })).vars;
            for eval_trial in [None, Some(trial)] {
                let options = StartRunOptions {
                    workflow_id: Some("calls".to_owned()),
                    workflow_version: Some("1".to_owned()),
                    vars: changed(),
                    eval_trial,
                    ..StartRunOptions::default()
                };
                let run_id = orchestrator.start_run(options, None).await.unwrap();
                let state = orchestrator.run(&run_id).await.unwrap();
                assert_eq!(state.run.status, RunStatus::Failed);
                assert!(state.steps.values().all(|step| step.child_run_ids.is_empty()));
                // And by version, which finds the recorded copy.
                let child = made.named(StartRunOptions {
                    parent_run_id: Some(run_id),
                    vars: changed(),
                    ..StartRunOptions::default()
                });
                starts_no_other_way(orchestrator.start_run(child, None).await);
            }
        });
    }

    #[test]
    fn does_not_start_as_a_child_while_a_person_s_workflow_has_its_id() {
        let _on = on();
        local(async {
            let made = recorded(true).await;
            let options = vars(json!({ "diff": "x" }));
            let parent = made
                .world
                .launch(LaunchPurpose::Workflow, "by-hand", None, options.clone())
                .await;
            let child = made.named(StartRunOptions {
                parent_run_id: Some(parent.started.unwrap()),
                actor: None,
                ..options
            });
            starts_no_other_way(made.world.engine.orchestrator.start_run(child, None).await);
        });
    }

    #[test]
    fn still_starts_and_goes_on_as_its_own_trial_while_a_person_s_workflow_has_its_id() {
        let _on = on();
        local(async {
            let made = recorded(true).await;
            let state = made.world.run(&made.experiment_id).await;
            succeeded(&state);
            let run_id = state.trials[0].run_id.as_deref().unwrap();
            let run = made.world.engine.orchestrator.get_state(run_id).await.unwrap().run;
            assert_eq!(run.workflow_id, made.definition.id);
            assert_eq!(run.workflow_version, made.definition.version);
        });
    }

    #[test]
    fn resumes_a_trial_that_was_stopped_once_its_run_existed_in_another_process() {
        let _on = on();
        local(async {
            let mut made = recorded(true).await;
            let stop = AbortController::new();
            let runs: Rc<RefCell<Vec<String>>> = Rc::default();
            let (stopping, ran) = (stop.clone(), runs.clone());
            made.world.engine.on_trial_run = Some(Rc::new(move |run_id| {
                ran.borrow_mut().push(run_id);
                stopping.abort("stopped");
                Box::pin(async { Ok(()) })
            }));
            let left = made.world.go_on(&made.experiment_id, stopped_by(&stop)).await;
            assert_eq!(left.ended, None);
            let later = open(made.world.dir.clone(), vec![lookalike(&made.definition)])
                .await
                .unwrap();
            let state = later.run(&made.experiment_id).await;
            succeeded(&state);
            let runs = runs.borrow();
            assert_eq!(runs.len(), 1);
            assert_eq!(
                (&state.trials[0].run_id, state.trials[0].attempt),
                (&Some(runs[0].clone()), 1)
            );
        });
    }

    #[test]
    fn cannot_be_the_workflow_another_suite_tests() {
        let _on = on();
        local(async {
            for alike in [false, true] {
                let made = recorded(alike).await;
                let mut other = suite("");
                other.target = EvalTarget::Workflow(EvalTargetWorkflow {
                    workflow: made.definition.id.clone(),
                    version: Some(made.definition.version.clone()),
                });
                let refused = made.world.prepare(other).await.unwrap_err();
                assert!(refused.is(ErrorCode::EvalInvalid), "{refused:?}");
            }
        });
    }

    #[test]
    fn does_not_stand_in_the_way_of_a_person_s_workflow_with_such_an_id_which_starts_as_itself() {
        let _on = on();
        local(async {
            let made = recorded(true).await;
            let mine = lookalike(&made.definition);
            for version in [None, Some(mine.version.as_str())] {
                let options = vars(json!({ "diff": "x" }));
                let launched = made
                    .world
                    .launch(LaunchPurpose::Workflow, &mine.id, version, options)
                    .await;
                let run = made
                    .world
                    .engine
                    .orchestrator
                    .run(&launched.started.unwrap())
                    .await
                    .unwrap()
                    .run;
                assert_eq!(run.outcome, Some(RunOutcome::Success));
                assert_eq!(
                    (run.workflow_id, run.workflow_version),
                    (mine.id.clone(), "mine".to_owned())
                );
            }
        });
    }
}
