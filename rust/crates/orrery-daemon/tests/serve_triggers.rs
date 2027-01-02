//! Feedback triggers under `orrery serve` as a program (#1852, #2152; experimental flag
//! `feedback-triggers`): the six methods answer from the workspace's own stores (#454), the
//! poller looks at what is enrolled, and the program gives its leases back when it is told to stop. The
//! TypeScript has no test of `serve` with the flag on; what each part does alone is tested in
//! orrery-triggers and orrery-server.
//!
//! The one binding here has no trigger principal, so the daemon refuses to read its token and sends
//! nothing: no test here talks to GitHub.
#![cfg(unix)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify};
use orrery_model::{FeedbackBinding, FeedbackBindingState};
use orrery_schema::Parse as _;
use orrery_store::FileFeedbackBindingStore;
use orrery_testkit::{TempWorkspace, local, past_the_first_look};
use pretty_assertions::assert_eq;
use rustix::process::{Pid, Signal, kill_process};

const CONFIG: &str = "storeDir: .orrery\nworkflows: ['workflows/*.yaml']\n";
const PROGRAM: &str = "id: program\nname: Program\nversion: '1'\nstart: s\n\
                       nodes: {s: {type: start}, e: {type: end}}\nedges: [{from: s, to: e}]\n";
const BINDING_ID: &str = "fb-serve-0001";
const METHODS: [&str; 6] = [
    "triggers.list",
    "triggers.get",
    "triggers.setEnabled",
    "triggers.settleEffect",
    "intake.list",
    "intake.get",
];
const LEASES: [&str; 2] = ["leases/feedback-dispatch.json", "leases/feedback-intake.json"];

struct Daemon {
    program: Child,
    out: BufReader<ChildStdout>,
    address: String,
    /// The token it wrote for whoever runs it; none where nobody signs in.
    token: Option<String>,
}

impl Daemon {
    /// `flag`: the experimental features to turn on.
    fn start(workspace: &TempWorkspace, flag: &str, options: &[&str]) -> Daemon {
        let mut program = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
            .args(["serve", "--port", "0"])
            .args(options)
            .current_dir(workspace.path())
            .env("ORRERY_EXPERIMENTAL", flag)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(program.stdout.take().unwrap());
        let mut said = |start: &str| loop {
            let mut line = String::new();
            assert_ne!(
                out.read_line(&mut line).unwrap(),
                0,
                "the daemon ended before it said '{start}'"
            );
            if line.starts_with(start) {
                return line.trim_end().to_owned();
            }
        };
        let listening = said("orrery daemon ");
        let address = listening.split("http://").nth(1).unwrap().split(' ').next().unwrap();
        let signing_in = said("authentication: ");
        let token = signing_in.split_once("token file: ");
        Daemon {
            address: address.to_owned(),
            token: token.map(|(_, file)| std::fs::read_to_string(file).unwrap().trim().to_owned()),
            program,
            out,
        }
    }

    /// The whole answer to one call.
    fn call(&self, method: &str, params: Json) -> Json {
        let body = stringify(&json!({ "kind": "request", "id": 1, "method": method, "params": params }));
        past_the_first_look(|| {
            let mut stream = TcpStream::connect(&self.address).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            let token = self.token.as_ref();
            let signed = token.map_or_else(String::new, |token| format!("Authorization: Bearer {token}\r\n"));
            let head = format!(
                "POST /rpc HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n{signed}\
                 Content-Length: {}\r\n\r\n",
                self.address,
                body.len()
            );
            write!(stream, "{head}{body}").unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            parse(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
        })
    }

    fn refusal(&self, method: &str, params: Json) -> String {
        let answer = self.call(method, params);
        answer["error"]["code"]
            .as_str()
            .unwrap_or_else(|| panic!("{answer}"))
            .to_owned()
    }

    fn hello(&self) -> Json {
        let params = json!({ "client": "test/1", "protocol": { "major": 2, "minor": 0 } });
        self.call("hello", params)["result"].clone()
    }

    /// As a service manager stops it. It has to end well, whatever it was doing.
    fn stop(mut self) {
        kill_process(Pid::from_child(&self.program), Signal::TERM).unwrap();
        self.out.read_to_string(&mut String::new()).unwrap();
        assert_eq!(self.program.wait().unwrap().code(), Some(0));
    }
}

/// A test that fails leaves no daemon behind.
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

/// Asks until the answer is there. Only a daemon that never gets there takes the whole time.
fn eventually<T>(mut ask: impl FnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match ask() {
            Ok(answer) => return answer,
            Err(still) => assert!(Instant::now() < deadline, "{still}"),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn workspace() -> TempWorkspace {
    let workspace = TempWorkspace::with_config(CONFIG);
    workspace.write("workflows/program.yaml", PROGRAM);
    workspace
}

/// Enrolled as `orrery triggers enroll` does it, but for the principal its runs would be admitted as.
fn enroll(workspace: &TempWorkspace, workspace_id: &str) {
    enroll_as(workspace, workspace_id, "enrolling");
}

fn enroll_as(workspace: &TempWorkspace, workspace_id: &str, state: &str) {
    let mut binding = json!({
        "v": 1,
        "bindingId": BINDING_ID,
        "revision": 1,
        "provider": "github",
        "repositoryId": 7001,
        "repositoryName": "octo/widgets",
        "workspaceId": workspace_id,
        "state": state,
        "reviewers": [{ "id": 42, "login": "cal" }],
        "tokenAccountId": 6001,
        "sourceSecret": "gh-read",
        "publishSecret": "gh-write",
        "workflowId": "program",
        "agentId": "codex",
        "verify": [["true"]],
        "profileDigest": format!("sha256:{}", "d".repeat(64)),
    });
    // It is there from the moment the enrollment is complete.
    if state != "enrolling" {
        binding["baseline"] = json!({ "maxPrNumber": 0, "completedAt": "1970-01-01T00:00:00.000Z" });
    }
    let binding = FeedbackBinding::parse(&binding).unwrap();
    let bindings = FileFeedbackBindingStore::for_config_dir(workspace.path().to_str().unwrap());
    local(async move { bindings.create(binding).await.unwrap() });
}

/// What the triggers have put in the store, but for the lock files that stay behind a lease.
fn traces(workspace: &TempWorkspace) -> Vec<String> {
    let mut found = workspace.list(".orrery");
    found.retain(|entry| (entry.contains("feedback") || entry.starts_with("intake")) && !entry.ends_with(".lock"));
    found
}

#[test]
fn answers_for_a_workspace_with_nothing_enrolled_and_leaves_no_trace_in_its_store() {
    let workspace = workspace();
    let daemon = Daemon::start(&workspace, "feedback-triggers", &[]);
    assert_eq!(daemon.call("triggers.list", json!({}))["result"]["triggers"], json!([]));
    assert_eq!(
        daemon.refusal("triggers.get", json!({ "bindingId": BINDING_ID })),
        "TRIGGER_NOT_FOUND"
    );

    // No trigger admitted this run, so its row names none.
    let admitted = daemon.call(
        "runs.admit",
        json!({ "workflowId": "program", "idempotencyKey": "once" }),
    );
    let run_id = &admitted["result"]["runId"];
    let listed = daemon.call("runs.list", json!({}))["result"]["runs"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 1, "{admitted}");
    assert_eq!((&listed[0]["id"], listed[0].get("trigger")), (run_id, None));
    let run = daemon.call("runs.get", json!({ "runId": run_id }))["result"]["run"].clone();
    assert_eq!((&run["id"], run.get("trigger")), (run_id, None));

    daemon.stop();
    assert_eq!(traces(&workspace), [""; 0]);
}

#[test]
fn polls_what_is_enrolled_and_gives_its_leases_back_when_it_stops() {
    let workspace = workspace();
    let daemon = Daemon::start(&workspace, "feedback-triggers", &[]);
    let workspace_id = daemon.hello()["identity"]["workspaceId"].clone();
    daemon.stop();
    enroll(&workspace, workspace_id.as_str().unwrap());

    let daemon = Daemon::start(&workspace, "feedback-triggers", &[]);
    // Without a trigger principal there is no token to read: the source fails before any request.
    let listed = eventually(|| {
        let listed = daemon.call("triggers.list", json!({}))["result"]["triggers"].clone();
        match listed[0]["source"]["state"].as_str() {
            Some("failing") => Ok(listed),
            _ => Err(listed.to_string()),
        }
    });
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["bindingId"], json!(BINDING_ID));
    assert_eq!(listed[0]["state"], json!("enrolling"));
    assert_eq!(listed[0]["source"]["reason"], json!("source-secret-unavailable"));
    let trigger = daemon.call("triggers.get", json!({ "bindingId": BINDING_ID }))["result"]["trigger"].clone();
    assert_eq!(trigger["bindingId"], json!(BINDING_ID));
    assert_eq!(trigger["laneViews"], json!([]));
    // It polls the store and drives the lanes, under one lease each, and the stages found a turn.
    let held = eventually(|| {
        let mut held = traces(&workspace);
        held.retain(|entry| entry.starts_with("leases/"));
        held.sort();
        if held == LEASES {
            Ok(held)
        } else {
            Err(format!("{held:?}"))
        }
    });
    assert_eq!(held, LEASES);

    daemon.stop();
    let left = traces(&workspace);
    assert!(!left.iter().any(|entry| entry.starts_with("leases/")), "{left:?}");
}

/// From packages/cli/test/feedback-serve-454.test.ts.
#[test]
fn offers_pause_and_inspect_and_pauses_and_resumes_a_binding_of_its_workspace() {
    let workspace = workspace();
    let daemon = Daemon::start(&workspace, "feedback-triggers", &[]);
    let hello = daemon.hello();
    let offered = hello["methods"].as_array().unwrap();
    for method in METHODS {
        assert!(offered.contains(&json!(method)), "{method}");
    }
    let workspace_id = hello["identity"]["workspaceId"].as_str().unwrap();
    // Paused, so the poller asks GitHub nothing until the test ends.
    enroll_as(&workspace, workspace_id, "disabled");
    let set = |revision: i64, enabled: bool, cancel: Json| {
        let mut params = json!({ "bindingId": BINDING_ID, "revision": revision, "enabled": enabled });
        if cancel != Json::Null {
            params["cancel"] = cancel;
        }
        daemon.call("triggers.setEnabled", params)
    };
    let paused = set(1, false, json!(true))["result"].clone();
    let nothing = json!({
        "bindingId": BINDING_ID, "revision": 1, "state": "disabled", "cancelled": [], "notCancelled": [],
    });
    assert_eq!(paused, nothing);
    // The running pipeline answers it: there is no such effect, rather than nobody to ask.
    let settle = json!({ "bindingId": BINDING_ID, "effectId": "push-none", "reason": "effect-uncertain" });
    assert_eq!(daemon.refusal("triggers.settleEffect", settle), "REVISION_STALE");
    let listed = daemon.call("intake.list", json!({ "bindingId": BINDING_ID }));
    assert_eq!(listed["result"]["events"], json!([]));
    let missing = json!({ "bindingId": BINDING_ID, "eventId": "iev_none" });
    assert_eq!(daemon.refusal("intake.get", missing), "TRIGGER_NOT_FOUND");
    assert_eq!(set(7, true, Json::Null)["error"]["code"], json!("REVISION_STALE"));
    assert_eq!(set(1, true, Json::Null)["result"]["state"], json!("enabled"));
    let bindings = FileFeedbackBindingStore::for_config_dir(workspace.path().to_str().unwrap());
    let stored = local(async move { bindings.get(BINDING_ID).await.unwrap().unwrap() });
    assert_ne!(stored.state, FeedbackBindingState::Disabled);
    daemon.stop();
}

#[test]
fn knows_no_triggers_without_the_flag_or_where_it_may_not_run_them() {
    let workspace = workspace();
    let daemon = Daemon::start(&workspace, "", &[]);
    let workspace_id = daemon.hello()["identity"]["workspaceId"].clone();
    daemon.stop();
    enroll(&workspace, workspace_id.as_str().unwrap());

    // Without the flag an owner does not hold the permission either, and that is refused first.
    for (flag, options, refusal) in [
        ("", &[][..], "AUTH_FORBIDDEN"),
        ("", &["--unauthenticated-loopback"], "AUTH_FORBIDDEN"),
        ("feedback-triggers", &["--read-only"], "PROTOCOL_METHOD"),
        ("feedback-triggers", &["--unauthenticated-loopback"], "PROTOCOL_METHOD"),
    ] {
        let daemon = Daemon::start(&workspace, flag, options);
        for (method, params) in [
            ("triggers.list", json!({})),
            ("triggers.get", json!({ "bindingId": BINDING_ID })),
            (
                "triggers.setEnabled",
                json!({ "bindingId": BINDING_ID, "revision": 1, "enabled": false }),
            ),
            (
                "triggers.settleEffect",
                json!({ "bindingId": BINDING_ID, "effectId": "push-none", "reason": "effect-uncertain" }),
            ),
            ("intake.list", json!({ "bindingId": BINDING_ID })),
            ("intake.get", json!({ "bindingId": BINDING_ID, "eventId": "iev_none" })),
        ] {
            assert_eq!(daemon.refusal(method, params), refusal, "{method} {flag:?} {options:?}");
        }
        let hello = daemon.hello();
        let methods = hello["methods"].as_array().unwrap().iter();
        let triggers: Vec<_> = methods
            .filter(|name| METHODS.contains(&name.as_str().unwrap()))
            .collect();
        assert!(triggers.is_empty(), "{triggers:?}");
        daemon.stop();
        assert_eq!(traces(&workspace), [""; 0], "{flag:?} {options:?}");
    }
}
