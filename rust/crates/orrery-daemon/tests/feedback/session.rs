//! What the daemon runs in place of an agent, and the candidate node, observed where a crash would leave
//! its commit made and nothing recorded.

use std::cell::Cell;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, JsonObject, Logger, OrreryError, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentSession, CommandOptions, CommandResult, OpenSessionOptions, PromptInput, TurnResult,
};
use orrery_core::expr::{JsObject, JsValue};
use orrery_core::template::parse_deliverables_block;
use orrery_js::{json as js, regexp};
use orrery_model::generated::model_workflow::NodeDef;
use orrery_model::{
    AgentSelector, Artifact, ArtifactRef, ArtifactSpec, OrreryEvent, RunState, StepRun, WorkflowDefinition, Workspace,
};
use orrery_run::Services;
use orrery_run::human_input::HumanInputPort;
use orrery_run::model::{AgentRegistry, EventDraft, TemplateRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_run::run_context::RunContext;
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, NodeExecutor, RecordArtifact, ResolvedArtifact, RunChildOptions, StepContext,
    StepOutcome, StepSession, StepSessionOptions,
};
use orrery_store::Stores;
use orrery_testkit::FakeSession;
use orrery_triggers::address_feedback_candidate::{FEEDBACK_CANDIDATE_TYPE, FeedbackCandidateExecutor};

use crate::daemon::At;

/// What the scripted agent does in the run's checkout: edit `src.txt`, or a protected path too. `Wait`
/// edits nothing and stays in its turn until the turn is cancelled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScriptedEdit {
    #[default]
    Edit,
    ProtectedPath,
    Nothing,
    Wait,
}

/// The scripted agent, as a session in process: the stand-in for the Codex app-server driver's
/// `command/exec` runs a command only on the step's own per-run grant (as the real driver does, with no
/// allow rule), and its turn edits the checkout and answers every item of the batch.
pub struct ScriptedSessions {
    pub edit: ScriptedEdit,
    pub at: At,
    pub opened: Cell<u32>,
}

#[async_trait(?Send)]
impl SessionFactory for ScriptedSessions {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.opened.set(self.opened.get() + 1);
        let mut session = FakeSession::new(&format!("session-{}", self.opened.get()), &options.agent.id);
        session.cwd.clone_from(&options.cwd);
        let checkout = options.cwd.clone();
        session.on_command = Some(Box::new(move |argv, options| {
            Box::pin(run_granted(checkout.clone(), argv, options))
        }));
        let (edit, at) = (self.edit, self.at.clone());
        session.on_prompt = Some(Box::new(move |input, turn| {
            if edit == ScriptedEdit::Wait {
                at("agent-waiting");
                return Box::pin(async move {
                    turn.signal.expect("a signal").wait().await;
                    Ok(TurnResult::new(StopReason::Cancelled, 1))
                });
            }
            let turn = address(edit, Path::new(&options.cwd), &text_of(input)).map(|()| {
                at("after-agent");
                TurnResult::new(StopReason::EndTurn, 1)
            });
            Box::pin(async { turn })
        }));
        Ok(Rc::new(session))
    }
}

fn text_of(input: PromptInput) -> String {
    let blocks = input.into_blocks();
    let texts: Vec<&str> = blocks.iter().filter_map(|block| block.as_text()).collect();
    texts.join("\n")
}

async fn run_granted(cwd: String, argv: Vec<String>, options: CommandOptions) -> Result<CommandResult> {
    let run_id = options.turn.as_ref().map(|turn| turn.run_id.as_str());
    let grant = options
        .trusted_step
        .as_ref()
        .filter(|grant| run_id == Some(grant.run_id()) && grant.argv() == argv);
    let confirmed = match grant {
        Some(grant) => grant.confirm().await.unwrap_or(false),
        None => false,
    };
    let Some(grant) = grant.filter(|_| confirmed) else {
        return Ok(CommandResult::Denied {
            decision: "trusted-step:refused".to_owned(),
            duration_ms: 1,
        });
    };
    // A runner trusted code bound the command's inputs with runs it, as the real driver does.
    if let Some(executor) = grant.executor() {
        let ran = executor.run(options.signal.clone(), None).await?;
        return Ok(CommandResult::Ran {
            exit_code: ran.exit_code,
            stdout: ran.stdout,
            stderr: ran.stderr,
            duration_ms: 1,
        });
    }
    let output = Command::new(&argv[0]).args(&argv[1..]).current_dir(cwd).output();
    let output = output.map_err(OrreryError::foreign)?;
    Ok(CommandResult::Ran {
        exit_code: output.status.code().unwrap_or(1).into(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::new(),
        duration_ms: 1,
    })
}

/// The agent's turn: the edit, and an outcome for every item the prompt lists.
fn address(edit: ScriptedEdit, checkout: &Path, prompt: &str) -> Result<()> {
    let ids: Vec<String> = regexp!(r"^###\s+(\S+)\s+·", "gm")
        .match_all(prompt)
        .iter()
        .filter_map(|item| item.get(1).map(str::to_owned))
        .collect();
    if edit != ScriptedEdit::Nothing {
        let source = fs::OpenOptions::new().append(true).open(checkout.join("src.txt"));
        writeln!(source.map_err(OrreryError::foreign)?, "// addressed {}", ids.join(" "))
            .map_err(OrreryError::foreign)?;
    }
    if edit == ScriptedEdit::ProtectedPath {
        write(&checkout.join(".github/workflows/ci.yml"), "on: push\n")?;
    }
    let wanted = parse_deliverables_block(prompt)?.remove(0);
    let items: Vec<_> = ids
        .iter()
        .map(|id| json!({ "id": id, "status": "addressed", "note": "Done." }))
        .collect();
    let outcome = js::stringify(&json!({ "items": items }));
    write(Path::new(&wanted.path), &format!("---\n{outcome}\n---\nDone.\n"))
}

fn write(path: &Path, text: &str) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap()).map_err(OrreryError::foreign)?;
    fs::write(path, text).map_err(OrreryError::foreign)
}

/// The candidate node, stopped where a crash would leave its commit made and pinned, not recorded.
pub struct ObservedCandidate {
    pub node: FeedbackCandidateExecutor,
    pub at: At,
}

#[async_trait(?Send)]
impl NodeExecutor for ObservedCandidate {
    fn node_type(&self) -> &str {
        FEEDBACK_CANDIDATE_TYPE
    }
    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let at = self.at.clone();
        self.node.execute(Rc::new(BeforeRecord { ctx, at })).await
    }
}

/// The step's context, which names the point before an artifact is recorded.
struct BeforeRecord {
    ctx: Rc<dyn StepContext>,
    at: At,
}

#[async_trait(?Send)]
impl StepContext for BeforeRecord {
    fn run(&self) -> &Rc<RunContext> {
        self.ctx.run()
    }
    fn step(&self) -> StepRun {
        self.ctx.step()
    }
    fn step_id(&self) -> &str {
        self.ctx.step_id()
    }
    fn node_id(&self) -> &str {
        self.ctx.node_id()
    }
    fn node(&self) -> &Rc<NodeDef> {
        self.ctx.node()
    }
    fn definition(&self) -> &Arc<WorkflowDefinition> {
        self.ctx.definition()
    }
    fn workspace(&self) -> &Workspace {
        self.ctx.workspace()
    }
    fn signal(&self) -> &AbortSignal {
        self.ctx.signal()
    }
    fn logger(&self) -> &Rc<dyn Logger> {
        self.ctx.logger()
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        self.ctx.clock()
    }
    fn artifact_watch_poll_ms(&self) -> Option<i64> {
        self.ctx.artifact_watch_poll_ms()
    }
    fn stores(&self) -> &Rc<Stores> {
        self.ctx.stores()
    }
    fn agents(&self) -> &Rc<AgentRegistry> {
        self.ctx.agents()
    }
    fn templates(&self) -> &Rc<TemplateRegistry> {
        self.ctx.templates()
    }
    fn workflows(&self) -> &Rc<WorkflowRegistry> {
        self.ctx.workflows()
    }
    fn human_input(&self) -> &Rc<dyn HumanInputPort> {
        self.ctx.human_input()
    }
    fn services(&self) -> &Services {
        self.ctx.services()
    }
    async fn emit(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.ctx.emit(event).await
    }
    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        self.ctx.eval_context(extra).await
    }
    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue> {
        self.ctx.evaluate(expression, extra).await
    }
    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String> {
        self.ctx.render(body, extra).await
    }
    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        self.ctx.resolve_inputs(refs).await
    }
    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact> {
        (self.at)("after-candidate-commit");
        self.ctx.record_artifact(spec, content, extra).await
    }
    async fn record_binary_artifact(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        self.ctx.record_binary_artifact(spec, media_type, bytes, extra).await
    }
    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState> {
        self.ctx.run_child(target, options).await
    }
    async fn open_session(&self, selector: &AgentSelector, options: StepSessionOptions) -> Result<StepSession> {
        self.ctx.open_session(selector, options).await
    }
}
