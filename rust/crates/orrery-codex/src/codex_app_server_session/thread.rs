//! The thread a session runs on: what Orrery asks Codex to start or resume it with, and what it
//! checks of the answer and of the config behind it.

use std::rc::Rc;

use orrery_base::{ErrorCode, JsonObject, OrreryError, Result};
use orrery_guards::codex_app_server_exec_gate::{codex_gate_environments, codex_gate_thread_problem};
use orrery_sys::fs::sync::realpath;
use serde_json::{Value, json};

use crate::codex_app_server_config::{
    CodexConfigAnswers, CodexSandboxMode, CodexVerifiedConfig, codex_config_check, codex_workspace_roots,
    codex_writable_roots, codex_writable_roots_problem,
};
use crate::codex_app_server_mcp::{codex_foreign_mcp_server, codex_foreign_mcp_servers};
use crate::codex_app_server_remote::{codex_local_view, codex_ssh_separation};
use crate::json::{stringify, text, to_json};

use super::state::{Connection, Session};

/// The sandbox a thread reports for each mode Orrery asks for.
fn sandbox_type(mode: CodexSandboxMode) -> &'static str {
    match mode {
        CodexSandboxMode::ReadOnly => "readOnly",
        CodexSandboxMode::WorkspaceWrite => "workspaceWrite",
    }
}

/// Paths compared as the host resolves them, links followed, when they exist.
fn same_path(a: &str, b: &str) -> bool {
    let real = |path: &str| realpath(path).unwrap_or_else(|_| path.to_owned());
    real(a) == real(b)
}

/// Marks a refusal of what Codex would run with: its config, or the sandbox a thread came back
/// with. On a restart these stop the session; a request that failed or was cut short is not one.
struct ConfigRefused;

pub(super) fn config_refusal(error: OrreryError) -> OrreryError {
    error.attach(ConfigRefused)
}

pub(super) fn is_config_refusal(error: &OrreryError) -> bool {
    error.attached::<ConfigRefused>().is_some()
}

/// The thread Codex answered with, as Orrery accepted it.
pub(super) struct AcceptedThread {
    pub id: String,
    pub workspace: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// How a thread came to be.
#[derive(Clone, Copy)]
pub(super) enum ThreadMethod {
    Start,
    Resume,
    Fork,
}

impl ThreadMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            ThreadMethod::Start => "thread/start",
            ThreadMethod::Resume => "thread/resume",
            ThreadMethod::Fork => "thread/fork",
        }
    }

    fn done(self) -> &'static str {
        match self {
            ThreadMethod::Start => "started",
            ThreadMethod::Resume => "resumed",
            ThreadMethod::Fork => "forked",
        }
    }
}

impl Session {
    /// Orrery's policy, as thread parameters. `cwd` is left out where Codex must not be told it.
    pub fn policy_params(&self, cwd: Option<&str>) -> JsonObject {
        let policy = self.opts().thread;
        let mut params = JsonObject::new();
        if let Some(cwd) = cwd {
            params.insert("cwd".into(), cwd.into());
        }
        params.insert("approvalPolicy".into(), policy.approval_policy.as_str().into());
        params.insert("approvalsReviewer".into(), "user".into());
        params.insert("sandbox".into(), policy.sandbox.as_str().into());
        params
    }

    /// The thread Codex answered with, refused unless it is what Orrery asked for.
    pub fn accept_thread(&self, method: ThreadMethod, answer: &Value, want: Option<&str>) -> Result<AcceptedThread> {
        let (opts, agent_id) = (self.opts(), self.agent_id());
        let nothing = Value::Null;
        let thread = answer.get("thread").unwrap_or(&nothing);
        let id = text(thread, "id").filter(|id| !id.is_empty()).ok_or_else(|| {
            OrreryError::new(
                ErrorCode::AgentProtocol,
                format!("agent {agent_id}: {} answered without a thread id", method.as_str()),
            )
        })?;
        let refuse = |what: &str, got: Option<&Value>| {
            let mut details = JsonObject::new();
            details.insert(what.replace(' ', "_"), got.cloned().unwrap_or(Value::Null));
            self.refusal(
                ErrorCode::NotSupported,
                &format!(
                    "Codex {} the thread with {what} {}, not what Orrery asked for. Orrery refuses the session.",
                    method.done(),
                    got.map_or_else(|| "undefined".to_owned(), stringify)
                ),
                Value::Object(details),
            )
        };
        if want.is_some_and(|want| want != id) {
            return Err(refuse("thread id", thread.get("id")));
        }
        if text(answer, "approvalsReviewer") != Some("user") {
            return Err(refuse("approvals reviewer", answer.get("approvalsReviewer")));
        }
        if text(answer, "approvalPolicy") != Some(opts.thread.approval_policy.as_str()) {
            return Err(refuse("approval policy", answer.get("approvalPolicy")));
        }
        let remote = self.setup.remote.is_some();
        let start = self.remote_start.borrow();
        // On an SSH host the directory is that machine's: as given, or as the host resolved it.
        let same_cwd = text(answer, "cwd").is_some_and(|cwd| {
            if remote {
                cwd == opts.cwd || start.as_ref().is_some_and(|start| cwd == start.cwd)
            } else {
                same_path(cwd, &opts.cwd)
            }
        });
        if !same_cwd {
            return Err(refuse("working directory", answer.get("cwd")));
        }
        let sandbox = answer.get("sandbox").unwrap_or(&nothing);
        let tmpdir = if remote {
            start.as_ref().and_then(|start| start.tmpdir.as_deref())
        } else {
            self.setup.tmpdir.as_deref()
        };
        let roots = codex_writable_roots(sandbox, &opts.cwd, tmpdir)
            .filter(|_| text(sandbox, "type") == Some(sandbox_type(opts.thread.sandbox)))
            .ok_or_else(|| config_refusal(refuse("sandbox", sandbox.get("type"))))?;
        drop(start);
        if opts.executor.is_some()
            && let Some(problem) = codex_gate_thread_problem(thread, &opts.cwd, &roots)
        {
            return Err(config_refusal(self.refusal(
                ErrorCode::NotSupported,
                &format!(
                    "{problem}. On the exec gate route Orrery's gate is the thread's only executor; Orrery refuses \
                     the session."
                ),
                json!({ "reason": "codex-gate-environment" }),
            )));
        }
        // On an SSH host Orrery's protected files are this machine's: the roots there are checked
        // against them as here when the host shares this machine's view of its files; anything else
        // that can write is refused (`codex_ssh_separation`).
        let overlap = if remote {
            self.remote_overlap(&roots)
        } else {
            codex_writable_roots_problem(&roots, &opts.protected_paths)
        };
        if let Some(overlap) = overlap {
            return Err(config_refusal(self.refusal(
                ErrorCode::NotSupported,
                &format!("{overlap}. Orrery refuses the session."),
                Value::Null,
            )));
        }
        // The sandbox Orrery just checked is the one a command step runs in (#1180).
        *self.checked_sandbox.borrow_mut() = Some(sandbox.clone());
        Ok(AcceptedThread {
            id: id.to_owned(),
            workspace: codex_workspace_roots(sandbox, &opts.cwd).unwrap_or_else(|| vec![opts.cwd.clone()]),
            model: text(answer, "model").map(str::to_owned),
            effort: text(answer, "reasoningEffort").map(str::to_owned),
        })
    }

    /// On an SSH host: why the thread's writable roots may reach Orrery's protected files, or
    /// `None`. A read-only thread has none. Otherwise the host must share this machine's kernel and
    /// mount namespace, so the roots are checked as here; on another kernel Orrery has no trusted
    /// evidence of where the host's storage lives, so a session there that can write is refused.
    fn remote_overlap(&self, roots: &[String]) -> Option<String> {
        let opts = self.opts();
        if opts.protected_paths.is_empty() || roots.is_empty() {
            return None;
        }
        let host_id = opts.host.id();
        let start = self.remote_start.borrow();
        let Some(start) = &*start else {
            return Some(format!(
                "Orrery has no report from host {host_id} to check the thread's writable roots against"
            ));
        };
        let local = match &opts.overrides.remote_local_view {
            Some(view) => view(),
            None => codex_local_view(),
        };
        match codex_ssh_separation(host_id, &start.view, local.as_ref()) {
            Ok(()) => codex_writable_roots_problem(roots, &opts.protected_paths),
            Err(problem) => Some(format!(
                "Orrery cannot establish that the thread's writable roots on host {host_id} are apart from its \
                 protected files ({problem})"
            )),
        }
    }

    pub fn foreign_environment_refusal(&self) -> OrreryError {
        let why = if self.opts().executor.is_some() {
            "Codex connected a thread to an environment other than Orrery's gate, the only executor on this route; \
             Orrery stops the session"
        } else {
            "Codex connected a thread to an environment other than this machine, whose filesystem Orrery's checks do \
             not read; Orrery stops the session"
        };
        self.refusal(
            ErrorCode::NotSupported,
            why,
            json!({ "reason": "codex-foreign-environment" }),
        )
    }

    pub fn executor_lost_refusal(&self) -> OrreryError {
        self.refusal(
            ErrorCode::NotSupported,
            "Codex lost its connection to Orrery's gate, the thread's only executor; Orrery stops the session rather \
             than run anything elsewhere",
            json!({ "reason": "codex-executor-lost" }),
        )
    }

    /// Refused when Codex reported `c`'s thread on an environment other than the one Orrery's checks
    /// read, or without its executor. Tested with nothing awaited between it and what it fences.
    pub fn environment_fence(&self, c: &Connection) -> Result<()> {
        if c.foreign_environment.get() {
            return Err(self.foreign_environment_refusal());
        }
        if c.executor_lost.get() {
            return Err(self.executor_lost_refusal());
        }
        Ok(())
    }

    /// Refused when Codex reported running an MCP server on `c` that Orrery did not configure (#1163).
    pub fn foreign_mcp_fence(&self, c: &Connection) -> Result<()> {
        let foreign = c.foreign_mcp.borrow();
        if foreign.is_empty() {
            return Ok(());
        }
        Err(codex_foreign_mcp_server(self.agent_id(), &foreign))
    }

    /// What Codex will run with on `c`, read back and checked (`codex_config_check`): before a thread
    /// is started or resumed, and again on the thread, since starting a workspace-write thread has
    /// Codex trust the project and load its config.
    pub async fn verify_config(&self, c: &Connection, thread: Option<&str>) -> Result<CodexVerifiedConfig> {
        let (opts, agent_id, own) = (self.opts(), self.agent_id(), &self.setup.mcp_names);
        let config = json!({ "includeLayers": true, "cwd": opts.cwd });
        let config = c.request("config/read", config).await?;
        let requirements = c.request("configRequirements/read", None).await?;
        let hooks = match thread {
            Some(thread) => json!({ "threadId": thread }),
            None => json!({ "cwds": [opts.cwd] }),
        };
        let hooks = c.request("hooks/list", hooks).await?;
        let answers = CodexConfigAnswers {
            config: &config,
            requirements: &requirements,
            hooks: &hooks,
        };
        let own_hook = opts.native_tool_hook.as_ref().map(|hook| hook.command.as_str());
        let verified = codex_config_check(agent_id, opts.thread, answers, own_hook, own).map_err(config_refusal)?;
        // On the thread: the MCP servers Codex runs for it are Orrery's only (#1163). One still
        // starting is not listed yet; its startup report is checked as it comes.
        if let Some(thread) = thread {
            let foreign = self.foreign_on_thread(c, thread).await?;
            if !foreign.is_empty() {
                return Err(codex_foreign_mcp_server(agent_id, &foreign));
            }
        }
        self.foreign_mcp_fence(c)?;
        Ok(verified)
    }

    /// The MCP servers Codex lists for `thread` that Orrery did not configure, each once.
    async fn foreign_on_thread(&self, c: &Connection, thread: &str) -> Result<Vec<String>> {
        let agent_id = self.agent_id();
        let mut foreign: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        for page in 0.. {
            let mut params = JsonObject::new();
            params.insert("threadId".into(), thread.into());
            if let Some(cursor) = cursor.filter(|cursor| !cursor.is_empty()) {
                params.insert("cursor".into(), cursor.into());
            }
            let answer = c.request("mcpServerStatus/list", Value::Object(params)).await?;
            for name in codex_foreign_mcp_servers(agent_id, &answer, &self.setup.mcp_names)? {
                if !foreign.contains(&name) {
                    foreign.push(name);
                }
            }
            cursor = match answer.get("nextCursor") {
                None | Some(Value::Null) => break,
                Some(Value::String(next)) if page < 20 => Some(next.clone()),
                Some(_) => {
                    return Err(self.refusal(
                        ErrorCode::AgentProtocol,
                        "mcpServerStatus/list did not end",
                        Value::Null,
                    ));
                }
            };
        }
        Ok(foreign)
    }

    pub fn record_config(&self, verified: &CodexVerifiedConfig) {
        self.logger()
            .info("Codex's effective config verified", to_json(verified));
        if let Some(told) = &self.opts().on_verified_config {
            told(verified);
        }
    }

    /// `thread/resume` of `want` on `c`, with Orrery's policy, history left to `thread/turns/list`.
    pub async fn resume_on(&self, c: &Rc<Connection>, want: &str) -> Result<AcceptedThread> {
        let opts = self.opts();
        let mut params = JsonObject::new();
        params.insert("threadId".into(), want.into());
        params.extend(self.policy_params(Some(&opts.cwd)));
        // The gate alone, again: a resumed thread is not trusted to keep what it had (#1171).
        if opts.executor.is_some() {
            params.insert("environments".into(), codex_gate_environments(&opts.cwd));
        }
        // Servers run per thread: a resumed thread is given Orrery's again (#1163).
        if let Some(servers) = &c.mcp_servers {
            params.insert("config".into(), json!({ "mcp_servers": servers }));
        }
        let model = self.model.borrow().clone();
        if let Some(model) = model.filter(|model| !model.is_empty()) {
            params.insert("model".into(), model.into());
        }
        params.insert("excludeTurns".into(), true.into());
        let answer = c.request("thread/resume", Value::Object(params)).await?;
        self.accept_thread(ThreadMethod::Resume, &answer, Some(want))
    }
}
