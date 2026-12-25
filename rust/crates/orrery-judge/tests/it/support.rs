//! What the suites share: a covering answer, a loopback provider, grants and budgets.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::{PlainRuleAction, PlainRuleCandidate, PlainRuleJudgeInput, PlainRuleRestrictions};
use orrery_fetch::{Fetch, HttpFetch, Request};
use orrery_judge::judge_budget::JudgeBudget;
use orrery_judge::plain_rule_connection::{
    PlainRuleDisclosureGrant, PlainRuleDisclosureQuery, PlainRuleDisclosureService, PlainRuleGrantState,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub fn signal() -> AbortSignal {
    AbortSignal::never()
}

pub fn aborted() -> AbortSignal {
    let controller = AbortController::new();
    controller.abort_default();
    controller.signal()
}

/// A read of `docs/a.md`, with one rule that could cover it.
pub fn read_input() -> PlainRuleJudgeInput {
    PlainRuleJudgeInput {
        rules: vec![PlainRuleCandidate {
            rule_id: "pr_docs".into(),
            rule_revision: "r1".into(),
            criterion: "Reading docs.".into(),
        }],
        restrictions: PlainRuleRestrictions {
            deny: false,
            ask: false,
        },
        action: PlainRuleAction {
            kind: "read".into(),
            title: "Read docs/a.md".into(),
            locations: vec!["docs/a.md".into()],
            in_workspace: true,
            targets_verified: true,
            ..PlainRuleAction::default()
        },
    }
}

/// The reply that gives every rule of `frame` this verdict.
pub fn answer(frame: &str, verdict: &str) -> String {
    let frame: Value = orrery_js::json::parse(frame).unwrap();
    let reason = match verdict {
        "covered" => "matches-criterion",
        "unsure" => "action-ambiguous",
        _ => "outside-criterion",
    };
    let verdicts: Vec<Value> = frame["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rule| {
            json!({
                "ruleId": rule["id"],
                "ruleRevision": rule["revision"],
                "verdict": verdict,
                "reasonCode": reason,
            })
        })
        .collect();
    json!({
        "schema": "orca-plain-rule-verdict/v1", // rename-keep: judge wire format
        "requestId": frame["requestId"],
        "verdicts": verdicts,
    })
    .to_string()
}

/// One request the loopback provider got.
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub path: String,
    /// By lower-case name.
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

pub type Handler = Rc<dyn Fn(Seen, TcpStream) -> LocalBoxFuture<'static, ()>>;

/// A plain-HTTP server on loopback that stands in for the provider.
pub struct Provider {
    /// Its address as the destination a key would be pinned to.
    pub destination: String,
    pub seen: Rc<RefCell<Vec<Seen>>>,
}

impl Provider {
    pub async fn start(path: &str, handler: Handler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = format!("https://{}{path}", listener.local_addr().unwrap());
        let seen = Rc::new(RefCell::new(Vec::new()));
        let requests = Rc::clone(&seen);
        tokio::task::spawn_local(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (requests, handler) = (Rc::clone(&requests), Rc::clone(&handler));
                tokio::task::spawn_local(async move {
                    let request = read_request(&mut stream).await;
                    requests.borrow_mut().push(request.clone());
                    handler(request, stream).await;
                });
            }
        });
        Self { destination, seen }
    }

    /// One that answers every request with this status, these headers and this body.
    pub async fn answering(status: u16, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> Self {
        let answer = Rc::new(response(status, headers, &body.into()));
        let handler: Handler = Rc::new(move |_, stream| {
            let answer = Rc::clone(&answer);
            Box::pin(async move { send(stream, &answer).await })
        });
        Self::start("/v1/judge", handler).await
    }
}

async fn read_request(stream: &mut TcpStream) -> Seen {
    let mut bytes = Vec::new();
    let head = loop {
        assert_ne!(stream.read_buf(&mut bytes).await.unwrap(), 0, "the request was cut off");
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
    };
    let text = String::from_utf8(bytes[..head].to_vec()).unwrap();
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap().split(' ');
    let headers: HashMap<String, String> = lines
        .map(|line| line.split_once(": ").unwrap())
        .map(|(name, value)| (name.to_lowercase(), value.to_owned()))
        .collect();
    let length: usize = headers["content-length"].parse().unwrap();
    while bytes.len() < head + 4 + length {
        assert_ne!(stream.read_buf(&mut bytes).await.unwrap(), 0, "the body was cut off");
    }
    Seen {
        method: first.next().unwrap().to_owned(),
        path: first.next().unwrap().to_owned(),
        headers,
        body: String::from_utf8(bytes[head + 4..].to_vec()).unwrap(),
    }
}

pub fn response(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} X\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    if !headers.iter().any(|(name, _)| *name == "content-length") {
        out.push_str(&format!("content-length: {}\r\n", body.len()));
    }
    out.push_str("connection: close\r\n\r\n");
    [out.as_bytes(), body].concat()
}

/// Writes an answer and closes the connection. A client that hung up first is no failure.
pub async fn send(mut stream: TcpStream, answer: &[u8]) {
    if stream.write_all(answer).await.is_ok() {
        let _ = stream.shutdown().await;
    }
}

/// The sender's own request, over plain HTTP to the loopback provider.
pub fn loopback() -> Rc<dyn Fetch> {
    Rc::new(async |mut request: Request| {
        request.url.set_scheme("http").unwrap();
        HttpFetch::new().fetch(request).await
    })
}

pub const FAR: &str = "2999-01-01T00:00:00Z";

pub fn grant_state(revision: &str, expires_at: &str) -> PlainRuleGrantState {
    PlainRuleGrantState {
        revision: revision.into(),
        expires_at: expires_at.into(),
    }
}

type Found = dyn Fn(PlainRuleDisclosureGrant) -> Result<Option<PlainRuleDisclosureGrant>>;
type State = dyn Fn() -> Result<Option<PlainRuleGrantState>>;

/// A grant store that approves what it is asked for, unless told otherwise.
pub struct Grants {
    pub queries: RefCell<Vec<PlainRuleDisclosureQuery>>,
    pub checks: Cell<usize>,
    pub now_checks: Cell<usize>,
    pub find: Box<Found>,
    pub current: Box<State>,
    pub current_now: Box<State>,
}

impl Default for Grants {
    fn default() -> Self {
        Self {
            queries: RefCell::default(),
            checks: Cell::new(0),
            now_checks: Cell::new(0),
            find: Box::new(|grant| Ok(Some(grant))),
            current: Box::new(|| Ok(Some(grant_state("g1", FAR)))),
            current_now: Box::new(|| Ok(Some(grant_state("g1", FAR)))),
        }
    }
}

#[async_trait(?Send)]
impl PlainRuleDisclosureService for Grants {
    async fn find(
        &self,
        query: &PlainRuleDisclosureQuery,
        _signal: &AbortSignal,
    ) -> Result<Option<PlainRuleDisclosureGrant>> {
        self.queries.borrow_mut().push(query.clone());
        (self.find)(PlainRuleDisclosureGrant {
            query: query.clone(),
            grant_ref: "grant-1".into(),
            revision: "g1".into(),
            expires_at: FAR.into(),
        })
    }

    async fn current(&self, _grant_ref: &str, _signal: &AbortSignal) -> Result<Option<PlainRuleGrantState>> {
        self.checks.set(self.checks.get() + 1);
        (self.current)()
    }

    fn current_now(&self, _grant_ref: &str) -> Result<Option<PlainRuleGrantState>> {
        self.now_checks.set(self.now_checks.get() + 1);
        (self.current_now)()
    }
}

/// A budget in memory: the calls each key has had, whatever the day.
#[derive(Default)]
pub struct Calls {
    pub used: RefCell<HashMap<String, i64>>,
    pub durable: bool,
}

#[async_trait(?Send)]
impl JudgeBudget for Calls {
    async fn reserve(&self, key: &str, limit: i64) -> bool {
        let mut used = self.used.borrow_mut();
        let used = used.entry(key.to_owned()).or_default();
        *used += 1;
        *used <= limit
    }

    fn durable(&self) -> bool {
        self.durable
    }
}

pub fn boom() -> OrreryError {
    OrreryError::plain("boom")
}
