//! The Codex app-server thread's only executor: Orrery's gate (#1171).
//!
//! On the exec gate route (`driver: codex-app-server` with `codexExecGate: experimental`) Codex
//! runs no command, patch or file request itself. The app-server is told of one executor
//! environment, Orrery's gate, with `environment/add`: its loopback address, which carries no
//! secret, and a bearer token the gate checks on every connection (`open_codex_exec_gate` with
//! bearer authentication). The token goes to Codex only in that request, over the app-server's
//! stdin. Each thread is then started or resumed with `environments` naming that environment alone,
//! and Orrery refuses the session unless Codex's answer lists exactly that one, in the session's
//! directory. Codex's own `local` environment stays known to Codex but attached to no thread, and
//! Codex's tools reach only a thread's attached environments.
//!
//! What fences the route at run time is the session driver's: a `thread/environment/connected` for
//! any environment but the gate's ends the session, and so does the gate's environment
//! disconnecting. Nothing is retried against another environment. These are calls of Codex's
//! experimental API, so the session asks for it, and the methods are checked against the pinned
//! Codex's experimental protocol at the handshake.
//!
//! From packages/agents/src/codex-app-server-exec-gate.ts.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::node_path::resolve;
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result, json};
use serde_json::Value;
use tokio::time::Instant;
use url::Url;

/// The id Orrery gives its gate's environment in Codex.
pub const CODEX_GATE_ENVIRONMENT: &str = "orrery-gate";

/// The experimental methods the route calls; the handshake refuses a protocol without them.
pub const CODEX_GATE_METHODS: [&str; 2] = ["environment/add", "environment/status"];

/// Where the gate is, and the token it takes; from `open_codex_exec_gate` with bearer
/// authentication.
#[derive(Clone)]
pub struct CodexAppServerExecutor {
    /// The gate's address: `ws://127.0.0.1:<port>/`, no secret in it.
    pub url: String,
    /// The bearer token the gate checks. Never logged, never in an error.
    pub bearer_token: String,
    /// Aborted by the caller once the gate or its executor is gone: the session then ends at once
    /// rather than when Codex next fails to connect. A gate already gone refuses the open.
    pub lost: Option<AbortSignal>,
}

impl fmt::Debug for CodexAppServerExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodexAppServerExecutor")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// The app-server connection the gate is attached over.
#[async_trait(?Send)]
pub trait CodexGateClient {
    async fn request(&self, method: &str, params: Value) -> Result<Value>;
}

/// How long Codex has to report the gate's environment ready, and how often Orrery asks.
pub const CODEX_GATE_READY_MS: u64 = 10_000;
const READY_POLL: Duration = Duration::from_millis(50);

/// The gate's address, checked to be loopback with an empty path: a token never rides in it.
fn gate_url_problem(url: &str) -> Option<&'static str> {
    let Ok(parsed) = Url::parse(url) else {
        return Some("the gate's address is not a URL");
    };
    if parsed.scheme() != "ws" || parsed.host_str() != Some("127.0.0.1") {
        return Some("the gate's address is not loopback");
    }
    let said = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
    if parsed.path() != "/"
        || said(parsed.query())
        || said(parsed.fragment())
        || said(Some(parsed.username()))
        || said(parsed.password())
    {
        return Some("the gate's address carries more than a port");
    }
    None
}

fn is_bearer_token(token: &str) -> bool {
    token.len() >= 32
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Tell Codex of the gate's environment and wait until Codex reports it ready, for at most
/// `ready_ms` ([`CODEX_GATE_READY_MS`]). Refused, with a fixed reason that never carries the token
/// or Codex's own error text, when Codex does not take it, reports it anything but ready or
/// pending, or the time runs out. `signal` ends the wait early (the connection closed, the session
/// was closed or cancelled).
pub async fn attach_codex_gate_environment(
    client: &dyn CodexGateClient,
    executor: &CodexAppServerExecutor,
    agent_id: &str,
    signal: Option<&AbortSignal>,
    ready_ms: Option<u64>,
) -> Result<()> {
    let refuse = |why: &str| {
        OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {agent_id}: {why}. On the exec gate route Orrery's gate is the thread's only executor, so \
                 Orrery refuses the session rather than let Codex run anything elsewhere."
            ),
        )
        .with_details(json!({ "agentId": agent_id }))
    };
    if executor.lost.as_ref().is_some_and(AbortSignal::aborted) {
        return Err(refuse("Orrery's gate is gone"));
    }
    if let Some(problem) = gate_url_problem(&executor.url) {
        return Err(refuse(problem));
    }
    if !is_bearer_token(&executor.bearer_token) {
        return Err(refuse("the gate has no bearer token"));
    }
    let deadline = Instant::now() + Duration::from_millis(ready_ms.unwrap_or(CODEX_GATE_READY_MS));
    let stopped = || signal.map_or(Ok(()), AbortSignal::check);
    // Codex's error may repeat what it was sent; none of it is passed on.
    let failed = |error: OrreryError, why: &str| {
        stopped().err().unwrap_or_else(|| {
            if error.is(ErrorCode::AgentTransport) {
                error
            } else {
                refuse(why)
            }
        })
    };
    let added = client
        .request(
            "environment/add",
            json!({
                "environmentId": CODEX_GATE_ENVIRONMENT,
                "execServerUrl": executor.url,
                "authBearerToken": executor.bearer_token,
            }),
        )
        .await
        .map_err(|error| {
            failed(
                error,
                "Codex did not take the gate's environment (environment/add failed)",
            )
        })?;
    if !added.as_object().is_some_and(serde_json::Map::is_empty) {
        return Err(refuse(
            "Codex answered environment/add with a shape Orrery does not know",
        ));
    }
    loop {
        stopped()?;
        let answer = client
            .request("environment/status", json!({ "environmentId": CODEX_GATE_ENVIRONMENT }))
            .await
            .map_err(|error| {
                failed(
                    error,
                    "Codex did not report the gate's environment (environment/status failed)",
                )
            })?;
        let status = match answer.get("status").and_then(Value::as_str) {
            Some("ready") => return Ok(()),
            Some(status @ ("pending" | "disconnected" | "unknown")) => status,
            _ => {
                return Err(refuse(
                    "Codex reported the gate's environment in a state Orrery does not know",
                ));
            }
        };
        if Instant::now() >= deadline {
            return Err(refuse(&format!(
                "the gate's environment was not ready in time (Codex reports it {status})"
            )));
        }
        tokio::time::sleep(READY_POLL).await;
    }
}

/// The `environments` a thread is started or resumed with: the gate's alone, in `cwd`.
pub fn codex_gate_environments(cwd: &str) -> Value {
    json!([{ "environmentId": CODEX_GATE_ENVIRONMENT, "cwd": cwd }])
}

/// Why the thread Codex answered with is not on the gate alone, or `None` when it is: its
/// `environments` must be exactly one entry, the gate's, in `cwd`, with every runtime workspace
/// root inside one of `roots` (compared resolved, component by component). Enum-only: the reason
/// names no path or value Codex sent.
pub fn codex_gate_thread_problem(thread: &Value, cwd: &str, roots: &[String]) -> Option<&'static str> {
    if !thread.is_object() {
        return Some("the thread is not an object");
    }
    let Some(environments) = thread.get("environments").and_then(Value::as_array) else {
        return Some("the thread lists no environments");
    };
    let [only] = environments.as_slice() else {
        return Some("the thread lists other environments than the gate's");
    };
    if !only.is_object() {
        return Some("the thread's environment is not an object");
    }
    if only.get("environmentId").and_then(Value::as_str) != Some(CODEX_GATE_ENVIRONMENT) {
        return Some("the thread's environment is not the gate's");
    }
    if only.get("cwd").and_then(Value::as_str).map(|dir| resolve(&[dir])) != Some(resolve(&[cwd])) {
        return Some("the thread's environment is not in the session's directory");
    }
    let runtime = only
        .get("runtimeWorkspaceRoots")
        .and_then(Value::as_array)
        .and_then(|roots| roots.iter().map(Value::as_str).collect::<Option<Vec<&str>>>());
    let Some(runtime) = runtime else {
        return Some("the thread's environment has no readable workspace roots");
    };
    let inside = |path: &str, root: &str| {
        let (path, root) = (resolve(&[path]), resolve(&[root]));
        path == root
            || path
                .strip_prefix(&root)
                .is_some_and(|rest| root.ends_with('/') || rest.starts_with('/'))
    };
    if !runtime.iter().all(|path| roots.iter().any(|root| inside(path, root))) {
        return Some("the thread's environment has a workspace root outside the session's writable roots");
    }
    None
}

/// A `thread/environment/connected` or `disconnected` that is about the gate's environment.
pub fn is_codex_gate_environment(params: &Value) -> bool {
    params.get("environmentId").and_then(Value::as_str) == Some(CODEX_GATE_ENVIRONMENT)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    const TOKEN: &str = "TTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTT";
    #[cfg(unix)]
    const CWD: &str = "/work/space";

    fn executor() -> CodexAppServerExecutor {
        CodexAppServerExecutor {
            url: "ws://127.0.0.1:41000/".to_owned(),
            bearer_token: TOKEN.to_owned(),
            lost: None,
        }
    }

    /// Answers `environment/add` with one answer and `environment/status` with each of the rest,
    /// the last one again and again.
    struct Client {
        add: Result<Value>,
        status: RefCell<VecDeque<Result<Value>>>,
        sent: RefCell<Vec<(String, Value)>>,
    }

    fn client(add: Result<Value>, status: Vec<Result<Value>>) -> Client {
        Client {
            add,
            status: RefCell::new(status.into()),
            sent: RefCell::default(),
        }
    }

    #[async_trait(?Send)]
    impl CodexGateClient for Client {
        async fn request(&self, method: &str, params: Value) -> Result<Value> {
            self.sent.borrow_mut().push((method.to_owned(), params));
            if method == "environment/add" {
                return self.add.clone();
            }
            let mut left = self.status.borrow_mut();
            if left.len() > 1 {
                left.pop_front().unwrap()
            } else {
                left.front().cloned().expect("an answer to environment/status")
            }
        }
    }

    fn status(word: &str) -> Result<Value> {
        Ok(json!({ "status": word, "error": TOKEN }))
    }

    #[tokio::test(start_paused = true)]
    async fn adds_the_gate_with_its_token_then_waits_until_codex_reports_it_ready() {
        let c = client(
            Ok(json!({})),
            vec![status("pending"), status("disconnected"), status("ready")],
        );
        attach_codex_gate_environment(&c, &executor(), "codex", None, None)
            .await
            .unwrap();
        let sent = c.sent.borrow();
        assert_eq!(
            sent[0],
            (
                "environment/add".to_owned(),
                json!({ "environmentId": "orrery-gate", "execServerUrl": "ws://127.0.0.1:41000/", "authBearerToken": TOKEN })
            )
        );
        assert_eq!(sent.len(), 4);
        for (method, params) in &sent[1..] {
            assert_eq!(
                (method.as_str(), params),
                ("environment/status", &json!({ "environmentId": "orrery-gate" }))
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn refuses_when_the_gate_is_not_ready_in_time_naming_codexs_state_and_never_the_token() {
        let c = client(Ok(json!({})), vec![status("disconnected")]);
        let error = attach_codex_gate_environment(&c, &executor(), "codex", None, Some(100))
            .await
            .unwrap_err();
        assert!(
            error
                .message()
                .contains("not ready in time (Codex reports it disconnected)")
        );
        assert!(!format!("{error:?}").contains(TOKEN));
    }

    #[tokio::test(start_paused = true)]
    async fn refuses_without_codexs_error_text() {
        let failed = || Err(OrreryError::plain(format!("bad {TOKEN}")));
        for (add, answers, why) in [
            (failed(), vec![], "environment/add failed"),
            (Ok(json!({ "ok": true })), vec![], "shape Orrery does not know"),
            (Ok(json!([])), vec![], "shape Orrery does not know"),
            (Ok(json!({})), vec![status("running")], "state Orrery does not know"),
            (Ok(json!({})), vec![failed()], "environment/status failed"),
        ] {
            let error = attach_codex_gate_environment(&client(add, answers), &executor(), "codex", None, None)
                .await
                .unwrap_err();
            assert!(error.is(ErrorCode::NotSupported));
            assert!(error.message().contains(why), "{error}");
            assert!(!format!("{error:?}").contains(TOKEN));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_connection_and_a_stopped_session_keep_their_own_error() {
        let lost = || OrreryError::new(ErrorCode::AgentTransport, "the app-server closed");
        let c = client(Err(lost()), vec![]);
        let error = attach_codex_gate_environment(&c, &executor(), "codex", None, None).await;
        assert_eq!(error.unwrap_err().message(), "the app-server closed");
        let stop = AbortSignal::aborted_with(OrreryError::new(ErrorCode::RunState, "the session closed"));
        for c in [
            client(Err(OrreryError::plain("no")), vec![]),
            client(Ok(json!({})), vec![status("ready")]),
        ] {
            let error = attach_codex_gate_environment(&c, &executor(), "codex", Some(&stop), None).await;
            assert_eq!(error.unwrap_err().message(), "the session closed");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn refuses_an_unusable_gate_before_sending_anything() {
        let at = |url: &str, token: &str| CodexAppServerExecutor {
            url: url.to_owned(),
            bearer_token: token.to_owned(),
            lost: None,
        };
        let gone = CodexAppServerExecutor {
            lost: Some(AbortSignal::aborted_with("gone")),
            ..executor()
        };
        for executor in [
            at(&format!("ws://127.0.0.1:41000/{TOKEN}"), TOKEN),
            at("ws://127.0.0.1:41000/?a=1", TOKEN),
            at("ws://127.0.0.1:41000/#a", TOKEN),
            at("ws://a:b@127.0.0.1:41000/", TOKEN),
            at("ws://localhost:41000/", TOKEN),
            at("wss://127.0.0.1:41000/", TOKEN),
            at("not a url", TOKEN),
            at("ws://127.0.0.1:41000/", ""),
            at("ws://127.0.0.1:41000/", "abc"),
            at("ws://127.0.0.1:41000/", &format!("{TOKEN}/")),
            gone,
        ] {
            let c = client(Ok(json!({})), vec![]);
            let error = attach_codex_gate_environment(&c, &executor, "codex", None, None)
                .await
                .unwrap_err();
            assert!(error.is(ErrorCode::NotSupported));
            assert!(c.sent.borrow().is_empty());
        }
    }

    #[cfg(unix)]
    fn environment(over: Value) -> Value {
        let mut own = json!({ "environmentId": CODEX_GATE_ENVIRONMENT, "cwd": CWD, "runtimeWorkspaceRoots": [CWD] });
        for (key, value) in over.as_object().unwrap() {
            own[key] = value.clone();
        }
        own
    }

    // The gate is for Linux only, and compares paths with `/`.
    #[cfg(unix)]
    #[test]
    fn a_thread_on_anything_but_the_gate_alone_is_refused() {
        let roots = [CWD.to_owned()];
        for (thread, why) in [
            (json!([]), "is not an object"),
            (json!({ "id": "t" }), "lists no environments"),
            (json!({ "environments": [] }), "other environments"),
            (
                json!({ "environments": [environment(json!({})), environment(json!({ "environmentId": "local" }))] }),
                "other environments",
            ),
            (json!({ "environments": [7] }), "is not an object"),
            (
                json!({ "environments": [environment(json!({ "environmentId": "local" }))] }),
                "not the gate's",
            ),
            (
                json!({ "environments": [environment(json!({ "cwd": "/elsewhere" }))] }),
                "session's directory",
            ),
            (
                json!({ "environments": [environment(json!({ "runtimeWorkspaceRoots": [CWD, "/etc"] }))] }),
                "outside the session's writable roots",
            ),
            (
                json!({ "environments": [environment(json!({ "runtimeWorkspaceRoots": [format!("{CWD}2")] }))] }),
                "outside",
            ),
            (
                json!({ "environments": [environment(json!({ "runtimeWorkspaceRoots": [7] }))] }),
                "no readable",
            ),
        ] {
            let problem = codex_gate_thread_problem(&thread, CWD, &roots).unwrap();
            assert!(problem.contains(why), "{problem}");
        }
        for within in [json!({}), json!({ "runtimeWorkspaceRoots": [format!("{CWD}/a/../b")] })] {
            let thread = json!({ "environments": [environment(within)] });
            assert_eq!(codex_gate_thread_problem(&thread, CWD, &roots), None);
        }
        assert!(is_codex_gate_environment(&json!({ "environmentId": "orrery-gate" })));
        assert!(!is_codex_gate_environment(&json!({ "environmentId": "local" })));
    }
}
