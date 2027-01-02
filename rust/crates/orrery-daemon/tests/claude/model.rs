//! A local endpoint that plays the model for a real Claude Code, so the suites need no account or key.
//! From packages/cli/test/claude-model-stand-in.ts.

use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::rc::Rc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::CONTENT_TYPE;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use orrery_base::json;
use orrery_js::json::{Value, parse, stringify};
use orrery_js::regexp;
use tokio::net::TcpListener;

/// A Messages endpoint. A prompt holding `CALL:{...}` is answered with that tool call, and one holding
/// `LOOP:{...}` with that call every time; `TOKENS:<n>` reports n input tokens a call. Anything after a tool
/// result, or any other prompt, is answered with "done: " and the last tool result's text. A prompt holding
/// `SLOW` is answered only after a long wait, or never when the request goes away.
#[derive(Default)]
pub struct Model {
    /// Every request of the session itself. Claude Code's side requests (titles, summaries) carry no tools.
    pub requests: RefCell<Vec<Value>>,
    /// The one tool call for a prompt that names none itself.
    pub calls: RefCell<Option<Calls>>,
    /// The input tokens a call reports when its prompt says nothing about them; 1 when unset.
    pub tokens: Cell<Option<u64>>,
    messages: Cell<usize>,
}

/// The tool call that a prompt gets, as `{ name, input }`.
pub type Calls = Rc<dyn Fn(&str) -> Option<Value>>;

/// The prompt that has the model call this tool.
pub fn call(name: &str, input: Value) -> String {
    format!("CALL:{}", stringify(&json!({ "name": name, "input": input })))
}

/// The prompt that has the model call this tool again after every result, so the turn never ends by itself.
pub fn again_and_again(name: &str, input: Value) -> String {
    format!("LOOP:{}", stringify(&json!({ "name": name, "input": input })))
}

pub fn bash(command: &str) -> String {
    call("Bash", json!({ "command": command, "description": "m" }))
}

/// The last tool call written after `mark` in the text. Claude Code can quote a prompt back, escaped, in its
/// own text, which does not parse.
fn wanted(text: &str, mark: &str) -> Option<Value> {
    text.lines().rev().find_map(|line| {
        let (_, after) = line.split_once(mark)?;
        let end = after.rfind('}')?;
        after.starts_with('{').then(|| parse(&after[..=end]).ok()).flatten()
    })
}

/// The last message of the conversation. Claude Code can add `system` messages of its own after it (what the
/// sandbox allows now).
fn last_said(messages: &[Value]) -> Option<&Value> {
    messages.iter().rfind(|message| message["role"] != "system")
}

fn blocks(message: &Value) -> Vec<Value> {
    match &message["content"] {
        Value::String(text) => vec![json!({ "type": "text", "text": text })],
        content => content.as_array().cloned().unwrap_or_default(),
    }
}

impl Model {
    /// Serves on loopback until the test ends, and returns the URL.
    pub async fn serve(self: &Rc<Self>) -> String {
        let model = self.clone();
        serve(Rc::new(move |request| {
            let model = model.clone();
            Box::pin(async move { model.answer(request).await })
        }))
        .await
    }

    pub fn count(&self) -> usize {
        self.requests.borrow().len()
    }

    /// The requests since there were `before` of them, as text.
    pub fn since(&self, before: usize) -> String {
        stringify(&Value::from(self.requests.borrow()[before..].to_vec()))
    }

    /// The last message of each request since there were `before` of them: what the model was told.
    pub fn told(&self, before: usize) -> String {
        let last = |request: &Value| request["messages"].as_array().and_then(|all| last_said(all)).cloned();
        let told: Vec<_> = self.requests.borrow()[before..].iter().filter_map(last).collect();
        stringify(&Value::from(told))
    }

    async fn answer(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let path = request.uri().to_string();
        let body = request.into_body().collect().await.expect("a body").to_bytes();
        if !path.starts_with("/v1/messages") || path.contains("count_tokens") {
            return response("application/json", stringify(&json!({ "input_tokens": 1 })));
        }
        let body = parse(std::str::from_utf8(&body).expect("UTF-8")).expect("a request in JSON");
        let main = body["tools"].as_array().is_some_and(|tools| !tools.is_empty());
        let messages = body["messages"].as_array().expect("messages").clone();
        let told = messages
            .iter()
            .filter(|message| message["role"] == "user")
            .flat_map(blocks);
        let texts: Vec<_> = told
            .filter(|block| block["type"] == "text")
            .map(|block| block["text"].as_str().unwrap_or_default().to_owned())
            .collect();
        let text = texts.join("\n");
        let last = blocks(last_said(&messages).expect("a message"));
        let result = last.into_iter().find(|block| block["type"] == "tool_result");
        if main {
            self.requests.borrow_mut().push(body.clone());
        }
        let answered = || {
            messages
                .iter()
                .flat_map(blocks)
                .any(|block| block["type"] == "tool_result")
        };
        let first = || {
            let calls = self.calls.borrow().clone().filter(|_| !answered());
            wanted(&text, "CALL:").or_else(|| calls.and_then(|calls| calls(&text)))
        };
        let wanted = match (main, &result) {
            (false, _) => None,
            (true, None) => wanted(&text, "LOOP:").or_else(first),
            (true, Some(_)) => wanted(&text, "LOOP:"),
        };
        self.messages.set(self.messages.get() + 1);
        let slow = main && result.is_none() && regexp!(r"\bSLOW\b").test(&text);
        let answer = self.message(&body["model"], self.tokens(&text), wanted, result);
        if slow {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        response("text/event-stream", answer)
    }

    /// `TOKENS:<n>` reports that many input tokens a call, so each call has a price (#1138).
    fn tokens(&self, text: &str) -> u64 {
        let digits = text.split_once("TOKENS:").map(|(_, after)| {
            let digits = after.chars().take_while(char::is_ascii_digit);
            digits.collect::<String>()
        });
        let said = digits.and_then(|digits| digits.parse().ok());
        said.or(self.tokens.get()).unwrap_or(1)
    }

    /// One message, as the events of a stream.
    fn message(&self, model: &Value, tokens: u64, call: Option<Value>, result: Option<Value>) -> String {
        let n = self.messages.get();
        let (block, delta, stop_reason) = match call {
            Some(call) => (
                json!({ "type": "tool_use", "id": format!("toolu_{n}"), "name": call["name"], "input": {} }),
                json!({ "type": "input_json_delta", "partial_json": stringify(&call["input"]) }),
                "tool_use",
            ),
            None => {
                let said = match result.map(|result| result["content"].clone()) {
                    None => String::new(),
                    Some(Value::String(text)) => text,
                    Some(content) => stringify(&content),
                };
                let done: String = format!("done: {said}").chars().take(2_000).collect();
                (
                    json!({ "type": "text", "text": "" }),
                    json!({ "type": "text_delta", "text": done }),
                    "end_turn",
                )
            }
        };
        let message = json!({
            "id": format!("msg_{n}"),
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [],
            "stop_reason": null,
            "stop_sequence": null,
            "usage": { "input_tokens": tokens, "output_tokens": 1 },
        });
        let events = [
            json!({ "type": "message_start", "message": message }),
            json!({ "type": "content_block_start", "index": 0, "content_block": block }),
            json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason, "stop_sequence": null },
                "usage": { "output_tokens": 1 },
            }),
            json!({ "type": "message_stop" }),
        ];
        let written = events.iter().map(|event| {
            let kind = event["type"].as_str().unwrap();
            format!("event: {kind}\ndata: {}\n\n", stringify(event))
        });
        written.collect()
    }
}

type Answer = Rc<dyn Fn(Request<Incoming>) -> orrery_base::LocalBoxFuture<'static, Response<Full<Bytes>>>>;

/// Serves on loopback until the test ends, and returns the URL.
pub async fn serve(answer: Answer) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let url = format!("http://{}", listener.local_addr().expect("its address"));
    orrery_base::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let answer = answer.clone();
            orrery_base::spawn(async move {
                let answers = service_fn(|request| async { Ok::<_, Infallible>(answer(request).await) });
                let connection =
                    hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), answers);
                // The client may hang up in the middle of an answer.
                let _ = connection.await;
            });
        }
    });
    url
}

pub fn response(content_type: &str, body: String) -> Response<Full<Bytes>> {
    Response::builder()
        .header(CONTENT_TYPE, content_type)
        .body(Full::new(body.into()))
        .expect("a response")
}
