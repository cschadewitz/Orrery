//! A repository with a pull request, its bare upstream, and a run of the workflow on a worktree of
//! the pull request's branch.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, Json, JsonObject, Logger, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, CommandOptions, CommandResult, OpenSessionOptions};
use orrery_core::expr::{JsObject, JsValue};
use orrery_engine::orchestrator::Orchestrator;
use orrery_engine::workspace::git_worktree::{GitWorktreeProvider, GitWorktreeProviderOptions};
use orrery_model::generated::model_workflow::NodeDef;
use orrery_model::submission::GitRefAllowance;
use orrery_model::{
    AgentSelector, Artifact, ArtifactRef, ArtifactSpec, FeedbackBatch, FeedbackBinding, OrreryEvent, RunState, StepRun,
    WorkflowDefinition, Workspace,
};
use orrery_run::Services;
use orrery_run::human_input::HumanInputPort;
use orrery_run::model::{AgentRegistry, EventDraft, TemplateRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_run::run_context::RunContext;
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, NodeExecutor, RecordArtifact, ResolvedArtifact, RunChildOptions, StepContext,
    StepEffect, StepOutcome, StepSession, StepSessionOptions,
};
use orrery_schema::Parse as _;
use orrery_store::{Stores, memory_stores};
use orrery_testkit::{FakeSession, TempWorkspace};
use orrery_triggers::address_feedback::{
    AddressFeedbackPayload, AddressFeedbackSource, FEEDBACK_REPORT_KIND, FEEDBACK_VERIFY_KIND, FeedbackRunActor,
    SealedFeedback, feedback_payload_digest,
};
use orrery_triggers::address_feedback_candidate::{
    FEEDBACK_CANDIDATE_KIND, FEEDBACK_CANDIDATE_TYPE, FeedbackCandidateExecutor, feedback_candidate_ref,
};
use orrery_triggers::verify_inputs::FeedbackVerifyIsolation;
use pretty_assertions::assert_eq;

use crate::support::*;

pub const PR_REF: &str = "refs/heads/feature/login";

/// A program for Node.
pub fn script(source: &str) -> Vec<String> {
    [node(), "-e", source].map(str::to_owned).to_vec()
}

/// Passes when the agent renamed the helper.
pub fn verify() -> Vec<String> {
    script("process.exit(require('fs').readFileSync('src.txt','utf8').includes('parseArgs')?0:3)")
}

/// Leaves a file in an ignored directory.
pub fn prepare() -> Vec<String> {
    script("require('fs').mkdirSync('.cache',{recursive:true});require('fs').writeFileSync('.cache/deps','')")
}

/// What the agent does in its checkout, given the prompt.
pub type Agent = Rc<dyn Fn(&Path, &str)>;

pub fn answer_all(prompt: &str, status: &str) {
    let item = json!([{ "id": "fev_1", "status": status, "note": "Renamed helper to parseArgs." }]);
    answer(prompt, &item, "Done.");
}

pub fn edits(cwd: &Path, prompt: &str) {
    fs::write(cwd.join("src.txt"), "parseArgs()\n").unwrap();
    answer_all(prompt, "addressed");
}

/// How the candidate node is run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CandidateNode {
    AsShipped,
    /// Its first attempt stops after its commit and ref, before its record.
    Interrupted,
    /// It sees the run's verify receipts without their `assurance` (an earlier receipt shape).
    UnmarkedReceipts,
}

pub struct Options {
    pub agent: Agent,
    pub denied: bool,
    /// Runs in the checkout the verify command ran in, right after it, inside the verify step.
    pub during_verify: Option<Rc<dyn Fn(&Path)>>,
    /// Runs in the run's own checkout around the verify command: before it, and after it with `true`.
    pub around_verify: Option<Rc<dyn Fn(&Path, bool)>>,
    /// A stand-in step between verify and report, given the checkout and the run.
    pub after_verify: Option<Rc<dyn Fn(&Path, &str)>>,
    /// The binding is revised just before a command's grant is checked.
    pub revised_before_grant: bool,
    pub candidate_node: CandidateNode,
    /// The host's offer to bind verify inputs (#2150), given to the trusted nodes' source.
    pub isolation: Option<Rc<FeedbackVerifyIsolation>>,
    /// The session runs a granted command itself even when its grant carries a runner.
    pub ignore_runner: bool,
    pub prepare: Vec<String>,
    pub verify: Vec<Vec<String>>,
    /// Files committed with the base, over the fixture's own.
    pub files: Vec<(&'static str, String)>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            agent: Rc::new(edits),
            denied: false,
            during_verify: None,
            around_verify: None,
            after_verify: None,
            revised_before_grant: false,
            candidate_node: CandidateNode::AsShipped,
            isolation: None,
            ignore_runner: false,
            prepare: prepare(),
            verify: vec![verify()],
            files: Vec::new(),
        }
    }
}

/// The nodes' source, whose binding may be revised while a run goes on.
pub struct Source(pub RefCell<Sealed>);

#[async_trait(?Send)]
impl AddressFeedbackSource for Source {
    async fn trigger_binding(&self, actor: &FeedbackRunActor) -> Result<Option<FeedbackBinding>> {
        let sealed = self.0.borrow().clone();
        sealed.trigger_binding(actor).await
    }

    async fn batch(&self, binding_id: &str, batch_id: &str) -> Result<Option<SealedFeedback>> {
        let sealed = self.0.borrow().clone();
        sealed.batch(binding_id, batch_id).await
    }

    async fn current_profile_digest(&self, binding: &FeedbackBinding) -> Result<Option<String>> {
        let sealed = self.0.borrow().clone();
        sealed.current_profile_digest(binding).await
    }

    fn verify_isolation(&self) -> Option<Rc<FeedbackVerifyIsolation>> {
        self.0.borrow().isolation.clone()
    }
}

/// Which commands the session was asked to run, and where those that ran did.
#[derive(Default)]
pub struct Ran {
    pub commands: RefCell<Vec<Vec<String>>>,
    pub cwds: RefCell<Vec<String>>,
}

pub struct Fixture {
    orchestrator: Rc<Orchestrator>,
    pub upstream: PathBuf,
    pub head: String,
    pub ran: Rc<Ran>,
    pub batch: FeedbackBatch,
    pub source: Rc<Source>,
    _base: TempWorkspace,
}

/// A run as it ended.
pub struct Ended {
    pub state: RunState,
    pub cwd: String,
    pub report: Option<Json>,
    pub candidate: Option<Json>,
}

/// A stand-in for the Codex app-server driver's `command/exec`: the policy decision, then the argv.
/// No allow rule: only the step's own grant runs a command, as the real driver does.
struct Commands {
    cwd: String,
    ran: Rc<Ran>,
    source: Rc<Source>,
    options: Rc<Options>,
}

impl Commands {
    async fn run(&self, argv: Vec<String>, options: CommandOptions) -> Result<CommandResult> {
        self.ran.commands.borrow_mut().push(argv.clone());
        let denied = |decision: &str| CommandResult::Denied {
            decision: decision.to_owned(),
            duration_ms: 1,
        };
        if self.options.denied {
            return Ok(denied("deny"));
        }
        if self.options.revised_before_grant {
            self.source.0.borrow_mut().binding.revision += 1;
        }
        let run_id = options.turn.as_ref().map(|turn| turn.run_id.clone());
        let grant = options.trusted_step.clone();
        let grant = grant.filter(|grant| run_id.as_deref() == Some(grant.run_id()) && grant.argv() == argv);
        let Some(grant) = grant else {
            return Ok(denied("trusted-step:refused"));
        };
        if !grant.confirm().await.unwrap_or(false) {
            return Ok(denied("trusted-step:refused"));
        }
        if let Some(executor) = grant.executor()
            && !self.options.ignore_runner
        {
            // The runner the trusted code bound the command's inputs with (#2150).
            let output = executor.run(options.signal.clone(), None).await?;
            self.ran.cwds.borrow_mut().push(self.cwd.clone());
            return Ok(CommandResult::Ran {
                exit_code: output.exit_code,
                stdout: output.stdout,
                stderr: output.stderr,
                duration_ms: 1,
            });
        }
        let is_verify = argv == verify();
        let run_checkout = Path::new(self.cwd.strip_suffix(".verify").unwrap_or(&self.cwd));
        let around = self.options.around_verify.as_ref().filter(|_| is_verify);
        if let Some(around) = around {
            around(run_checkout, false);
        }
        let output = Command::new(&argv[0]).args(&argv[1..]).current_dir(&self.cwd).output();
        let output = output.map_err(OrreryError::foreign)?;
        if let Some(during) = self.options.during_verify.as_ref().filter(|_| is_verify) {
            during(Path::new(&self.cwd));
        }
        if let Some(around) = around {
            around(run_checkout, true);
        }
        self.ran.cwds.borrow_mut().push(self.cwd.clone());
        Ok(CommandResult::Ran {
            exit_code: output.status.code().unwrap_or(1).into(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::new(),
            duration_ms: 1,
        })
    }
}

fn session(opened: OpenSessionOptions, options: &Rc<Options>, ran: &Rc<Ran>, source: &Rc<Source>) -> FakeSession {
    let mut session = FakeSession::new(&format!("session_{}", ran.commands.borrow().len()), &opened.agent.id);
    session.cwd.clone_from(&opened.cwd);
    let commands = Rc::new(Commands {
        cwd: opened.cwd.clone(),
        ran: ran.clone(),
        source: source.clone(),
        options: options.clone(),
    });
    session.on_command = Some(Box::new(move |argv, options| {
        let commands = commands.clone();
        Box::pin(async move { commands.run(argv, options).await })
    }));
    let agent = options.agent.clone();
    session.on_prompt = Some(Box::new(move |input, _| {
        agent(Path::new(&opened.cwd), &text_of(input));
        Box::pin(async { Ok(end_turn()) })
    }));
    session
}

pub fn fixture(options: Options) -> Fixture {
    let base = TempWorkspace::new();
    let (repo, upstream) = (base.join("repo"), base.join("upstream.git"));
    let upstream_path = upstream.to_str().unwrap();
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    base.write("repo/src.txt", "helper()\n");
    base.write("repo/.gitignore", ".cache/\n");
    for (path, text) in &options.files {
        base.write(&format!("repo/{path}"), text);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    git(
        base.path(),
        &["clone", "-q", "--bare", repo.to_str().unwrap(), upstream_path],
    );
    git(&repo, &["remote", "add", "origin", upstream_path]);
    git(&repo, &["switch", "-q", "-c", "feature/login"]);
    base.write("repo/README.md", "login\n");
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-qm", "the pull request's change"]);
    git(&repo, &["push", "-q", "origin", &format!("HEAD:{PR_REF}")]);
    git(&repo, &["switch", "-q", "main"]);
    let head = git(&upstream, &["rev-parse", PR_REF]);

    let payload = json!({
        "kind": "review", "nativeId": 900_001, "state": "CHANGES_REQUESTED", "body": "Rename helper to parseArgs.",
    });
    let content_digest = feedback_payload_digest(&AddressFeedbackPayload::parse(&payload).unwrap());
    let batch = json!({
        "v": 1,
        "batchId": digest("c"),
        "lane": { "workspaceId": "ws_1", "repositoryId": 7001, "prNumber": 42 },
        "sequence": 1,
        "headSha": head,
        "bindingId": "fb_1",
        "bindingRevision": 1,
        "profileDigest": digest("d"),
        "ruleVersion": 1,
        "events": [{
            "eventId": "fev_1", "kind": "review", "nativeId": 900_001, "contentDigest": content_digest,
        }],
        "sealedAt": AT,
    });
    let batch = FeedbackBatch::parse(&batch).unwrap();
    let source = Rc::new(Source(RefCell::new(Sealed {
        binding: binding(json!({ "prepare": options.prepare, "verify": options.verify })),
        batch: batch.clone(),
        items: vec![json!({ "eventId": "fev_1", "reviewerLogin": "reviewer", "payload": payload })],
        profile_digest: Some(digest("d")),
        isolation: options.isolation.clone(),
    })));

    let executors = registry();
    bind_nodes(&executors, Some(source.clone()));
    let mut yaml = shipped_workflow();
    if let Some(tamper) = options.after_verify.clone() {
        yaml = replaced(
            &yaml,
            "  - { from: verify, to: report }",
            "  - { from: verify, to: tamper }\n  - { from: tamper, to: report }",
        );
        yaml = replaced(
            &yaml,
            "  report:\n",
            "  tamper:\n    type: \"custom:test-after-verify\"\n\n  report:\n",
        );
        executors.register(StandIn::new("custom:test-after-verify", move |ctx| {
            tamper(Path::new(&ctx.workspace().cwd), &ctx.run().id);
            async { Ok(StepOutcome::completed_data(JsonObject::new())) }
        }));
    }
    let candidate_node = options.candidate_node;
    if candidate_node != CandidateNode::AsShipped {
        let real = Rc::new(FeedbackCandidateExecutor {
            source: Some(source.clone()),
        });
        executors.register(StandIn::new(FEEDBACK_CANDIDATE_TYPE, move |ctx| {
            let real = real.clone();
            async move {
                match candidate_node {
                    CandidateNode::Interrupted => interrupted_candidate(&real, ctx).await,
                    _ => candidate_from_unmarked_receipts(&real, ctx).await,
                }
            }
        }));
    }

    // The pull request's branch is not in the administrator's list: only the allowance of the run
    // admits it.
    let workspaces = GitWorktreeProvider::new(GitWorktreeProviderOptions {
        worktree_root: Some(base.join("trees").to_str().unwrap().to_owned()),
        isolate_roots: true,
        allowed_refs: vec!["refs/heads/main".to_owned()],
        ..GitWorktreeProviderOptions::new(local_host(), repo.to_str().unwrap())
    });
    let ran: Rc<Ran> = Rc::default();
    let sessions = {
        let (options, ran, source) = (Rc::new(options), ran.clone(), source.clone());
        Opening(move |opened: OpenSessionOptions| -> Rc<dyn AgentSession> {
            Rc::new(session(opened, &options, &ran, &source))
        })
    };
    Fixture {
        orchestrator: orchestrator(
            memory_stores(None),
            &yaml,
            executors,
            Rc::new(workspaces),
            Rc::new(sessions),
        ),
        upstream,
        head,
        ran,
        batch,
        source,
        _base: base,
    }
}

impl Fixture {
    /// Start a run of the pull request's branch, with or without the allowance for it.
    pub async fn admit(&self, is_allowed: bool) -> Result<String> {
        let vars = json!({ "batchId": self.batch.batch_id, "repositoryId": 7001, "prNumber": 42 });
        let allowance = GitRefAllowance {
            git_ref: PR_REF.to_owned(),
            object: self.head.clone(),
        };
        let options = StartRunOptions {
            workflow_id: Some(WORKFLOW.to_owned()),
            vars: Some(vars.as_object().unwrap().clone()),
            actor: Some(actor(PRINCIPAL, Some(CREDENTIAL))),
            git_ref: Some(PR_REF.to_owned()),
            git_ref_object: Some(self.head.clone()),
            allowed_git_ref: is_allowed.then_some(allowance),
            ..StartRunOptions::default()
        };
        self.orchestrator.start_run(options, None).await
    }

    pub async fn run(&self) -> Ended {
        let run_id = self.admit(true).await.unwrap();
        let state = self.orchestrator.run(&run_id).await.unwrap();
        Ended {
            cwd: state.run.workspace.cwd.clone(),
            report: data_of(&state, FEEDBACK_REPORT_KIND),
            candidate: data_of(&state, FEEDBACK_CANDIDATE_KIND),
            state,
        }
    }

    #[track_caller]
    pub fn assert_commands(&self, expected: &[Vec<String>]) {
        assert_eq!(*self.ran.commands.borrow(), expected);
    }
}

impl Ended {
    #[track_caller]
    pub fn assert_status(&self, status: &str) {
        let steps = self.state.steps.values().map(|step| (&step.node_id, &step.error));
        assert_eq!(
            self.state.run.status.as_str(),
            status,
            "its steps: {:?}",
            steps.collect::<Vec<_>>()
        );
    }

    /// The candidate's commit.
    #[track_caller]
    pub fn commit(&self) -> &str {
        let commit = self
            .candidate
            .as_ref()
            .and_then(|candidate| candidate["candidate"].as_str());
        let commit = commit.unwrap_or_else(|| panic!("a commit in {:?}", self.candidate));
        assert_eq!(commit.len(), 40);
        commit
    }

    /// The data of the report's first receipt.
    #[track_caller]
    pub fn receipt(&self) -> Json {
        let report = self.report.as_ref().expect("a report");
        let id = report["verify"][0]["artifactId"].as_str().expect("a receipt");
        orrery_js::json::to_value(&self.state.artifacts[id].data)
    }

    /// The commit under the run's candidate ref.
    pub fn pinned(&self) -> std::result::Result<String, String> {
        let name = feedback_candidate_ref(&self.state.run.id);
        try_git(&self.cwd, &["rev-parse", "--verify", &name])
    }

    /// `node_id` failed with this code, and its message has `text`.
    #[track_caller]
    pub fn assert_failed_at(&self, node_id: &str, code: &str, text: &str) {
        let error = failure(&self.state, node_id).unwrap_or_else(|| panic!("'{node_id}' failed"));
        assert_eq!(error.code, code, "{error:?}");
        assert!(error.message.contains(text), "{error:?}");
    }
}

/// The step's context, where no artifact can be recorded.
struct Interrupted(Rc<dyn StepContext>);

#[async_trait(?Send)]
impl StepContext for Interrupted {
    fn run(&self) -> &Rc<RunContext> {
        self.0.run()
    }
    fn step(&self) -> StepRun {
        self.0.step()
    }
    fn step_id(&self) -> &str {
        self.0.step_id()
    }
    fn node_id(&self) -> &str {
        self.0.node_id()
    }
    fn node(&self) -> &Rc<NodeDef> {
        self.0.node()
    }
    fn definition(&self) -> &Arc<WorkflowDefinition> {
        self.0.definition()
    }
    fn workspace(&self) -> &Workspace {
        self.0.workspace()
    }
    fn signal(&self) -> &AbortSignal {
        self.0.signal()
    }
    fn logger(&self) -> &Rc<dyn Logger> {
        self.0.logger()
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        self.0.clock()
    }
    fn artifact_watch_poll_ms(&self) -> Option<i64> {
        self.0.artifact_watch_poll_ms()
    }
    fn stores(&self) -> &Rc<Stores> {
        self.0.stores()
    }
    fn agents(&self) -> &Rc<AgentRegistry> {
        self.0.agents()
    }
    fn templates(&self) -> &Rc<TemplateRegistry> {
        self.0.templates()
    }
    fn workflows(&self) -> &Rc<WorkflowRegistry> {
        self.0.workflows()
    }
    fn human_input(&self) -> &Rc<dyn HumanInputPort> {
        self.0.human_input()
    }
    fn services(&self) -> &Services {
        self.0.services()
    }
    async fn emit(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.0.emit(event).await
    }
    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        self.0.eval_context(extra).await
    }
    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue> {
        self.0.evaluate(expression, extra).await
    }
    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String> {
        self.0.render(body, extra).await
    }
    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        self.0.resolve_inputs(refs).await
    }
    async fn record_artifact(&self, _: &ArtifactSpec, _: &str, _: RecordArtifact) -> Result<Artifact> {
        Err(OrreryError::plain("interrupted"))
    }
    async fn record_binary_artifact(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        self.0.record_binary_artifact(spec, media_type, bytes, extra).await
    }
    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState> {
        self.0.run_child(target, options).await
    }
    async fn open_session(&self, selector: &AgentSelector, options: StepSessionOptions) -> Result<StepSession> {
        self.0.open_session(selector, options).await
    }
}

/// The first attempt stops where a crash would: commit made and pinned, nothing recorded.
async fn interrupted_candidate(real: &FeedbackCandidateExecutor, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
    let first = real.execute(Rc::new(Interrupted(ctx.clone()))).await?;
    let pinned = feedback_candidate_ref(&ctx.run().id);
    let is_pinned = try_git(&ctx.workspace().cwd, &["rev-parse", "--verify", &pinned]).is_ok();
    match first {
        StepOutcome::Failed {
            effect: Some(StepEffect::Repeatable),
            ..
        } if is_pinned => real.execute(ctx).await,
        // A panic here would leave the run pending.
        _ => Err(OrreryError::plain("the first attempt did not stop after its commit")),
    }
}

/// The run's record as the node reads it has no `assurance` in its receipts, while it works.
async fn candidate_from_unmarked_receipts(
    real: &FeedbackCandidateExecutor,
    ctx: Rc<dyn StepContext>,
) -> Result<StepOutcome> {
    let run = ctx.run().clone();
    let recorded = run.state.borrow().artifacts.clone();
    for artifact in run.state.borrow_mut().artifacts.values_mut() {
        if artifact.kind == FEEDBACK_VERIFY_KIND {
            artifact.data.shift_remove("assurance");
        }
    }
    let outcome = real.execute(ctx).await;
    run.state.borrow_mut().artifacts.extend(recorded);
    outcome
}
