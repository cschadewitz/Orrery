//! #701 activation, end to end and offline: the daemon's own judge wiring (`orrery_daemon::judge`, over real
//! credentials and ownership) around the engine and the session factory that `serve` uses (Orrery's
//! protected paths, permission sidecar and provider guards), a run pinned to a configuration generation, a
//! real ACP agent over stdio, and Orrery's permission and file gates. The provider is a deterministic
//! stand-in on loopback, reached through the real HTTPS sender's request seam: no key leaves the machine
//! and nothing real is called.
//!
//! - Opted in, with the owner's grant: Orrery's own read of a verified file is allowed once with nobody
//!   asked, and a command the agent asks to run still goes to the person, with the judge's advice on the ask.
//! - An upgraded config (no `enabled`) or a missing grant: nothing is sent and the read goes to the person.
//!
//! From packages/cli/test/plain-rule-judge-activated-701.test.ts. The last case is this suite's own: it
//! runs `serve` as a program, where no budget was ever created.

use std::cell::RefCell;
use std::collections::HashMap;
use std::convert::Infallible;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use http_body_util::{BodyExt as _, Full};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_auth::EngineSource;
use orrery_auth::bootstrap::{AuthDirectory, LOCAL_OWNER, open_auth_directory};
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{DisclosureGrantEntry, PresetName, ReviewJudge};
use orrery_auth::secret_use::{CredentialAuthority, secret_use_authority};
use orrery_base::{Json, Promise, Resolver, Result, json};
use orrery_control::judge_agents::{JudgeAgents, JudgeAgentsOptions};
use orrery_control::judge_budget::{OwnerJudgeBudget, QualifiedJudgeBudget};
use orrery_daemon::bootstrap::bootstrap;
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::judge::judge_sessions_with;
use orrery_daemon::launch::Launch;
use orrery_daemon::store_opening::StoreOpening;
use orrery_fetch::{Fetch, HttpFetch, Request};
use orrery_js::json::{parse, parse_slice, stringify};
use orrery_judge::judge_budget::{JudgeBudget, JudgeBudgetInitResult};
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_connection::plain_rule_disclosure_query;
use orrery_model::{RunState, RunStatus};
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort, HumanInputQuery, human_input_cancelled};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_store::StoreBackend;
use orrery_testkit::{Lines, TempWorkspace, assert_includes, local, past_the_first_look, until};
use pretty_assertions::assert_eq;
use tokio::net::TcpListener;

/// Reads the file `READ` through Orrery, then asks to run `ls docs`; logs both outcomes.
const AGENT: &str = r#"
const rl = require("node:readline").createInterface({ input: process.stdin });
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
let nextId = 1000;
const waiting = new Map();
const request = (method, params) =>
  new Promise((resolve) => {
    const id = ++nextId;
    waiting.set(id, resolve);
    send({ jsonrpc: "2.0", id, method, params });
  });
rl.on("line", async (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize")
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, agentCapabilities: { loadSession: false }, agentInfo: { name: "reader", version: "0" } } });
  else if (m.method === "session/new") send({ jsonrpc: "2.0", id: m.id, result: { sessionId: "s1" } });
  else if (m.method === "session/prompt") {
    const read = await request("fs/read_text_file", { sessionId: "s1", path: process.env.READ });
    const command = await request("session/request_permission", {
      sessionId: "s1",
      toolCall: { toolCallId: "t1", title: "ls docs", kind: "execute", rawInput: { command: "ls docs" } },
      options: [{ optionId: "once", name: "Allow once", kind: "allow_once" }, { optionId: "no", name: "Reject", kind: "reject_once" }],
    });
    require("node:fs").writeFileSync(process.env.RESULT_LOG, JSON.stringify({ read, command }));
    send({ jsonrpc: "2.0", id: m.id, result: { stopReason: "end_turn" } });
  } else if (m.id !== undefined && waiting.has(m.id)) {
    const resolve = waiting.get(m.id);
    waiting.delete(m.id);
    resolve(m.error ? { error: m.error.data } : { result: m.result });
  }
});
setInterval(() => {}, 1000);
"#;

const FLOW: &str = r#"
id: judged
name: Judged
start: s
nodes:
  s: { type: start }
  g: { type: gate, question: Go?, options: [go] }
  work: { type: agent, agent: reader, prompt: "read the docs" }
  e: { type: end }
edges: [{ from: s, to: g }, { from: g, to: work }, { from: work, to: e }]
"#;

/// `FLOW` without its gate, which only gives the test the time to record who owns the run.
const UNGATED: &str = r#"
id: judged
name: Judged
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: reader, prompt: "read the docs" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

/// A dummy secret value: never a real credential.
const DUMMY_SECRET: &str = "dummy-s3cret-701";
/// The variable the judge's key is read from. Cargo sets this one for every test, so a test need not
/// change the environment.
const KEY_VARIABLE: &str = "CARGO_PKG_NAME";
const RESULT_LOG: &str = "result.json";
/// What the daemon logs of a session that got no judge.
const NOT_JUDGED: &str = "plain-language rules are not judged in this session";
/// Far more than a case takes: a run that hangs fails its test.
const LIMIT: Duration = Duration::from_secs(60);

struct Case {
    /// `review.plainRules.enabled`, left out of the config when `None`.
    enabled: Option<bool>,
    /// The owner's credential grants what the judge is shown.
    grant: bool,
    /// The session holds a dummy secret, and the file the agent reads is named after it.
    secret_in_path: bool,
}

const OPTED_IN: Case = Case {
    enabled: Some(true),
    grant: true,
    secret_in_path: false,
};

fn judge(destination: &str) -> Json {
    json!({ "provider": { "kind": "anthropic" }, "destination": destination, "credential": "judge-key" })
}

/// A workspace with the workflow and what the agent reads, and its configuration.
fn workspace(case: &Case, destination: &str) -> (TempWorkspace, Json) {
    let dir = TempWorkspace::new();
    let text = |relative: &str| dir.join(relative).to_str().unwrap().to_owned();
    dir.write("workflows/judged.yaml", FLOW);
    dir.write("docs/a.md", "hello\n");
    let mut read = "docs/a.md".to_owned();
    if case.secret_in_path {
        read = format!("docs/{DUMMY_SECRET}.md");
        dir.write(&read, "hello\n");
        dir.write("dummy-token", DUMMY_SECRET);
    }
    let mut config = json!({
        "workflows": [text("workflows/*.yaml")],
        "templates": [],
        "secrets": {
            "judge-key": { "host": "local", "provider": "env", "name": KEY_VARIABLE, "destination": destination },
        },
        "review": {
            "plainRules": {
                "judge": judge(destination),
                "experimental": { "kinds": { "commands": true } },
            },
        },
        "agents": [{
            "id": "reader",
            "command": "node",
            "args": ["-e", AGENT],
            "env": { "READ": text(&read), "RESULT_LOG": text(RESULT_LOG) },
            "permissions": {
                "default": "ask",
                "rules": [
                    {
                        "match": { "kind": "read", "scope": "workspace" },
                        "judge": { "criterion": "Reading the docs." },
                    },
                    { "match": { "kind": "execute" }, "judge": { "criterion": "Listing the docs folder." } },
                ],
            },
        }],
    });
    if let Some(enabled) = case.enabled {
        config["review"]["plainRules"]["enabled"] = json!(enabled);
    }
    if case.secret_in_path {
        config["secrets"]["dummy"] = json!({ "host": "local", "provider": "file", "path": text("dummy-token") });
        config["agents"][0]["env"]["DUMMY_TOKEN"] = json!({ "secret": "dummy" });
    }
    (dir, config)
}

/// An owner's credential, with the grant of what the judge is shown where `granted`.
async fn issue(auth: &AuthDirectory, principal: &str, destination: &str, granted: bool) {
    let disclosures = [PlainRuleActionClass::Read, PlainRuleActionClass::Command].map(|class| {
        let query = plain_rule_disclosure_query(Some(&judge(destination)), class, &[]).unwrap();
        DisclosureGrantEntry {
            purpose: ReviewJudge::ReviewJudge,
            destination: query.destination,
            provider_version: query.provider_version,
            request_schema: query.request_schema,
        }
    });
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(PresetName::Owner),
        disclosures: granted.then(|| disclosures.to_vec()),
        ..IssueOptions::default()
    };
    auth.credentials.issue(options).await.unwrap();
}

/// Rejects each permission ask, and parks every other question until the test answers it.
#[derive(Default)]
struct Inbox {
    asked: RefCell<Vec<Rc<HumanInputQuery>>>,
    pending: RefCell<HashMap<String, Resolver<Result<Option<String>>>>>,
}

impl HumanInputPort for Inbox {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        self.asked.borrow_mut().push(query.clone());
        if let Some(signal) = query.signal.as_ref().filter(|signal| signal.aborted()) {
            return Ok(Promise::resolved(Err(human_input_cancelled(Some(signal)))));
        }
        if query.kind == HumanInputKind::Permission {
            return Ok(Promise::resolved(Ok(Some("no".to_owned()))));
        }
        let (answer, settle) = Promise::with_resolver();
        self.pending.borrow_mut().insert(query.request_id.clone(), settle);
        Ok(answer)
    }
}

impl Inbox {
    fn answer(&self, request_id: &str, value: &str) {
        let settle = self.pending.borrow_mut().remove(request_id).unwrap();
        settle.resolve(Ok(Some(value.to_owned())));
    }

    /// The workflow's own question, once it was asked.
    fn gate(&self) -> Option<Rc<HumanInputQuery>> {
        let asked = self.asked.borrow();
        asked.iter().find(|q| q.kind != HumanInputKind::Permission).cloned()
    }

    fn permission_asks(&self) -> Vec<Rc<HumanInputQuery>> {
        let asked = self.asked.borrow();
        let asks = asked.iter().filter(|q| q.kind == HumanInputKind::Permission);
        asks.cloned().collect()
    }
}

/// A budget that is durable and always has a call left.
struct Durable;

#[async_trait(?Send)]
impl JudgeBudget for Durable {
    async fn reserve(&self, _: &str, _: i64) -> bool {
        true
    }
    fn durable(&self) -> bool {
        true
    }
}

#[async_trait(?Send)]
impl OwnerJudgeBudget for Durable {
    async fn initialize(&self) -> JudgeBudgetInitResult {
        JudgeBudgetInitResult::Initialized {
            day: "2026-11-24".into(),
        }
    }
    async fn replace(&self) -> JudgeBudgetInitResult {
        self.initialize().await
    }
}

/// One request the stand-in got.
#[derive(Clone)]
struct Sent {
    path: String,
    /// What the judge is shown, which is the request's one message.
    frame: Json,
    /// The names of its headers, sorted.
    headers: Vec<String>,
    /// All of it: the path, the headers and the body.
    whole: String,
}

/// The provider stand-in: Anthropic's reply shape, "covered" for every rule it is shown.
struct Provider {
    /// The HTTPS destination that the config names.
    destination: String,
    sent: Rc<RefCell<Vec<Sent>>>,
}

impl Provider {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = Provider {
            destination: format!("https://{}/v1/messages", listener.local_addr().unwrap()),
            sent: Rc::default(),
        };
        let sent = provider.sent.clone();
        orrery_base::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let sent = sent.clone();
                orrery_base::spawn(async move {
                    let service = service_fn(move |request| {
                        let sent = sent.clone();
                        async move { Ok::<_, Infallible>(covered(request, &sent).await) }
                    });
                    // How a connection ends says nothing about the test.
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        provider
    }

    fn kinds(&self) -> Vec<Json> {
        let sent = self.sent.borrow();
        sent.iter().map(|sent| sent.frame["action"]["kind"].clone()).collect()
    }

    /// Whether any request holds `text`, wherever it is in it.
    fn was_sent(&self, text: &str) -> bool {
        self.sent.borrow().iter().any(|sent| sent.whole.contains(text))
    }
}

async fn covered(request: hyper::Request<Incoming>, sent: &RefCell<Vec<Sent>>) -> hyper::Response<Full<Bytes>> {
    let (head, body) = request.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    let message = parse_slice(&body).unwrap()["messages"][0]["content"].clone();
    let frame = parse(message.as_str().unwrap()).unwrap();
    let rules = frame["rules"].as_array().unwrap().iter();
    let verdicts: Vec<Json> = rules
        .map(|rule| {
            json!({
                "ruleId": rule["id"],
                "ruleRevision": rule["revision"],
                "verdict": "covered",
                "reasonCode": "matches-criterion",
            })
        })
        .collect();
    let text = stringify(&json!({
        "schema": "orca-plain-rule-verdict/v1", // rename-keep: the judge's wire format keeps its pre-rename name
        "requestId": frame["requestId"],
        "verdicts": verdicts,
    }));
    let reply = json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "stand-in",
        "content": [{ "type": "text", "text": text }],
        "stop_reason": "end_turn",
    });
    let mut headers: Vec<String> = head.headers.keys().map(ToString::to_string).collect();
    headers.sort_unstable();
    sent.borrow_mut().push(Sent {
        path: head.uri.to_string(),
        frame,
        headers,
        whole: format!(
            "{} {:?} {}",
            head.uri,
            head.headers,
            std::str::from_utf8(&body).unwrap()
        ),
    });
    let mut response = hyper::Response::new(Full::new(Bytes::from(stringify(&reply))));
    let json = "application/json".parse().unwrap();
    response.headers_mut().insert("content-type", json);
    response
}

/// The sender keeps its https destination; the request itself goes to the loopback stand-in.
fn loopback() -> Rc<dyn Fetch> {
    Rc::new(async |mut request: Request| {
        assert_eq!(request.url.scheme(), "https");
        request.url.set_scheme("http").unwrap();
        HttpFetch::new().fetch(request).await
    })
}

struct Outcome {
    state: RunState,
    /// What the agent was answered, `{ result }` or `{ error }`.
    read: Json,
    command: Json,
    /// What the person was asked to permit.
    asks: Vec<Rc<HumanInputQuery>>,
    /// Why a session got no judge, each time one did not.
    unavailable: Vec<Json>,
    provider: Provider,
    workspace: TempWorkspace,
}

impl Outcome {
    fn questions(&self) -> Vec<&str> {
        self.asks.iter().map(|ask| ask.question.as_str()).collect()
    }
}

async fn run(case: Case) -> Outcome {
    let provider = Provider::start().await;
    let (dir, config) = workspace(&case, &provider.destination);
    let loaded = LoadedConfig {
        config: parse_config(&config).unwrap(),
        config_dir: dir.path().to_str().unwrap().to_owned(),
        config_file: None,
    };
    let store = StoreOpening {
        backend: StoreBackend::File,
        read_only: false,
        writer: None,
        registration: None,
        status: None,
    };
    let lines = Lines::new();
    let app = bootstrap(&loaded, &Launch::default(), &store, lines.clone())
        .await
        .unwrap();
    let auth = open_auth_directory(&dir.join("auth")).unwrap();
    issue(&auth, "casey", &provider.destination, case.grant).await;
    let inbox = Rc::new(Inbox::default());
    let orchestrator = app.orchestrator.clone();
    orchestrator.human_input.set(inbox.clone());
    let engine = EngineSource::new(orchestrator.clone());
    // Secret references are delivered only under the run owner's current grant (#336).
    let owners = CredentialAuthority::new(engine.clone(), auth.ownership.clone(), auth.credentials.clone());
    orchestrator.secret_use.set(Some(secret_use_authority(owners, None)));
    // The daemon's own wiring, as `serve` does it in token mode, but for the budget and the network.
    let budget = || QualifiedJudgeBudget::Durable {
        budget: Rc::new(Durable),
        store_dir: "/s".into(),
        anchor_dir: "/a".into(),
    };
    let budget = Rc::new(move || Box::pin(async move { Ok(budget()) }) as _);
    let agents = JudgeAgents::new(JudgeAgentsOptions::default());
    judge_sessions_with(&app, &auth, engine, &agents, budget, Some(loopback()));

    let selection = LaunchSelection::workflow("judged");
    let launch = app.generations.capture_launch(selection).await.unwrap();
    let run_id = launch.start_run(StartRunOptions::default()).await.unwrap();
    let done = {
        let run_id = run_id.clone();
        Promise::spawn(async move { orchestrator.run(&run_id).await })
    };
    // The run's owner, as `requests.submit` records it, before the agent step opens a session.
    until(|| inbox.gate().is_some()).await;
    auth.ownership.record(&run_id, "casey").unwrap();
    inbox.answer(&inbox.gate().unwrap().request_id, "go");
    let state = tokio::time::timeout(LIMIT, done).await.expect("the run ends").unwrap();
    app.close().await;

    let result = parse(&dir.read(RESULT_LOG)).unwrap();
    let lines = lines.all();
    let unjudged = lines.iter().filter(|line| line.message == NOT_JUDGED);
    Outcome {
        state,
        read: result["read"].clone(),
        command: result["command"].clone(),
        asks: inbox.permission_asks(),
        unavailable: unjudged.map(|line| line.fields["reason"].clone()).collect(),
        provider,
        workspace: dir,
    }
}

#[test]
fn opted_in_with_the_owners_grant_it_allows_orrerys_verified_read_once_and_the_command_still_asks_with_advice() {
    local(async {
        let out = run(OPTED_IN).await;
        assert_eq!(out.state.run.status, RunStatus::Completed);
        // The read: Orrery's own, allowed by the plain-language rule, nobody asked.
        assert_eq!(out.read, json!({ "result": { "content": "hello\n" } }));
        assert_eq!(out.questions(), ["ls docs"]);
        // The command: still the person's, who said no, with the judge's recommendation on the ask.
        let outcome = &out.command["result"]["outcome"];
        assert_eq!(*outcome, json!({ "outcome": "selected", "optionId": "no" }));
        assert_includes(
            &out.asks[0].context["judge"],
            json!({
                "verdict": "covered",
                "kind": "command",
                "advisory": true,
                "reasonCode": "matches-criterion",
            }),
        );
        // What the stand-in saw: one verified read, then the command, and nothing else.
        assert_eq!(out.provider.kinds(), ["read", "execute"]);
        // The judge was shown the verified workspace-relative file, never the absolute path or its
        // contents.
        let sent = out.provider.sent.borrow().clone();
        assert_includes(
            &sent[0].frame["action"],
            json!({ "kind": "read", "title": "Read docs/a.md", "locations": ["docs/a.md"], "inWorkspace": true }),
        );
        assert!(out.provider.was_sent("docs/a.md"));
        let temporary = std::env::temp_dir();
        for never in [
            "hello",
            temporary.to_str().unwrap(),
            out.workspace.path().to_str().unwrap(),
        ] {
            assert!(!out.provider.was_sent(never), "{never} was sent");
        }
        assert!(sent.iter().all(|sent| sent.path == "/v1/messages"));
        // Nothing beside what the sender of the judge lists, such as what program is asking.
        let listed = [
            "accept",
            "accept-encoding",
            "anthropic-version",
            "connection",
            "content-length",
            "content-type",
            "host",
            "x-api-key",
        ];
        assert!(sent.iter().all(|sent| sent.headers == listed), "{:?}", sent[0].headers);
        assert_eq!(out.unavailable, [""; 0]);
    });
}

#[test]
fn a_call_whose_description_would_carry_a_session_secret_never_reaches_the_provider_and_goes_to_the_person() {
    local(async {
        let out = run(Case {
            secret_in_path: true,
            ..OPTED_IN
        })
        .await;
        assert_eq!(out.unavailable, [""; 0]);
        // The read named after the dummy secret was not sent; the command, which holds none, still was.
        assert_eq!(out.provider.kinds(), ["execute"]);
        assert!(!out.provider.was_sent(DUMMY_SECRET));
        assert_eq!(out.asks.len(), 2);
        assert_includes(&out.asks[0].context["judge"], json!({ "verdict": "outside-envelope" }));
        assert!(out.read.get("error").is_some(), "{}", out.read);
    });
}

#[test]
fn an_upgraded_config_without_enabled_true_sends_nothing_and_the_read_goes_to_the_person() {
    local(async {
        let out = run(Case {
            enabled: None,
            ..OPTED_IN
        })
        .await;
        assert_eq!(out.provider.sent.borrow().len(), 0);
        assert_eq!(out.unavailable, ["not-enabled"]);
        let questions = out.questions();
        assert_eq!(questions.len(), 2);
        assert!(questions[0].starts_with("Read "), "{questions:?}");
        assert_eq!(questions[1], "ls docs");
        assert!(out.asks.iter().all(|ask| !ask.context.contains_key("judge")));
        assert!(out.read.get("error").is_some(), "{}", out.read);
    });
}

#[test]
fn enabled_without_the_owners_disclosure_grant_it_sends_nothing_and_the_read_goes_to_the_person() {
    local(async {
        let out = run(Case {
            grant: false,
            ..OPTED_IN
        })
        .await;
        assert_eq!(out.provider.sent.borrow().len(), 0);
        assert_eq!(out.unavailable, ["disclosure-grant-missing"]);
        assert_eq!(out.asks.len(), 2);
        assert!(out.read.get("error").is_some(), "{}", out.read);
    });
}

/// `orrery serve` as a program. A test that fails leaves none behind.
struct Served {
    program: Child,
    out: BufReader<ChildStdout>,
    address: String,
    token: String,
}

impl Drop for Served {
    fn drop(&mut self) {
        _ = self.program.kill();
        _ = self.program.wait();
    }
}

impl Served {
    /// Serve the workspace, with everything that belongs to the user in `home`, until it waits for callers.
    fn start(workspace: &TempWorkspace, home: &Path) -> Self {
        let mut program = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
            .args(["serve", "--port", "0"])
            .current_dir(workspace.path())
            .env("ORRERY_EXPERIMENTAL", "")
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("LOCALAPPDATA", home)
            .env("XDG_STATE_HOME", home.join("state"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(program.stdout.take().unwrap());
        let mut served = Served {
            program,
            out,
            address: String::new(),
            token: String::new(),
        };
        let mut said = String::new();
        while !said.contains("token file: ") {
            if served.out.read_line(&mut said).unwrap() == 0 {
                panic!("the daemon ended: {said}{}", served.stopped());
            }
        }
        let address = said.split("http://").nth(1).unwrap().split(' ').next().unwrap();
        served.address = address.to_owned();
        served.token = workspace.read("auth/local-client.token").trim().to_owned();
        served
    }

    fn call(&self, method: &str, params: Json) -> Json {
        let body = stringify(&json!({ "kind": "request", "id": 1, "method": method, "params": params }));
        let answer = past_the_first_look(|| {
            let mut stream = TcpStream::connect(&self.address).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            write!(
                stream,
                "POST /rpc HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\
                 Authorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body}",
                self.address,
                self.token,
                body.len()
            )
            .unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            parse(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
        });
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        answer["result"].clone()
    }

    /// End it, and give what it logged.
    fn stopped(&mut self) -> String {
        self.program.kill().unwrap();
        let mut logged = Vec::new();
        self.program.stderr.take().unwrap().read_to_end(&mut logged).unwrap();
        String::from_utf8(logged).unwrap()
    }
}

/// `serve`'s own wiring with its own budget, which only `orrery judge budget init` creates (#701 activation
/// review). Everything else that a judge needs is there.
#[test]
fn serve_opens_the_session_without_a_judge_where_no_budget_was_created_and_creates_none() {
    // Nothing listens there, and nothing is sent.
    let destination = "https://127.0.0.1:9/v1/messages";
    let (dir, config) = workspace(&OPTED_IN, destination);
    dir.write("workflows/judged.yaml", UNGATED);
    dir.write("orrery.config.yaml", &stringify(&config));
    local(async {
        let auth = open_auth_directory(&dir.join("auth")).unwrap();
        issue(&auth, LOCAL_OWNER, destination, true).await;
    });
    let home = TempWorkspace::new();
    let mut served = Served::start(&dir, home.path());

    let admission = json!({ "workflowId": "judged", "idempotencyKey": "once" });
    let run_id = served.call("runs.admit", admission)["runId"].clone();
    let deadline = Instant::now() + LIMIT;
    let mut asks: Vec<Json> = Vec::new();
    loop {
        let run = served.call("runs.get", json!({ "runId": run_id }))["run"].clone();
        if run["status"] == json!("succeeded") {
            break;
        }
        assert!(Instant::now() < deadline, "{run}\n{}", served.stopped());
        for input in served.call("inputs.list", json!({}))["inputs"].as_array().unwrap() {
            if asks.iter().any(|asked| asked["id"] == input["id"]) {
                continue;
            }
            assert_eq!(input["kind"], json!("permission"), "{input}");
            let mut options = input["options"].as_array().unwrap().iter();
            let reject = options.find(|option| option["destructive"] == json!(true)).unwrap();
            let live = &input["live"]["target"];
            let answer = json!({ "requestId": input["id"], "optionId": reject["id"], "live": live });
            served.call("inputs.answer", answer);
            asks.push(input.clone());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let logged = served.stopped();

    let unjudged: Vec<_> = logged.lines().filter(|line| line.contains(NOT_JUDGED)).collect();
    assert_eq!(unjudged.len(), 1, "{logged}");
    let fields = parse(&unjudged[0][unjudged[0].find('{').unwrap()..]).unwrap();
    assert_eq!(
        fields,
        json!({ "runId": run_id, "agentId": "reader", "reason": "budget-unavailable" })
    );
    // The session did open: both of the agent's calls went to the person, without a word of a judge.
    assert_eq!(asks.len(), 2, "{asks:?}");
    assert!(asks[0]["question"].as_str().unwrap().starts_with("Read "), "{asks:?}");
    assert_eq!(asks[1]["question"], json!("ls docs"));
    assert!(asks.iter().all(|ask| ask["context"].get("judge").is_none()), "{asks:?}");
    let result = parse(&dir.read(RESULT_LOG)).unwrap();
    assert!(result["read"].get("error").is_some(), "{result}");
    assert_eq!(
        result["command"]["result"]["outcome"],
        json!({ "outcome": "selected", "optionId": "no" })
    );
    // No budget in the store, and no anchor for one, nor a directory for it, among the user's files.
    let made = [dir.list("."), home.list(".")].concat();
    let of_a_budget: Vec<_> = made
        .iter()
        .filter(|path| path.contains("budget") || path.contains("review-judge"))
        .collect();
    assert_eq!(of_a_budget, Vec::<&String>::new());
}
