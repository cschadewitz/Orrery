//! Opening a session: what is refused before anything starts, what each start of `codex app-server`
//! is given, and the open itself.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{ErrorCode, JsonObject, OrreryError, Result, silent_logger, system_clock};
use orrery_contracts::agents::{AgentSession, AgentSpec, SessionSecretPlan, SshTransport, with_startup_termination};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_guards::codex_app_server_exec_gate::codex_gate_environments;
use orrery_guards::codex_image::{CODEX_VERIFIED_IMAGES, codex_image_target, pin};
use orrery_guards::judged_lane::{JudgedAdvice, JudgedLaneOptions, Redact, ReloadPolicy, judged_lane};
use orrery_guards::permissions::{PermissionEvalContext, PolicyLoad, load_effective_permission_policy};
use orrery_guards::secrets::{check_secret_use, plan_session_secrets, redact_error, redacting_logger};
use orrery_js::string::trim;
use orrery_model::PermissionRule;
use orrery_model::generated::model_secrets::EnvValue;
use orrery_model::secrets::{literal_env, redact_secret_text};
use serde_json::{Map, Value, json};

use crate::codex_app_server::{
    CODEX_APP_SERVER_SUBCOMMAND, CodexAppServerBoundary, codex_app_server_launch, codex_app_server_refused,
    codex_app_server_requested,
};
use crate::codex_app_server_account::codex_signed_out;
use crate::codex_app_server_config::{CodexSandboxMode, CodexVerifiedConfig, codex_session_flags};
use crate::codex_app_server_mcp::{CODEX_APPS_OFF_FLAGS, codex_mcp_servers_config};
use crate::codex_app_server_orrery_tools::codex_orrery_tool_specs;
use crate::codex_app_server_questions::CODEX_QUESTION_FLAGS;
use crate::json::{stringify, to_json};
use crate::start::{microtask, start};

use super::config_options::read_config_options;
use super::history::codex_thread_history;
use super::options::{CodexFork, CodexSessionContinuity, OpenCodexAppServerSessionOptions};
use super::outcomes::{
    CodexRecoveryFailure, authorize_fork, codex_fork_refusal, codex_fork_workspace_refusal, codex_image_refusal,
    codex_recovery_failure, is_codex_executor_override,
};
use super::session::CodexAppServerSession;
use super::state::{Connection, Lanes, Session, Setup, failure_code};
use super::thread::{AcceptedThread, ThreadMethod};

/// Open a Codex app-server session. Refused unless the spec asks for the driver and the host is
/// Orrery's own or an SSH host (#1166); every failure after the process starts stops it, with its
/// exit attached.
pub async fn open_codex_app_server_session(opts: OpenCodexAppServerSessionOptions) -> Result<Rc<dyn AgentSession>> {
    start(async move {
        let setup = prepare(opts).await?;
        let session = Session::new(setup);
        let workspace_roots = session.open_on_codex().await?;
        let session = CodexAppServerSession::new(session, workspace_roots);
        Ok::<Rc<dyn AgentSession>, OrreryError>(Rc::new(session))
    })
    .await
}

fn process_env(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// What the caller asked for that this driver never does, refused before anything of the machine is
/// looked at.
fn refuse_the_route(opts: &OpenCodexAppServerSessionOptions) -> Result<Option<Rc<dyn SshTransport>>> {
    let agent = &opts.agent;
    if !codex_app_server_requested(agent) {
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!("agent {} does not ask for driver: codex-app-server", agent.id),
        )
        .with_details(json!({ "agentId": agent.id })));
    }
    if opts.one_question.is_some() && (opts.resume_thread_id.is_some() || opts.fork.is_some()) {
        return Err(opts.refused(
            ErrorCode::NotSupported,
            "a thread for one question is always a new one",
            Value::Null,
        ));
    }
    // On an SSH host (#1166) only `codex app-server` runs there, checked and bound by the host before
    // Orrery speaks to it (`codex_ssh_launch`); any other host is refused.
    let host = opts.host.spec();
    let remote = if host.r#type() == "ssh" {
        opts.host.ssh_transport()
    } else {
        None
    };
    if host.r#type() != "local"
        && remote.is_none()
        && let Some(refusal) = codex_app_server_refused(agent, CodexAppServerBoundary::NonLocalHost, Some(host))
    {
        return Err(refusal);
    }
    // What cannot be verified on another machine is refused there before anything starts: Orrery's
    // hook is admitted against a process on this machine (#1161), as on the ACP route.
    if let Some(remote) = remote.as_ref().filter(|_| opts.native_tool_hook.is_some()) {
        return Err(opts.refused(
            ErrorCode::NotSupported,
            &format!(
                "Orrery's pre-tool hook (nativeToolHook: experimental) is refused on SSH host {}: Orrery admits the \
                 hook against a process on its own machine and cannot attest it on another. Run the agent on Orrery's \
                 own machine, or without the hook.",
                remote.id()
            ),
            json!({ "host": remote.id(), "reason": "codex-remote-hook" }),
        ));
    }
    refuse_another_executor(opts, remote.is_some())?;
    // Codex 0.180.0's thread/fork takes no `environments`, so a fork could not be bound to Orrery's
    // gate (#1171): on the exec gate route a fork is refused before anything starts.
    if opts.fork.is_some() && opts.executor.is_some() {
        return Err(opts.refused(
            ErrorCode::NotSupported,
            "a fork is not supported on the exec gate route, since Codex cannot be told to fork onto Orrery's gate",
            json!({ "reason": "codex-gate-fork" }),
        ));
    }
    Ok(remote)
}

/// Codex's executor is chosen by Orrery alone (#1171 review): its own on this route, or Orrery's
/// gate on the exec gate route. Codex reads another one from its environment (CODEX_EXEC_SERVER_URL,
/// and the CODEX_EXEC_SERVER_NOISE_* relay settings in 0.180.0), so any CODEX_EXEC_SERVER_* name in
/// what Codex would be started with (a secret reference's name included) refuses the session first,
/// before a secret is read or anything is checked or started. On this machine Codex inherits
/// Orrery's own environment, so that counts too.
fn refuse_another_executor(opts: &OpenCodexAppServerSessionOptions, remote: bool) -> Result<()> {
    let inherited = std::env::vars_os()
        .filter(|_| !remote)
        .map(|(name, _)| name.to_string_lossy().into_owned());
    let given = opts.env.iter().flat_map(|env| env.keys().cloned());
    let mut names = inherited.chain(opts.agent.env.keys().cloned()).chain(given);
    let Some(name) = names.find(|name| is_codex_executor_override(name)) else {
        return Ok(());
    };
    Err(opts.refused(
        ErrorCode::NotSupported,
        &format!("{name} is set for Codex, which would give it an executor Orrery did not choose; unset it"),
        json!({ "name": name, "reason": "codex-exec-server-override" }),
    ))
}

/// What the session would need that it cannot have, refused before a secret is read or anything
/// starts.
fn refuse_what_it_needs(
    opts: &OpenCodexAppServerSessionOptions,
    remote: Option<&Rc<dyn SshTransport>>,
    image_target: &str,
) -> Result<()> {
    let refuse = |why: &str, details: Value| Err(opts.refused(ErrorCode::NotSupported, why, details));
    // Orrery's read runs on Orrery's host, outside Codex's sandbox (#1173): only explicitly admitted,
    // and never without its durable record.
    if opts.orrery_tools.as_ref().is_some_and(|tools| tools.read) && opts.record_fs_operation.is_none() {
        return refuse(
            "Orrery's file read for Codex needs the run's file-operation record, so every read is recorded before it \
             happens",
            json!({ "reason": "codex-orrery-read-unrecorded" }),
        );
    }
    // Orrery starts only a Codex build it verified for this machine (#1162): the file is checked
    // before it is started, and the process it started is then attested to run that same file. A
    // machine with no verified build is refused before anything starts. On an SSH host the machine is
    // known only from the host's own report, checked as it comes.
    let verified = || {
        CODEX_VERIFIED_IMAGES
            .iter()
            .any(|(_, images)| pin(images, image_target).is_some())
    };
    if remote.is_none() && !verified() {
        return Err(codex_image_refusal(
            &opts.agent.id,
            image_target,
            &format!("Orrery has no verified Codex build for {image_target}"),
            None,
        ));
    }
    // A read-only session runs a code review (#1176): no MCP server is started for it, since neither
    // Codex's sandbox nor an ask covers what a server or its tools do. A session that names any is
    // refused here, before a secret is read or anything starts.
    let servers = opts.agent.mcp_servers.len();
    if opts.thread.sandbox == CodexSandboxMode::ReadOnly && servers > 0 {
        return refuse(
            &format!("a read-only Codex app-server session starts no MCP server, and this one names {servers}"),
            json!({ "reason": "codex-read-only-mcp" }),
        );
    }
    // On the exec gate route (#1171) the gate is the only executor, attached per thread. MCP servers
    // run beside Codex, not through the gate, so none is started on this route. Refused here, before
    // a secret is read or anything starts.
    if opts.executor.is_none() {
        return Ok(());
    }
    // The gate listens on this machine's loopback: a Codex on an SSH host (#1166) cannot reach it.
    if let Some(remote) = remote {
        return refuse(
            &format!(
                "the exec gate route runs only on Orrery's own machine, and this session is on SSH host {}",
                remote.id()
            ),
            json!({ "host": remote.id(), "reason": "codex-gate-remote" }),
        );
    }
    if servers > 0 {
        return refuse(
            &format!(
                "on the exec gate route Codex starts no MCP server, since its calls would not pass Orrery's gate, and \
                 this agent names {servers}"
            ),
            json!({ "reason": "codex-gate-mcp" }),
        );
    }
    Ok(())
}

/// What a secret may not do on this route, refused before any value is read.
fn refuse_secrets(
    opts: &OpenCodexAppServerSessionOptions,
    remote: Option<&Rc<dyn SshTransport>>,
    plan: &SessionSecretPlan,
) -> Result<()> {
    let refuse = |why: &str, details: Value| Err(opts.refused(ErrorCode::NotSupported, why, details));
    // Secrets are read where the agent runs, and reported back for redaction, on the ACP route's SSH
    // launch only; this route does not carry them to another machine yet.
    if let Some(remote) = remote.filter(|_| !plan.deliveries.is_empty()) {
        return refuse(
            &format!(
                "with driver: codex-app-server, secret references are not carried to SSH host {}. Set the values in \
                 the Codex login's own environment there, or run the agent on Orrery's own machine.",
                remote.id()
            ),
            json!({ "host": remote.id(), "reason": "codex-remote-secret" }),
        );
    }
    let names = || plan.deliveries.iter().flat_map(|delivery| &delivery.env);
    // Nor may a secret deliver one (already refused above by its name; kept for a plan that adds
    // names).
    if let Some(name) = names().find(|name| is_codex_executor_override(name)) {
        return refuse(
            &format!("{name} cannot come from a secret, since it would give Codex an executor Orrery did not choose"),
            json!({ "name": name, "reason": "codex-exec-server-override" }),
        );
    }
    // Codex's PATH decides which bubblewrap it runs (#1286): Orrery checks the PATH it starts Codex
    // with, so no secret may set it.
    if names().any(|name| name == "PATH") {
        return refuse(
            "a Codex app-server's PATH cannot come from a secret, since Orrery checks the PATH it starts Codex with. \
             Set PATH as a plain value",
            json!({ "reason": "codex-path-secret" }),
        );
    }
    Ok(())
}

/// What each start runs: the Codex CLI's own file, with Orrery's session flags.
async fn launch_spec(
    opts: &OpenCodexAppServerSessionOptions,
    remote: bool,
    plan: &SessionSecretPlan,
    image_target: &str,
) -> Result<AgentSpec> {
    let agent = &opts.agent;
    let mut flags = codex_session_flags(opts.thread);
    // Codex's connector server is never Orrery's, so it is never started (#2328).
    flags.extend(CODEX_APPS_OFF_FLAGS.iter().map(ToString::to_string));
    // Codex's question tool is offered only where somebody can be asked (#1170).
    if opts.ask_elicitation.is_some() {
        flags.extend(CODEX_QUESTION_FLAGS.iter().map(ToString::to_string));
    }
    if let Some(hook) = &opts.native_tool_hook {
        flags.extend(hook.session_flags.iter().cloned());
    }
    // On an SSH host the command is found, resolved and checked by the host itself, at each start.
    let (command, args) = if remote {
        let mut args = agent.args.clone();
        args.extend(flags);
        args.push(CODEX_APP_SERVER_SUBCOMMAND.to_owned());
        (agent.command.clone(), args)
    } else {
        let given = opts.env.as_ref().and_then(|env| env.get("PATH").cloned());
        let path = given.or_else(|| process_env("PATH"));
        let launch = codex_app_server_launch(agent, &opts.cwd, path.as_deref(), &flags).await?;
        // The file itself, not a link to it, is what is checked and then started: a link moved in
        // between cannot change what runs.
        let command = orrery_sys::fs::realpath(&launch.command).await.map_err(|error| {
            let why = format!("Orrery could not resolve the Codex at its command ({error})");
            codex_image_refusal(&agent.id, image_target, &why, None)
        })?;
        (command, launch.args)
    };
    Ok(AgentSpec {
        command,
        args,
        ..plan.agent.clone()
    })
}

/// Orrery's policy for this agent, read again for every ask, sidecars included. Each sidecar's
/// trouble is told once.
fn policy_for_ask(opts: &OpenCodexAppServerSessionOptions, logger: Rc<dyn orrery_base::Logger>) -> ReloadPolicy {
    let warned: Rc<RefCell<HashSet<String>>> = Rc::default();
    let (agent_id, files) = (opts.agent.id.clone(), opts.permission_files.clone());
    let read = Rc::new((agent_id, opts.agent.permissions.clone(), files, logger, warned));
    Rc::new(move || {
        let read = read.clone();
        Box::pin(async move {
            // Also without a sidecar to read, what follows an ask in Codex's output counts first.
            microtask().await;
            let (agent_id, configured, files, logger, warned) = &*read;
            let unreadable = |file: &str, error: &OrreryError| {
                if warned.borrow_mut().insert(file.to_owned()) {
                    logger.warn(
                        "permission sidecar unreadable; asking instead of allowing anything it could have refused",
                        json!({ "file": file, "error": error.message() }),
                    );
                }
            };
            let ignored = |file: &str, rule: &PermissionRule| {
                let rule = to_json(rule);
                if warned.borrow_mut().insert(format!("{file}\0{}", stringify(&rule))) {
                    logger.warn(
                        "permission sidecar rule ignored: a wildcard allow belongs in the config, not the sidecar",
                        json!({ "file": file, "rule": rule }),
                    );
                }
            };
            let load = PolicyLoad {
                on_unreadable: Some(&unreadable),
                on_ignored: Some(&ignored),
                clock: None,
            };
            load_effective_permission_policy(agent_id, configured, files, load).await
        })
    })
}

/// The judge's lanes (see [`Lanes`]), all of them only alongside the read judge.
fn lanes(opts: &OpenCodexAppServerSessionOptions, reload: &ReloadPolicy, redact: &Redact) -> Lanes {
    let Some(judge) = &opts.judge_permission else {
        return Lanes::default();
    };
    let (kinds, local_host) = (&opts.judge_kinds, opts.host.spec().r#type() == "local");
    let lane = |command, reads| {
        judged_lane(JudgedLaneOptions {
            judge: judge.clone(),
            command,
            reload: reload.clone(),
            reads,
            local_host,
            io: None,
            redact: redact.clone(),
        })
    };
    let advice = |judge| JudgedAdvice {
        judge,
        redact: redact.clone(),
    };
    let reads = opts.orrery_tools.as_ref().is_some_and(|tools| tools.read) && opts.record_fs_operation.is_some();
    Lanes {
        command: kinds.command.clone().map(|command| lane(Some(command), false)),
        network: kinds.network.clone().filter(|_| local_host),
        elicitation: kinds.elicitation.clone().map(advice),
        prompt: kinds.prompt.clone().filter(|_| opts.delegated_prompts).map(advice),
        read: (reads && local_host).then(|| lane(None, true)),
    }
}

/// The refusals that come before anything starts, in their order, then what each start is given.
async fn prepare(opts: OpenCodexAppServerSessionOptions) -> Result<Setup> {
    let agent_id = opts.agent.id.clone();
    let remote = refuse_the_route(&opts)?;
    if let Some(fork) = &opts.fork {
        let resume = opts.resume_thread_id.as_deref();
        if let Some(refusal) = codex_fork_refusal(&agent_id, &opts.cwd, resume, fork) {
            return Err(refusal);
        }
        // Before anything starts: may this session read the source's history up to the boundary?
        authorize_fork(&agent_id, fork).await?;
    } else if opts.require_context_recovery && opts.resume_thread_id.as_deref().is_none_or(|id| trim(id).is_empty()) {
        return Err(codex_recovery_failure(CodexRecoveryFailure::MissingThreadId));
    }
    let image_target = opts.overrides.image_target.clone().unwrap_or_else(codex_image_target);
    refuse_what_it_needs(&opts, remote.as_ref(), &image_target)?;
    let plan = plan_session_secrets(&*opts.host, &opts.agent, opts.secrets.as_ref())?;
    refuse_secrets(&opts, remote.as_ref(), &plan)?;
    let authorize = opts.authorize_secret_use.as_ref();
    check_secret_use(&plan, opts.host.id(), opts.host.spec(), &agent_id, authorize).await?;
    // The agent's MCP servers (#1163), checked before anything starts; each process's threads get
    // them with the secrets that process's host read.
    codex_mcp_servers_config(&agent_id, &plan.agent.mcp_servers)?;
    let spec = launch_spec(&opts, remote.is_some(), &plan, &image_target).await?;

    let given = |name: &str| opts.env.as_ref().and_then(|env| env.get(name).cloned());
    let withheld = plan.withheld_env.iter().any(|name| name == "PATH");
    let child_path = given("PATH")
        .or_else(|| literal_env(&spec.env).shift_remove("PATH"))
        .or_else(|| process_env("PATH").filter(|_| !withheld));
    let tmpdir = given("TMPDIR").or_else(|| match opts.agent.env.get("TMPDIR") {
        Some(EnvValue::String(tmpdir)) => Some(tmpdir.clone()),
        Some(EnvValue::SecretRef(_)) | None => process_env("TMPDIR"),
    });
    let values: Rc<RefCell<Vec<String>>> = Rc::default();
    let logger = {
        let mut fields = JsonObject::new();
        fields.insert("agent".into(), agent_id.as_str().into());
        fields.insert("host".into(), opts.host.id().into());
        let logger = opts.logger.clone().unwrap_or_else(silent_logger).child(fields);
        let values = values.clone();
        redacting_logger(logger, Rc::new(move || values.borrow().clone()))
    };
    let redact: Redact = {
        let values = values.clone();
        Rc::new(move |text| redact_secret_text(text, &values.borrow()))
    };
    let reload = policy_for_ask(&opts, logger.clone());
    let clock = opts.clock.clone().unwrap_or_else(system_clock);
    Ok(Setup {
        id: new_id_at(IdPrefix::AgentSession, u64::try_from(clock.now()).unwrap_or(0)),
        remote,
        experimental_api: opts.orrery_tools.is_some() || opts.executor.is_some(),
        image_target,
        secret_plan: plan,
        mcp_names: opts
            .agent
            .mcp_servers
            .iter()
            .map(|server| server.name.clone())
            .collect(),
        values,
        spec,
        child_path,
        tmpdir,
        lanes: lanes(&opts, &reload, &redact),
        logger,
        clock,
        limits: opts.recovery.clone(),
        cancel_grace_ms: opts
            .cancel_grace_ms
            .unwrap_or_else(|| u64::try_from(opts.agent.cancel_grace_ms).unwrap_or(0)),
        policy_for_ask: reload,
        eval_scope: PermissionEvalContext {
            workspace_cwd: Some(opts.cwd.clone()),
            protected_paths: opts.policy_protected_paths.clone(),
        },
        opts,
    })
}

/// A thread opened and checked, before the session is published on it.
struct Opened {
    workspace_roots: Vec<String>,
    verified: CodexVerifiedConfig,
    continuity: CodexSessionContinuity,
}

impl Session {
    /// Start Codex, open the thread on it and publish the session, or stop it all and say why not.
    /// Returns the roots the thread may write.
    async fn open_on_codex(self: &Rc<Self>) -> Result<Vec<String>> {
        let c = self.connect(false, &|| None).await?;
        *self.conn.borrow_mut() = Some(c.clone());
        match self.open_checked(&c).await {
            Ok(opened) => {
                self.publish(&c, &opened);
                Ok(opened.workspace_roots)
            }
            Err(error) => {
                // Stop the opening app-server and fail the open: the failure carries the process's
                // exit, so a caller can wait for it when the stop could not be confirmed.
                self.closing.set(true);
                c.close_because("closed after a refused open");
                let _ = c.cleanup().await;
                Err(with_startup_termination(
                    redact_error(error, &self.values()),
                    c.proc.exited(),
                ))
            }
        }
    }

    async fn open_checked(self: &Rc<Self>, c: &Rc<Connection>) -> Result<Opened> {
        self.verify_config(c, None).await?;
        let mut continuity = CodexSessionContinuity::New;
        let mut opened = None;
        if let Some(want) = self.opts().resume_thread_id.as_deref().filter(|id| !id.is_empty()) {
            opened = self.resume_at_open(c, want).await?;
            continuity = if opened.is_some() {
                CodexSessionContinuity::Loaded
            } else {
                CodexSessionContinuity::LoadFailed
            };
        }
        if let Some(fork) = &self.opts().fork {
            opened = Some(self.fork_at_open(c, fork).await?);
            continuity = CodexSessionContinuity::Loaded;
        }
        let opened = match opened {
            Some(opened) => opened,
            None => self.start_thread(c).await?,
        };
        let verified = self.verify_config(c, Some(&self.thread_id())).await?;
        let options = read_config_options(c, opened.model.as_deref(), opened.effort.as_deref(), self.logger()).await;
        *self.config_options.borrow_mut() = options;
        *self.model.borrow_mut() = opened.model;
        *self.effort.borrow_mut() = opened.effort;
        // An account update during the open: the session starts on the account Codex reports now.
        while c.account_updated.get() {
            match self.reread_account(c).await {
                None => {
                    return Err(self.refusal(
                        ErrorCode::AgentTransport,
                        "Codex reported its account changed during the open, and Orrery could not read it again",
                        Value::Null,
                    ));
                }
                Some(now) if now.signed_out => return Err(codex_signed_out(self.agent_id())),
                Some(_) => {}
            }
        }
        // From here to the session's publication nothing is awaited: this is the last fence for an
        // environment connection Codex reported during the open, the account re-reads included.
        self.environment_fence(c)?;
        self.foreign_mcp_fence(c)?;
        Ok(Opened {
            workspace_roots: opened.workspace,
            verified,
            continuity,
        })
    }

    /// The thread to resume, or `None` when Codex could not and a new one is to start.
    async fn resume_at_open(&self, c: &Rc<Connection>, want: &str) -> Result<Option<AcceptedThread>> {
        // The environment fence, synchronously before the thread is resumed (and before it is started,
        // and before the session is published).
        self.environment_fence(c)?;
        let error = match self.resume_with_history(c, want).await {
            Ok(opened) => return Ok(Some(opened)),
            Err(error) => error,
        };
        // A closed connection is the open's own failure, never a failed resume to fall back from.
        if let Some(closed) = c.closed() {
            return Err(closed);
        }
        if self.opts().require_context_recovery {
            return Err(codex_recovery_failure(CodexRecoveryFailure::LoadFailed));
        }
        // The provider's own words stay out of the log, as out of the recovery failure.
        self.logger().warn(
            "Codex could not resume the thread; Orrery starts a new one",
            json!({ "code": failure_code(&error) }),
        );
        self.thread_id.borrow_mut().clear();
        Ok(None)
    }

    async fn resume_with_history(&self, c: &Rc<Connection>, want: &str) -> Result<AcceptedThread> {
        let opened = self.resume_on(c, want).await?;
        self.thread_id.borrow_mut().clone_from(&opened.id);
        // History is part of the resume: a thread whose history cannot be read is not resumed.
        let history = codex_thread_history(c.client()?, &opened.id, self.agent_id(), true).await?;
        for update in history.updates {
            self.emit(update);
        }
        *self.turn_ids.borrow_mut() = history.turn_ids;
        Ok(opened)
    }

    async fn fork_at_open(&self, c: &Rc<Connection>, fork: &CodexFork) -> Result<AcceptedThread> {
        // Authority again, as it is now, right before Codex copies the history up to the boundary.
        authorize_fork(self.agent_id(), fork).await?;
        self.environment_fence(c)?;
        let error = match self.fork_with_history(c, fork).await {
            Ok(opened) => return Ok(opened),
            Err(error) => error,
        };
        if let Some(closed) = c.closed() {
            return Err(closed);
        }
        // A thread that is not what Orrery asked for, or that meets the source's workspace, is refused
        // as such.
        if error.is(ErrorCode::NotSupported) || error.is(ErrorCode::ConfigInvalid) {
            return Err(error);
        }
        // Never a fresh thread instead: without the shared history it is not a fork.
        self.logger().warn(
            "Codex could not fork the thread",
            json!({ "code": failure_code(&error) }),
        );
        Err(codex_recovery_failure(CodexRecoveryFailure::LoadFailed))
    }

    async fn fork_with_history(&self, c: &Rc<Connection>, fork: &CodexFork) -> Result<AcceptedThread> {
        let (opts, agent_id) = (self.opts(), self.agent_id());
        // The fork's own cwd is named: without it the new thread would work in the source's.
        let mut params = JsonObject::new();
        params.insert("threadId".into(), fork.session_id.as_str().into());
        params.insert("lastTurnId".into(), fork.at.as_str().into());
        params.extend(self.policy_params(Some(&opts.cwd)));
        if let Some(servers) = &c.mcp_servers {
            params.insert("config".into(), json!({ "mcp_servers": servers }));
        }
        self.name_the_model(&mut params);
        params.insert("excludeTurns".into(), true.into());
        let answer = c.request("thread/fork", Value::Object(params)).await?;
        let opened = self.accept_thread(ThreadMethod::Fork, &answer, None)?;
        self.thread_id.borrow_mut().clone_from(&opened.id);
        // The roots Codex reports the fork can write stay out of the source's, too.
        if let Some(shared) = codex_fork_workspace_refusal(agent_id, &opened.workspace, fork) {
            return Err(shared);
        }
        // The shared history is the fork: one whose history cannot be read, or that does not end at
        // the turn asked for, is not opened. Nothing of it is published until it is checked.
        let history = codex_thread_history(c.client()?, &opened.id, agent_id, true).await?;
        if history.turn_ids.last() != Some(&fork.at) {
            return Err(OrreryError::new(
                ErrorCode::AgentProtocol,
                format!("agent {agent_id}: the fork does not end at the turn it was asked for"),
            ));
        }
        // And once more, as it is now, before anything of it is published.
        authorize_fork(agent_id, fork).await?;
        for update in history.updates {
            self.emit(update);
        }
        *self.turn_ids.borrow_mut() = history.turn_ids;
        Ok(opened)
    }

    fn name_the_model(&self, params: &mut JsonObject) {
        let model = self.opts().agent.default_model.as_deref();
        if let Some(model) = model.filter(|model| !model.is_empty()) {
            params.insert("model".into(), model.into());
        }
    }

    async fn start_thread(&self, c: &Rc<Connection>) -> Result<AcceptedThread> {
        let opts = self.opts();
        // No `cwd`: the app-server already runs in it. A `thread/start` that names a cwd Codex has no
        // trust recorded for, with a sandbox that can write it, has Codex write that project as
        // trusted into the user's own config.toml (0.180.0 `thread_processor.rs`,
        // `requested_cwd.is_some() && …`), a lasting change to their profile that also puts the
        // project's config, hooks and exec policies in force. The thread's cwd is still checked
        // against Orrery's in the answer.
        let mut params = self.policy_params(None);
        // Orrery's gate as the only executor (#1171), an experimental parameter.
        if opts.executor.is_some() {
            params.insert("environments".into(), codex_gate_environments(&opts.cwd));
        }
        self.name_the_model(&mut params);
        // Orrery's MCP servers, in the request and never on the command line: their environment can
        // carry secrets (#1163).
        let mut config = Map::new();
        if let Some(servers) = &c.mcp_servers {
            config.insert("mcp_servers".into(), Value::Object(servers.clone()));
        }
        if opts.one_question.is_some() {
            config.insert("web_search".into(), "disabled".into());
        }
        if !config.is_empty() {
            params.insert("config".into(), Value::Object(config));
        }
        if let Some(question) = &opts.one_question {
            params.insert("ephemeral".into(), true.into());
            params.insert("baseInstructions".into(), question.instructions.as_str().into());
        }
        // Experimental, so not in the stable types Orrery pins (#1173).
        if let Some(tools) = &opts.orrery_tools {
            let specs = codex_orrery_tool_specs(tools.read, tools.peers.as_deref(), tools.memory.as_deref());
            params.insert("dynamicTools".into(), to_json(&specs));
        }
        self.environment_fence(c)?;
        let answer = c.request("thread/start", Value::Object(params)).await?;
        let opened = self.accept_thread(ThreadMethod::Start, &answer, None)?;
        if let Some(tools) = &opts.orrery_tools {
            self.peer_tools_declared.set(tools.peers.is_some());
            self.memory_tools_declared.set(tools.memory.is_some());
        }
        self.thread_id.borrow_mut().clone_from(&opened.id);
        Ok(opened)
    }

    /// The session is open: from here an exit is recovered, and its caller has it.
    fn publish(self: &Rc<Self>, c: &Rc<Connection>, opened: &Opened) {
        let opts = self.opts();
        if let Some(told) = &opts.on_session_continuity {
            told(opened.continuity);
        }
        self.record_config(&opened.verified);
        let account = c.account.borrow().clone();
        self.session_account.borrow_mut().clone_from(&account);
        if let Some(account) = account {
            self.logger().info("Codex account", to_json(&account.status));
            if let Some(told) = &opts.on_account {
                told(&account.status);
            }
        }
        self.read_rate_limits_soon(c);
        self.open.set(true);
        // Codex may have exited between its last answer and here.
        if let Some(closed) = c.closed() {
            self.connection_closed(c, &closed);
        }
        self.watch_the_executor();
    }

    /// The caller's word that its gate or the gate's executor is gone (#1171). Codex learns it only
    /// when it next connects, and then waits on its own retries with the turn unanswered; Orrery ends
    /// the session at once instead, and takes no further prompt.
    fn watch_the_executor(self: &Rc<Self>) {
        let Some(lost) = self
            .opts()
            .executor
            .as_ref()
            .and_then(|executor| executor.lost.as_ref())
        else {
            return;
        };
        if lost.aborted() {
            self.fail_and_break(self.executor_lost_refusal());
            return;
        }
        let session = Rc::downgrade(self);
        let watching = lost.on_abort(move |_| {
            if let Some(session) = session.upgrade() {
                session.fail_and_break(session.executor_lost_refusal());
            }
        });
        *self.watching_executor.borrow_mut() = Some(watching);
    }
}
