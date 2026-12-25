//! What the suites share: a trigger's binding and what it sealed, a played agent, real git.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::sync::OnceLock;

use async_trait::async_trait;
use orrery_base::{Json, LocalBoxFuture, Result, json, system_clock};
use orrery_contracts::agents::{
    AgentSession, AgentSpec, LocalHost as LocalSpec, OpenSessionOptions, PromptInput, TurnResult,
};
use orrery_core::template::{TemplateRegistry, load_templates, parse_deliverables_block};
use orrery_core::workflow::parse_workflow;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_hosts::LocalHost;
use orrery_model::{ErrorInfo, FeedbackBatch, FeedbackBinding, MutationActor, RunState};
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepOutcome};
use orrery_run::workspace::WorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::Stores;
use orrery_triggers::address_feedback::{
    AddressFeedbackSource, BoundSource, FeedbackRunActor, SealedFeedback, bind_address_feedback,
};
use orrery_triggers::address_feedback_candidate::bind_address_feedback_candidate;
use orrery_triggers::verify_inputs::FeedbackVerifyIsolation;

pub const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
pub const AT: &str = "2026-12-10T12:00:00.000Z";
pub const PRINCIPAL: &str = "feedback-trigger:fb_1";
pub const CREDENTIAL: &str = "cred-trigger";
pub const WORKFLOW: &str = "address-feedback";

pub fn digest(c: &str) -> String {
    format!("sha256:{}", c.repeat(64))
}

/// The enrolled binding, with `more` fields over it.
pub fn binding(more: Json) -> FeedbackBinding {
    let mut fields = json!({
        "v": 1,
        "bindingId": "fb_1",
        "revision": 1,
        "provider": "github",
        "repositoryId": 7001,
        "repositoryName": "owner/repo",
        "workspaceId": "ws_1",
        "state": "enabled",
        "reviewers": [{ "id": 5001, "login": "reviewer" }],
        "tokenAccountId": 5002,
        "sourceSecret": "feedback-read",
        "publishSecret": "feedback-publish",
        "workflowId": WORKFLOW,
        "agentId": "codex",
        "verify": [["pnpm", "test"]],
        "profileDigest": digest("d"),
        "baseline": { "maxPrNumber": 41, "completedAt": AT },
    });
    let Json::Object(more) = more else {
        panic!("fields of a binding")
    };
    fields.as_object_mut().unwrap().extend(more);
    FeedbackBinding::parse(&fields).unwrap()
}

/// What the trusted nodes read: one binding, and one batch sealed for it.
#[derive(Clone)]
pub struct Sealed {
    pub binding: FeedbackBinding,
    pub batch: FeedbackBatch,
    pub items: Vec<Json>,
    /// The binding's execution profile as it is now.
    pub profile_digest: Option<String>,
    pub isolation: Option<Rc<FeedbackVerifyIsolation>>,
}

#[async_trait(?Send)]
impl AddressFeedbackSource for Sealed {
    async fn trigger_binding(&self, actor: &FeedbackRunActor) -> Result<Option<FeedbackBinding>> {
        let is_trigger = actor.principal_id == PRINCIPAL && actor.credential_id.as_deref() == Some(CREDENTIAL);
        Ok(is_trigger.then(|| self.binding.clone()))
    }

    async fn batch(&self, binding_id: &str, batch_id: &str) -> Result<Option<SealedFeedback>> {
        let is_known = binding_id == self.binding.binding_id && batch_id == self.batch.batch_id;
        Ok(is_known.then(|| SealedFeedback {
            batch: self.batch.clone(),
            items: self.items.clone(),
        }))
    }

    async fn current_profile_digest(&self, _: &FeedbackBinding) -> Result<Option<String>> {
        Ok(self.profile_digest.clone())
    }

    fn verify_isolation(&self) -> Option<Rc<FeedbackVerifyIsolation>> {
        self.isolation.clone()
    }
}

pub fn actor(principal_id: &str, credential_id: Option<&str>) -> MutationActor {
    MutationActor {
        principal_id: principal_id.to_owned(),
        credential_id: credential_id.map(str::to_owned),
        via: None,
    }
}

type Execute = Box<dyn Fn(Rc<dyn StepContext>) -> LocalBoxFuture<'static, Result<StepOutcome>>>;

/// A step that the test plays.
pub struct StandIn {
    node_type: &'static str,
    execute: Execute,
}

impl StandIn {
    pub fn new<F>(node_type: &'static str, execute: impl Fn(Rc<dyn StepContext>) -> F + 'static) -> Rc<Self>
    where
        F: Future<Output = Result<StepOutcome>> + 'static,
    {
        let execute: Execute = Box::new(move |ctx| Box::pin(execute(ctx)));
        Rc::new(StandIn { node_type, execute })
    }
}

#[async_trait(?Send)]
impl NodeExecutor for StandIn {
    fn node_type(&self) -> &str {
        self.node_type
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        (self.execute)(ctx).await
    }
}

/// Opens the sessions that a function makes.
pub struct Opening<F>(pub F);

#[async_trait(?Send)]
impl<F: Fn(OpenSessionOptions) -> Rc<dyn AgentSession>> SessionFactory for Opening<F> {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Ok((self.0)(options))
    }
}

/// `workflows/address-feedback.yaml`.
pub fn shipped_workflow() -> String {
    fs::read_to_string(Path::new(ROOT).join("workflows/address-feedback.yaml")).unwrap()
}

/// `yaml.replace(from, to)`, which must find `from`.
pub fn replaced(yaml: &str, from: &str, to: &str) -> String {
    assert!(yaml.contains(from), "the shipped workflow has {from:?}");
    yaml.replacen(from, to, 1)
}

pub fn templates() -> Rc<TemplateRegistry> {
    Rc::new(load_templates(&["templates/feedback/*.md".to_owned()], ROOT).unwrap())
}

/// Give the workflow's five nodes their source. `None`: they refuse to run.
pub fn bind_nodes(registry: &NodeExecutorRegistry, source: BoundSource) {
    bind_address_feedback(registry, source.clone());
    bind_address_feedback_candidate(registry, source);
}

/// The engine's own executors.
pub fn registry() -> Rc<NodeExecutorRegistry> {
    Rc::new(builtin_executors())
}

pub fn local_host() -> Rc<LocalHost> {
    Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())))
}

/// An orchestrator of `yaml` on this machine, whose one agent has the sessions `sessions` opens.
pub fn orchestrator(
    stores: Stores,
    yaml: &str,
    executors: Rc<NodeExecutorRegistry>,
    workspaces: Rc<dyn WorkspaceProvider>,
    sessions: Rc<dyn SessionFactory>,
) -> Rc<Orchestrator> {
    let agents = AgentRegistry::new(system_clock());
    agents.add_host(local_host()).unwrap();
    let codex = json!({ "id": "codex", "command": "unused", "hostId": "local", "roles": ["builder"] });
    agents.add_agent(AgentSpec::parse(&codex).unwrap()).unwrap();
    let mut workflows = WorkflowRegistry::default();
    workflows.register(parse_workflow(yaml, "address-feedback.yaml").unwrap());
    let options = OrchestratorOptions::new(stores, Rc::new(agents), Rc::new(workflows), templates(), sessions);
    Orchestrator::new(OrchestratorOptions {
        executors: Some(executors),
        workspace_provider: Some(workspaces),
        ..options
    })
}

pub fn text_of(input: PromptInput) -> String {
    let blocks = input.into_blocks();
    let texts: Vec<&str> = blocks.iter().filter_map(|block| block.as_text()).collect();
    texts.join("\n")
}

pub fn end_turn() -> TurnResult {
    TurnResult::new(orrery_contracts::acp::StopReason::EndTurn, 1)
}

/// Writes the outcome the prompt asks for: these items.
pub fn answer(prompt: &str, items: &Json, body: &str) {
    let wanted = parse_deliverables_block(prompt).unwrap().remove(0);
    let path = Path::new(&wanted.path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("---\n{}\n---\n{body}\n", json!({ "items": items }))).unwrap();
}

/// Why the step of `node_id` failed.
pub fn failure(state: &RunState, node_id: &str) -> Option<ErrorInfo> {
    state.steps.values().find(|step| step.node_id == node_id)?.error.clone()
}

/// The data of the run's first artifact of `kind`.
pub fn data_of(state: &RunState, kind: &str) -> Option<Json> {
    let artifact = state.artifacts.values().find(|artifact| artifact.kind == kind)?;
    Some(orrery_js::json::to_value(&artifact.data))
}

/// What a git command in `cwd` printed, or its errors.
pub fn try_git(cwd: impl AsRef<Path>, args: &[&str]) -> std::result::Result<String, String> {
    git_with(cwd, args, &[])
}

pub fn git_with(cwd: impl AsRef<Path>, args: &[&str], env: &[(&str, &str)]) -> std::result::Result<String, String> {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.invalid"])
        .args(args)
        .envs(env.iter().copied())
        .current_dir(cwd)
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(String::from_utf8(output.stdout).unwrap().trim().to_owned())
}

#[track_caller]
pub fn git(cwd: impl AsRef<Path>, args: &[&str]) -> String {
    try_git(cwd, args).unwrap_or_else(|errors| panic!("git {}: {errors}", args.join(" ")))
}

/// `process.execPath`: the Node that the binding's commands run in.
pub fn node() -> &'static str {
    static NODE: OnceLock<String> = OnceLock::new();
    NODE.get_or_init(|| {
        let path = std::env::var_os("PATH").unwrap();
        let program = format!("node{}", std::env::consts::EXE_SUFFIX);
        let node = std::env::split_paths(&path)
            .map(|directory| directory.join(&program))
            .find(|node| node.is_file())
            .expect("the binding's commands are programs for Node: put `node` on the PATH");
        node.canonicalize().unwrap().to_str().unwrap().to_owned()
    })
}
