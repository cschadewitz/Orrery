//! A worker daemon, scripted, and the network in front of it: what a delegated session is tested against. The
//! worker keeps its admissions by key and its runs with their logs, gates and artifacts; the network can lose a
//! call, its answer or the whole connection. From the proxy of packages/cli/test/delegation-883.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, JsonObject, OrreryError, Result, SystemClock, json, silent_logger};
use orrery_contracts::agents::{AgentSession, PromptOptions, TurnContext, TurnDeliverable};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_delegation::daemon_session::{
    DELEGATION_METHODS, DelegationRefusalReason, DelegationTransport, OpenDaemonSession, open_daemon_session,
};
use orrery_delegation::receipts::{DelegationBinding, DelegationReceipt, DelegationReceipts};
use orrery_hosts::LocalHost;
use orrery_js::buffer::to_base64;
use orrery_js::json::{parse, stringify};
use orrery_model::{AgentSpec, LocalHost as LocalSpec};
use orrery_protocol::remote_access::Connection;
use orrery_protocol::{FILE_METHODS, PEERS_BRIDGE_METHODS, PROTOCOL_VERSION};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::TempWorkspace;
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::task::JoinHandle;

use crate::member::read_request;

pub const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
const ANOTHER_WORKSPACE: &str = "33333333-3333-4333-8333-333333333333";
pub const PRINCIPAL: &str = "parent-direct";
const AT: &str = "2026-12-01T00:00:00.000Z";
const REDACTED: &str = "[REDACTED]";

/// What becomes of a call on its way.
#[derive(Clone)]
pub enum Fault {
    /// The connection breaks with the call on it: the worker never sees it.
    Drop,
    /// The worker does the work; the connection breaks before its answer arrives.
    LoseAnswer,
    /// The worker does the work; the connection breaks in the middle of its answer.
    CutAnswer,
    /// It neither arrives nor is answered; `Worker::deliver_held` lets it arrive after all.
    Hold,
    /// Answered as usual; the connection breaks at the next call on it.
    BreakAfter,
    /// Answered with this instead; the worker does nothing for the call.
    Answer(Json),
    Refuse(&'static str, &'static str),
    /// Refused with this error.
    Error(Json),
}

struct Rule {
    method: &'static str,
    /// Only for a piece of a file that begins here.
    offset: Option<usize>,
    /// Run as the call passes, before anything else.
    seen: Option<Rc<dyn Fn()>>,
    fault: Option<Fault>,
    /// For every call of the method, not only the next.
    every: bool,
}

#[derive(Clone, Debug)]
pub struct Call {
    pub method: String,
    pub params: Json,
    /// The connection that carried it, in the order they were opened.
    pub connection: usize,
}

#[derive(Clone, Debug)]
pub struct Run {
    pub id: String,
    /// The `runs.admit` it was admitted with.
    pub admit: Json,
    pub status: &'static str,
    events: Vec<Json>,
    /// Whether it waits for an answer to its gate.
    gate: bool,
    /// What its agent left as its `picture`.
    picture: Option<Vec<u8>>,
}

impl Run {
    fn log(&mut self, kind: &str, payload: Json) {
        let seq = self.events.len() + 1;
        self.events.push(json!({
            "id": format!("evt_{seq}"), "seq": seq, "runId": self.id, "at": AT, "type": kind, "payload": payload,
        }));
    }

    fn end(&mut self, status: &'static str) {
        self.status = status;
        self.gate = false;
        match status {
            "succeeded" => self.log("run.completed", json!({ "outcome": "success" })),
            "failed" => self.log("run.failed", json!({ "error": run_error() })),
            _ => self.log("run.cancelled", json!({})),
        }
    }

    /// The report its agent wrote, with what the admission said to protect replaced.
    fn report(&self) -> (String, bool) {
        let params = &self.admit;
        let task = params["vars"]["prompt"].as_str().unwrap();
        let protected = params["protectedValues"].as_array().into_iter().flatten();
        let shown = protected.fold(task.to_owned(), |task, value| {
            task.replace(value.as_str().unwrap(), REDACTED)
        });
        (format!("Remote report for: {shown}\n"), shown != task)
    }

    fn step(&self) -> String {
        format!("step_of_{}", self.id)
    }

    /// What it recorded of its picture, if it made one.
    fn picture(&self) -> Option<Json> {
        let bytes = self.picture.as_ref()?;
        Some(json!({
            "id": format!("pic_of_{}", self.id), "kind": "picture", "name": "picture", "version": 1,
            "mediaType": "image/png", "size": bytes.len(), "createdAt": AT,
            "producedByStepRunId": self.step(), "contentHash": sha256_hex(bytes),
        }))
    }

    fn artifact(&self) -> Json {
        let written = format!(
            "Remote report for: {}\n",
            self.admit["vars"]["prompt"].as_str().unwrap()
        );
        json!({
            "id": format!("art_of_{}", self.id), "kind": "report", "name": "report", "version": 1,
            "mediaType": "text/markdown", "size": written.len(), "createdAt": AT,
            "producedByStepRunId": self.step(), "contentHash": sha256_hex(&written),
        })
    }
}

#[derive(Clone)]
enum Admission {
    Run(String),
    Fenced,
}

pub struct Worker {
    /// What its `hello` answers. Tests change what they are about.
    pub hello: RefCell<Json>,
    pub principal: RefCell<String>,
    pub workflows: RefCell<Vec<&'static str>>,
    pub runs: RefCell<Vec<Run>>,
    /// Runs its delegated runs started, with the run each names as its parent.
    pub children: RefCell<HashMap<&'static str, String>>,
    /// Questions open beside its runs' own gates.
    pub asks: RefCell<Vec<Json>>,
    /// What the agent of its next runs leaves as a picture, beside its report.
    pub picture: RefCell<Option<Vec<u8>>>,
    /// What that agent shows on the way, each in an update of its own. By their ids once it did.
    pub shows: RefCell<Vec<Vec<u8>>>,
    pub shown: RefCell<Vec<(String, Vec<u8>)>>,
    /// Its runs go on until the test ends them.
    pub slow: Cell<bool>,
    /// Every call that was sent, whether or not it arrived.
    pub calls: RefCell<Vec<Call>>,
    admissions: RefCell<HashMap<String, Admission>>,
    rules: RefCell<Vec<Rule>>,
    held: RefCell<Vec<Call>>,
    network: RefCell<Vec<JoinHandle<()>>>,
    down: Cell<bool>,
    /// How many calls there had been when another daemon took its place.
    replaced_at: Cell<Option<usize>>,
}

type Answer = std::result::Result<Json, (&'static str, String)>;

fn refuse<T>(code: &'static str, message: impl Into<String>) -> std::result::Result<T, (&'static str, String)> {
    Err((code, message.into()))
}

impl Worker {
    pub fn start() -> Rc<Self> {
        let mut methods = vec!["hello", "operator.discover"];
        methods.extend(DELEGATION_METHODS);
        Rc::new(Worker {
            hello: RefCell::new(json!({
                "protocol": PROTOCOL_VERSION,
                "orreryVersion": "0.0.0",
                "capabilities": [],
                "methods": methods,
                "identity": { "workspaceId": WORKSPACE, "instanceId": "22222222-2222-4222-8222-222222222222" },
                "admitFields": ["origin", "gitRef", "sensitiveVars", "protectedValues"],
            })),
            principal: RefCell::new(PRINCIPAL.to_owned()),
            workflows: RefCell::new(vec!["remote-task", "remote-gated"]),
            runs: RefCell::default(),
            children: RefCell::default(),
            asks: RefCell::default(),
            picture: RefCell::default(),
            shows: RefCell::default(),
            shown: RefCell::default(),
            slow: Cell::default(),
            calls: RefCell::default(),
            admissions: RefCell::default(),
            rules: RefCell::default(),
            held: RefCell::default(),
            network: RefCell::default(),
            down: Cell::default(),
            replaced_at: Cell::default(),
        })
    }

    // ------------------------------------------------------------------ what a test does to it

    /// What becomes of the next call of `method`.
    pub fn next(&self, method: &'static str, fault: Fault) {
        self.rule(method, None, Some(fault), false);
    }

    /// What becomes of every call of `method`, until `answers_again`.
    pub fn every(&self, method: &'static str, fault: Fault) {
        self.rule(method, None, Some(fault), true);
    }

    /// `seen` runs as the next call of `method` passes, which is then answered as usual.
    pub fn as_it_passes(&self, method: &'static str, seen: impl Fn() + 'static) {
        self.rule(method, Some(Rc::new(seen)), None, false);
    }

    /// `seen` runs as every call of `method` passes, which is then refused.
    pub fn refuse_seeing(&self, method: &'static str, code: &'static str, seen: impl Fn() + 'static) {
        self.rule(method, Some(Rc::new(seen)), Some(Fault::Refuse(code, "refused")), true);
    }

    /// What becomes of the next call for the piece of a file that begins at `offset`.
    pub fn next_piece(&self, offset: usize, fault: Fault) {
        self.rule_at(Some(offset), "files.read", None, Some(fault), false);
    }

    /// The next call of `method`, for the piece that begins at `offset` if one is given, breaks its
    /// connection. A daemon of another workspace, or for another principal, then answers in the worker's
    /// place: all else is as the worker has it.
    pub fn is_replaced_at(self: &Rc<Self>, method: &'static str, offset: Option<usize>, other: &'static str) {
        let worker = Rc::downgrade(self);
        let replaced = move || {
            let worker = worker.upgrade().unwrap();
            match other {
                "workspace" => worker.hello.borrow_mut()["identity"]["workspaceId"] = json!(ANOTHER_WORKSPACE),
                _ => drop(worker.principal.replace("someone-else".to_owned())),
            }
            worker.replaced_at.set(Some(worker.calls.borrow().len()));
        };
        self.rule_at(offset, method, Some(Rc::new(replaced)), Some(Fault::Drop), false);
    }

    /// What the daemon in the worker's place was sent.
    pub fn sent_since_replaced(&self) -> Vec<String> {
        let from = self.replaced_at.get().expect("another daemon took its place");
        self.calls.borrow()[from..]
            .iter()
            .map(|call| call.method.clone())
            .collect()
    }

    /// What becomes of every such call, until `answers_again`.
    pub fn every_piece(&self, offset: usize, fault: Fault) {
        self.rule_at(Some(offset), "files.read", None, Some(fault), true);
    }

    fn rule(&self, method: &'static str, seen: Option<Rc<dyn Fn()>>, fault: Option<Fault>, every: bool) {
        self.rule_at(None, method, seen, fault, every);
    }

    fn rule_at(
        &self,
        offset: Option<usize>,
        method: &'static str,
        seen: Option<Rc<dyn Fn()>>,
        fault: Option<Fault>,
        every: bool,
    ) {
        self.rules.borrow_mut().push(Rule {
            method,
            offset,
            seen,
            fault,
            every,
        });
    }

    /// Its `hello` lists the methods that send files (#2534).
    pub fn sends_files(&self) {
        let mut hello = self.hello.borrow_mut();
        let methods = hello["methods"].as_array_mut().unwrap();
        methods.extend(FILE_METHODS.iter().map(|method| json!(method)));
    }

    pub fn answers_again(&self, method: &str) {
        self.rules.borrow_mut().retain(|rule| rule.method != method);
    }

    /// Its `hello` no longer lists `field` in `admitFields`.
    pub fn no_longer_takes(&self, field: &str) {
        let mut hello = self.hello.borrow_mut();
        hello["admitFields"]
            .as_array_mut()
            .unwrap()
            .retain(|taken| taken != field);
    }

    /// Its `hello` lists the collaboration field and every bridge method.
    pub fn bridges(&self) {
        let mut hello = self.hello.borrow_mut();
        hello["admitFields"]
            .as_array_mut()
            .unwrap()
            .push(json!("collaboration"));
        let methods = hello["methods"].as_array_mut().unwrap();
        methods.extend(PEERS_BRIDGE_METHODS.iter().map(|method| json!(method)));
    }

    /// The network is lost: every connection breaks, and none is made until `restore`.
    pub fn cut(&self) {
        self.down.set(true);
        for connection in self.network.take() {
            connection.abort();
        }
    }

    pub fn restore(&self) {
        self.down.set(false);
    }

    /// The held calls arrive after all, their callers long gone. What each was answered.
    pub fn deliver_held(&self) -> Vec<std::result::Result<Json, &'static str>> {
        let held = self.held.take();
        held.iter()
            .map(|call| self.answer(&call.method, &call.params).map_err(|(code, _)| code))
            .collect()
    }

    pub fn end_run(&self, id: &str, status: &'static str) {
        self.with_run(id, |run| run.end(status));
    }

    pub fn log(&self, id: &str, kind: &str, payload: Json) {
        self.with_run(id, |run| run.log(kind, payload));
    }

    fn with_run<T>(&self, id: &str, change: impl FnOnce(&mut Run) -> T) -> T {
        let mut runs = self.runs.borrow_mut();
        change(runs.iter_mut().find(|run| run.id == id).unwrap())
    }

    // ------------------------------------------------------------------ what a test sees of it

    pub fn run(&self, id: &str) -> Run {
        self.with_run(id, |run| run.clone())
    }

    /// The only run it ever made.
    pub fn only_run(&self) -> Run {
        let runs = self.runs.borrow();
        let [run] = &runs[..] else {
            panic!("{} runs", runs.len());
        };
        run.clone()
    }

    pub fn made_no_run(&self) -> bool {
        self.runs.borrow().is_empty()
    }

    /// Its honest answer for an artifact.
    pub fn artifact(&self, id: &str) -> Json {
        self.answer("artifacts.get", &json!({ "artifactId": id })).unwrap()
    }

    /// The parameters of every call of `method` that was sent.
    pub fn sent(&self, method: &str) -> Vec<Json> {
        let calls = self.calls.borrow();
        let sent = calls.iter().filter(|call| call.method == method);
        sent.map(|call| call.params.clone()).collect()
    }

    /// The methods each connection carried, for the connections that carried any since `after` calls.
    pub fn by_connection(&self, after: usize) -> Vec<Vec<String>> {
        let mut by_connection: Vec<(usize, Vec<String>)> = Vec::new();
        for call in &self.calls.borrow()[after..] {
            match by_connection.iter_mut().find(|(id, _)| *id == call.connection) {
                Some((_, methods)) => methods.push(call.method.clone()),
                None => by_connection.push((call.connection, vec![call.method.clone()])),
            }
        }
        by_connection.into_iter().map(|(_, methods)| methods).collect()
    }

    // ------------------------------------------------------------------ its network and its answers

    fn dial(self: &Rc<Self>) -> Result<Box<dyn Connection>> {
        if self.down.get() {
            return Err(OrreryError::plain("tunnel down"));
        }
        let (near, far) = tokio::io::duplex(256 * 1024);
        let mut network = self.network.borrow_mut();
        let id = network.len();
        network.push(tokio::task::spawn_local(self.clone().serve(far, id)));
        Ok(Box::new(near))
    }

    async fn serve(self: Rc<Self>, mut stream: DuplexStream, connection: usize) {
        let mut broken = false;
        while let Some((_, body)) = read_request(&mut stream).await {
            let message = parse(&body).unwrap();
            let call = Call {
                method: message["method"].as_str().unwrap().to_owned(),
                params: message["params"].clone(),
                connection,
            };
            self.calls.borrow_mut().push(call.clone());
            let fault = self.fault(&call);
            let cut = matches!(fault, Some(Fault::CutAnswer));
            if broken {
                return;
            }
            let refused = |error: Json| json!({ "kind": "response", "id": message["id"], "ok": false, "error": error });
            let answered = |answer: Answer| match answer {
                Ok(result) => json!({ "kind": "response", "id": message["id"], "ok": true, "result": result }),
                Err((code, message)) => refused(json!({ "code": code, "message": message })),
            };
            let answer = match fault {
                Some(Fault::Drop) => return,
                Some(Fault::Hold) => {
                    self.held.borrow_mut().push(call);
                    // The connection stays open until the client gives up on it.
                    let _ = read_request(&mut stream).await;
                    return;
                }
                Some(Fault::LoseAnswer) => {
                    let _ = self.answer(&call.method, &call.params);
                    return;
                }
                Some(Fault::Answer(result)) => answered(Ok(result)),
                Some(Fault::Refuse(code, message)) => answered(refuse(code, message)),
                Some(Fault::Error(error)) => refused(error),
                fault => {
                    broken = matches!(fault, Some(Fault::BreakAfter));
                    answered(self.answer(&call.method, &call.params))
                }
            };
            let answer = stringify(&answer);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
                answer.len()
            );
            let mut answer = format!("{head}{answer}");
            if cut {
                answer.truncate(1_000);
            }
            if stream.write_all(answer.as_bytes()).await.is_err() || cut {
                return;
            }
        }
    }

    /// The rules that `call` meets now. A one-time rule is spent.
    fn fault(&self, call: &Call) -> Option<Fault> {
        let offset = call.params["offset"].as_u64().map(|offset| offset as usize);
        let mut fault = None;
        let mut passed = Vec::new();
        self.rules.borrow_mut().retain(|rule| {
            let meets = rule.method == call.method && (rule.offset.is_none() || rule.offset == offset);
            if !meets || fault.is_some() {
                return true;
            }
            fault = rule.fault.clone();
            passed.extend(rule.seen.clone());
            rule.every
        });
        for seen in passed {
            seen();
        }
        fault
    }

    fn answer(&self, method: &str, params: &Json) -> Answer {
        let run_id = params["runId"].as_str().unwrap_or_default();
        match method {
            "hello" => Ok(self.hello.borrow().clone()),
            "operator.discover" => Ok(json!({
                "target": self.hello.borrow()["identity"].as_object().map_or_else(
                    || json!({ "workspaceId": WORKSPACE, "instanceId": "22222222-2222-4222-8222-222222222222" }),
                    |identity| json!(identity),
                ),
                "protocol": PROTOCOL_VERSION,
                "orreryVersion": "0.0.0",
                "principalId": *self.principal.borrow(),
                "authentication": "credential",
                "scope": { "runs": "owned", "workflows": "*", "permissions": ["runs:start"] },
                "operations": ["runs.admit", "workflows.get"],
                "collections": [],
                "asOf": AT,
            })),
            "workflows.get" => match self.has_workflow(&params["id"]) {
                true => Ok(json!({ "workflow": { "id": params["id"] } })),
                false => refuse("WORKFLOW_NOT_FOUND", format!("workflow {} not found", params["id"])),
            },
            "runs.admit" => self.admit(params),
            "admissions.fence" => {
                let key = params["idempotencyKey"].as_str().unwrap().to_owned();
                let mut admissions = self.admissions.borrow_mut();
                let result = match admissions.entry(key).or_insert(Admission::Fenced) {
                    Admission::Fenced => json!({ "state": "fenced" }),
                    Admission::Run(run) => json!({ "state": "accepted", "admissionId": "direct_1", "runId": run }),
                };
                Ok(json!({ "state": "resolved", "operationId": "retry_1", "replayed": true, "result": result }))
            }
            "runs.get" => {
                if let Some(parent) = self.children.borrow().get(run_id) {
                    let mut child = view(&self.run(parent));
                    child["run"]["id"] = json!(run_id);
                    child["run"]["parentRunId"] = json!(parent);
                    return Ok(child);
                }
                self.known(run_id).map(|run| view(&run))
            }
            "runs.events" => {
                let run = self.known(run_id)?;
                let after = params["after"].as_u64().unwrap_or(0) as usize;
                let events = &run.events[after.min(run.events.len())..];
                let mut page = JsonObject::new();
                page.insert("events".into(), json!(events));
                if let Some(last) = events.last() {
                    page.insert("nextCursor".into(), last["seq"].clone());
                }
                page.insert("hasMore".into(), json!(false));
                page.insert("lastSeq".into(), json!(run.events.len()));
                page.insert("asOf".into(), json!(AT));
                Ok(Json::Object(page))
            }
            "runs.cancel" => {
                self.known(run_id)?;
                self.with_run(run_id, |run| {
                    if ["succeeded", "failed", "cancelled"].contains(&run.status) {
                        return refuse("NOT_SUPPORTED", "the run has ended");
                    }
                    run.end("cancelled");
                    Ok(view(run))
                })
            }
            "inputs.list" => {
                let mut inputs = self.asks.borrow().clone();
                if self.known(run_id)?.gate {
                    inputs.push(ask(&format!("ask_of_{run_id}"), run_id, "Ship the report?"));
                }
                Ok(json!({ "inputs": inputs, "waiting": inputs.len(), "asOf": AT }))
            }
            "inputs.answer" => {
                let answered = |ask: &Json| ask["id"] == params["requestId"];
                let at = self.asks.borrow().iter().position(answered);
                if let Some(at) = at {
                    self.asks.borrow_mut().remove(at);
                } else {
                    self.with_run(run_id, |run| run.end("succeeded"));
                }
                Ok(json!({}))
            }
            "artifacts.list" => {
                let run = self.known(run_id)?;
                let artifacts = if run.status == "succeeded" {
                    run.picture().into_iter().chain([run.artifact()]).collect()
                } else {
                    vec![]
                };
                Ok(json!({ "artifacts": artifacts, "total": artifacts.len(), "asOf": AT }))
            }
            "artifacts.get" => {
                let runs = self.runs.borrow();
                let mut pictures = runs.iter().filter_map(Run::picture);
                if let Some(picture) = pictures.find(|picture| picture["id"] == params["artifactId"]) {
                    let omitted = json!({ "reason": "binary", "detail": "a binary file" });
                    return Ok(json!({ "artifact": picture, "omitted": omitted, "asOf": AT }));
                }
                let of = |run: &&Run| run.artifact()["id"] == params["artifactId"];
                let run = runs.iter().find(of).unwrap();
                let (text, redacted) = run.report();
                let mut got = json!({ "artifact": run.artifact(), "text": text, "asOf": AT });
                if redacted {
                    got["redacted"] = json!({ "size": text.len(), "contentHash": sha256_hex(&text) });
                }
                Ok(got)
            }
            "files.stat" => {
                let (name, bytes) = self.file(&params["ref"])?;
                Ok(json!({ "file": {
                    "ref": params["ref"], "name": name, "mediaType": "image/png", "size": bytes.len(),
                    "contentHash": sha256_hex(&bytes),
                } }))
            }
            "files.read" => {
                let (_, bytes) = self.file(&params["ref"])?;
                if params["contentHash"] != json!(sha256_hex(&bytes)) {
                    return refuse("FILE_CHANGED", "the file changed");
                }
                let [offset, length] = ["offset", "length"].map(|name| params[name].as_u64().unwrap() as usize);
                Ok(json!({
                    "contentHash": params["contentHash"], "offset": offset, "size": bytes.len(),
                    "data": to_base64(&bytes[offset..offset + length]),
                }))
            }
            _ => refuse("PROTOCOL_METHOD", format!("unknown method {method}")),
        }
    }

    /// The name and the bytes of a file that one of its runs left or showed.
    fn file(&self, r#ref: &Json) -> std::result::Result<(&'static str, Vec<u8>), (&'static str, String)> {
        if r#ref["kind"] == "media" {
            let run_id = r#ref["runId"].as_str().unwrap();
            self.known(run_id)?;
            let shown = self.shown.borrow();
            let media = shown.iter().find(|(id, _)| r#ref["mediaId"] == json!(id));
            return media.map_or_else(
                || refuse("FILE_NOT_FOUND", "no such media"),
                |(_, bytes)| Ok(("shown.png", bytes.clone())),
            );
        }
        let runs = self.runs.borrow();
        let picture = |run: &&Run| {
            run.picture()
                .is_some_and(|picture| picture["id"] == r#ref["artifactId"])
        };
        match runs.iter().find(picture).and_then(|run| run.picture.clone()) {
            Some(bytes) => Ok(("picture", bytes)),
            None => refuse("ARTIFACT_MISSING", "no such artifact"),
        }
    }

    fn has_workflow(&self, id: &Json) -> bool {
        self.workflows.borrow().iter().any(|workflow| id == workflow)
    }

    fn known(&self, run_id: &str) -> std::result::Result<Run, (&'static str, String)> {
        let runs = self.runs.borrow();
        let run = runs.iter().find(|run| run.id == run_id);
        run.cloned().ok_or(("RUN_NOT_FOUND", format!("no run {run_id}")))
    }

    fn admit(&self, params: &Json) -> Answer {
        let key = params["idempotencyKey"].as_str().unwrap().to_owned();
        let accepted = |run: &str| json!({ "operationId": "retry_1", "admissionId": "direct_1", "state": "accepted", "runId": run });
        match self.admissions.borrow().get(&key) {
            Some(Admission::Fenced) => return refuse("INPUT_INVALID", "the key was fenced"),
            Some(Admission::Run(run)) => return Ok(accepted(run)),
            None => {}
        }
        if params["expectedScope"] != json!({ "workspaceId": WORKSPACE, "principalId": PRINCIPAL }) {
            return refuse("AUTH_FORBIDDEN", "expected scope does not match");
        }
        if !self.has_workflow(&params["workflowId"]) {
            return refuse("WORKFLOW_NOT_FOUND", "no such workflow");
        }
        let takes = self.hello.borrow()["admitFields"].clone();
        for field in ["origin", "collaboration", "gitRef", "sensitiveVars", "protectedValues"] {
            if params.get(field).is_some() && !takes.as_array().unwrap().contains(&json!(field)) {
                return refuse("PROTOCOL_PARAMS", format!("unrecognized key {field}"));
            }
        }
        let mut runs = self.runs.borrow_mut();
        let id = format!("run_remote_{}", runs.len() + 1);
        let mut run = Run {
            id: id.clone(),
            admit: params.clone(),
            status: "running",
            events: vec![],
            gate: params["workflowId"] == "remote-gated",
            picture: self.picture.borrow().clone(),
        };
        run.log(
            "step.scheduled",
            json!({ "stepRunId": run.step(), "nodeId": "write", "nodeType": "agent", "attempt": 1 }),
        );
        for bytes in self.shows.borrow().iter() {
            let media = new_id(IdPrefix::Media);
            let update = json!({
                "kind": "agent_message_chunk", "text": "[image]",
                "media": [{
                    "id": media, "mediaType": "image/png", "size": bytes.len(), "contentHash": sha256_hex(bytes),
                }],
            });
            let payload = json!({ "stepRunId": run.step(), "sessionId": "s", "update": update });
            run.log("agent.update", payload);
            self.shown.borrow_mut().push((media, bytes.clone()));
        }
        if run.gate {
            run.status = "waiting";
            run.log("run.paused", json!({}));
        } else if !self.slow.get() {
            run.end("succeeded");
        }
        runs.push(run);
        self.admissions.borrow_mut().insert(key, Admission::Run(id.clone()));
        Ok(accepted(&id))
    }
}

fn run_error() -> Json {
    json!({ "code": "STEP_TIMEOUT", "message": "its agent timed out" })
}

/// An open question of a run's.
pub fn ask(id: &str, run_id: &str, question: &str) -> Json {
    json!({
        "id": id, "kind": "decision", "question": question,
        "options": [{ "id": "ship", "label": "Ship" }, { "id": "hold", "label": "Hold", "destructive": true }],
        "context": {}, "runId": run_id, "runName": run_id, "stepRunId": "step_gate", "requestedAt": AT,
        "waitingMs": 0, "artifacts": [],
    })
}

fn view(run: &Run) -> Json {
    let step = json!({
        "id": run.step(), "runId": run.id, "nodeId": "write", "nodeType": "agent", "attempt": 1,
        "status": run.status, "scheduledAt": AT, "inputArtifactIds": [], "outputArtifactIds": [], "children": [],
        "skippedBranches": [],
    });
    let mut view = json!({
        "run": {
            "id": run.id, "name": "remote", "workflowId": run.admit["workflowId"], "workflowVersion": "1",
            "status": run.status, "createdAt": AT,
        },
        "workspace": { "hostId": "local", "cwd": "/work" }, "vars": {}, "steps": [step], "artifacts": [],
        "lastSeq": run.events.len(), "asOf": AT,
    });
    if run.status == "failed" {
        view["run"]["error"] = run_error();
    }
    view
}

/// The tunnel to a worker.
pub struct Tunnel {
    worker: Rc<Worker>,
    pub closed: Cell<bool>,
    pub refused: Cell<Option<DelegationRefusalReason>>,
}

impl Tunnel {
    pub fn to(worker: &Rc<Worker>) -> Rc<Self> {
        Rc::new(Tunnel {
            worker: worker.clone(),
            closed: Cell::default(),
            refused: Cell::default(),
        })
    }
}

#[async_trait(?Send)]
impl DelegationTransport for Tunnel {
    fn connect(&self) -> Result<Box<dyn Connection>> {
        self.worker.dial()
    }

    fn failed(&self) -> Option<DelegationRefusalReason> {
        self.refused.get()
    }

    async fn close(&self) -> Result<()> {
        self.closed.set(true);
        // A closed tunnel no longer says why it failed.
        self.refused.set(None);
        Ok(())
    }
}

/// The delegating daemon's side: its receipts, and the files its steps collect.
pub struct Parent {
    pub work: TempWorkspace,
}

pub fn agent(workflow: &str) -> AgentSpec {
    AgentSpec {
        workflow: Some(workflow.to_owned()),
        profile: Some("direct".to_owned()),
        ..AgentSpec::new("remote".to_owned(), Default::default())
    }
}

pub fn binding(workflow: &str) -> DelegationBinding {
    DelegationBinding {
        workspace_id: WORKSPACE.to_owned(),
        principal_id: PRINCIPAL.to_owned(),
        credential_id: "credential-1".to_owned(),
        workflow_id: workflow.to_owned(),
        config_generation: "generation-1".to_owned(),
        enrollment: "enrollment-1".to_owned(),
        target: "target-1".to_owned(),
    }
}

impl Parent {
    pub fn new() -> Self {
        Parent {
            work: TempWorkspace::new(),
        }
    }

    pub fn receipts(&self) -> DelegationReceipts {
        DelegationReceipts::new(self.work.join("receipts").display().to_string())
    }

    /// The receipt of a turn's delegation, by its parent run.
    pub fn receipt(&self, run_id: &str) -> Option<DelegationReceipt> {
        self.receipts().read(run_id, &format!("{run_id}_step1")).unwrap()
    }

    pub fn options(&self, worker: &Rc<Worker>, workflow: &str) -> OpenDaemonSession {
        OpenDaemonSession {
            require_workflow: false,
            before_admit: None,
            agent: agent(workflow),
            host: Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))),
            cwd: self.work.path().display().to_string(),
            profile: "direct".to_owned(),
            remote_name: "direct".to_owned(),
            transport: Tunnel::to(worker),
            token: "orca.credential-1.secret".to_owned(),
            binding: binding(workflow),
            receipts: self.receipts(),
            ask_permission: None,
            logger: silent_logger(),
            clock: Rc::new(SystemClock),
            poll_ms: Some(5),
            call_timeout_ms: None,
            file_stall_ms: None,
            media_ms: None,
            origin_workspace_id: None,
            enrollment: None,
            on_capacity: None,
            peers: None,
            bridge_finish_ms: None,
        }
    }

    pub async fn open(&self, worker: &Rc<Worker>, workflow: &str) -> Rc<dyn AgentSession> {
        open_daemon_session(self.options(worker, workflow)).await.unwrap()
    }

    pub async fn open_with(
        &self,
        worker: &Rc<Worker>,
        workflow: &str,
        change: impl FnOnce(&mut OpenDaemonSession),
    ) -> Result<Rc<dyn AgentSession>> {
        let mut options = self.options(worker, workflow);
        change(&mut options);
        open_daemon_session(options).await
    }

    /// The turn of a parent run's only step, whose report goes to `<run>.md`.
    pub fn turn(&self, run_id: &str) -> TurnContext {
        TurnContext {
            run_id: run_id.to_owned(),
            step_run_id: format!("{run_id}_step1"),
            delegation_id: format!("{run_id}_step1"),
            node_id: "hand".to_owned(),
            attempt: 1,
            task: format!("task {run_id}"),
            deliverables: vec![TurnDeliverable {
                kind: "report".to_owned(),
                name: Some("report".to_owned()),
                path: self.work.join(&format!("out/{run_id}.md")).display().to_string(),
                required: true,
                media_type: None,
            }],
            ..Default::default()
        }
    }

    /// The report that was brought back for a parent run's step, if any was.
    pub fn report(&self, run_id: &str) -> Option<String> {
        std::fs::read_to_string(self.work.join(&format!("out/{run_id}.md"))).ok()
    }
}

pub fn for_turn(turn: TurnContext) -> PromptOptions {
    PromptOptions {
        timeout_ms: Some(20_000),
        turn: Some(Rc::new(turn)),
        ..Default::default()
    }
}

/// The text of every update the session sends from now on.
pub fn notes(session: &Rc<dyn AgentSession>) -> Rc<RefCell<Vec<String>>> {
    let notes: Rc<RefCell<Vec<String>>> = Rc::default();
    let seen = notes.clone();
    let listening = session.on_update(Box::new(move |update| {
        seen.borrow_mut().push(update.summary.text.clone().unwrap_or_default());
    }));
    listening.detach();
    notes
}
