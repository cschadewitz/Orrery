//! From packages/integrations/test/mcp-session-toolset-1855.test.ts, and whole sessions compared with
//! what the TypeScript server writes (rust/vectors/mcp/session_toolset.rec.mjs).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, JsonObject, OrreryError, Result, json};
use orrery_fetch::{Redirect, Request, Response};
use orrery_mcp::session_toolset::{
    DaemonSessionBackend, SessionTokenSource, SessionToolsBackend, serve_session_toolset_stdio,
};
use orrery_protocol::{SessionToolCallResult, SessionToolDefinition, SessionToolsetName};
use orrery_testkit::settle;
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream, duplex};
use tokio::task::JoinHandle;

fn tool(definition: Json) -> SessionToolDefinition {
    orrery_js::json::from_value(definition).unwrap()
}

fn said(text: &str, is_error: bool) -> Result<SessionToolCallResult> {
    Ok(SessionToolCallResult {
        text: text.to_owned(),
        is_error,
    })
}

fn transport(message: &str, code: &str) -> OrreryError {
    let details = JsonObject::from_iter([("code".to_owned(), code.into())]);
    OrreryError::new("AGENT_TRANSPORT", message).with_details(details)
}

/// The recorder's daemon: what it answers a call of a tool, by the tool's name.
#[derive(Default)]
struct Scripted {
    list: Option<String>,
    calls: RefCell<Vec<Json>>,
    nonces: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl SessionToolsBackend for Scripted {
    async fn list(&self, _signal: AbortSignal) -> Result<Vec<SessionToolDefinition>> {
        self.calls.borrow_mut().push("list".into());
        match self.list.as_deref() {
            Some("fails") => return Err(OrreryError::new("AGENT_TRANSPORT", "the daemon is unavailable")),
            Some(_) => return Err(OrreryError::plain("plain words")),
            None => {}
        }
        Ok(vec![
            tool(json!({
                "name": "inbox_read",
                "description": "Read “your” inbox.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "limit": { "type": "integer", "minimum": 1 } },
                    "additionalProperties": false,
                },
            })),
            tool(json!({
                "name": "peer_send",
                "description": "Send.",
                "inputSchema": { "$schema": "x", "required": ["to"], "type": "object" },
            })),
        ])
    }

    async fn call(
        &self,
        tool: &str,
        call_id: &str,
        args: JsonObject,
        signal: AbortSignal,
    ) -> Result<SessionToolCallResult> {
        let (nonce, rest) = call_id.split_at(36);
        let known = {
            let mut nonces = self.nonces.borrow_mut();
            nonces.iter().position(|known| known == nonce).unwrap_or_else(|| {
                nonces.push(nonce.to_owned());
                nonces.len() - 1
            })
        };
        let index = self.calls.borrow().len();
        self.calls
            .borrow_mut()
            .push(json!({ "tool": tool, "callId": format!("{known}{rest}"), "args": args }));
        let aborted = async || {
            signal.wait().await;
            self.calls.borrow_mut()[index]["aborted"] = true.into();
        };
        // The recorder's answers come a moment later too.
        tokio::task::yield_now().await;
        match tool {
            "inbox_read" => said(r#"{"messages":[]}"#, false),
            "refused" => said("no", true),
            "not_error" => said("", false),
            "lost" => Err(OrreryError::plain("connection reset")),
            "ended" => Err(transport("this session's access has ended", "AUTH_INVALID")),
            "other" => Err(transport("the daemon refused the call", "AUTH_FORBIDDEN")),
            "waits" => {
                aborted().await;
                Err(OrreryError::plain("aborted"))
            }
            "late" => {
                aborted().await;
                said("late", false)
            }
            other => panic!("a call of {other}"),
        }
    }
}

/// A client at the other end of the server's input and output.
struct Client {
    input: Option<DuplexStream>,
    output: DuplexStream,
    errors: Rc<Cell<usize>>,
    served: JoinHandle<()>,
}

impl Client {
    fn start(backend: Rc<dyn SessionToolsBackend>) -> Client {
        let (input, server_input) = duplex(1024 * 1024);
        let (output, server_output) = duplex(1024 * 1024);
        let errors = Rc::new(Cell::new(0));
        let counted = errors.clone();
        let served = orrery_base::spawn(async move {
            let on_error = move || counted.set(counted.get() + 1);
            serve_session_toolset_stdio(
                SessionToolsetName::Peers,
                backend,
                server_input,
                server_output,
                on_error,
            )
            .await;
        });
        Client {
            input: Some(input),
            output,
            errors,
            served,
        }
    }

    async fn write(&mut self, text: &str) {
        let input = self.input.as_mut().unwrap();
        input.write_all(text.as_bytes()).await.unwrap();
        settle().await;
    }

    /// What the server has written since the last time.
    async fn written(&mut self) -> String {
        settle().await;
        let mut written = Vec::new();
        let mut chunk = vec![0; 64 * 1024];
        while let Ok(read) = tokio::time::timeout(std::time::Duration::ZERO, self.output.read(&mut chunk)).await {
            let read = read.unwrap();
            if read == 0 {
                break;
            }
            written.extend_from_slice(&chunk[..read]);
        }
        String::from_utf8(written).unwrap()
    }

    async fn ask(&mut self, id: i64, method: &str, params: Json) -> Json {
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.write(&format!("{request}\n")).await;
        let mut written = self.written().await;
        for _ in 0..200 {
            if !written.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            written = self.written().await;
        }
        let answer: Json = orrery_js::json::parse(written.trim_end()).unwrap();
        assert_eq!(answer["id"], id);
        answer
    }

    /// The handshake of the older revisions.
    async fn connect(backend: Rc<dyn SessionToolsBackend>) -> Client {
        let mut client = Client::start(backend);
        let client_info = json!({ "name": "agent", "version": "1" });
        let params = json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": client_info });
        client.ask(0, "initialize", params).await;
        client
            .write("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await;
        client
    }
}

#[test]
fn a_session_goes_as_in_typescript() {
    orrery_vectors::load("mcp/session_toolset.play").check(|case| {
        let input: Json = case.input();
        orrery_testkit::local(async {
            let backend = Rc::new(Scripted {
                list: input["list"].as_str().map(str::to_owned),
                ..Scripted::default()
            });
            let mut client = Client::start(backend.clone());
            let mut seen = Vec::new();
            for step in input["steps"].as_array().unwrap() {
                let before = client.errors.get();
                match step.as_str() {
                    Some("end") => client.input = None,
                    Some(text) => client.write(text).await,
                    None => client.write(&format!("{}\n", orrery_js::json::stringify(step))).await,
                }
                let written = client.written().await;
                seen.push(json!({ "written": written, "errors": client.errors.get() - before }));
            }
            client.input = None;
            client.served.await.unwrap();
            let calls = backend.calls.take();
            Answer::json(&json!({ "seen": seen, "calls": calls }))
        })
    });
}

mod the_session_toolset_stdio_server {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn takes_the_token_once_and_out_of_the_environment() {
        let mut environment = std::collections::BTreeMap::from([
            ("ORRERY_SESSION_TOKEN".to_owned(), "orsess1.stk_x.y".to_owned()),
            ("OTHER".to_owned(), "1".to_owned()),
        ]);
        let mut take = || SessionTokenSource::take(|name| environment.remove(name)).read();
        assert_eq!(take().unwrap(), "orsess1.stk_x.y");
        let error = take().unwrap_err();
        assert!(error.message().contains("session token is required"));
        assert_eq!(environment.into_keys().collect::<Vec<_>>(), ["OTHER"]);
    }

    #[cfg(unix)]
    #[test]
    fn reads_the_token_from_an_inherited_descriptor() {
        use std::io::Write as _;
        use std::os::fd::AsRawFd as _;

        let named = |descriptor: &str| {
            SessionTokenSource::take(|name| (name == "ORRERY_SESSION_TOKEN_FD").then(|| descriptor.to_owned())).read()
        };
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b" orsess1.stk_x.y\n").unwrap();
        drop(writer);
        assert_eq!(named(&reader.as_raw_fd().to_string()).unwrap(), "orsess1.stk_x.y");
        // What Node hands a program as a pipe is a socket.
        let (reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
        writer.write_all(b"orsess1.stk_x.z\n").unwrap();
        drop(writer);
        assert_eq!(named(&reader.as_raw_fd().to_string()).unwrap(), "orsess1.stk_x.z");
        for descriptor in ["", "0", "2", "3.5", "-4", "x", "Infinity"] {
            let error = named(descriptor).unwrap_err();
            assert_eq!(error.message(), "invalid session token descriptor", "{descriptor}");
        }
    }

    #[test]
    fn reaches_only_a_loopback_daemon_over_http() {
        let made = |endpoint: &str| DaemonSessionBackend::new(endpoint, SessionToolsetName::Peers, "t").map(drop);
        for endpoint in [
            "https://daemon.example:6722",
            "http://10.0.0.2:6722",
            "http://user:pw@127.0.0.1:1",
            "http://127.0.0.1:1/?a=1",
            "http://127.0.0.1:1/#a",
            "http://127.0.0.1.example:1",
        ] {
            let error = made(endpoint).unwrap_err();
            assert!(error.message().contains("loopback"), "{endpoint}");
        }
        assert_eq!(made("not a url").unwrap_err().message(), "invalid daemon endpoint");
        for endpoint in [
            "http://127.0.0.1:6722",
            "http://localhost:1/other",
            "http://[::1]:6722/",
        ] {
            made(endpoint).unwrap();
        }
    }

    #[tokio::test(flavor = "local")]
    async fn answers_a_daemon_it_cannot_reach_as_a_tool_error_that_says_the_effect_is_unknown() {
        let mut client = Client::connect(Rc::new(Scripted::default())).await;
        let listed = client.ask(1, "tools/list", json!({})).await;
        assert_eq!(listed["result"]["tools"][0]["name"], "inbox_read");
        let result = client
            .ask(2, "tools/call", json!({ "name": "lost", "arguments": {} }))
            .await;
        assert_eq!(result["result"]["isError"], true);
        let text = result["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("may or may not have taken effect"));
    }
}

/// What the daemon's endpoint is asked, and what its answers become.
mod the_daemons_session_endpoint {
    use super::*;
    use pretty_assertions::assert_eq;

    /// A backend whose daemon answers with a status and a body made from the request's id.
    fn backend(
        status: u16,
        body: impl Fn(&Json) -> String + 'static,
    ) -> (DaemonSessionBackend, Rc<RefCell<Vec<Json>>>) {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let seen = asked.clone();
        let fetch = async move |request: Request| {
            let sent = orrery_js::json::parse(std::str::from_utf8(request.body.as_ref().unwrap()).unwrap()).unwrap();
            assert_eq!((request.method.as_str(), request.redirect), ("POST", Redirect::Error));
            seen.borrow_mut().push(json!({
                "url": request.url.as_str(),
                "authorization": request.headers.get("authorization"),
                "type": request.headers.get("content-type"),
                "method": sent["method"],
                "params": sent["params"],
            }));
            Ok(Response::new(
                status,
                [("content-type", "application/json")],
                body(&sent["id"]),
            ))
        };
        let backend =
            DaemonSessionBackend::new("http://127.0.0.1:6722/x", SessionToolsetName::Peers, "secret").unwrap();
        (backend.with_fetch(Rc::new(fetch)), asked)
    }

    async fn call(backend: &DaemonSessionBackend) -> Result<SessionToolCallResult> {
        let args = JsonObject::from_iter([("limit".to_owned(), 1.into())]);
        backend.call("inbox_read", "n:1", args, AbortSignal::never()).await
    }

    #[tokio::test(flavor = "local")]
    async fn is_asked_with_the_token_alone() {
        let (backend, asked) = backend(200, |id| {
            json!({ "kind": "response", "id": id, "ok": true, "result": { "text": "x", "isError": false } }).to_string()
        });
        assert_eq!(call(&backend).await.unwrap(), said("x", false).unwrap());
        assert_eq!(
            asked.take(),
            [json!({
                "url": "http://127.0.0.1:6722/session-rpc",
                "authorization": "Bearer secret",
                "type": "application/json",
                "method": "peers.tool.call",
                "params": { "tool": "inbox_read", "callId": "n:1", "arguments": { "limit": 1 } },
            })]
        );
    }

    #[tokio::test(flavor = "local")]
    async fn gives_nothing_of_a_refusal_but_its_code() {
        let refusal = |status, body: fn(&Json) -> String| async move {
            let error = call(&backend(status, body).0).await.unwrap_err();
            let code = error.detail("code").cloned().unwrap_or_default();
            format!("{} {} {code}", error.code().as_str(), error.message())
        };
        let refused = |id: &Json| {
            json!({ "kind": "response", "id": id, "ok": false, "error": { "code": "AUTH_FORBIDDEN", "message": "why" } })
                .to_string()
        };
        assert_eq!(
            refusal(403, refused).await,
            r#"AGENT_TRANSPORT the daemon refused the call "AUTH_FORBIDDEN""#
        );
        assert_eq!(
            refusal(401, refused).await,
            r#"AGENT_TRANSPORT this session's access has ended "AUTH_INVALID""#
        );
        assert_eq!(
            refusal(200, |_| "x".repeat(1_000_001)).await,
            "AGENT_PROTOCOL oversized daemon answer null"
        );
        let other_id = |_: &Json| json!({ "kind": "response", "id": "other", "ok": true, "result": {} }).to_string();
        for answer in [other_id, |_: &Json| "not json".to_owned(), |_: &Json| "{}".to_owned()] {
            assert_eq!(refusal(200, answer).await, "AGENT_PROTOCOL invalid daemon answer null");
        }
        let no_result = |id: &Json| json!({ "kind": "response", "id": id, "ok": true, "result": {} }).to_string();
        assert_eq!(
            refusal(200, no_result).await,
            "AGENT_PROTOCOL invalid tool result from the daemon null"
        );
    }

    #[tokio::test(flavor = "local")]
    async fn is_unavailable_when_nothing_answers() {
        let backend = DaemonSessionBackend::new("http://127.0.0.1:1", SessionToolsetName::Peers, "secret").unwrap();
        let error = call(&backend).await.unwrap_err();
        assert_eq!(error.message(), "the daemon is unavailable");
    }
}
