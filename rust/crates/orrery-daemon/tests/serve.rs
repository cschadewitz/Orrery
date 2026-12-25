//! `orrery serve` as a program: it says where it listens, answers, and stops when it is told to.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::Duration;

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
        Daemon::with_features(workspace, "", options)
    }

    fn with_features(workspace: &TempWorkspace, features: &str, options: &[&str]) -> Daemon {
        let mut program = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
            .args(["serve", "--port", "0"])
            .args(options)
            .current_dir(workspace.path())
            .env("ORRERY_EXPERIMENTAL", features)
            .env("HOME", workspace.path())
            .env("LOCALAPPDATA", workspace.path())
            .env("XDG_STATE_HOME", workspace.path())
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
    fn token(&self) -> String {
        let file = self.said.last().unwrap().rsplit_once("token file: ").unwrap().1;
        std::fs::read_to_string(file).unwrap()
    }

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
        let (status, answer) = daemon.hello(Some(token.trim()));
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
    let ask = |method: &str, params: Json| daemon.call(method, Some(token.trim()), params).1;
    let hello = daemon.hello(Some(token.trim())).1;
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
