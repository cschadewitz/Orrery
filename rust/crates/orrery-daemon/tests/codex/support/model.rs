//! A scripted local stand-in for the model the real Codex talks to (an OpenAI Responses endpoint),
//! shared by the suites that run the pinned Codex (#705, #1026). No account, key or model spend is
//! involved.
//!
//! From packages/cli/test/codex-model-stand-in.ts.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::convert::Infallible;
use std::rc::Rc;

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use orrery_js::buffer::{from_base64, to_base64};
use orrery_js::json::{Value, json, parse, stringify};
use orrery_js::regexp::RegExp;
use tokio::net::TcpListener;

/// One thing the model does.
#[derive(Clone, Debug)]
pub struct Step(Value);

impl Step {
    pub fn tool(name: &str, args: Value) -> Step {
        Step(json!({ "tool": name, "args": args }))
    }

    pub fn in_namespace(mut self, namespace: &str) -> Step {
        self.0["namespace"] = namespace.into();
        self
    }

    /// For a freeform (custom) tool: its input as is.
    pub fn freeform(name: &str, input: &str) -> Step {
        Step(json!({ "tool": name, "input": input }))
    }
}

pub fn shell(cmd: &str) -> Step {
    Step::tool("exec_command", json!({ "cmd": cmd }))
}

pub fn patch(lines: &[&str]) -> Step {
    let input = [&["*** Begin Patch"], lines, &["*** End Patch", ""]].concat();
    Step::freeform("apply_patch", &input.join("\n"))
}

/// The prompt that has the model take these steps, then say that it is done.
pub fn script(steps: &[Step]) -> String {
    let steps: Vec<_> = steps.iter().map(|step| step.0.clone()).collect();
    format!("SCRIPT: {}", to_base64(stringify(&steps).as_bytes()))
}

#[derive(Clone, Copy, Debug)]
pub struct UsageLimit {
    pub used_percent: u32,
    pub window_minutes: u32,
    pub resets_at: i64,
}

/// A Responses endpoint that plays the `SCRIPT:` in the latest prompt: step k after k tool outputs
/// since that prompt, then "done". `"$SID"` in a step's arguments is the session id the previous
/// output reported.
#[derive(Default)]
pub struct ModelStandIn {
    url: RefCell<String>,
    /// Every tool Codex offered the model, by name (or type, for hosted tools).
    pub tools: RefCell<BTreeSet<String>>,
    /// Every tool output Codex sent back, as it sent it; printed when a test fails.
    pub outputs: RefCell<Vec<String>>,
    /// While set, every model request is answered as OpenAI answers a login whose usage limit is
    /// reached: 429 `usage_limit_reached` with the `x-codex-primary-*` headers (#1164).
    pub usage_limit: Cell<Option<UsageLimit>>,
    /// The body of every Responses request, as Codex sent it.
    pub requests: RefCell<Vec<String>>,
    /// The text of the model's last message once a script is played; "done" when unset (#1172).
    pub final_text: RefCell<Option<String>>,
    /// Played when the latest prompt is no script: a prompt Codex writes itself, such as its code
    /// review's (#1176). Its outputs count from the last user message.
    pub unscripted: RefCell<Option<Vec<Step>>>,
    answered: Cell<usize>,
}

/// The script a user message is, when its text starts with `SCRIPT:`.
fn script_of(item: &Value) -> Option<Vec<Value>> {
    // A subagent's task arrives as an `agent_message` from its parent, the task text in its
    // `encrypted_content` part (#1183); the stand-in plays it like a user message.
    if !from_user(item) && item["type"] != "agent_message" {
        return None;
    }
    let written = RegExp::new("^SCRIPT: ([A-Za-z0-9+/=]+)$", "").expect("a pattern");
    item["content"].as_array()?.iter().find_map(|part| {
        let text = part["text"].as_str().or_else(|| part["encrypted_content"].as_str())?;
        let found = written.exec(text.trim())?;
        let steps = String::from_utf8(from_base64(found.get(1)?)).ok()?;
        parse(&steps).ok()?.as_array().cloned()
    })
}

fn from_user(item: &Value) -> bool {
    item["type"] == "message" && item["role"] == "user"
}

type Answer = Response<Full<Bytes>>;

fn answer(status: StatusCode, content_type: &str, body: String) -> Answer {
    let mut answer = Response::new(Full::new(Bytes::from(body)));
    *answer.status_mut() = status;
    let content_type = content_type.parse().expect("a header value");
    answer.headers_mut().insert("content-type", content_type);
    answer
}

impl ModelStandIn {
    /// The model that each request asked for.
    #[cfg(unix)]
    pub fn models(&self) -> Vec<String> {
        let model = |body: &String| {
            parse(body).expect("a request")["model"]
                .as_str()
                .expect("a model")
                .to_owned()
        };
        self.requests.borrow().iter().map(model).collect()
    }

    /// Serve it until the test's runtime ends.
    pub async fn start() -> Rc<ModelStandIn> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a port");
        let model = Rc::new(ModelStandIn::default());
        let address = listener.local_addr().expect("its address");
        *model.url.borrow_mut() = format!("http://{address}/v1");
        let served = model.clone();
        orrery_base::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let model = served.clone();
                orrery_base::spawn(async move {
                    let service = service_fn(move |request| {
                        let model = model.clone();
                        async move { Ok::<_, Infallible>(model.respond(request).await) }
                    });
                    // A connection that Codex drops says nothing about the test.
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        model
    }

    pub fn url(&self) -> String {
        self.url.borrow().clone()
    }

    async fn respond(&self, request: Request<Incoming>) -> Answer {
        let responses = request.uri().path().contains("/responses");
        let body = request.into_body().collect().await.expect("a body").to_bytes();
        if !responses {
            let empty = json!({ "object": "list", "data": [] });
            return answer(StatusCode::OK, "application/json", stringify(&empty));
        }
        let body = String::from_utf8(body.to_vec()).expect("text");
        self.requests.borrow_mut().push(body.clone());
        if let Some(limit) = self.usage_limit.get() {
            return limited(limit);
        }
        let (id, item) = self.play(&parse(&body).expect("a request"));
        let usage = json!({
            "input_tokens": 1,
            "output_tokens": 1,
            "total_tokens": 2,
            "input_tokens_details": { "cached_tokens": 0 },
            "output_tokens_details": { "reasoning_tokens": 0 },
        });
        let events = [
            json!({ "type": "response.created", "response": { "id": id } }),
            json!({ "type": "response.output_item.done", "item": item }),
            json!({ "type": "response.completed", "response": { "id": id, "usage": usage } }),
        ];
        let written = events.map(|event| {
            let name = event["type"].as_str().expect("a type").to_owned();
            format!("event: {name}\ndata: {}\n\n", stringify(&event))
        });
        answer(StatusCode::OK, "text/event-stream", written.concat())
    }

    /// What the model says next: the response's id and its one item.
    fn play(&self, request: &Value) -> (String, Value) {
        let none = Vec::new();
        let offered = request["tools"].as_array().unwrap_or(&none);
        for tool in offered {
            let name = tool["name"].as_str().or_else(|| tool["type"].as_str());
            self.tools.borrow_mut().insert(name.expect("a tool").to_owned());
        }
        let input = request["input"].as_array().unwrap_or(&none);
        // The prompt being played is the last user message that is a script, and the outputs that
        // count are the ones since it. A message that only quotes a script is not one: Codex asks a
        // second model for a conversation title and quotes the first prompt to it.
        let scripted = input.iter().enumerate().rev();
        let played = scripted.clone().find_map(|(at, item)| Some((script_of(item)?, at + 1)));
        let (steps, from) = played.unwrap_or_else(|| match &*self.unscripted.borrow() {
            Some(steps) => {
                let last_user = input.iter().rposition(from_user);
                (
                    steps.iter().map(|step| step.0.clone()).collect(),
                    last_user.map_or(0, |at| at + 1),
                )
            }
            None => (Vec::new(), input.len()),
        });
        let is_output =
            |item: &&Value| item["type"] == "function_call_output" || item["type"] == "custom_tool_call_output";
        let outputs: Vec<_> = input[from..].iter().filter(is_output).collect();
        let last = match outputs.last() {
            Some(last) => last.get("output").map_or_else(|| "\"\"".to_owned(), stringify),
            None => String::new(),
        };
        if !outputs.is_empty() {
            self.outputs.borrow_mut().push(last.chars().take(2000).collect());
        }
        let reported = RegExp::new(r"session ID (\d+)", "").expect("a pattern").exec(&last);
        let sid = reported.as_ref().and_then(|found| found.get(1)).unwrap_or("0");
        let n = self.answered.get() + 1;
        self.answered.set(n);
        let call_id = format!("call_{n}");
        let item = match steps.get(outputs.len()) {
            Some(step) => {
                let named = |tool: &&Value| tool["name"] == step["tool"];
                let custom = offered.iter().find(named).is_some_and(|tool| tool["type"] == "custom");
                let mut item = if custom {
                    json!({ "type": "custom_tool_call", "id": format!("ctc_{n}"), "call_id": call_id, "name": step["tool"], "input": step["input"].as_str().unwrap_or("") })
                } else {
                    let args = step.get("args").map_or_else(|| "{}".to_owned(), stringify);
                    json!({ "type": "function_call", "id": format!("fc_{n}"), "call_id": call_id, "name": step["tool"], "arguments": args.replace("\"$SID\"", sid) })
                };
                if let Some(namespace) = step.get("namespace").filter(|_| !custom) {
                    item["namespace"] = namespace.clone();
                }
                item
            }
            None => {
                let text = self.final_text.borrow().clone().unwrap_or_else(|| "done".to_owned());
                json!({ "type": "message", "id": format!("msg_{n}"), "role": "assistant", "content": [{ "type": "output_text", "text": text }] })
            }
        };
        (format!("resp_{n}"), item)
    }
}

fn limited(limit: UsageLimit) -> Answer {
    let error = json!({
        "error": {
            "type": "usage_limit_reached",
            "message": "The usage limit has been reached",
            "resets_at": limit.resets_at,
            "limit_window_minutes": limit.window_minutes,
        },
    });
    let mut limited = answer(StatusCode::TOO_MANY_REQUESTS, "application/json", stringify(&error));
    for (name, value) in [
        ("x-codex-primary-used-percent", limit.used_percent.to_string()),
        ("x-codex-primary-window-minutes", limit.window_minutes.to_string()),
        ("x-codex-primary-reset-at", limit.resets_at.to_string()),
    ] {
        limited
            .headers_mut()
            .insert(name, value.parse().expect("a header value"));
    }
    limited
}
