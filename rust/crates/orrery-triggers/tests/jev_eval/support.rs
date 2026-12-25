//! packages/integrations/test/jev-harness.ts: an orchestrator with in-memory stores, the JEV plugin
//! registered with whatever provider the test hands in, and a `custom:seed` node that records an
//! artifact so a run has something to judge without an agent. A `ScriptedJevProvider` answers from a
//! queue and keeps every request it saw.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, FakeClock, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::util::frontmatter::{FrontMatterDocument, parse_front_matter};
use orrery_core::workflow::parse_workflow;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::to_value;
use orrery_model::{Artifact, ArtifactSpec, RunState, StepResult, StepRun};
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::step::{NodeExecutor, RecordArtifact, StepContext, StepOutcome};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::memory_stores;
use orrery_triggers::jev::{JevEvalOptions, JevProvider, JevProviderError, JevRequest, register_jev_eval};

pub enum Scripted {
    Body(Json),
    Throws(JevProviderError),
}

pub struct ScriptedJevProvider {
    pub requests: RefCell<Vec<JevRequest>>,
    queue: RefCell<VecDeque<Scripted>>,
}

impl ScriptedJevProvider {
    pub fn new(script: impl IntoIterator<Item = Scripted>) -> Rc<Self> {
        Rc::new(ScriptedJevProvider {
            requests: RefCell::default(),
            queue: RefCell::new(script.into_iter().collect()),
        })
    }

    /// One that has `body` as its only answer.
    pub fn answering(body: Json) -> Rc<Self> {
        Self::new([Scripted::Body(body)])
    }

    pub fn asked(&self) -> usize {
        self.requests.borrow().len()
    }
}

#[async_trait(?Send)]
impl JevProvider for ScriptedJevProvider {
    async fn evaluate(&self, request: &JevRequest, signal: &AbortSignal) -> Result<Json> {
        self.requests.borrow_mut().push(request.clone());
        signal.check()?;
        match self.queue.borrow_mut().pop_front() {
            Some(Scripted::Body(body)) => Ok(body),
            Some(Scripted::Throws(error)) => Err(error.into()),
            None => Err(OrreryError::plain("scripted provider has no more answers")),
        }
    }
}

/// The options of a plugin that asks `provider`.
pub fn asking(provider: &Rc<ScriptedJevProvider>) -> JevEvalOptions {
    JevEvalOptions {
        provider: Some(provider.clone()),
        ..JevEvalOptions::default()
    }
}

/// Records what its node says.
struct Seed;

#[async_trait(?Send)]
impl NodeExecutor for Seed {
    fn node_type(&self) -> &str {
        "custom:seed"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let node = to_value(&**ctx.node());
        let kind = node["kind"].as_str().unwrap();
        let name = node["name"].as_str();
        let mut spec = ArtifactSpec::new(kind.to_owned(), format!("{}.md", name.unwrap_or(kind)));
        spec.name = name.map(str::to_owned);
        let content = node["content"].as_str().unwrap();
        let artifact = ctx.record_artifact(&spec, content, RecordArtifact::default()).await?;
        Ok(StepOutcome::completed(StepResult {
            artifact_ids: vec![artifact.id],
            ..StepResult::default()
        }))
    }
}

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

pub struct JevTestHarness {
    pub orchestrator: Rc<Orchestrator>,
}

impl JevTestHarness {
    pub fn new(yaml: &str, jev: JevEvalOptions) -> Self {
        let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
        let mut workflows = WorkflowRegistry::default();
        workflows.register(parse_workflow(yaml, "workflow").expect("a workflow"));
        let executors = builtin_executors();
        register_jev_eval(&executors, jev);
        executors.register(Rc::new(Seed));
        let mut options = OrchestratorOptions::new(
            memory_stores(Some(clock.clone())),
            Rc::new(AgentRegistry::new(clock.clone())),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        );
        options.clock = Some(clock);
        options.executors = Some(Rc::new(executors));
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        JevTestHarness {
            orchestrator: Orchestrator::new(options),
        }
    }

    pub async fn run(&self, workflow_id: &str, acceptance: &str) -> RunState {
        let Json::Object(vars) = json!({ "acceptance": acceptance }) else {
            unreachable!()
        };
        let options = StartRunOptions {
            workflow_id: Some(workflow_id.to_owned()),
            vars: Some(vars),
            ..StartRunOptions::default()
        };
        let run_id = self.orchestrator.start_run(options, None).await.unwrap();
        self.orchestrator.run(&run_id).await.unwrap()
    }

    pub async fn content(&self, artifact: &Artifact) -> String {
        let artifacts = &self.orchestrator.stores().artifacts;
        artifacts.content(&artifact.id).await.unwrap()
    }

    pub async fn front_matter(&self, artifact: &Artifact) -> FrontMatterDocument {
        parse_front_matter(&self.content(artifact).await).unwrap()
    }
}

/// The step run for `node_id` (the last attempt, when there were several).
pub fn step_for<'a>(state: &'a RunState, node_id: &str) -> &'a StepRun {
    let mut steps = state.step_order.iter().rev().map(|id| &state.steps[id]);
    steps.find(|step| step.node_id == node_id).expect("a step of the node")
}

/// The node the run ended on - which `end` the routing reached.
pub fn ended_at(state: &RunState) -> Option<&str> {
    let last = state.steps.get(state.step_order.last()?)?;
    Some(&last.node_id)
}

/// The artifacts the run recorded with `kind`.
pub fn artifacts_of_kind<'a>(state: &'a RunState, kind: &str) -> Vec<&'a Artifact> {
    let artifacts = state.artifacts.values();
    artifacts.filter(|artifact| artifact.kind == kind).collect()
}

/// One choice, one score, one noul - the three primitives in one rubric, all valid.
pub const THREE_QUESTIONS: &str = r#"
      conflict:
        type: choice
        instructions: "Do the implementation summary and the test report contradict each other?"
        criteria:
          none: "The two agree on what was built and tested."
          minor: "They differ on details that do not change the outcome."
          major: "One claims something the other denies."
      coverage:
        type: score
        instructions: "How much of the acceptance criteria does the implementation summary address?"
        criteria: ["None of them", "Some of them", "All of them"]
      tested:
        type: noul
        instructions: "Does the test report say the acceptance criteria were exercised by tests?"
        criteria: { true: "Names tests for the criteria", false: "Does not mention them" }"#;

pub fn good_answers() -> Json {
    json!({
        "model": "jev-1.13.0",
        "answers": {
            "conflict": {
                "type": "choice",
                "choice": "none",
                "probabilities": { "none": 0.9, "minor": 0.08, "major": 0.02 },
                "confidence": 0.85,
            },
            "coverage": {
                "type": "score",
                "score": 1.6,
                "probabilities": { "0": 0.0, "1": 0.4, "2": 0.6 },
                "confidence": 0.4,
                "legend": { "0": "None of them", "1": "Some of them", "2": "All of them" },
            },
            "tested": { "type": "noul", "noul": 0.93 },
        },
        "usage": { "input_tokens": 512, "output_tokens": 12 },
    })
}

/// seed two artifacts -> jev -> a decision on the choice -> a decision on a noul threshold. The
/// routing is Orrery's: the model answers, the expressions decide.
pub fn routed() -> String {
    let yaml = r#"
id: routed
name: routed
inputs:
  acceptance: The criteria to judge against.
start: s
nodes:
  s: { type: start }
  impl: { type: "custom:seed", kind: implementation, content: "---\nstatus: done\n---\nAdded the export button." }
  tests: { type: "custom:seed", kind: test-report, name: testReport, content: "---\npassed: true\n---\nexport.test.ts covers it." }
  jev:
    type: "custom:jev-eval"
    model: jev-1.13.0
    inputs:
      - { kind: implementation }
      - { name: testReport, as: report }
      - { kind: review, required: false }
    context:
      acceptance: "{{ vars.acceptance }}"
    rubric: { id: test/shadow, version: 2 }
    questions:<questions>
  conflict:
    type: decision
    source: { kind: expression, expr: "steps.jev.result.data.answers.conflict.choice" }
    options: [none, minor, major]
  tested:
    type: decision
    source: { kind: expression, expr: "steps.jev.result.data.answers.tested.noul >= 0.9 ? 'yes' : 'no'" }
    options: [yes, no]
  agree: { type: end, outcome: success, message: agree }
  disagree: { type: end, outcome: failure, message: disagree }
  untested: { type: end, outcome: failure, message: untested }
edges:
  - { from: s, to: impl }
  - { from: impl, to: tests }
  - { from: tests, to: jev }
  - { from: jev, to: conflict }
  - { from: conflict, to: tested, when: "choice == 'none'" }
  - { from: conflict, to: disagree }
  - { from: tested, to: agree, when: "choice == 'yes'" }
  - { from: tested, to: untested }
"#;
    yaml.replace("<questions>", THREE_QUESTIONS)
}

/// `text` with its one `from` as `to`.
#[track_caller]
pub fn with(text: &str, from: &str, to: &str) -> String {
    assert_eq!(text.matches(from).count(), 1, "{from}");
    text.replacen(from, to, 1)
}
