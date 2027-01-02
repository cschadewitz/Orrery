//! A command step (#1180): a command run with Codex's `command/exec` in the thread's own sandbox, as
//! Orrery checked it, without a model turn. Orrery's policy decides it first, as it would the
//! agent's own command, a person asked when it says ask; a command not allowed is not sent.
//! Cancelled or out of time, the command is terminated; one Codex does not report ended within the
//! cancel grace may still run, so the session takes nothing further.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, AbortSignal, ErrorCode, JsonObject, OrreryError, Promise, Result};
use orrery_contracts::acp::{SessionUpdate, ToolCall, ToolCallContent, ToolCallUpdate};
use orrery_contracts::agents::{
    CommandOptions, CommandResult, PermissionInfo, PermissionInvocation, TrustedCommandExecutor, TrustedCommandGrant,
    TrustedCommandOutput,
};
use orrery_guards::permissions::{AskPermission, PermissionContext, resolve_permission};
use orrery_sys::crypto::random_uuid;
use serde_json::{Value, json};

use crate::codex_app_server_asks::codex_command_step_request;
use crate::codex_app_server_client::CodexRpcError;
use crate::json::{safe_integer, text};
use crate::start::start;

use super::outcomes::{CommandStepAuthority, command_exec_answer_problem, command_grantable, command_step_authority};
use super::state::{Connection, Session, reason_of};
use super::turn::first_settled;

/// The most of each stream Codex returns for a command step.
const COMMAND_OUTPUT_CAP: u64 = 1024 * 1024;

/// How long Orrery waits for a command that has no time limit of its own.
const A_DAY_MS: u64 = 24 * 3_600_000;

/// A command step on its way: what the run log and the updates call it.
struct Step<'a> {
    session: &'a Rc<Session>,
    argv: &'a [String],
    options: &'a CommandOptions,
    process_id: String,
    tool_call_id: String,
    title: String,
}

fn cancelled(signal: Option<&AbortSignal>) -> OrreryError {
    OrreryError::new(ErrorCode::Cancelled, reason_of(signal))
}

impl Session {
    pub async fn run_command(self: &Rc<Self>, argv: &[String], options: &CommandOptions) -> Result<CommandResult> {
        // command/exec runs on Codex's own executor, never through a thread's environment: on the exec
        // gate route (#1171), where Orrery's gate is the only executor, it would bypass the gate.
        if self.opts().executor.is_some() {
            return Err(self.refusal(
                ErrorCode::NotSupported,
                "a command step is not supported on the exec gate route, since Codex's command/exec does not run \
                 through Orrery's gate",
                json!({ "reason": "codex-gate-command" }),
            ));
        }
        self.still_open()?;
        let busy = |why| Err(OrreryError::new(ErrorCode::RunState, why));
        if self.active.borrow().is_some() {
            return busy("a prompt turn is already active on this session");
        }
        if self.running_command.get() {
            return busy("a command step is already running on this session");
        }
        if self.rewinding.get() {
            return busy("the session's thread is being rewound");
        }
        if self.takes_nothing_more() {
            return Err(self.refusal(
                ErrorCode::RunState,
                "a command Orrery stopped may still have run or be running; Orrery runs nothing further on this session",
                json!({ "reason": "codex-cancel-unconfirmed" }),
            ));
        }
        if argv.first().is_none_or(String::is_empty) {
            return Err(self.refusal(
                ErrorCode::NotSupported,
                "a command step needs a command to run",
                Value::Null,
            ));
        }
        let sandbox = self.checked_sandbox.borrow().clone();
        let (Some(c), Some(sandbox)) = (self.conn(), sandbox) else {
            return Err(self.refusal(
                ErrorCode::RunState,
                "Codex is not running for this session; a command step runs only while it is",
                Value::Null,
            ));
        };
        if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err(cancelled(options.signal.as_ref()));
        }
        self.running_command.set(true);
        self.may_have_run.set(true);
        let outcome = self.decided_command(&c, sandbox, argv, options).await;
        self.running_command.set(false);
        outcome
    }

    async fn decided_command(
        self: &Rc<Self>,
        c: &Rc<Connection>,
        sandbox: Value,
        argv: &[String],
        options: &CommandOptions,
    ) -> Result<CommandResult> {
        let process_id = format!("orrery-{}", random_uuid());
        let mut step = Step {
            session: self,
            argv,
            options,
            tool_call_id: format!("command:{process_id}"),
            process_id,
            title: String::new(),
        };
        let started = self.now();
        let (decision, allowed) = step.decide().await?;
        if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err(cancelled(options.signal.as_ref()));
        }
        if !allowed {
            return Ok(CommandResult::Denied {
                decision,
                duration_ms: self.now() - started,
            });
        }
        if let Some(broken) = self.broken() {
            return Err(broken);
        }
        if self.closing.get() || !self.is_live(c) {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "the session ended before the command step ran",
            ));
        }
        self.emit(SessionUpdate::ToolCall(
            ToolCall::new(step.tool_call_id.as_str())
                .with_title(step.title.as_str())
                .with_kind("execute")
                .with_status("in_progress")
                .with_raw_input(json!({ "command": argv, "cwd": self.opts().cwd })),
        ));
        let limit = options.timeout_ms.unwrap_or(self.opts().agent.turn_timeout_ms);
        let trusted = options.trusted_step.as_ref().and_then(|grant| grant.executor());
        let done = match trusted {
            Some(executor) => step.run_trusted(executor, limit).await?,
            None => step.run_on_codex(c, sandbox, limit).await?,
        };
        let duration_ms = self.now() - started;
        let status = if done.exit_code == 0 { "completed" } else { "failed" };
        let shown = ToolCallContent::text(format!("exit {}", done.exit_code));
        step.update(|update| update.with_status(status).with_content(vec![shown]));
        Ok(CommandResult::Ran {
            exit_code: done.exit_code,
            stdout: done.stdout,
            stderr: done.stderr,
            duration_ms,
        })
    }
}

impl Step<'_> {
    fn update(&self, said: impl FnOnce(ToolCallUpdate) -> ToolCallUpdate) {
        let update = said(ToolCallUpdate::new(self.tool_call_id.as_str()));
        self.session.emit(SessionUpdate::ToolCallUpdate(update));
    }

    fn record(&self, decision: &str) {
        self.session.on_permission(PermissionInfo {
            tool_call_id: Some(self.tool_call_id.clone()),
            title: self.title.clone(),
            decision: decision.to_owned(),
            ..PermissionInfo::default()
        });
    }

    /// Orrery's policy first, exactly as for the agent's own command: the decision as recorded, and
    /// whether the command may run.
    async fn decide(&mut self) -> Result<(String, bool)> {
        let (session, options) = (self.session, self.options);
        let (setup, opts) = (&session.setup, session.opts());
        let request = codex_command_step_request(&setup.id, &self.tool_call_id, self.argv, &opts.cwd);
        self.title = request.tool_call.title().unwrap_or_default().to_owned();
        let asks = AbortController::new();
        let _until_decided = options.signal.as_ref().map(|signal| {
            let asks = asks.clone();
            signal.on_abort(move |reason| asks.abort(reason.clone()))
        });
        let invocation = PermissionInvocation {
            session_id: setup.id.clone(),
            turn_id: self.process_id.clone(),
            invocation_id: random_uuid(),
            signal: asks.signal(),
            on_answer_note: None,
            on_note: None,
        };
        // A trusted step (#1852) asks nobody and consults no judge: its grant decides, below.
        let grant = options.trusted_step.as_deref();
        let asked = opts.ask_permission.clone().filter(|_| grant.is_none());
        let context = PermissionContext {
            ask: asked.map(|ask| -> AskPermission {
                let invocation = invocation.clone();
                Rc::new(move |request, said| ask(request, Some(invocation.clone()), said))
            }),
            scope: Some(setup.eval_scope.clone()),
            signal: Some(asks.signal()),
            judged: setup.lanes.command.clone().filter(|_| grant.is_none()),
            tool_hooks: opts.tool_hooks.clone(),
            ..PermissionContext::new(request.clone())
        };
        let policy = (setup.policy_for_ask)().await?;
        let resolved = resolve_permission(&policy, &context).await?;
        let verdict = command_step_authority(&resolved.decision, resolved.rule.as_ref());
        session.on_permission(PermissionInfo {
            tool_call_id: Some(self.tool_call_id.clone()),
            title: self.title.clone(),
            decision: resolved.decision.clone(),
            rule: resolved.rule,
            subagent: None,
        });
        let decision = resolved.decision;
        if let Some(grant) = grant {
            // The grant stands in for an allow rule for this call only; a deny still wins. It must name
            // this run and exactly this argv, and hold when re-checked now.
            if !command_grantable(&decision) || asks.signal().aborted() {
                return Ok((decision, false));
            }
            let allowed = self.is_granted(grant).await;
            let decision = if allowed {
                format!("allow:trusted-step:{}", grant.source())
            } else {
                "trusted-step:refused".to_owned()
            };
            self.record(&decision);
            return Ok((decision, allowed));
        }
        match verdict {
            CommandStepAuthority::Allowed => return Ok((decision, true)),
            CommandStepAuthority::Refused => return Ok((decision, false)),
            CommandStepAuthority::ImplicitAllow => {}
        }
        // Allowed only by the policy's fallthrough, a built-in default rule or a judge: not enough to
        // run a command step. A person decides it, and with nobody to ask it is not run.
        let decision = match &opts.ask_permission {
            Some(ask) if !asks.signal().aborted() => {
                let answer = ask(request, Some(invocation), None).await.ok().flatten();
                match answer.as_deref() {
                    _ if asks.signal().aborted() => "ask:expired",
                    Some("accept") => "ask:allow_once",
                    Some("decline") => "ask:reject_once",
                    _ => "ask:cancelled",
                }
            }
            _ => "allow:not-explicit",
        };
        self.record(decision);
        Ok((decision.to_owned(), decision == "ask:allow_once"))
    }

    async fn is_granted(&self, grant: &dyn TrustedCommandGrant) -> bool {
        let run = self.options.turn.as_ref().map(|turn| turn.run_id.as_str());
        run == Some(grant.run_id()) && grant.argv() == self.argv && grant.confirm().await.unwrap_or(false)
    }

    /// A trusted step whose inputs its own code bound (#2150): that code runs it, as allowed above.
    async fn run_trusted(&self, executor: &dyn TrustedCommandExecutor, limit: i64) -> Result<TrustedCommandOutput> {
        let limit = Some(limit).filter(|ms| *ms != 0);
        let done = executor.run(self.options.signal.clone(), limit).await;
        if done.is_err() {
            self.update(|update| update.with_status("failed"));
        }
        done
    }

    async fn run_on_codex(&self, c: &Rc<Connection>, sandbox: Value, limit: i64) -> Result<TrustedCommandOutput> {
        let (session, signal) = (self.session, self.options.signal.as_ref());
        let grace_ms = session.setup.cancel_grace_ms;
        let limit = u64::try_from(limit).unwrap_or(0);
        let mut params = JsonObject::new();
        params.insert("command".into(), json!(self.argv));
        params.insert("processId".into(), self.process_id.as_str().into());
        params.insert("cwd".into(), session.opts().cwd.as_str().into());
        params.insert("sandboxPolicy".into(), sandbox);
        params.insert("outputBytesCap".into(), COMMAND_OUTPUT_CAP.into());
        if limit > 0 {
            params.insert("timeoutMs".into(), limit.into());
        } else {
            params.insert("disableTimeout".into(), true.into());
        }
        // Codex answers once the process exits: Orrery waits as long as Codex lets it run, and a grace.
        let wait_ms = if limit > 0 { limit } else { A_DAY_MS }.saturating_add(grace_ms);
        let exec = start(c.request_within("command/exec", Value::Object(params), wait_ms));
        let (stopped, stop) = Promise::with_resolver();
        let _until_answered = signal.map(|signal| signal.on_abort(move |_| stop.resolve(None)));
        let answered = {
            let exec = exec.clone();
            async move { Some(exec.await) }
        };
        let Some(answer) = first_settled(answered, stopped).await else {
            return Err(self.stop(c, exec, grace_ms).await);
        };
        let answer = answer.map_err(|error| self.unanswered(&error))?;
        let done = (
            safe_integer(answer.get("exitCode")),
            text(&answer, "stdout"),
            text(&answer, "stderr"),
        );
        let (Some(exit_code), Some(stdout), Some(stderr)) = done else {
            c.close_on_protocol_error("a command/exec answer without its exit code and output");
            return Err(OrreryError::new(
                ErrorCode::AgentProtocol,
                format!(
                    "agent {}: command/exec answered without its exit code and output",
                    session.agent_id()
                ),
            ));
        };
        Ok(TrustedCommandOutput {
            exit_code,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
        })
    }

    /// Stopped by the step: Codex is asked to end it, and the session waits for it to say so.
    async fn stop(&self, c: &Rc<Connection>, exec: Promise<Result<Value>>, grace_ms: u64) -> OrreryError {
        c.request_and_forget("command/exec/terminate", json!({ "processId": self.process_id }));
        // Only Codex's own final answer for the process, well formed, shows it ended: a lost
        // connection, a timeout or an error answer leaves whether it still runs unknown.
        let answer = tokio::time::timeout(Duration::from_millis(grace_ms), exec).await;
        let ended = matches!(&answer, Ok(Ok(done)) if command_exec_answer_problem(done).is_none());
        // Whether the stop was confirmed goes on the step's own record, not only on the session.
        let stopped = if ended {
            json!({ "stopped": "confirmed" })
        } else {
            json!({ "stopped": "unconfirmed", "reason": "codex-cancel-unconfirmed", "mayStillRun": true })
        };
        self.update(|update| update.with_status("failed").with_raw_output(stopped));
        let why = reason_of(self.options.signal.as_ref());
        if ended {
            return OrreryError::new(ErrorCode::Cancelled, why).with_details(json!({ "cancel": "confirmed" }));
        }
        self.session.break_session(self.session.refusal(
            ErrorCode::AgentTransport,
            "Codex did not report the command step ended after Orrery stopped it; it may still be running, so Orrery \
             stops the session",
            json!({ "reason": "codex-cancel-unconfirmed" }),
        ));
        OrreryError::new(
            ErrorCode::Cancelled,
            format!("{why}; Codex did not confirm the command ended, so it may still be running"),
        )
        .with_details(json!({ "cancel": "unconfirmed", "reason": "codex-cancel-unconfirmed" }))
    }

    /// Codex gave no answer for the command.
    fn unanswered(&self, error: &OrreryError) -> OrreryError {
        let session = self.session;
        self.update(|update| update.with_status("failed"));
        // Codex refused it: it did not run. Any other failure leaves whether it ran unknown.
        if let Some(refused) = CodexRpcError::of(error) {
            return OrreryError::new(
                ErrorCode::AgentProtocol,
                format!(
                    "agent {}: Codex refused command/exec: {}",
                    session.agent_id(),
                    refused.message
                ),
            )
            .with_details(json!({ "code": refused.code }));
        }
        let unknown = session.refusal(
            ErrorCode::AgentTransport,
            &format!(
                "command/exec got no usable answer ({}), so whether the command still runs is unknown; Orrery stops \
                 the session",
                error.message()
            ),
            json!({ "reason": "codex-cancel-unconfirmed" }),
        );
        session.break_session(unknown.clone());
        unknown
    }
}
