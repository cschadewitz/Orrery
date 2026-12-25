//! Orrery's client against the real pinned `codex app-server` (#1156). In an empty `CODEX_HOME`: the
//! handshake reports the pinned version and that home, `account/read` reports no login and Orrery's
//! check refuses with `codex login`, a method removed upstream is refused by the pinned protocol, and
//! nothing Orrery does creates Codex credentials there.
//!
//! From packages/agents/test/codex-app-server-real-1156.test.ts.

use orrery_base::Signal;
use orrery_base::child_process::{ChildProcess, SpawnOptions, Stdio};
use orrery_codex::codex_app_server::{codex_account_read_params, codex_login_refused};
use orrery_codex::codex_app_server_client::{
    CodexAppServerClient, CodexAppServerClientOptions, CodexHandshakeOptions, CodexRpcError, DEFAULT_MAX_LINE_BYTES,
    initialize_codex_app_server, stdio_line_transport,
};
use orrery_js::json::json;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::support::{assert_contains, codex, failure, real, text};

/// An app-server of its own, which is killed at the end, in a home that has nothing in it.
struct Server {
    client: CodexAppServerClient,
    home: String,
    process: ChildProcess,
    dir: TempDir,
}

impl Server {
    fn start() -> Server {
        let dir = TempDir::with_prefix("orrery-1156-home-").expect("a temporary directory");
        let home = text(&dir.path().canonicalize().expect("its real path"));
        let env = [
            ("PATH", std::env::var("PATH").unwrap_or_default()),
            ("HOME", home.clone()),
            ("CODEX_HOME", home.clone()),
        ];
        let options = SpawnOptions {
            env: Some(env.map(|(name, value)| (name.to_owned(), value)).to_vec()),
            stderr: Stdio::Ignore,
            ..SpawnOptions::default()
        };
        let codex = codex().expect("the pinned Codex");
        let process = ChildProcess::spawn(&codex, &["app-server"], &options).expect("an app-server");
        let transport = stdio_line_transport(
            process.take_stdin().expect("its stdin"),
            process.take_stdout().expect("its stdout"),
            DEFAULT_MAX_LINE_BYTES,
        );
        let options = CodexAppServerClientOptions {
            request_timeout_ms: 20_000,
            ..CodexAppServerClientOptions::default()
        };
        Server {
            client: CodexAppServerClient::new(transport, options),
            home,
            process,
            dir,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.process.kill(Signal::KILL);
    }
}

const AGENT: CodexHandshakeOptions<'_> = CodexHandshakeOptions {
    agent_id: "codex",
    orrery_version: "0.0.0-test",
    experimental_api: false,
    opt_out_notification_methods: &[],
    required_methods: &[],
    timeout_ms: None,
};

#[test]
fn handshakes_reports_no_login_and_orrery_refuses_with_codex_login() {
    real(60, async {
        let server = Server::start();
        let client = &server.client;
        let handshake = initialize_codex_app_server(client, &AGENT).await.expect("a handshake");
        assert_eq!(handshake.version, "0.180.0");
        assert_eq!(handshake.codex_home, server.home);
        let account = client.request("account/read", codex_account_read_params()).await;
        let account = account.expect("an account");
        assert_includes(&account, json!({ "account": null, "requiresOpenaiAuth": true }));
        let refused = codex_login_refused("codex", &account).expect("a refusal");
        assert_includes(&refused.details(), json!({ "reason": "codex-login-required" }));
        // Orrery asked for nothing that writes a login.
        assert!(!server.dir.path().join("auth.json").exists());
        client.close();
    });
}

#[test]
fn refuses_a_session_needing_a_method_the_pinned_protocol_lacks_and_codex_agrees_it_is_gone() {
    real(60, async {
        let server = Server::start();
        let needing = CodexHandshakeOptions {
            required_methods: &["thread/rollback"],
            ..AGENT
        };
        let error = failure(initialize_codex_app_server(&server.client, &needing).await);
        assert_eq!(error.code().as_str(), "NOT_SUPPORTED");
        assert_includes(&error.details(), json!({ "missing": ["thread/rollback"] }));

        let raw = Server::start();
        initialize_codex_app_server(&raw.client, &AGENT)
            .await
            .expect("a handshake");
        let error = failure(raw.client.request("thread/rollback", json!({})).await);
        let refused = CodexRpcError::of(&error).expect("Codex's own refusal");
        assert_contains(&refused.message, "unknown variant `thread/rollback`");
        raw.client.close();
    });
}
