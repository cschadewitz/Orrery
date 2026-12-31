//! What the suites against installed agents share: a scripted model in place of the provider's, so
//! that no account, key or paid request is involved, and a session that remembers what it was asked.
//!
//! The model speaks the OpenAI chat API on loopback. A real agent runs real tools on its say-so.

use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::rc::Rc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::CONTENT_TYPE;
use hyper::service::service_fn;
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use orrery_acp::open_acp_session;
use orrery_acp::providers::{ProviderGuard, with_guards};
use orrery_base::{LocalBoxFuture, Result, Subscription};
use orrery_contracts::acp::{PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::{
    AgentSession, OpenSession, OpenSessionOptions, PermissionInvocation, PromptOptions, SessionUpdateEvent,
};
use orrery_testkit::local;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::{Instant, sleep, timeout};

use crate::common::json_of;

/// Runs `test` with the program that `variable` names. Without one there is nothing to run, unless
/// `ORRERY_REQUIRE_INSTALLED_AGENTS` says that a missing one is a failure.
pub fn installed(variable: &str, test: impl AsyncFnOnce(String)) {
    let Some(program) = std::env::var(variable).ok().filter(|named| !named.is_empty()) else {
        let required = std::env::var_os("ORRERY_REQUIRE_INSTALLED_AGENTS").is_some();
        assert!(!required, "{variable} names no program");
        eprintln!("not run: {variable} names no program");
        return;
    };
    local(async {
        timeout(Duration::from_secs(180), test(program))
            .await
            .expect("the test to end within three minutes");
    });
}

/// Waits until `ready` holds, for as long as a real agent may take.
#[track_caller]
pub fn reached(ready: impl Fn() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ready() {
            assert!(
                Instant::now() < deadline,
                "still not so after thirty seconds, at {caller}"
            );
            sleep(Duration::from_millis(50)).await;
        }
    }
}

/// What the model does with one request.
#[derive(Clone, Debug)]
pub enum Reply {
    /// Calls these tools: their names and arguments.
    Tools(Vec<(String, Value)>),
    Text(String),
    /// Fails with this HTTP status and message.
    Refusal(u16, String),
    /// Never answers.
    Silence,
}

impl Reply {
    pub fn text(text: &str) -> Self {
        Reply::Text(text.to_owned())
    }
}

type Script = Box<dyn Fn(&Value) -> Reply>;

struct Served {
    script: Script,
    requests: RefCell<Vec<Value>>,
    visits: RefCell<Vec<String>>,
    next_call: Cell<u32>,
}

/// A model that is played by `script`, which gets each request for a completion.
pub struct StandIn {
    /// `http://127.0.0.1:<port>`.
    pub url: String,
    served: Rc<Served>,
}

/// Answers requests on loopback until the test ends: `http://127.0.0.1:<port>`.
pub async fn serve<A>(answers: impl Fn(Request<Incoming>) -> A + 'static) -> String
where
    A: Future<Output = Response<Full<Bytes>>> + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let url = format!("http://{}", listener.local_addr().expect("its address"));
    let answers = Rc::new(answers);
    drop(orrery_base::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let answers = answers.clone();
            drop(orrery_base::spawn(async move {
                let answers = service_fn(move |request| {
                    let answer = answers(request);
                    async move { Ok::<_, Infallible>(answer.await) }
                });
                let connection =
                    hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), answers);
                // An agent that is cancelled hangs up in the middle of an answer.
                drop(connection.await);
            }));
        }
    }));
    url
}

/// What was sent as JSON, or `null` for nothing.
pub async fn body_of(request: Request<Incoming>) -> Value {
    let body = request.into_body().collect().await.expect("a body").to_bytes();
    if body.is_empty() {
        return Value::Null;
    }
    orrery_js::json::parse(std::str::from_utf8(&body).expect("UTF-8")).expect("JSON")
}

impl StandIn {
    pub async fn start(script: impl Fn(&Value) -> Reply + 'static) -> Self {
        let served = Rc::new(Served {
            script: Box::new(script),
            requests: RefCell::default(),
            visits: RefCell::default(),
            next_call: Cell::new(1),
        });
        let model = served.clone();
        let url = serve(move |request| {
            let model = model.clone();
            async move { model.serve(request).await }
        });
        StandIn { url: url.await, served }
    }

    /// The requests for a completion so far.
    pub fn requests(&self) -> Vec<Value> {
        self.served.requests.borrow().clone()
    }

    /// How often anything asked for this path.
    pub fn visits(&self, path: &str) -> usize {
        let visits = self.served.visits.borrow();
        visits.iter().filter(|visited| *visited == path).count()
    }
}

impl Served {
    async fn serve(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let path = request.uri().path().to_owned();
        self.visits.borrow_mut().push(path.clone());
        if request.method() == Method::GET && path.ends_with("/models") {
            let models = json!([{ "id": "stand-in", "object": "model", "owned_by": "orrery" }]);
            return answer(
                200,
                "application/json",
                json!({ "object": "list", "data": models }).to_string(),
            );
        }
        if request.method() != Method::POST || !path.ends_with("/chat/completions") {
            return answer(404, "text/plain", String::new());
        }
        let asked = body_of(request).await;
        let reply = (self.script)(&asked);
        self.requests.borrow_mut().push(asked.clone());
        match reply {
            Reply::Silence => std::future::pending().await,
            Reply::Refusal(status, message) => {
                let error = json!({ "message": message, "type": "invalid_request_error", "code": status });
                answer(status, "application/json", json!({ "error": error }).to_string())
            }
            Reply::Text(text) => self.complete(&asked, json!({ "role": "assistant", "content": text }), "stop"),
            Reply::Tools(calls) => {
                let calls: Vec<Value> = calls.into_iter().map(|call| self.tool_call(call)).collect();
                let message = json!({ "role": "assistant", "content": null, "tool_calls": calls });
                self.complete(&asked, message, "tool_calls")
            }
        }
    }

    fn tool_call(&self, (name, arguments): (String, Value)) -> Value {
        let id = self.next_call.replace(self.next_call.get() + 1);
        json!({
            "id": format!("call_{id}"),
            "type": "function",
            "function": { "name": name, "arguments": arguments.to_string() },
        })
    }

    /// The model's message, in one piece or as the events of a stream.
    fn complete(&self, asked: &Value, mut message: Value, finish: &str) -> Response<Full<Bytes>> {
        let completion = |object: &str, choices: Value, usage: bool| {
            let mut completion = json!({
                "id": "chatcmpl-stand-in",
                "object": object,
                "created": 1,
                "model": asked["model"],
                "choices": choices,
            });
            if usage {
                completion["usage"] = json!({ "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 });
            }
            completion.to_string()
        };
        if asked["stream"] != true {
            let choices = json!([{ "index": 0, "message": message, "finish_reason": finish }]);
            return answer(200, "application/json", completion("chat.completion", choices, true));
        }
        for (index, call) in message["tool_calls"].as_array_mut().into_iter().flatten().enumerate() {
            call["index"] = index.into();
        }
        let chunk = |delta: Value, finish: Value| {
            let choices = json!([{ "index": 0, "delta": delta, "finish_reason": finish }]);
            completion("chat.completion.chunk", choices, false)
        };
        let events = [
            chunk(message, Value::Null),
            chunk(json!({}), finish.into()),
            completion("chat.completion.chunk", json!([]), true),
            "[DONE]".to_owned(),
        ];
        let stream = events.iter().map(|event| format!("data: {event}\n\n")).collect();
        answer(200, "text/event-stream", stream)
    }
}

pub fn answer(status: u16, content_type: &str, body: String) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(Full::new(body.into()))
        .expect("a response")
}

/// The text of a chat message, which is a string or a list of parts.
pub fn message_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect(),
        _ => String::new(),
    }
}

/// A prompt that carries what the model does with it, one step for each time it is asked:
/// `{ "tools": [{ "name", "args" }] }`, `{ "text" }`, `{ "status" }` or `{ "hang": true }`.
pub fn script(steps: Value) -> String {
    format!("SCRIPT:{steps}")
}

/// One tool call as a step of a script.
pub fn call(name: &str, args: Value) -> Value {
    json!({ "tools": [{ "name": name, "args": args }] })
}

/// The steps that a prompt made with [`script`] carries.
pub fn steps_of(prompt: &str) -> Option<Value> {
    let line = prompt.split_once("SCRIPT:")?.1.lines().next()?;
    Some(orrery_js::json::parse(&line[..=line.rfind(']')?]).expect("the steps"))
}

/// The latest scripted prompt in this request, and the messages since.
fn latest_script(request: &Value) -> Option<(Value, &[Value])> {
    let messages = request["messages"].as_array()?;
    let scripted = |message: &Value| message["role"] == "user" && message_text(message).contains("SCRIPT:");
    let at = messages.iter().rposition(scripted)?;
    Some((steps_of(&message_text(&messages[at]))?, &messages[at + 1..]))
}

/// The model that does what the latest scripted prompt says, and after that repeats what its tools
/// gave it.
pub fn plays_scripts(request: &Value) -> Reply {
    let Some((steps, since)) = latest_script(request) else {
        return Reply::text("ok");
    };
    let answered = since.iter().filter(|message| message["role"] == "assistant").count();
    let step = &steps[answered];
    if let Some(tools) = step["tools"].as_array() {
        let calls = tools
            .iter()
            .map(|tool| (tool["name"].as_str().expect("a name").to_owned(), tool["args"].clone()));
        return Reply::Tools(calls.collect());
    }
    if let Some(status) = step["status"].as_u64() {
        return Reply::Refusal(status.try_into().expect("a status"), "scripted failure".to_owned());
    }
    if step["hang"] == true {
        return Reply::Silence;
    }
    match step["text"].as_str() {
        Some(text) => Reply::text(text),
        None => Reply::Text(format!("results: {}", tool_results(request).join(" | "))),
    }
}

/// What the tools gave since the latest scripted prompt, as this request reports it.
pub fn tool_results(request: &Value) -> Vec<String> {
    let since = latest_script(request).map_or(&[][..], |(_, since)| since);
    let results = since.iter().filter(|message| message["role"] == "tool");
    results.map(message_text).collect()
}

pub type Asks = Rc<RefCell<Vec<RequestPermissionRequest>>>;

/// How a person answers an ask: with the id of an option, or not at all.
pub type Person = Rc<dyn Fn(RequestPermissionRequest, PermissionInvocation) -> LocalBoxFuture<'static, Option<String>>>;

/// The option of this kind among those the agent offers.
pub fn option_of(request: &RequestPermissionRequest, kind: PermissionOptionKind) -> Option<String> {
    let option = request.options.iter().find(|option| option.kind == kind)?;
    Some(option.option_id.clone())
}

/// Somebody who always takes the option of this kind.
pub fn picks(kind: PermissionOptionKind) -> Person {
    Rc::new(move |request, _| {
        let option = option_of(&request, kind);
        Box::pin(async move { option })
    })
}

/// A session with an installed agent, and what came of it.
pub struct Connected {
    pub session: Rc<dyn AgentSession>,
    asks: Asks,
    decisions: Rc<RefCell<Vec<String>>>,
    updates: Rc<RefCell<Vec<SessionUpdateEvent>>>,
    _updates: Subscription,
}

/// Opens a session as the daemon does, behind `guards`.
pub async fn connect(
    mut options: OpenSessionOptions,
    guards: Vec<Rc<dyn ProviderGuard>>,
    person: Person,
) -> Result<Connected> {
    let (asks, decisions) = (Asks::default(), Rc::new(RefCell::new(Vec::new())));
    let (asked, decided) = (asks.clone(), decisions.clone());
    options.handshake_timeout_ms = Some(60_000);
    options.ask_permission = Some(Rc::new(move |request, invocation, _| {
        asked.borrow_mut().push(request.clone());
        let answer = person(request, invocation.expect("an invocation"));
        Box::pin(async move { Ok(answer.await) })
    }));
    options.on_permission = Some(Rc::new(move |info| decided.borrow_mut().push(info.decision)));
    let open: OpenSession = Rc::new(|options| Box::pin(open_acp_session(options)));
    let session = with_guards(open, guards)(options).await?;
    let updates: Rc<RefCell<Vec<SessionUpdateEvent>>> = Rc::default();
    let seen = updates.clone();
    let subscription = session.on_update(Box::new(move |event| seen.borrow_mut().push(event.clone())));
    Ok(Connected {
        session,
        asks,
        decisions,
        updates,
        _updates: subscription,
    })
}

impl Connected {
    /// Runs one turn: why it ended.
    pub async fn prompt(&self, text: &str) -> Value {
        let turn = self.session.prompt(text.into(), PromptOptions::default()).await;
        json_of(&turn.expect("a turn").stop_reason)
    }

    /// What a person was asked, in order.
    pub fn asks(&self) -> Vec<Value> {
        self.asks.borrow().iter().map(json_of).collect()
    }

    /// The command of each ask.
    pub fn asked_commands(&self) -> Vec<Value> {
        let command = |ask: &Value| ask["toolCall"]["rawInput"]["command"].clone();
        self.asks().iter().map(command).collect()
    }

    /// What Orrery made of each ask.
    pub fn decisions(&self) -> Vec<String> {
        self.decisions.borrow().clone()
    }

    pub fn updates(&self) -> Vec<Value> {
        self.updates.borrow().iter().map(|event| json_of(&event.raw)).collect()
    }

    /// The session id of each update.
    pub fn updated_sessions(&self) -> Vec<String> {
        let updates = self.updates.borrow();
        updates.iter().map(|event| event.session_id.clone()).collect()
    }

    /// What the agent said.
    pub fn said(&self) -> String {
        let updates = self.updates();
        let messages = updates.iter().filter(|u| u["sessionUpdate"] == "agent_message_chunk");
        messages
            .filter_map(|update| update["content"]["text"].as_str())
            .collect()
    }

    /// What Orrery's one-line summaries of the updates say.
    pub fn summaries(&self) -> String {
        let updates = self.updates.borrow();
        updates
            .iter()
            .filter_map(|event| event.summary.text.as_deref())
            .collect()
    }

    /// The current value of one of the agent's options.
    pub fn option(&self, id: &str) -> Value {
        let options = json_of(&self.session.config_options());
        let options = options.as_array().expect("a list");
        let option = options.iter().find(|option| option["id"] == id);
        option.expect("the option")["currentValue"].clone()
    }

    pub async fn close(self) {
        self.session.close().await.expect("the end of the session");
    }
}
