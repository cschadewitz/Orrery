//! A command step (#1180).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, caught, json};
use orrery_contracts::agents::{
    AgentSession, CommandOptions, CommandResult, TrustedCommandExecutor, TrustedCommandGrant,
};
use orrery_core::util::hash::sha256;
use orrery_js::json as js;
use orrery_model::{
    AgentSelector, AgentTurnCompleted, AgentTurnStarted, ArtifactSpec, CompletionPolicy, StepCommand, StepWaiting,
    Workspace,
};
use orrery_run::step::{RecordArtifact, StepContext, StepError, StepSession, StepSessionOptions};

use super::AgentTurnOutcome;
use super::recorder::UpdateRecorder;
use super::turn::{append_failed, check, node_details, preview, turn_context};
use crate::executors::seams::StepSeams;

pub type ConfirmGrant = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<bool>>>;
pub type CommandReceipt = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<JsonObject>>>;

/// Trusted engine code only (a feedback trigger's prepare and verify steps, #1852): a grant for
/// exactly `command.run` in this run, re-checked by `confirm` just before it runs, in place of a
/// config allow rule. An ordinary command step never has one.
#[derive(Clone)]
pub struct TrustedCommand {
    pub source: String,
    pub confirm: ConfirmGrant,
    /// The runner trusted code bound the command's inputs with (#2150), if any.
    pub run: Option<Rc<dyn TrustedCommandExecutor>>,
}

/// What [`run_command_step`] runs.
#[derive(Clone)]
pub struct CommandStepSpec {
    pub agent: AgentSelector,
    pub command: StepCommand,
    pub completion: CompletionPolicy,
    pub trusted: Option<TrustedCommand>,
    /// Trusted engine code only (#1852): the checkout the command runs in, in place of the run's
    /// own (a session of its own is opened there, never a pooled one).
    pub workspace: Option<Workspace>,
    /// Trusted engine code only (#1852): fields to record with the command's result, read once the
    /// command has exited (a feedback verify check's exact argv and the tree it checked).
    pub receipt: Option<CommandReceipt>,
}

impl CommandStepSpec {
    pub fn new(agent: AgentSelector, command: StepCommand, completion: CompletionPolicy) -> Self {
        CommandStepSpec {
            agent,
            command,
            completion,
            trusted: None,
            workspace: None,
            receipt: None,
        }
    }
}

struct Grant {
    run_id: String,
    argv: Vec<String>,
    trusted: TrustedCommand,
}

#[async_trait(?Send)]
impl TrustedCommandGrant for Grant {
    fn run_id(&self) -> &str {
        &self.run_id
    }
    fn argv(&self) -> &[String] {
        &self.argv
    }
    fn source(&self) -> &str {
        &self.trusted.source
    }
    async fn confirm(&self) -> Result<bool> {
        (self.trusted.confirm)().await
    }
    fn executor(&self) -> Option<&dyn TrustedCommandExecutor> {
        self.trusted.run.as_deref()
    }
}

fn fail(ctx: &dyn StepContext, code: impl Into<ErrorCode>, message: String, details: Json) -> AgentTurnOutcome {
    AgentTurnOutcome::failed(StepError::new(code, message, node_details(ctx, details)))
}

/// Run a command step (#1180): `command.run` in the agent's own sandbox, without a model turn,
/// once Orrery's policy (or a person it asks) allows it. Its exit code and output are recorded,
/// redacted, as the step's JSON artifact; a command not allowed fails the step unrun, and one
/// that exits non-zero fails it after its output is recorded.
pub async fn run_command_step(ctx: &Rc<dyn StepContext>, spec: CommandStepSpec) -> Result<AgentTurnOutcome> {
    // A revision is delivered as part of a prompt, and a command step sends none.
    if StepSeams::of(&**ctx).revision_input.is_some() {
        let node_id = ctx.node_id();
        let message = format!("step {node_id} is a command step (command), which cannot take a revision");
        return Ok(fail(&**ctx, ErrorCode::NotSupported, message, json!({})));
    }
    ctx.emit(StepWaiting::new(ctx.step_id().to_owned(), "agent-turn".to_owned()).into())
        .await?;
    let options = StepSessionOptions {
        workspace: spec.workspace.clone(),
        ..StepSessionOptions::default()
    };
    let StepSession { session, release } = ctx.open_session(&spec.agent, options).await?;
    let recorder = UpdateRecorder::new(ctx.clone(), session.id(), session.agent_id());
    let updates = {
        let recorder = recorder.clone();
        session.on_update(Box::new(move |event| recorder.handle(event)))
    };
    // The session closes even after a bug, or its agent and its place would be kept for good.
    let outcome = caught(ran(ctx, &spec, &*session, &recorder)).await;
    drop(updates);
    release().await?;
    outcome
}

async fn ran(
    ctx: &Rc<dyn StepContext>,
    spec: &CommandStepSpec,
    session: &dyn AgentSession,
    recorder: &UpdateRecorder,
) -> Result<AgentTurnOutcome> {
    let node_id = ctx.node_id();
    let argv = &spec.command.run;
    let agent = ctx.agents().resolve(&spec.agent)?.agent;
    let Some(runner) = session.command_runner() else {
        let agent_id = &agent.id;
        let message = format!(
            "step {node_id} is a command step (command), but agent {agent_id}'s session cannot run one; only the \
             codex-app-server driver can"
        );
        let details = json!({ "agentId": agent_id });
        return Ok(fail(&**ctx, ErrorCode::NotSupported, message, details));
    };
    check(ctx.signal())?;
    let line = format!("command: {}", argv.join(" "));
    let started = AgentTurnStarted::new(
        ctx.step_id().to_owned(),
        session.id().to_owned(),
        sha256(&format!("command: {}", js::stringify(argv))),
        preview(&line),
        0,
    );
    ctx.emit(started.into()).await?;
    let completed = |stop_reason: &str, duration_ms: i64| {
        AgentTurnCompleted::new(
            ctx.step_id().to_owned(),
            session.id().to_owned(),
            stop_reason.to_owned(),
            duration_ms as f64,
        )
    };
    let grant = |trusted: &TrustedCommand| -> Rc<dyn TrustedCommandGrant> {
        Rc::new(Grant {
            run_id: ctx.run().id.clone(),
            argv: argv.clone(),
            trusted: trusted.clone(),
        })
    };
    let options = CommandOptions {
        signal: Some(ctx.signal().clone()),
        timeout_ms: Some(spec.completion.timeout_ms.unwrap_or(agent.turn_timeout_ms)).filter(|ms| *ms != 0),
        trusted_step: spec.trusted.as_ref().map(grant),
        turn: Some(Rc::new(turn_context(&**ctx, 0, line))),
    };
    let command_started = ctx.clock().now();
    let result = match runner.run_command(argv, options).await {
        Ok(result) => {
            recorder.flush().await;
            result
        }
        Err(error) => {
            recorder.flush().await;
            // A stopped command: the step's record says whether Codex confirmed it ended, or
            // whether it may still be running (#1180), before the cancel goes on.
            if let Some(stop_reason) = stopped(&error) {
                let duration_ms = ctx.clock().now() - command_started;
                let recorded = ctx.emit(completed(stop_reason, duration_ms).into()).await;
                recorder.flush().await;
                recorded?;
            }
            return Err(error);
        }
    };
    let (stop_reason, duration_ms) = match &result {
        CommandResult::Ran { duration_ms, .. } => ("end_turn", *duration_ms),
        CommandResult::Denied { duration_ms, .. } => ("refusal", *duration_ms),
    };
    ctx.emit(completed(stop_reason, duration_ms).into()).await?;
    if let Some(failure) = recorder.drain().await {
        return Ok(AgentTurnOutcome::failed(append_failed(&**ctx, session, &failure)));
    }
    check(ctx.signal())?;
    let (exit_code, stdout, stderr) = match result {
        CommandResult::Ran {
            exit_code,
            stdout,
            stderr,
            ..
        } => (exit_code, stdout, stderr),
        CommandResult::Denied { decision, .. } => {
            let message = format!("step {node_id}: the command was not allowed ({decision}), so it did not run");
            let details = json!({ "decision": decision });
            return Ok(fail(&**ctx, "COMMAND_DENIED", message, details));
        }
    };
    let mut output = match &spec.receipt {
        Some(receipt) => receipt().await?,
        None => JsonObject::new(),
    };
    output.insert("exitCode".to_owned(), json!(exit_code));
    output.insert("stdout".to_owned(), json!(stdout));
    output.insert("stderr".to_owned(), json!(stderr));
    // Stored in the run's redacted form (#336), as every agent output is.
    let artifact = ArtifactSpec {
        kind: spec.command.kind.clone(),
        name: Some(spec.command.name.clone().unwrap_or_else(|| node_id.to_owned())),
        path: String::new(),
        media_type: Some("application/json".to_owned()),
        required: true,
        validate: None,
    };
    let extra = RecordArtifact {
        parents: Some(Vec::new()),
        agent_session_id: Some(session.id().to_owned()),
        agent_id: Some(session.agent_id().to_owned()),
        ..RecordArtifact::default()
    };
    let content = js::stringify_indent(&output, 2);
    let recorded = ctx.record_artifact(&artifact, &content, extra).await?;
    if exit_code != 0 {
        let message = format!("step {node_id}: the command exited with {exit_code}");
        let details = json!({ "exitCode": exit_code, "artifactId": recorded.id });
        return Ok(fail(&**ctx, "COMMAND_FAILED", message, details));
    }
    Ok(AgentTurnOutcome::Completed {
        artifacts: vec![recorded],
        stop_reason: "end_turn".to_owned(),
    })
}

/// What the record says of a command that was stopped; `None` for any other failure.
fn stopped(error: &OrreryError) -> Option<&'static str> {
    let cancel = error.detail("cancel").filter(|_| error.is(ErrorCode::Cancelled))?;
    Some(if cancel == "confirmed" {
        "cancelled"
    } else {
        "cancelled:unconfirmed"
    })
}
