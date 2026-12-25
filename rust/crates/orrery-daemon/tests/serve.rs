//! `orrery serve` as a program: it says where it listens, answers, and stops when it is told to.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use orrery_base::{Json, json};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

const AUTHENTICATION: &str = "authentication: ";

struct Daemon {
    program: Child,
    out: BufReader<ChildStdout>,
    /// What it said up to the line about authentication, its last one before it waits.
    said: Vec<String>,
}

impl Daemon {
    fn start(workspace: &TempWorkspace, options: &[&str]) -> Daemon {
        let mut program = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
            .args(["serve", "--port", "0"])
            .args(options)
            .current_dir(workspace.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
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

    /// What the file in the line about authentication holds.
    /// The status and the body of one request.
    fn request(&self, method: &str, path: &str, token: Option<&str>, body: &str) -> (u16, Json) {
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
        (head[9..12].parse().unwrap(), orrery_js::json::parse(body).unwrap())
    }

    /// The token the daemon wrote for whoever runs it.
    fn token(&self) -> String {
        let file = self.said.last().unwrap().rsplit_once("token file: ").unwrap().1;
        std::fs::read_to_string(file).unwrap().trim().to_owned()
    }

    fn call(&self, method: &str, token: Option<&str>, params: Json) -> (u16, Json) {
        let body = json!({ "kind": "request", "id": 1, "method": method, "params": params });
        self.request("POST", "/rpc", token, &orrery_js::json::stringify(&body))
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
        let token = daemon.token();
        let (status, answer) = daemon.hello(Some(&token));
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
    assert!(!workspace.join("auth").exists());
    daemon.program.kill().unwrap();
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
    let named = hello["capabilities"].as_array().unwrap().iter().take(3);
    let named: Vec<_> = named.map(|name| name.as_str().unwrap()).collect();
    assert_eq!(named, ["runs.admit", "admissions.get", "admissions.reconcile"]);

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

/// Before it listens: code 1, and why on standard error.
#[test]
fn refuses_what_it_cannot_start_with() {
    let workspace = TempWorkspace::with_config("storeDir: 5\n");
    let refused = |options: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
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
