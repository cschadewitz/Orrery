//! The handshake on a started and attested app-server, and what each connection's client does with
//! what Codex sends.

use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_base::{AbortController, ErrorCode, JsonObject, OrreryError, Result};
use orrery_guards::codex_app_server_exec_gate::{
    CODEX_GATE_METHODS, CodexGateClient, attach_codex_gate_environment, is_codex_gate_environment,
};
use orrery_model::secrets::redact_secret_text;
use serde_json::{Value, json};

use crate::codex_app_server::{codex_account_read_params, codex_login_refused};
use crate::codex_app_server_account::codex_account_identity;
use crate::codex_app_server_asks::{CodexPolicyAsk, codex_environment_foreign, codex_environment_problem};
use crate::codex_app_server_client::{
    CodexAnswer, CodexAppServerClient, CodexAppServerClientOptions, CodexHandshakeOptions, CodexRpcError,
    DEFAULT_MAX_LINE_BYTES, JSONRPC_METHOD_NOT_FOUND, initialize_codex_app_server, stdio_line_transport,
};
use crate::codex_app_server_mcp::{CodexMcpServerStatus, CodexMcpStartup, codex_foreign_mcp_server, codex_mcp_startup};
use crate::codex_app_server_orrery_tools::answer_codex_orrery_tool;
use crate::codex_app_server_questions::{CODEX_QUESTION_METHOD, is_codex_mcp_tool_call_ask};
use crate::json::to_json;

use super::connect::Stopped;
use super::forms::form_withdrawn;
use super::outcomes::{STARTUP_EXIT_WAIT_MS, codex_image_refusal, exited_within};
use super::state::{Connection, Session};

/// Methods every session of this driver calls; the handshake refuses a protocol without them.
pub const CODEX_SESSION_METHODS: [&str; 13] = [
    "account/read",
    "thread/start",
    "turn/start",
    "turn/interrupt",
    "thread/unsubscribe",
    "thread/resume",
    "thread/turns/list",
    "model/list",
    "config/read",
    "configRequirements/read",
    "hooks/list",
    "account/rateLimits/read",
    "mcpServerStatus/list",
];

/// Codex's legacy (v1) approvals, which a v2 thread does not send: declined.
const LEGACY_APPROVALS: [&str; 2] = ["execCommandApproval", "applyPatchApproval"];

#[async_trait(?Send)]
impl CodexGateClient for CodexAppServerClient {
    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        CodexAppServerClient::request(self, method, params).await
    }
}

/// A connection's callbacks. They hold the session weakly, since the session holds the connection.
#[derive(Clone)]
struct Callbacks {
    session: Weak<Session>,
    connection: Weak<Connection>,
}

impl Callbacks {
    fn live(&self) -> Option<(Rc<Session>, Rc<Connection>)> {
        Some((self.session.upgrade()?, self.connection.upgrade()?))
    }
}

impl Session {
    /// The live session cannot go on with what `c` reported: the turn fails, and the session stops.
    /// A connection still opening, or a replacement being resumed, is fenced by its caller.
    fn fence(self: &Rc<Self>, c: &Rc<Connection>, refusal: impl FnOnce() -> OrreryError) {
        if self.is_live(c) && self.open.get() {
            self.fail_and_break(refusal());
        }
    }

    fn told(self: &Rc<Self>, c: &Rc<Connection>, method: &str, params: &Value) {
        let gate = self.opts().executor.is_some();
        match method {
            // Noted for a connection not yet live too: it is not published until it is re-read.
            "account/updated" => c.account_updated.set(true),
            // Orrery's checks read this machine's filesystem: a thread Codex connects anywhere else
            // (or a connection report Orrery cannot read) fences this connection, whether it is live,
            // opening or a replacement being resumed (#1154).
            "thread/environment/connected" => {
                let foreign = if gate {
                    codex_environment_problem(params).is_some() || !is_codex_gate_environment(params)
                } else {
                    codex_environment_foreign(params)
                };
                if foreign {
                    c.foreign_environment.set(true);
                    self.fence(c, || self.foreign_environment_refusal());
                }
            }
            // The gate's environment disconnecting leaves the thread with no executor (#1171): the
            // turn in progress fails and the session ends, and nothing is tried elsewhere. Any other
            // disconnect report is about an environment no thread of Orrery's runs on.
            "thread/environment/disconnected" if gate && is_codex_gate_environment(params) => {
                c.executor_lost.set(true);
                self.fence(c, || self.executor_lost_refusal());
            }
            "mcpServer/startupStatus/updated" => {
                if let Some(Ok(status)) = params.as_object().map(codex_mcp_startup)
                    && !self.on_mcp_startup(c, status)
                {
                    return;
                }
            }
            // Codex retired one of its requests itself: a person's answer to it is not sent (#1170).
            "serverRequest/resolved" => {
                if let Err(problem) = form_withdrawn(c, params) {
                    c.close_on_protocol_error(&format!("a {method} notification with {problem}"));
                    return;
                }
            }
            _ => {}
        }
        if !self.is_live(c) {
            return;
        }
        if let Err(problem) = self.on_notification(method, params) {
            c.close_on_protocol_error(&format!("a {method} notification with {problem}"));
        }
    }

    /// An MCP server Orrery did not configure fences the connection as a foreign environment does
    /// (#1163), and the report goes no further; a report for one of Orrery's is the session's
    /// diagnostics.
    fn on_mcp_startup(self: &Rc<Self>, c: &Rc<Connection>, status: CodexMcpServerStatus) -> bool {
        if !self.setup.mcp_names.contains(&status.server) {
            {
                let mut foreign = c.foreign_mcp.borrow_mut();
                if !foreign.contains(&status.server) {
                    foreign.push(status.server);
                }
            }
            self.fence(c, || codex_foreign_mcp_server(self.agent_id(), &c.foreign_mcp.borrow()));
            return false;
        }
        let status = CodexMcpServerStatus {
            error: status.error.map(|error| redact_secret_text(&error, &self.values())),
            ..status
        };
        let mut fields = JsonObject::new();
        fields.insert("server".into(), status.server.as_str().into());
        fields.insert("status".into(), status.status.as_str().into());
        if let Some(error) = &status.error {
            fields.insert("error".into(), error.as_str().into());
        }
        let fields = Value::Object(fields);
        if status.status == CodexMcpStartup::Failed {
            self.logger().warn("an MCP server failed to start", fields);
        } else {
            self.logger().debug("MCP server status", fields);
        }
        if let Some(told) = &self.opts().on_mcp_server_status {
            told(status);
        }
        true
    }

    /// Command, file change and permission asks go through Orrery's policy (#1159). The legacy v1
    /// approvals are declined; anything else is refused.
    async fn asked(
        self: &Rc<Self>,
        c: &Rc<Connection>,
        method: &str,
        params: &Value,
        id: &Value,
    ) -> Result<CodexAnswer> {
        // Codex's questions and an MCP server's own form go to a person, never the policy (#1170).
        if method == CODEX_QUESTION_METHOD {
            let handle = async |withdrawn| self.answer_question(c, params, withdrawn).await;
            return self.form_request(c, id, handle).await;
        }
        if method == "mcpServer/elicitation/request" && !is_codex_mcp_tool_call_ask(params) {
            let handle = async |withdrawn| self.answer_mcp_form(c, params, withdrawn).await;
            return self.form_request(c, id, handle).await;
        }
        if let Some(ask) = CodexPolicyAsk::of(method) {
            return Ok(self.answer_ask(c, ask, params).await.into());
        }
        // Orrery's own tools (#1173): run by Orrery, each call decided as its tool says.
        if method == "item/tool/call" {
            let answer = answer_codex_orrery_tool(self.orrery_tools(c).as_ref(), params).await?;
            return Ok(to_json(&answer).into());
        }
        if LEGACY_APPROVALS.contains(&method) {
            self.logger().warn(
                "Codex sent a legacy approval ask; Orrery declines it",
                json!({ "method": method }),
            );
            return Ok(json!({ "decision": "denied" }).into());
        }
        Err(CodexRpcError::new(JSONRPC_METHOD_NOT_FOUND, format!("Orrery does not answer {method} yet")).into())
    }

    fn client_options(self: &Rc<Self>, c: &Rc<Connection>, lifetime: &AbortController) -> CodexAppServerClientOptions {
        let callbacks = Callbacks {
            session: Rc::downgrade(self),
            connection: Rc::downgrade(c),
        };
        let (telling, asking, closing) = (callbacks.clone(), callbacks.clone(), callbacks);
        let lifetime = lifetime.clone();
        CodexAppServerClientOptions {
            request_timeout_ms: self.opts().request_timeout_ms.unwrap_or(30_000),
            before_answer_write: self.opts().overrides.before_answer_write.clone(),
            on_notification: Some(Rc::new(move |method, params| {
                if let Some((session, c)) = telling.live() {
                    session.told(&c, method, params);
                }
                Ok(())
            })),
            on_server_request: Some(Rc::new(move |method, params, id| {
                let live = asking.live();
                Box::pin(async move {
                    let (session, c) = live.ok_or_else(|| OrreryError::plain("the session is gone"))?;
                    session.asked(&c, &method, &params, &id).await
                })
            })),
            on_close: Some(Rc::new(move |error| {
                // Whatever still runs for this connection (the hook's admission, #1161) stops with it.
                lifetime.abort(error.clone());
                if let Some((session, c)) = closing.live() {
                    session.connection_closed(&c, error);
                }
            })),
            ..CodexAppServerClientOptions::default()
        }
    }

    /// The handshake on a started and attested app-server: its client, `initialize`, the version
    /// check against the attested image, the login, and Orrery's hook when installed.
    pub async fn handshake(self: &Rc<Self>, c: &Rc<Connection>, replacement: bool, stopped: Stopped<'_>) -> Result<()> {
        if let Some(why) = stopped() {
            return Err(self.fail(c, why).await);
        }
        let stdio = match c.proc.stdio() {
            Some(Ok(stdio)) => stdio,
            Some(Err(error)) => return Err(self.fail(c, error).await),
            None => {
                let host = self.opts().host.id();
                let error = OrreryError::new(
                    ErrorCode::NotSupported,
                    format!("host {host} cannot give an agent's raw stdio"),
                );
                return Err(self.fail(c, error).await);
            }
        };
        // This connection's life: aborted when its client closes (a close, a cancel, an exit).
        let lifetime = AbortController::new();
        let transport = stdio_line_transport(stdio.stdin, stdio.stdout, DEFAULT_MAX_LINE_BYTES);
        let client = CodexAppServerClient::new(transport, self.client_options(c, &lifetime));
        // Set only here, once for each connection.
        let _ = c.client.set(client.clone());
        let Err(error) = self.introduce(c, &client, &lifetime, replacement, stopped).await else {
            return Ok(());
        };
        // Codex stopped answering before the handshake finished. Its stderr may hold the user's own
        // profile, paths or provider diagnostics, which Orrery does not know to redact, so the failure
        // names only a fixed diagnosis for output Orrery recognizes, and says whether the process was
        // seen to exit on its own before Orrery stopped it.
        if client.closed().is_some() && error.is_orrery() && error.is(ErrorCode::AgentTransport) {
            let exit = exited_within(c.proc.exited(), STARTUP_EXIT_WAIT_MS).await;
            client.close_because("closed after a refused open");
            return Err(self.fail_at_startup(c, exit).await);
        }
        client.close_because("closed after a refused open");
        Err(self.fail(c, error).await)
    }

    async fn introduce(
        self: &Rc<Self>,
        c: &Connection,
        client: &CodexAppServerClient,
        lifetime: &AbortController,
        replacement: bool,
        stopped: Stopped<'_>,
    ) -> Result<()> {
        let (opts, agent_id) = (self.opts(), self.agent_id());
        let mut required = CODEX_SESSION_METHODS.to_vec();
        if opts.executor.is_some() {
            required.extend(CODEX_GATE_METHODS);
        }
        let options = CodexHandshakeOptions {
            agent_id,
            orrery_version: opts.orrery_version.as_deref().unwrap_or("0.0.0"),
            experimental_api: self.setup.experimental_api,
            required_methods: &required,
            ..CodexHandshakeOptions::default()
        };
        let version = initialize_codex_app_server(client, &options).await?.version;
        let attested = c.image_version();
        if version != attested {
            let why = format!(
                "the Codex it started reports version {version}, but its image is the verified Codex {attested} build"
            );
            let details = json!({ "version": version });
            return Err(codex_image_refusal(
                agent_id,
                &self.setup.image_target,
                &why,
                Some(details),
            ));
        }
        if let Some(told) = &opts.on_codex_version {
            told(&version);
        }
        let answer = client.request("account/read", codex_account_read_params()).await?;
        if let Some(refused) = codex_login_refused(agent_id, &answer) {
            return Err(refused);
        }
        let account = codex_account_identity(&answer).ok_or_else(|| {
            self.refusal(
                ErrorCode::AgentProtocol,
                "Codex answered account/read with a shape Orrery does not know",
                Value::Null,
            )
        })?;
        *c.account.borrow_mut() = Some(account);
        // Orrery's hook, when installed, is admitted against this very process before any thread
        // starts or resumes on it; a restart that cannot be admitted ends the session (#1161). The
        // admission is bound to this connection: a close, a cancel or the process ending stops the
        // probe, and the caller's own outcome (closed, cancelled) is reported as such, not as a refusal
        // of the hook.
        if let Some(hook) = &opts.native_tool_hook {
            stopped().map_or(Ok(()), Err)?;
            if lifetime.signal().aborted() {
                let closed = client.closed();
                return Err(
                    closed.unwrap_or_else(|| OrreryError::new(ErrorCode::AgentTransport, "the app-server closed"))
                );
            }
            let admitted = (hook.admit)(c.proc.pid(), Some(lifetime.signal())).await;
            self.admitted(admitted, client, lifetime, replacement, stopped)?;
        }
        // Orrery's gate, the only executor the thread will have (#1171), is attached to this very
        // process and reported ready before any thread starts or resumes on it. A restart whose gate
        // cannot be attached ends the session: nothing falls back to Codex's own.
        if let Some(executor) = &opts.executor {
            stopped().map_or(Ok(()), Err)?;
            let ready_ms = opts.overrides.executor_ready_ms;
            let attached =
                attach_codex_gate_environment(client, executor, agent_id, Some(&lifetime.signal()), ready_ms).await;
            self.admitted(attached, client, lifetime, replacement, stopped)?;
        }
        Ok(())
    }

    /// What came of admitting the hook, or attaching the gate, on a connection that may have ended or
    /// been stopped meanwhile.
    fn admitted(
        self: &Rc<Self>,
        outcome: Result<()>,
        client: &CodexAppServerClient,
        lifetime: &AbortController,
        replacement: bool,
        stopped: Stopped<'_>,
    ) -> Result<()> {
        stopped().map_or(Ok(()), Err)?;
        let Err(error) = outcome else { return Ok(()) };
        if lifetime.signal().aborted() {
            return Err(client.closed().unwrap_or(error));
        }
        if replacement && error.is_orrery() && error.is(ErrorCode::NotSupported) {
            self.break_session(error.clone());
        }
        Err(error)
    }
}
