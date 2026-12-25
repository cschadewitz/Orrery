//! The Codex app-server driver (#1154): `driver: codex-app-server` on an agent. On this route
//! Orrery starts the user's installed Codex CLI as `codex app-server` and speaks its JSON-RPC
//! protocol itself, rather than through the `codex-acp` adapter, on the user's own `codex login`.
//!
//! This holds the parts that need no client:
//!
//! - **The refusal** at every boundary that could otherwise start the agent: the session
//!   factory, Orrery's ACP launch (which would start `command` as an ACP agent, whatever session
//!   metadata it is given) and delegation to a remote daemon.
//! - **The launch** (`codex_app_server_launch`): `command` names the Codex CLI, `codex` on the
//!   host's `PATH` or a path to it; Orrery finds the executable and appends the `app-server`
//!   subcommand. The agent's environment is passed through as configured: Orrery sets no Codex
//!   variable of its own, so Codex reads the user's own `CODEX_HOME` and the login in it.
//!   Orrery bundles no Codex.
//! - **The login check** (`codex_login_refused`) over Codex's `account/read` answer. Orrery offers
//!   no sign-in of its own: it never starts or cancels a login, never asks Codex to refresh a
//!   token, and never reads Codex's credential files. A Codex that reports no account where it
//!   needs one is refused with the command that fixes it, `codex login`.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::{AgentDriver, AgentSpec, Env, EnvValue, HostSpec};
use orrery_core::features::feature_warning;
use orrery_guards::capability_use::find_local_executable;
use serde_json::Value;

pub use crate::codex_app_server_account::CodexAccountKind;
use crate::json::quote;

/// The subcommand of the Codex CLI that serves the protocol over stdio.
pub const CODEX_APP_SERVER_SUBCOMMAND: &str = "app-server";

/// Whether the agent asks for the Codex app-server driver.
pub fn codex_app_server_requested(agent: &AgentSpec) -> bool {
    agent.driver == Some(AgentDriver::CodexAppServer)
}

/// The experimental flag the Codex app-server route sits behind (`orrery_core::features`).
pub const CODEX_APP_SERVER_FLAG: &str = "codex-app-server";

/// The refusal for a `driver: codex-app-server` agent while the experimental `codex-app-server`
/// flag is off (the default): nothing is looked up, started or read before it.
pub fn codex_app_server_not_enabled(agent_id: &str) -> OrreryError {
    let message = format!(
        "agent {agent_id} has driver: codex-app-server, which is experimental and off. To turn it on, set \
         experimental: {{ {CODEX_APP_SERVER_FLAG}: true }} in orrery.config.yaml; or remove driver to run Codex \
         through its ACP adapter. {}",
        feature_warning(CODEX_APP_SERVER_FLAG)
    );
    OrreryError::new(ErrorCode::NotSupported, orrery_js::string::trim_end(&message))
        .with_details(json!({ "agentId": agent_id, "feature": CODEX_APP_SERVER_FLAG }))
}

/// Where a session for the driver is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexAppServerBoundary {
    /// The session factory, for an agent on an SSH host (#1166): refused until the route is qualified.
    SessionFactory,
    /// The session factory, for an agent on another host.
    NonLocalHost,
    /// Orrery's ACP launch (`open_acp_session`), under the session factory.
    Launch,
    /// A remote daemon (delegation).
    RemoteDelegation,
}

/// The refusal for `driver: codex-app-server` at `at`, or `None` for an agent that does not ask for
/// the driver. Every boundary refuses for now; the reason names the issue that lifts it, and the fix
/// that runs the agent today.
pub fn codex_app_server_refused(
    agent: &AgentSpec,
    at: CodexAppServerBoundary,
    host: Option<&HostSpec>,
) -> Option<OrreryError> {
    if !codex_app_server_requested(agent) {
        return None;
    }
    let why = match at {
        CodexAppServerBoundary::SessionFactory => "the route is not qualified yet (#1165)".to_owned(),
        CodexAppServerBoundary::NonLocalHost => format!(
            "it runs on {} host {}, and the driver runs only on Orrery's own machine or an SSH host",
            host.map_or("another", HostSpec::r#type),
            host.map_or("(unknown)", HostSpec::id)
        ),
        CodexAppServerBoundary::Launch => {
            "Orrery's ACP launch would start the Codex CLI as an ACP agent, and this driver is not ACP".to_owned()
        }
        CodexAppServerBoundary::RemoteDelegation => {
            "it is an orrery-daemon agent, and the driver applies to agents Orrery starts itself".to_owned()
        }
    };
    let mut details = json!({ "agentId": agent.id });
    if let Some(host) = host {
        details["host"] = json!(host.id());
    }
    Some(
        OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {} has driver: codex-app-server, but {why}. Orrery refuses the session; remove driver, and set \
                 command back to the ACP adapter (for example codex-acp) if it names the Codex CLI, to run Codex \
                 through its ACP adapter.",
                agent.id
            ),
        )
        .with_details(details),
    )
}

/// What Orrery starts for the driver: the Codex CLI's executable and its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexAppServerLaunch {
    /// The executable found for the agent's `command`.
    pub command: String,
    /// The agent's own `args` (Codex's global options), then `app-server`.
    pub args: Vec<String>,
    /// The agent's environment, exactly as configured: Orrery adds nothing to it.
    pub env: Env,
}

/// The launch for an agent on Orrery's own host: its `command` found as an executable (an
/// absolute path as it is, a relative one from `cwd`, a bare name on the `PATH` the agent will
/// see), then `app-server` after the agent's own arguments. Refused, naming what to install or
/// set, when no executable is found. Reads nothing but the directories it searches.
///
/// `inherited_path` is the `PATH` of the environment the agent starts from, and `session_flags` are
/// `-c key=value` flags, placed before the subcommand.
pub async fn codex_app_server_launch(
    agent: &AgentSpec,
    cwd: &str,
    inherited_path: Option<&str>,
    session_flags: &[String],
) -> Result<CodexAppServerLaunch> {
    let path = match agent.env.get("PATH") {
        Some(EnvValue::String(path)) => Some(path.as_str()),
        Some(EnvValue::SecretRef(_)) | None => inherited_path,
    };
    let Some(command) = find_local_executable(&agent.command, cwd, path).await else {
        let searched = if agent.command.contains(['/', '\\']) {
            ""
        } else {
            " on the agent's PATH"
        };
        return Err(OrreryError::new(
            ErrorCode::AgentNotFound,
            format!(
                "agent {} has driver: codex-app-server, but Orrery found no Codex CLI at {}{searched}. Install Codex \
                 (npm install -g @openai/codex) or set command to the path of its codex executable.",
                agent.id,
                quote(&agent.command)
            ),
        )
        .with_details(json!({ "agentId": agent.id, "command": agent.command })));
    };
    let mut args = agent.args.clone();
    args.extend_from_slice(session_flags);
    args.push(CODEX_APP_SERVER_SUBCOMMAND.to_owned());
    Ok(CodexAppServerLaunch {
        command,
        args,
        env: agent.env.clone(),
    })
}

/// The parameters Orrery sends with `account/read`: none. In particular nothing that would have
/// Codex refresh, and write, the user's credentials on Orrery's request.
pub fn codex_account_read_params() -> Value {
    json!({})
}

/// `account/read`'s answer as Codex generates it (`GetAccountResponse`): `account` is `null` or an
/// object whose `type` is one of the kinds Orrery knows, and `requiresOpenaiAuth` a boolean. Only
/// those two fields are read. `None` for any other shape.
fn read_account(answer: &Value) -> Option<(CodexAccountKind, bool)> {
    let answer = answer.as_object()?;
    let requires_openai_auth = answer.get("requiresOpenaiAuth")?.as_bool()?;
    let kind = match answer.get("account")? {
        Value::Null => CodexAccountKind::None,
        Value::Object(account) => CodexAccountKind::of_type(account.get("type").and_then(Value::as_str))?,
        _ => return None,
    };
    Some((kind, requires_openai_auth))
}

/// Whether the Codex behind a session may run, from its `account/read` answer: `None` when
/// it reports an account, of any kind the user set up, or needs none (a provider without OpenAI
/// sign-in); the refusal, naming `codex login`, when it needs one and has none. An answer that
/// is not one of those shapes is refused too, since Orrery cannot tell what Codex would run as.
/// Only the account's kind is read; its email, plan and workspace are left alone.
pub fn codex_login_refused(agent_id: &str, answer: &Value) -> Option<OrreryError> {
    match read_account(answer) {
        None => Some(
            OrreryError::new(
                ErrorCode::AgentProtocol,
                format!(
                    "agent {agent_id}: Codex answered account/read with a shape Orrery does not know, so Orrery \
                     cannot tell whether it is signed in. Orrery refuses the session; check that the Codex CLI is a \
                     version Orrery supports."
                ),
            )
            .with_details(json!({ "agentId": agent_id })),
        ),
        Some((CodexAccountKind::None, true)) => Some(
            OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "agent {agent_id}: Codex is not signed in. Run `codex login` as the account Orrery runs Codex as \
                     (with the same CODEX_HOME), then start the run again. Orrery does not sign in to Codex itself."
                ),
            )
            .with_details(json!({ "agentId": agent_id, "reason": "codex-login-required" })),
        ),
        Some(_) => None,
    }
}

/// The kind of account an `account/read` answer reports, for diagnostics; `None` when unknown.
pub fn codex_account_kind(answer: &Value) -> Option<CodexAccountKind> {
    read_account(answer).map(|(kind, _)| kind)
}

#[cfg(test)]
// Some of them are for Unix alone, and what only they use is then not used elsewhere.
#[cfg_attr(not(unix), allow(dead_code, unused_imports))]
mod tests;
