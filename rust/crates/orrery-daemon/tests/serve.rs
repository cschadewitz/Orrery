//! `orrery serve` as a program: it says where it listens, answers, and stops when it is told to.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use orrery_base::{Json, json};
use orrery_testkit::{TempWorkspace, past_the_first_look, without_old_names};
use pretty_assertions::assert_eq;

const AUTHENTICATION: &str = "authentication: ";

struct Daemon {
    program: Child,
    out: BufReader<ChildStdout>,
    /// What it said up to the line about authentication, its last one before it waits.
    said: Vec<String>,
}

fn program(workspace: &TempWorkspace) -> Command {
    let mut program = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"));
    program
        .args(["serve", "--port", "0"])
        .current_dir(workspace.path())
        .env("ORRERY_EXPERIMENTAL", "")
        .env("HOME", workspace.path())
        .env("LOCALAPPDATA", workspace.path())
        .env("XDG_STATE_HOME", workspace.path());
    program
}

impl Daemon {
    fn start(workspace: &TempWorkspace, options: &[&str]) -> Daemon {
        Daemon::with_features(workspace, "", options)
    }

    fn with_features(workspace: &TempWorkspace, features: &str, options: &[&str]) -> Daemon {
        Daemon::spawn(program(workspace).args(options).env("ORRERY_EXPERIMENTAL", features))
    }

    /// Started by the CLI of the checkout at `assets`.
    fn start_from(assets: &TempWorkspace, workspace: &TempWorkspace, options: &[&str]) -> Daemon {
        let host = json!({
            "node": "node",
            "nodeArgs": [],
            "cli": "main.js",
            "pluginHost": "plugin-host.ts",
            "assets": assets.path(),
            "version": "1.2.3",
        });
        let host = orrery_js::json::stringify(&host);
        Daemon::spawn(program(workspace).args(options).env("ORRERY_DAEMON_HOST", host))
    }

    fn spawn(program: &mut Command) -> Daemon {
        let mut program = program.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(program.stdout.take().unwrap());
        let mut said = Vec::new();
        while !said
            .last()
            .is_some_and(|line: &String| line.starts_with(AUTHENTICATION))
        {
            let mut line = String::new();
            if out.read_line(&mut line).unwrap() == 0 {
                let mut error = String::new();
                program.stderr.take().unwrap().read_to_string(&mut error).unwrap();
                panic!("the daemon ended with {:?}: {error}", program.wait().unwrap());
            }
            said.push(line.trim_end().to_owned());
        }
        Daemon { program, out, said }
    }

    /// `127.0.0.1:<port>`, from the first line.
    fn address(&self) -> &str {
        let after = self.said[0].split("http://").nth(1).unwrap();
        after.split(' ').next().unwrap()
    }

    /// The status and the body of one request.
    fn request(&self, method: &str, path: &str, token: Option<&str>, body: &str) -> (u16, Json) {
        let (head, body) = self.exchange(method, path, token, body);
        (head[9..12].parse().unwrap(), orrery_js::json::parse(&body).unwrap())
    }

    /// The status line with the headers, and the body, of one request.
    fn exchange(&self, method: &str, path: &str, token: Option<&str>, body: &str) -> (String, String) {
        let mut stream = TcpStream::connect(self.address()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n",
            self.address()
        );
        if let Some(token) = token {
            head += &format!("Authorization: Bearer {token}\r\n");
        }
        write!(stream, "{head}Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), body.to_owned())
    }

    /// The token the daemon wrote for whoever runs it.
    fn token(&self) -> String {
        let file = self.said.last().unwrap().rsplit_once("token file: ").unwrap().1;
        std::fs::read_to_string(file).unwrap().trim().to_owned()
    }

    fn call(&self, method: &str, token: Option<&str>, params: Json) -> (u16, Json) {
        let body = json!({ "kind": "request", "id": 1, "method": method, "params": params });
        let body = orrery_js::json::stringify(&body);
        let mut status = 0;
        let answer = past_the_first_look(|| {
            let (code, answer) = self.request("POST", "/rpc", token, &body);
            status = code;
            answer
        });
        (status, answer)
    }

    fn hello(&self, token: Option<&str>) -> (u16, Json) {
        let params = json!({ "client": "test/1", "protocol": { "major": 2, "minor": 0 } });
        self.call("hello", token, params)
    }

    #[cfg(unix)]
    fn signal(&self, signal: rustix::process::Signal) {
        let pid = rustix::process::Pid::from_child(&self.program);
        rustix::process::kill_process(pid, signal).unwrap();
    }

    fn ended(mut self) -> ExitStatus {
        self.out.read_to_string(&mut String::new()).unwrap();
        self.program.wait().unwrap()
    }
}

#[cfg(unix)]
#[test]
fn answers_with_the_local_token_until_it_is_told_to_stop() {
    use rustix::process::Signal;

    for signal in [Signal::INT, Signal::TERM] {
        let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
        let daemon = Daemon::start(&workspace, &[]);
        assert_eq!(daemon.request("GET", "/health", None, ""), (200, json!({ "ok": true })));
        assert_eq!(daemon.hello(None).1["error"]["code"], json!("AUTH_REQUIRED"));
        let (status, answer) = daemon.hello(Some(&daemon.token()));
        assert_eq!((status, &answer["ok"]), (200, &json!(true)));
        let store = workspace.join(".orrery").to_string_lossy().into_owned();
        assert_eq!(answer["result"]["storeDir"], json!(store));
        daemon.signal(signal);
        assert_eq!(daemon.ended().code(), Some(0));
    }
}

#[test]
fn asks_nobody_to_sign_in_when_the_owner_said_so() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let mut daemon = Daemon::start(&workspace, &["--unauthenticated-loopback"]);
    assert_eq!(daemon.hello(None).1["ok"], json!(true));
    let begins = [
        "orrery daemon ",
        "serving ",
        "serving the plan: plans.list, plan.get, ",
        "driving runs: ",
        AUTHENTICATION,
    ];
    assert_eq!(daemon.said.len(), begins.len(), "{:?}", daemon.said);
    for (line, begin) in daemon.said.iter().zip(begins) {
        assert!(line.starts_with(begin), "{line}");
    }
    assert!(!workspace.join("auth").exists());
    daemon.program.kill().unwrap();
    daemon.ended();
}

#[test]
fn knows_the_nodes_that_only_some_daemons_run() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\nworkflows: ['workflows/*.yaml']\n");
    let workflow = "
id: nodes
name: nodes
start: s
nodes:
  s: { type: start }
  evidence: { type: 'custom:memory-evidence' }
  consolidate: { type: 'custom:memory-consolidate' }
  load: { type: 'custom:feedback-load' }
  e: { type: end }
edges:
  - { from: s, to: evidence }
  - { from: evidence, to: consolidate }
  - { from: consolidate, to: load }
  - { from: load, to: e }
";
    workspace.write("workflows/nodes.yaml", workflow);
    let mut daemon = Daemon::start(&workspace, &["--unauthenticated-loopback"]);
    daemon.program.kill().unwrap();
    let mut logged = String::new();
    daemon
        .program
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut logged)
        .unwrap();
    assert!(!logged.contains("no executor is registered"), "{logged}");
    daemon.ended();
}

#[test]
fn says_who_the_caller_is_and_what_it_may_call_where_callers_sign_in() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let mut daemon = Daemon::start(&workspace, &[]);
    let token = daemon.token();
    let ask = |method: &str, params: Json| daemon.call(method, Some(&token), params).1;
    let hello = daemon.hello(Some(&token)).1;
    let discovery = &ask("operator.discover", json!({}))["result"];
    assert_eq!(discovery["target"], hello["result"]["identity"]);
    assert_eq!(discovery["authentication"], json!("credential"));
    let listed = |list: &Json, name: &str| list.as_array().unwrap().contains(&json!(name));
    for method in ["operator.discover", "operator.page", "runs.list"] {
        assert!(listed(&discovery["allOperations"], method), "{method}: {discovery}");
        assert!(listed(&hello["result"]["methods"], method), "{method}");
    }
    let config = &ask("operator.config", json!({ "target": discovery["target"] }))["result"];
    assert_eq!(config["target"], discovery["target"]);
    let unknown = ask("operator.discover", json!({ "principal": "someone else" }));
    assert_eq!(unknown["error"]["code"], json!("PROTOCOL_MESSAGE"));
    assert_eq!(
        daemon.call("operator.discover", None, json!({})).1["error"]["code"],
        json!("AUTH_REQUIRED")
    );
    daemon.program.kill().unwrap();
    daemon.ended();
}

/// The operator's probe for refused credentials (#392), a program that stays JavaScript, against this daemon: a
/// request without a credential, one with a malformed and one with an unknown one are refused before anything is
/// read, and each leaves its record in the audit log. From tools/test/auth-negative-probe.test.js: its cases of the
/// real daemon. The others are about the probe itself.
mod credential_probe {
    use std::path::Path;

    use pretty_assertions::assert_eq;

    use super::*;

    const APPROVAL: &str = "https://github.com/cschadewitz/Orrery/issues/392#issuecomment-1";
    /// The id of the probe's unknown credential.
    const FIXTURE_ID: &str = "negfix392zzz";

    fn probe() -> String {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap();
        let probe = repository.join("tools/auth-negative-test/probe.js");
        probe.into_os_string().into_string().unwrap()
    }

    /// How node ended, and the JSON it wrote.
    fn node(args: &[&str]) -> (Option<i32>, Json) {
        let output = Command::new("node").args(args).output().unwrap();
        let said = String::from_utf8(output.stdout).unwrap();
        let said = orrery_js::json::parse(&said)
            .unwrap_or_else(|_| panic!("{said:?}: {}", String::from_utf8_lossy(&output.stderr)));
        (output.status.code(), said)
    }

    fn text(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    /// The reasons of the refusals in the audit log, once it has `count`.
    fn denials(workspace: &TempWorkspace, count: usize) -> Vec<Json> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let log = std::fs::read_to_string(workspace.join("auth/audit.jsonl")).unwrap_or_default();
            // The last line may be half written.
            let records = log.lines().filter_map(|line| orrery_js::json::parse(line).ok());
            let denied = records.filter(|record| record["event"] == json!("authn.denied"));
            let reasons: Vec<Json> = denied.map(|record| record["reason"].clone()).collect();
            if reasons.len() >= count {
                return reasons;
            }
            assert!(Instant::now() < deadline, "{log}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// What the probe makes of its evidence beside the daemon's audit log.
    fn correlated(workspace: &TempWorkspace, evidence: &Path) -> (Option<i32>, Json) {
        let (log, out) = (workspace.join("auth/audit.jsonl"), workspace.join("correlation.json"));
        let args = [
            "--evidence",
            text(evidence),
            "--audit-log",
            text(&log),
            "--out",
            text(&out),
        ];
        node(&[&[probe().as_str(), "correlate"], &args[..]].concat())
    }

    #[test]
    fn is_refused_three_times_at_the_credential_step_with_matching_audit_records_and_no_other_effect() {
        let workspace = TempWorkspace::with_config("storeDir: .orrery\nworkflows: ['workflows/*.yaml']\n");
        workspace.write("workflows/program.yaml", PROGRAM);
        let mut daemon = Daemon::start(&workspace, &[]);
        let token = daemon.token();
        let started = daemon
            .call("runs.start", Some(&token), json!({ "workflowId": "program" }))
            .1;
        assert_eq!(started["ok"], json!(true), "{started}");
        let runs = || {
            let listed = daemon.call("runs.list", Some(&token), json!({})).1;
            let runs = listed["result"]["runs"].as_array().unwrap().iter();
            runs.map(|run| run["id"].clone()).collect::<Vec<_>>()
        };
        let before = runs();
        assert_eq!(before.len(), 1);

        let endpoint = format!("http://{}/rpc", daemon.address());
        let confirm = format!("auth-negative-392@{}", daemon.address());
        let dir = workspace.join("evidence");
        let args = [
            "--endpoint",
            &endpoint,
            "--confirm",
            &confirm,
            "--approval-ref",
            APPROVAL,
        ];
        let (code, evidence) = node(&[&[&probe(), "run", "--evidence-dir", text(&dir)], &args[..]].concat());
        assert_eq!(
            (code, &evidence["outcome"]),
            (Some(0), &json!("all-rejected")),
            "{evidence}"
        );
        let requests = evidence["requests"].as_array().unwrap().iter();
        let answers: Vec<_> = requests
            .map(|request| ["verdict", "status", "code", "bodyId", "connection"].map(|field| request[field].clone()))
            .collect();
        let refused = ["AUTH_REQUIRED", "AUTH_INVALID", "AUTH_INVALID"];
        let refused = refused.map(|code| {
            [
                json!("rejected-at-credential-check"),
                json!(401),
                json!(code),
                json!(0),
                json!("close"),
            ]
        });
        assert_eq!(answers, refused);
        let secret = token.rsplit('.').next().unwrap();
        assert!(!orrery_js::json::stringify(&evidence).contains(secret));

        assert_eq!(denials(&workspace, 3), ["missing", "malformed", "unknown"]);
        let (code, found) = correlated(&workspace, &dir.join("evidence.json"));
        assert_eq!(code, Some(0), "{found}");
        assert_eq!(found["verdict"], json!("daemon-credential-boundary-confirmed"));
        assert_eq!(found["matches"][2]["fixtureCredentialId"], json!(FIXTURE_ID));
        // The one valid session is untouched: it still works and sees the same runs.
        assert_eq!(runs(), before);
        daemon.program.kill().unwrap();
        daemon.ended();
    }

    #[test]
    fn is_refused_at_the_transport_gate_and_not_the_credential_step_when_the_host_is_not_loopback() {
        let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
        let mut daemon = Daemon::start(&workspace, &[]);
        let script = "const { pathToFileURL } = await import('node:url'); \
                      const { parseEndpoint, runProbes, sendOnce } = await import(pathToFileURL(process.argv[1])); \
                      const send = (e, probe, id) => sendOnce({ ...e, host: 'agent-01.example' }, probe, id); \
                      const [, , endpoint, approvalRef] = process.argv; \
                      console.log(JSON.stringify(await runProbes(parseEndpoint(endpoint), { approvalRef, send })));";
        let endpoint = format!("http://{}/rpc", daemon.address());
        let (_, evidence) = node(&["--input-type=module", "-e", script, &probe(), &endpoint, APPROVAL]);
        assert_eq!(evidence["outcome"], json!("rejected-at-transport-gate"), "{evidence}");
        assert_eq!(
            [&evidence["exitCode"], &evidence["requestsSent"]],
            [&json!(2), &json!(1)]
        );
        assert_eq!(denials(&workspace, 1), ["host-not-loopback"]);
        let file = workspace.join("evidence.json");
        std::fs::write(&file, orrery_js::json::stringify(&evidence)).unwrap();
        let (code, found) = correlated(&workspace, &file);
        assert_eq!((code, &found["verdict"]), (Some(5), &json!("not-confirmed")));
        daemon.program.kill().unwrap();
        daemon.ended();
    }
}

#[test]
fn lists_its_remotes_unless_it_may_not_write_its_workspace() {
    let config = "storeDir: .orrery\nremotes:\n  - id: member\n    destination: ops@member.example\n";
    let workspace = TempWorkspace::with_config(config);
    for (options, code) in [
        (&["--unauthenticated-loopback"][..], None),
        (&["--unauthenticated-loopback", "--read-only"], Some("PROTOCOL_METHOD")),
    ] {
        let mut daemon = Daemon::start(&workspace, options);
        let answer = daemon.call("remotes.list", None, json!({})).1;
        match code {
            Some(code) => assert_eq!(answer["error"]["code"], json!(code)),
            None => assert_eq!(answer["result"]["remotes"][0]["enrollment"], json!({ "state": "none" })),
        }
        daemon.program.kill().unwrap();
        daemon.ended();
    }
}

#[test]
fn keeps_project_memory_and_the_coordinators_threads_with_their_flags_on() {
    let config = "\
storeDir: .orrery
agents:
  - id: helper
    command: no-such-agent
memory:
  repo: github.com/example/work
coordinator:
  agent: helper
";
    let workspace = TempWorkspace::with_config(config);
    let open = ["--unauthenticated-loopback"];

    let methods = |daemon: &Daemon| -> Vec<String> {
        let greeted = daemon.hello(None).1;
        orrery_js::json::from_value(greeted["result"]["methods"].clone()).unwrap()
    };
    let named = |name: &String| name.starts_with("memory.") || name.starts_with("coordinator.");

    let mut plain = Daemon::start(&workspace, &open);
    assert_eq!(methods(&plain).iter().filter(|name| named(name)).count(), 0);
    plain.program.kill().unwrap();
    plain.ended();

    let mut daemon = Daemon::with_features(&workspace, "project-memory,coordinator", &open);
    assert_eq!(methods(&daemon).iter().filter(|name| named(name)).count(), 27);
    let note = json!({ "kind": "convention", "text": "Tests run in parallel" });
    let kept = daemon.call("memory.add", None, note).1;
    assert_eq!(kept["ok"], json!(true), "{kept}");
    let listed = daemon.call("memory.list", None, json!({})).1;
    assert_eq!(
        listed["result"]["entries"][0]["text"],
        json!("Tests run in parallel"),
        "{listed}"
    );
    let opened = daemon.call("coordinator.threads.open", None, json!({})).1;
    assert_eq!(opened["ok"], json!(true), "{opened}");
    let threads = daemon.call("coordinator.threads.list", None, json!({})).1;
    assert_eq!(
        threads["result"]["threads"].as_array().map(Vec::len),
        Some(1),
        "{threads}"
    );
    daemon.program.kill().unwrap();
    daemon.ended();
}

const PROGRAM: &str = "id: program\nname: Program\nversion: '1'\nstart: s\n\
                       nodes: {s: {type: start}, e: {type: end}}\nedges: [{from: s, to: e}]\n";

#[test]
fn admits_one_run_for_a_key_and_drives_it() {
    let workspace = TempWorkspace::with_config(
        "storeDir: .orrery\nprogram: { itemWorkflow: program }\nworkflows: ['workflows/*.yaml']\n",
    );
    workspace.write("workflows/program.yaml", PROGRAM);
    let mut daemon = Daemon::start(&workspace, &[]);
    let token = daemon.token();
    let call = |method: &str, params: Json| daemon.call(method, Some(&token), params).1;
    let hello = daemon.hello(Some(&token)).1["result"].clone();
    assert_eq!(
        hello["admitFields"],
        json!([
            "origin",
            "gitRef",
            "sensitiveVars",
            "protectedValues",
            "expectedGitRefObject"
        ])
    );
    let named = hello["capabilities"].as_array().unwrap().iter();
    let named = named.map(|name| name.as_str().unwrap());
    let named: Vec<_> = named.filter(|name| !name.starts_with("operator.")).take(6).collect();
    assert_eq!(
        named,
        [
            "continuations.get",
            "runs.continue",
            "continuations.reconcile",
            "runs.admit",
            "admissions.get",
            "admissions.reconcile"
        ]
    );

    let admission = json!({ "workflowId": "program", "idempotencyKey": "once" });
    let admitted = call("runs.admit", admission.clone())["result"].clone();
    assert_eq!(admitted["state"], json!("accepted"), "{admitted}");
    assert_eq!(call("runs.admit", admission)["result"], admitted);
    let receipt = call("admissions.get", json!({ "operationId": admitted["operationId"] }));
    assert_eq!(receipt["result"]["result"]["runId"], admitted["runId"]);
    let found = call("admissions.find", json!({ "idempotencyKey": "once" }));
    assert_eq!(found["result"]["operationId"], admitted["operationId"]);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let run = call("runs.get", json!({ "runId": admitted["runId"] }))["result"]["run"].clone();
        if run["status"] == json!("succeeded") {
            break;
        }
        assert!(Instant::now() < deadline, "{run}");
        std::thread::sleep(Duration::from_millis(20));
    }

    // What an operator's tools see of it.
    let page = |collection: &str, more: Json| {
        let mut params = json!({ "target": hello["identity"], "collection": collection });
        let (into, from) = (params.as_object_mut().unwrap(), more.as_object().unwrap());
        into.extend(from.clone());
        let page = call("operator.page", params);
        assert_eq!(page["ok"], json!(true), "{collection}: {page}");
        page["result"]["items"].as_array().unwrap().clone()
    };
    let run_id = &admitted["runId"];
    let runs = page("runs", json!({}));
    assert_eq!((&runs[0]["id"], &runs[0]["status"]), (run_id, &json!("succeeded")));
    let of_the_run = json!({ "runId": run_id });
    assert!(page("runs", of_the_run.clone())[0]["continuationState"].is_string());
    let kinds = |rows: Vec<Json>| -> Vec<String> {
        let kinds = rows.iter().map(|row| row["kind"].as_str().unwrap().to_owned());
        kinds.collect()
    };
    let events = kinds(page("events", of_the_run.clone()));
    assert_eq!(events[0], "run.created");
    assert_eq!(events.last().unwrap(), "run.completed");
    assert!(!page("provenance", of_the_run.clone()).is_empty());
    assert_eq!(kinds(page("inputs", of_the_run.clone())), [""; 0]);
    assert_eq!(kinds(page("graph", of_the_run)), ["start", "end", "edge"]);
    assert_eq!(kinds(page("workflows", json!({}))), ["workflow"]);
    assert!(kinds(page("choices", json!({}))).contains(&"item-workflow".to_owned()));
    let launch = json!({ "target": hello["identity"], "purpose": "workflow", "workflowId": "program", "vars": {} });
    let checked = call("operator.preflight", launch);
    assert_eq!(checked["result"]["validation"]["ok"], json!(true), "{checked}");

    // A client's guard: another workspace than this one is refused before anything is claimed.
    let mut scope = json!({ "workspaceId": hello["identity"]["workspaceId"], "principalId": "local-owner" });
    let elsewhere = json!({ "workspaceId": "00000000-0000-4000-8000-000000000001", "principalId": "local-owner" });
    let fence = |scope: &Json| {
        let params = json!({ "idempotencyKey": "never", "workflowId": "program", "expectedScope": scope });
        call("admissions.fence", params)
    };
    assert_eq!(fence(&elsewhere)["error"]["code"], json!("AUTH_FORBIDDEN"));
    assert_eq!(
        call("admissions.find", json!({ "idempotencyKey": "never" }))["result"],
        json!({ "state": "absent" })
    );
    let fenced = fence(&scope);
    assert_eq!(fenced["result"]["result"]["state"], json!("fenced"), "{fenced}");
    let refused = call(
        "runs.admit",
        json!({ "workflowId": "program", "idempotencyKey": "never" }),
    );
    assert_eq!(refused["error"]["code"], json!("RETRY_CONFLICT"), "{refused}");
    scope["workspaceId"] = json!("00000000-0000-4000-8000-000000000001");
    let other = json!({ "workflowId": "program", "expectedScope": scope });
    assert_eq!(call("runs.admit", other)["error"]["code"], json!("AUTH_FORBIDDEN"));
    assert_eq!(
        call("runs.list", json!({}))["result"]["runs"].as_array().unwrap().len(),
        1
    );
    daemon.program.kill().unwrap();
    daemon.ended();
}

/// An agent over ACP that takes its time over each prompt: `sh -c SLOW_AGENT sh <seconds> <file>`. It makes
/// the file when it has the prompt.
#[cfg(unix)]
const SLOW_AGENT: &str = r#"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{},"authMethods":[]}' ;;
    *'"method":"session/new"'*) result='{"sessionId":"one"}' ;;
    *'"method":"session/prompt"'*) : > "$2"; sleep "$1"; result='{"stopReason":"end_turn"}' ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"#;

/// Stops a daemon while its run waits for an agent that needs `seconds`, and that goes on with its turn when
/// it is told to end if it is `deaf`: how long that took, and the events of the run.
#[cfg(unix)]
fn stopped_in_a_turn(seconds: &str, deaf: bool) -> (Duration, Vec<String>) {
    let agent = if deaf { "trap '' TERM\n" } else { "" }.to_owned() + SLOW_AGENT;
    let agent = json!({
        "id": "slow",
        "name": "Slow",
        "command": "sh",
        "args": ["-c", agent, "sh", seconds, "asked"],
        "permissions": { "default": "allow" },
    });
    let workspace = TempWorkspace::with_config(&format!(
        "storeDir: .orrery\nworkflows: ['workflows/*.yaml']\nagents: [{}]\n",
        orrery_js::json::stringify(&agent)
    ));
    workspace.write(
        "workflows/turn.yaml",
        "id: turn\nname: Turn\nversion: '1'\nstart: s\n\
         nodes: {s: {type: start}, a: {type: agent, agent: {id: slow}, prompt: Go}, e: {type: end}}\n\
         edges: [{from: s, to: a}, {from: a, to: e}]\n",
    );
    let daemon = Daemon::start(&workspace, &[]);
    let token = daemon.token();
    let admission = json!({ "workflowId": "turn", "idempotencyKey": "once" });
    let (_, admitted) = daemon.call("runs.admit", Some(&token), admission);
    let run_id = admitted["result"]["runId"].as_str();
    let log = format!(".orrery/runs/{}.jsonl", run_id.unwrap_or_else(|| panic!("{admitted}")));
    let events = || -> Vec<String> {
        let log = std::fs::read_to_string(workspace.path().join(&log)).unwrap_or_default();
        let events = log.lines().map(|line| orrery_js::json::parse(line).unwrap());
        events.map(|event| event["type"].as_str().unwrap().to_owned()).collect()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while !workspace.path().join("asked").exists() {
        assert!(Instant::now() < deadline, "{:?}", events());
        std::thread::sleep(Duration::from_millis(10));
    }
    let told = Instant::now();
    daemon.signal(rustix::process::Signal::TERM);
    assert!(daemon.ended().success());
    (told.elapsed(), events())
}

/// The log stays as it was when the daemon was told to stop, also when the turn ends before the daemon does
/// (#2597). An agent that ends when it is told to is not waited for. One that does not has until its turn
/// ends, but no more than 2 s, as in Node.
#[cfg(unix)]
#[test]
fn records_nothing_of_a_turn_that_ends_once_it_is_told_to_stop() {
    for (seconds, deaf, limits) in [
        ("30", false, 0..2000),
        ("0.8", true, 500..2000),
        ("30", true, 2000..6000),
    ] {
        let (took, events) = stopped_in_a_turn(seconds, deaf);
        assert_eq!(events.last().unwrap(), "agent.turn.started", "{events:?}");
        assert!(limits.contains(&took.as_millis()), "{seconds}, deaf {deaf}: {took:?}");
    }
}

const GATED: &str = "id: gated\nname: Gated\nversion: '1'\nstart: s\n\
                     nodes: {s: {type: start}, g: {type: gate, question: Go?, options: [go]}, e: {type: end}}\n\
                     edges: [{from: s, to: g}, {from: g, to: e}]\n";

/// A submitted request is one run, which a keyed continuation takes past its question. An updater that asks
/// learns when nothing runs here any more, and holds new work back from then on.
#[test]
fn submits_a_request_continues_its_run_and_says_when_it_is_idle() {
    let workspace = TempWorkspace::with_config(
        "storeDir: .orrery\nprogram: { workflow: gated, itemWorkflow: gated }\nworkflows: ['workflows/*.yaml']\n",
    );
    workspace.write("workflows/gated.yaml", GATED);
    let mut daemon = Daemon::start(&workspace, &[]);
    let token = daemon.token();
    let call = |method: &str, params: Json| daemon.call(method, Some(&token), params).1;
    let until = |run_id: &Json, status: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let got = call("runs.get", json!({ "runId": run_id }));
            // The run reads as waiting once its question is recorded, a moment before it has paused there and
            // can be continued.
            let there = status != "waiting" || got["result"]["continuation"].is_object();
            if got["result"]["run"]["status"] == json!(status) && there {
                return got["result"].clone();
            }
            assert!(Instant::now() < deadline, "{got}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let request = json!({ "title": "A request", "body": "Do it.", "idempotencyKey": "submitted" });
    let submitted = call("requests.submit", request.clone());
    assert_eq!(submitted["result"]["state"], json!("accepted"), "{submitted}");
    let run_id = &submitted["result"]["runId"];
    assert_eq!(call("requests.submit", request)["result"], submitted["result"]);
    let listed = call("requests.admissions", json!({}));
    assert_eq!(listed["result"], json!({ "admissions": [submitted["result"]] }));

    let paused = until(run_id, "waiting");
    assert_eq!(paused["admissionExecution"], json!({ "state": "started" }));
    let input = call("inputs.list", json!({ "runId": run_id }))["result"]["inputs"][0]["id"].clone();
    let continuation = json!({
        "command": {
            "runId": run_id,
            "expectedBoundary": paused["continuation"]["expectedBoundary"],
            "decision": { "requestId": input, "optionId": "go" },
        },
        "retry": { "idempotencyKey": "continued" },
    });
    let continued = call("runs.continue", continuation.clone());
    assert_eq!(continued["ok"], json!(true), "{continued}");
    until(run_id, "succeeded");
    assert_eq!(
        call("runs.continue", continuation)["result"]["result"]["continuationId"],
        continued["result"]["result"]["continuationId"]
    );

    let identity = daemon.hello(Some(&token)).1["result"]["identity"].clone();
    let target = json!({
        "workspaceId": identity["workspaceId"],
        "instanceId": identity["instanceId"],
        "processId": daemon.program.id(),
    });
    let updater = |action: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let params = json!({ "action": action, "token": "updater", "target": target });
            let answer = call("maintenance.runtime", params);
            if answer["result"]["outcome"] != json!("blocked") {
                return answer["result"].clone();
            }
            assert!(Instant::now() < deadline, "{answer}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    assert_eq!(updater("prepare")["outcome"], json!("held"));
    let refused = call("runs.admit", json!({ "workflowId": "gated" }));
    assert_eq!(refused["ok"], json!(false), "{refused}");
    assert_eq!(updater("resume")["outcome"], json!("released"));
    let admitted = call("runs.admit", json!({ "workflowId": "gated" }));
    assert_eq!(admitted["result"]["state"], json!("accepted"), "{admitted}");
    daemon.program.kill().unwrap();
    daemon.ended();
}

/// Whose an admission is, is what a credential says.
#[test]
fn admits_nothing_under_a_key_where_nobody_signs_in() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let mut daemon = Daemon::start(&workspace, &["--unauthenticated-loopback"]);
    let hello = daemon.hello(None).1["result"].clone();
    assert!(hello.get("admitFields").is_none());
    assert!(!hello["capabilities"].as_array().unwrap().contains(&json!("runs.admit")));
    let refused = daemon.call("runs.admit", None, json!({ "workflowId": "program" })).1;
    assert_eq!(refused["error"]["code"], json!("PROTOCOL_METHOD"));
    daemon.program.kill().unwrap();
    daemon.ended();
}

/// The agent namespace preflight (#1862): one line at the start, on standard error when it failed.
#[cfg(target_os = "linux")]
#[test]
fn says_whether_an_agents_namespaces_can_be_made_only_with_the_docker_images_flag() {
    const PREFLIGHT: &str = "agent namespace preflight: ";
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let said = |features: &str| {
        let options = ["--unauthenticated-loopback"];
        let mut daemon = Daemon::spawn(program(&workspace).args(options).env("ORRERY_INCUBATING", features));
        let said = std::mem::take(&mut daemon.said);
        daemon.program.kill().unwrap();
        let mut error = String::new();
        daemon
            .program
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut error)
            .unwrap();
        daemon.ended();
        let out: Vec<String> = said.iter().filter(|line| line.contains(PREFLIGHT)).cloned().collect();
        let error: Vec<String> = error
            .lines()
            .filter(|line| line.contains(PREFLIGHT))
            .map(str::to_owned)
            .collect();
        (out, error)
    };
    assert_eq!(said(""), (vec![], vec![]));
    // Whether this machine lets one be made decides which of the two it is.
    match said("docker-images") {
        (out, error) if error.is_empty() => {
            assert_eq!(out.len(), 1, "{out:?}");
            assert!(out[0].starts_with(&format!("{PREFLIGHT}passed via ")), "{out:?}");
        }
        (out, error) => {
            assert!(out.is_empty(), "{out:?}");
            assert_eq!(error.len(), 1, "{error:?}");
            assert!(
                error[0].starts_with(&format!("warning: {PREFLIGHT}failed (")),
                "{error:?}"
            );
        }
    }
}

/// A launcher's lock (docker/server/entrypoint, tools/deploy/orrery-release.py) comes as standard input.
#[cfg(target_os = "linux")]
#[test]
fn keeps_the_lock_it_was_given_as_standard_input_to_itself_until_it_ends() {
    use std::fs::{File, TryLockError, read_link, read_to_string};
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let state = TempWorkspace::new();
    let take = || {
        let state = File::open(state.path()).unwrap();
        state.try_lock().map(|()| state)
    };
    let daemon = Daemon::spawn(program(&workspace).stdin(take().unwrap()));
    assert!(matches!(take(), Err(TryLockError::WouldBlock)));

    let of_daemon = |path: &str| format!("/proc/{}/{path}", daemon.program.id());
    assert_eq!(read_link(of_daemon("fd/0")).unwrap().to_str(), Some("/dev/null"));
    // The daemon has it once, and no program that the daemon starts gets it.
    let holds = |fd: &str| read_link(of_daemon(&format!("fd/{fd}"))).is_ok_and(|file| file == state.path());
    let open = std::fs::read_dir(of_daemon("fd")).unwrap();
    let open = open.map(|fd| fd.unwrap().file_name().into_string().unwrap());
    let kept: Vec<String> = open.filter(|fd| holds(fd)).collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    let info = read_to_string(of_daemon(&format!("fdinfo/{}", kept[0]))).unwrap();
    let flags = info.lines().find_map(|line| line.strip_prefix("flags:")).unwrap();
    const CLOSE_ON_EXEC: u32 = 0o2_000_000;
    assert_ne!(u32::from_str_radix(flags.trim(), 8).unwrap() & CLOSE_ON_EXEC, 0);

    let pid = rustix::process::Pid::from_child(&daemon.program);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let ended = daemon.ended();
    assert!(ended.success(), "{ended}");
    assert!(take().is_ok());
}

/// Before it listens: code 1, and why on standard error.
#[test]
fn refuses_what_it_cannot_start_with() {
    let workspace = TempWorkspace::with_config("storeDir: 5\n");
    let refused = |options: &[&str]| {
        let output = without_old_names(&mut Command::new(env!("CARGO_BIN_EXE_orrery-daemon")))
            .arg("serve")
            .args(options)
            .current_dir(workspace.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stderr).unwrap()
    };
    let error = refused(&["--port", "0"]);
    let file = workspace.join("orrery.config.yaml").to_string_lossy().into_owned();
    assert!(
        error.starts_with(&format!("error [CONFIG_INVALID]: {file}: [")),
        "{error}"
    );
    let details: Json = orrery_js::json::parse(&error[error.rfind("\n{").unwrap()..]).unwrap();
    assert_eq!(
        details,
        json!({ "issues": [{ "path": "storeDir", "message": "Invalid input: expected string, received number" }] })
    );
    assert_eq!(
        refused(&["--port", "x"]),
        "error [CONFIG_INVALID]: --port must be a port number, got 'x'\n"
    );
}

#[cfg(unix)]
#[test]
fn ends_an_error_that_is_not_its_own_with_the_usage_of_the_cli_that_started_it() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    // `sh -c <script> <cli> --help`
    let host = json!({
        "node": "sh",
        "nodeArgs": ["-c", "echo \"the usage from $0 $1\""],
        "cli": "main.js",
        "pluginHost": "plugin-host.js",
        "assets": "/nowhere",
        "version": "1.2.3",
    });
    let run = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
        .args(["serve", "--port", "0", "--host", "0.0.0.0"])
        .current_dir(workspace.path())
        .env("ORRERY_DAEMON_HOST", orrery_js::json::stringify(&host))
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1));
    let said = String::from_utf8(run.stderr).unwrap();
    assert!(said.contains("error: '0.0.0.0' is not a loopback address"), "{said}");
    assert!(said.ends_with("\n\nthe usage from main.js --help\n"), "{said}");
}

const DASHBOARD: &str = "storeDir: .orrery\nexperimental: { daemon-dashboard: true }\n";

/// `serve --dashboard` (#2010): where it is, how to sign in, and a status file for as long as it serves.
#[cfg(unix)]
#[test]
fn says_where_the_dashboard_is_and_keeps_a_status_file_until_it_stops() {
    use std::os::unix::fs::PermissionsExt as _;

    let workspace = TempWorkspace::with_config(DASHBOARD);
    let daemon = Daemon::start(&workspace, &["--dashboard"]);
    let url = format!("http://{}", daemon.address());
    assert_eq!(
        daemon.said[1..4],
        [
            format!("dashboard (main): {url}/dashboard/"),
            "dashboard: sign in with a viewer credential: 'orrery auth issue <name> --preset viewer'".to_owned(),
            "dashboard: '--preset dashboard' adds host telemetry for the host panel; its token is a bearer credential on every daemon API, not only the dashboard".to_owned(),
        ]
    );
    assert!(daemon.said[4].starts_with("serving "), "{:?}", daemon.said);
    let file = workspace.join("auth/dashboard.json");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let mut status: Json = orrery_js::json::parse(&workspace.read("auth/dashboard.json")).unwrap();
    let started_at = status["startedAt"].take();
    assert!(orrery_js::date::parse(started_at.as_str().unwrap()).is_some());
    assert_eq!(
        status,
        json!({
            "version": 1,
            "pid": daemon.program.id(),
            "startedAt": null,
            "daemonUrl": url,
            "listeners": [{ "listener": "main", "url": format!("{url}/dashboard/") }],
        })
    );
    // It listens for signals right after its last line, before it answers anyone.
    assert_eq!(daemon.request("GET", "/health", None, ""), (200, json!({ "ok": true })));
    daemon.signal(rustix::process::Signal::TERM);
    assert_eq!(daemon.ended().code(), Some(0));
    assert!(!file.exists());
}

/// Before it listens, and before it rotates the credential that local clients use.
#[test]
fn refuses_a_dashboard_it_cannot_serve() {
    let refused = |config: &str, options: &[&str]| {
        let workspace = TempWorkspace::with_config(config);
        let output = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
            .args(["serve", "--port", "0", "--dashboard"])
            .args(options)
            .current_dir(workspace.path())
            .env_remove("ORRERY_EXPERIMENTAL")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(!workspace.join("auth/local-client.token").exists());
        assert!(!workspace.join("auth/dashboard.json").exists());
        String::from_utf8(output.stderr).unwrap()
    };
    let error = refused("storeDir: .orrery\n", &[]);
    assert!(
        error.contains("error [CONFIG_INVALID]: --dashboard needs the experimental 'daemon-dashboard' flag"),
        "{error}"
    );
    let error = refused(DASHBOARD, &["--unauthenticated-loopback"]);
    assert!(error.contains("so it needs token authentication"), "{error}");
}

/// The page's files come from the checkout that the CLI runs from, once it built them (#2008).
#[test]
fn serves_the_page_of_its_checkout_and_503_without_one() {
    let workspace = TempWorkspace::with_config(DASHBOARD);
    let checkout = TempWorkspace::new();
    let serve = || Daemon::start_from(&checkout, &workspace, &["--dashboard"]);
    let stop = |mut daemon: Daemon| {
        daemon.program.kill().unwrap();
        daemon.ended();
    };
    // A program that was compiled after the page was built carries it, and always has one.
    if orrery_daemon::web_bundle::find_web_bundle(None).is_none() {
        let daemon = serve();
        let (head, body) = daemon.exchange("GET", "/dashboard/", None, "");
        assert!(head.starts_with("HTTP/1.1 503 "), "{head}");
        assert!(
            body.starts_with("The dashboard's web bundle is not part of this build."),
            "{body}"
        );
        assert_eq!(daemon.request("GET", "/health", None, ""), (200, json!({ "ok": true })));
        stop(daemon);
    }

    let files = json!([
        [
            "assets/app-3f9c2d1a.js",
            ["text/javascript; charset=utf-8", "ab12", "MSsx"]
        ],
        ["index.html", ["text/html; charset=utf-8", "cd34", "PHA+"]],
    ]);
    let module = format!("const FILES = new Map({});\n", orrery_js::json::stringify(&files));
    checkout.write("packages/dashboard/dist/embedded.js", &module);
    let daemon = serve();
    for (path, body, headers) in [
        (
            "/dashboard/",
            "<p>",
            &["content-type: text/html; charset=utf-8", "cache-control: no-store"][..],
        ),
        (
            "/dashboard/assets/app-3f9c2d1a.js",
            "1+1",
            &[
                "content-type: text/javascript; charset=utf-8",
                "cache-control: public, max-age=31536000, immutable",
                "etag: \"ab12\"",
            ],
        ),
    ] {
        let (head, answered) = daemon.exchange("GET", path, None, "");
        assert!(head.starts_with("HTTP/1.1 200 "), "{path}: {head}");
        assert_eq!(answered, body);
        let head = head.to_lowercase();
        for header in headers {
            assert!(head.lines().any(|line| line == *header), "{path}: {header} in {head}");
        }
    }
    stop(daemon);
}
