//! Codex's `apps` feature (#2328). A ChatGPT sign-in turns `apps` on, and Codex then starts its
//! `codex_apps` connector server in every thread, which Orrery refuses as an MCP server it did not
//! configure (`codex-mcp-unconfigured`). Orrery starts Codex with `-c features.apps=false`; these
//! cases show the pinned binary honours that flag over a **user** config that turns `apps` on.
//!
//! The pinned Codex runs `codex app-server` through Orrery's normal launch (the session factory's
//! options for this driver), with a `CODEX_HOME` whose config.toml sets `[features] apps = true`.
//!
//! - **Control**: the same launch with Orrery's apps flag taken out of the process's arguments, so
//!   the user config decides. Codex starts `codex_apps` and Orrery refuses the session. This shows
//!   the user config really reaches the state the trial hit; without it the second case would prove
//!   nothing.
//! - **Orrery's launch**: unchanged. The session opens, a scripted turn completes, and Codex's own
//!   `mcpServerStatus/list` (read by the harness at the process's stdio) names no `codex_apps`.
//!
//! From packages/cli/test/codex-app-server-apps-real-2328.test.ts.

use std::cell::RefCell;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};

use async_trait::async_trait;
use orrery_base::Result;
use orrery_codex::codex_app_server_mcp::{CODEX_APPS_OFF_FLAGS, CODEX_APPS_SERVER};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, AgentSpec, AgentStdio, HostLayer, OpenSessionOptions, ProcessLayer,
    PromptOptions, SpawnAgentOptions,
};
use orrery_daemon::codex_app_server_factory::codex_app_server_session_options;
use orrery_js::buffer::to_base64url;
use orrery_js::date;
use orrery_js::json::{Value, json, parse_slice, stringify};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncRead, ReadBuf};

use crate::support::model::script;
use crate::support::{Place, local_host, prompt_with, real};

/// Port 9 (discard) on loopback, where nothing listens: a proxy a call through fails at.
const DEAD_PROXY: &str = "http://127.0.0.1:9";

/// The harness's own look at the launch: the arguments Codex was started with, and all it wrote on
/// stdout.
#[derive(Default)]
struct Launch {
    args: RefCell<Vec<Vec<String>>>,
    stdout: RefCell<Vec<u8>>,
}

impl Launch {
    /// The `data` list of every answer that has one, as `mcpServerStatus/list`'s does.
    fn lists(&self) -> Vec<Vec<Value>> {
        let stdout = self.stdout.borrow();
        let frames = stdout
            .split(|byte| *byte == b'\n')
            .filter_map(|line| parse_slice(line).ok());
        frames
            .filter_map(|frame| frame["result"]["data"].as_array().cloned())
            .collect()
    }
}

/// The local host, watched, and with Orrery's apps flag taken out in the control case.
struct WatchedHost {
    inner: Rc<dyn AgentHost>,
    drop_apps_flag: bool,
    launch: Rc<Launch>,
}

#[async_trait(?Send)]
impl HostLayer for WatchedHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.inner
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let mut agent = agent.clone();
        if self.drop_apps_flag {
            agent.args = without_apps_flag(&agent.args);
        }
        self.launch.args.borrow_mut().push(agent.args.clone());
        Ok(Rc::new(WatchedProcess {
            inner: self.inner.spawn_agent(&agent, options).await?,
            launch: self.launch.clone(),
        }))
    }
}

struct WatchedProcess {
    inner: Rc<dyn AgentProcessHandle>,
    launch: Rc<Launch>,
}

impl ProcessLayer for WatchedProcess {
    fn inner(&self) -> &Rc<dyn AgentProcessHandle> {
        &self.inner
    }
    fn stdio(&self) -> Option<Result<AgentStdio>> {
        let copied = |stdio: AgentStdio| AgentStdio {
            stdin: stdio.stdin,
            stdout: Box::new(CopiedStdout {
                stdout: stdio.stdout,
                launch: self.launch.clone(),
            }),
        };
        Some(self.inner.stdio()?.map(copied))
    }
}

/// What Codex writes, copied for the harness as Orrery reads it.
struct CopiedStdout {
    stdout: Box<dyn AsyncRead + Unpin>,
    launch: Rc<Launch>,
}

impl AsyncRead for CopiedStdout {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.stdout).poll_read(cx, buf))?;
        self.launch
            .stdout
            .borrow_mut()
            .extend_from_slice(&buf.filled()[before..]);
        Poll::Ready(Ok(()))
    }
}

/// `args` without Orrery's `-c features.apps=false` pair, for the control case only.
fn without_apps_flag(args: &[String]) -> Vec<String> {
    let mut kept = args.to_vec();
    while let Some(at) = kept.windows(2).position(|pair| pair == CODEX_APPS_OFF_FLAGS) {
        kept.drain(at..at + 2);
    }
    kept
}

/// A ChatGPT sign-in as Codex stores it, with made-up tokens: Codex reads the id token's claims
/// without checking a signature, and treats the login as ChatGPT, which turns `apps` on by default.
/// The model calls go to the stand-in provider by its own key.
fn chatgpt_sign_in() -> Value {
    let encoded = |value: Value| to_base64url(stringify(&value).as_bytes());
    let header = encoded(json!({ "alg": "none", "typ": "JWT" }));
    let claims = encoded(json!({
        "email": "orrery-2328@example.invalid",
        "exp": date::now() / 1000 + 3600,
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "plus",
            "chatgpt_account_id": "acct-orrery-2328",
            "chatgpt_user_id": "user-orrery-2328",
        },
    }));
    let jwt = format!("{header}.{claims}.c2ln");
    json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": {
            "id_token": jwt,
            "access_token": jwt,
            "refresh_token": "orrery-2328-refresh",
            "account_id": "acct-orrery-2328",
        },
        "last_refresh": date::now_iso(),
    })
}

/// A session opened through the factory's options, with a user config that turns `apps` on.
async fn open(place: &Place, drop_apps_flag: bool) -> (Result<Rc<dyn AgentSession>>, Rc<Launch>) {
    // Root keys, before the first table: the sign-in's ChatGPT backend is the loopback stand-in too,
    // and the sign-in is read from auth.json.
    let backend = format!("chatgpt_base_url = \"{}\"", place.model.url());
    place.configure(
        &[&backend, "cli_auth_credentials_store = \"file\""],
        &["[features]", "apps = true"],
    );
    place.write("codex-home/auth.json", &stringify(&chatgpt_sign_in()));
    let launch = Rc::new(Launch::default());
    let host = Rc::new(WatchedHost {
        inner: local_host(),
        drop_apps_flag,
        launch: launch.clone(),
    });
    let mut env = place.env();
    // A precaution, not network isolation: Codex may also call ChatGPT hosts its config does not
    // move. Clients that honour these variables send those calls to a proxy nothing listens on, so
    // the made-up tokens are not sent out; loopback (the stand-in) is exempt.
    for proxy in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
        env[proxy] = json!(DEAD_PROXY);
        env[proxy.to_lowercase()] = json!(DEAD_PROXY);
    }
    let agent = place.agent(json!({ "env": env, "permissions": { "default": "ask", "rules": [] } }));
    let mut options = OpenSessionOptions::new(host, agent, place.path("work"));
    options.ask_permission = Some(Rc::new(|_, _, _| Box::pin(async { Ok(Some("decline".to_owned())) })));
    let options = codex_app_server_session_options(&options, "0.0.0-2328").expect("the factory's options");
    (open_codex_app_server_session(options).await, launch)
}

#[test]
fn control_with_orrerys_flag_taken_out_the_user_config_starts_codex_apps_and_orrery_refuses() {
    real(120, async {
        let place = Place::new().await;
        let (opened, launch) = open(&place, true).await;
        let flag = CODEX_APPS_OFF_FLAGS[1];
        assert!(!launch.args.borrow()[0].iter().any(|arg| arg == flag));
        let error = opened.err().expect("the session opened");
        assert_includes(
            &error.details(),
            json!({ "reason": "codex-mcp-unconfigured", "servers": [CODEX_APPS_SERVER] }),
        );
    });
}

#[test]
fn orrerys_launch_the_flag_keeps_codex_apps_from_starting_and_the_session_opens_and_runs_a_turn() {
    real(120, async {
        let place = Place::new().await;
        let (opened, launch) = open(&place, false).await;
        let session = opened.expect("a session");
        for flag in CODEX_APPS_OFF_FLAGS {
            assert!(launch.args.borrow()[0].iter().any(|arg| arg == flag), "{flag}");
        }
        let options = PromptOptions {
            timeout_ms: Some(90_000),
            ..PromptOptions::default()
        };
        let turn = prompt_with(&session, &script(&[]), options).await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        // Codex answered Orrery's server list, and named no codex_apps in it.
        let lists = launch.lists();
        assert!(!lists.is_empty());
        assert!(!lists.iter().flatten().any(|listed| listed["name"] == CODEX_APPS_SERVER));
        session.close().await.expect("a close");
    });
}
