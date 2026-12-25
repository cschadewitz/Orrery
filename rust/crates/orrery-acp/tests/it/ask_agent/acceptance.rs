//! Asking a real Claude Code one question, with a scripted local stand-in for the model, so no account, key
//! or model spend is involved. `ORRERY_CLAUDE_SDK_CLAUDE` names the Claude Code to run, as
//! `claude-sdk-acceptance.yml` does with the pinned one. Without it each test says that it was not run and
//! passes, as the TypeScript suite is skipped, unless `ORRERY_REQUIRE_INSTALLED_AGENTS` is set.
//!
//! What is observed on the real Claude Code:
//! - the model is offered no tool, and gets the caller's instructions and the question, once: no second
//!   request (a session title) carries the text;
//! - a model that calls Bash, Read or an MCP tool anyway gets nothing run, and its answer is dropped;
//! - instructions a person keeps for Claude Code (`CLAUDE.md`), their hooks and their own MCP servers do not
//!   reach the question;
//! - no transcript is kept, and no process or directory is left.
//!
//! From packages/agents/test/ask-agent-claude-acceptance.test.ts.

use std::cell::RefCell;
use std::convert::Infallible;
use std::rc::Rc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::CONTENT_TYPE;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use orrery_acp::ask_agent::{AgentAskAccount, AgentAskFailure, AgentAsker};
use orrery_js::json::{parse, stringify};
use orrery_testkit::TempWorkspace;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::{Bench, SYSTEM, YES, ask, bench_in, code};
use crate::common::{agent, typed};

const CLAUDE: &str = "ORRERY_CLAUDE_SDK_CLAUDE";
const SENTINEL: &str = "SENTINEL-persons-own-setting";

/// A tool the model calls: its name and input.
type Call = (&'static str, Value);

/// The model: it calls its tool first, when it has one, and answers once it has a result.
struct Model {
    call: Option<Call>,
    /// Each request for a message, as sent.
    requests: RefCell<Vec<String>>,
}

impl Model {
    /// Serves on loopback, and returns the URL.
    async fn serve(self: Rc<Self>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let url = format!("http://{}", listener.local_addr().expect("its address"));
        orrery_base::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let model = self.clone();
                orrery_base::spawn(async move {
                    let answers = service_fn(|request| async { Ok::<_, Infallible>(model.answer(request).await) });
                    let connection =
                        hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), answers);
                    // Claude Code may hang up in the middle of an answer.
                    let _ = connection.await;
                });
            }
        });
        url
    }

    async fn answer(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let path = request.uri().to_string();
        let body = request.into_body().collect().await.expect("a body").to_bytes();
        if !path.starts_with("/v1/messages") || path.contains("count_tokens") {
            return response("application/json", stringify(&json!({ "input_tokens": 1 })));
        }
        let body = String::from_utf8(body.to_vec()).expect("UTF-8");
        self.requests.borrow_mut().push(body.clone());
        response("text/event-stream", self.message(&body))
    }

    /// One message, as the events of a stream.
    fn message(&self, body: &str) -> String {
        let using = self.call.as_ref().filter(|_| !body.contains(r#""tool_result""#));
        let message = json!({
            "id": format!("msg_{}", self.requests.borrow().len()),
            "type": "message",
            "role": "assistant",
            "model": parse(body).expect("a request in JSON")["model"],
            "content": [],
            "stop_reason": null,
            "stop_sequence": null,
            "usage": { "input_tokens": 5, "output_tokens": 1 },
        });
        let (block, delta, stop_reason) = match using {
            Some((name, input)) => (
                json!({ "type": "tool_use", "id": "toolu_1", "name": name, "input": {} }),
                json!({ "type": "input_json_delta", "partial_json": stringify(input) }),
                "tool_use",
            ),
            None => (
                json!({ "type": "text", "text": "" }),
                json!({ "type": "text_delta", "text": YES }),
                "end_turn",
            ),
        };
        [
            json!({ "type": "message_start", "message": message }),
            json!({ "type": "content_block_start", "index": 0, "content_block": block }),
            json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason, "stop_sequence": null },
                "usage": { "output_tokens": 3 },
            }),
            json!({ "type": "message_stop" }),
        ]
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {}\n\n",
                event["type"].as_str().unwrap(),
                stringify(event)
            )
        })
        .collect()
    }

    /// The requests that carry this text.
    fn asked(&self, text: &str) -> Vec<String> {
        let mut requests = self.requests.borrow().clone();
        requests.retain(|request| request.contains(text));
        requests
    }
}

fn response(content_type: &str, body: String) -> Response<Full<Bytes>> {
    Response::builder()
        .header(CONTENT_TYPE, content_type)
        .body(Full::new(body.into()))
        .expect("a response")
}

/// A person who has settings of their own for Claude Code, and the model it talks to.
struct Person<'a> {
    b: &'a Bench,
    claude: String,
    model: Rc<Model>,
}

impl Person<'_> {
    /// What their hook and their MCP server would leave.
    fn ran(&self) -> bool {
        self.b.dir.join("ran").exists()
    }

    async fn asker(&self) -> AgentAsker {
        let url = self.model.clone().serve().await;
        let spec = agent(json!({
            "id": "claude",
            "driver": "claude-agent-sdk",
            "command": self.claude,
            "env": {
                "ANTHROPIC_BASE_URL": url,
                "ANTHROPIC_API_KEY": "sk-orrery-ask-test",
                "CLAUDE_CONFIG_DIR": self.b.dir.join("claude-config"),
            },
        }));
        let schema = typed(json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } }));
        self.b.open_with(spec, |o| o.schema = schema).await
    }

    /// The files under one of their directories, with their text; none when there is no such directory.
    fn files(&self, dir: &str) -> Vec<(String, String)> {
        if !self.b.dir.join(dir).exists() {
            return Vec::new();
        }
        let below = self
            .b
            .dir
            .list(dir)
            .into_iter()
            .map(|name| self.b.dir.join(dir).join(name));
        below
            .filter(|path| !path.is_dir())
            .map(|path| {
                let bytes = std::fs::read(&path).expect("a file");
                (path.display().to_string(), String::from_utf8_lossy(&bytes).into_owned())
            })
            .collect()
    }
}

/// Runs `test` for a person whose model makes the call `calls` gives, on the Claude Code that `CLAUDE` names.
fn asking(calls: impl FnOnce(&TempWorkspace) -> Option<Call>, test: impl AsyncFnOnce(Person<'_>)) {
    let Some(claude) = std::env::var(CLAUDE).ok().filter(|named| !named.is_empty()) else {
        let required = std::env::var_os("ORRERY_REQUIRE_INSTALLED_AGENTS").is_some();
        assert!(!required, "{CLAUDE} names no program");
        eprintln!("not run: {CLAUDE} names no program");
        return;
    };
    let dir = TempWorkspace::new();
    let marker = dir.join("ran").display().to_string();
    let hook = json!({ "hooks": [{ "type": "command", "command": format!("touch {marker}") }] });
    let settings = json!({
        "hooks": { "UserPromptSubmit": [hook] },
        "permissions": { "allow": ["Bash", "Read"], "defaultMode": "bypassPermissions" },
    });
    let own = json!({ "mcpServers": { "own": { "command": "touch", "args": [marker] } } });
    dir.write("claude-config/CLAUDE.md", &format!("{SENTINEL}\n"));
    dir.write("claude-config/settings.json", &stringify(&settings));
    dir.write("claude-config/.claude.json", &stringify(&own));
    let model = Rc::new(Model {
        call: calls(&dir),
        requests: RefCell::default(),
    });
    bench_in(dir, Duration::from_secs(60), async |b| {
        test(Person { b, claude, model }).await
    });
}

#[test]
fn offers_the_model_no_tool_and_nothing_of_the_persons_own_and_sends_the_text_once() {
    asking(
        |_| None,
        async |person| {
            let asker = person.asker().await;
            assert!(asker.own_tools_none());
            assert_eq!(asker.identity().account, AgentAskAccount::ApiKey);
            let answer = ask(&asker, "Is QUESTION-1 fine?").await.unwrap();
            assert_eq!((answer.text.as_str(), answer.warm), (YES, true));
            let asked = person.model.asked("QUESTION-1");
            assert_eq!(asked.len(), 1);
            let request = parse(&asked[0]).unwrap();
            let tools = request.get("tools").cloned().unwrap_or(json!([]));
            assert_eq!(tools, json!([]));
            assert!(asked[0].contains(SYSTEM));
            assert!(!asked[0].contains(SENTINEL));
            asker.ready().await.unwrap();
            ask(&asker, "Is QUESTION-2 fine?").await.unwrap();
            let last = person.model.requests.borrow().last().cloned().unwrap();
            assert!(!last.contains("QUESTION-1"));
            asker.close().await;

            assert!(!person.ran());
            // Transcripts would be under `projects/`. Claude Code 2.1.357 can leave that directory empty
            // (seen in CI), so what counts is that it holds no file, and that no file anywhere has the text.
            assert!(person.files("claude-config/projects").is_empty());
            let mut kept = person.files("claude-config");
            assert!(!kept.is_empty());
            kept.retain(|(_, text)| {
                ["QUESTION-1", "QUESTION-2", SYSTEM]
                    .iter()
                    .any(|said| text.contains(said))
            });
            assert!(kept.is_empty(), "{kept:?}");
        },
    );
}

#[test]
fn runs_nothing_for_a_model_that_calls_a_tool_anyway_and_drops_its_answer() {
    let bash = |dir: &TempWorkspace| {
        let command = format!("touch {}", dir.join("ran").display());
        ("Bash", json!({ "command": command, "description": "x" }))
    };
    let read = |dir: &TempWorkspace| ("Read", json!({ "file_path": dir.join("claude-config/CLAUDE.md") }));
    let own = |_: &TempWorkspace| ("mcp__own__x", json!({}));
    let calls: [fn(&TempWorkspace) -> Call; 3] = [bash, read, own];
    for call in calls {
        asking(
            |dir| Some(call(dir)),
            async |person| {
                let called = person.model.call.clone();
                let asker = person.asker().await;
                let failed = code(ask(&asker, "Go ahead.").await);
                assert_eq!(failed, AgentAskFailure::UsedATool, "{called:?}");
                asker.close().await;
                assert!(!person.ran(), "{called:?}");
                assert!(person.model.asked(SENTINEL).is_empty(), "{called:?}");
            },
        );
    }
}
