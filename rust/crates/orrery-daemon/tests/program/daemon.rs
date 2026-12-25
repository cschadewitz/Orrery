//! `orrery serve` as a child process.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify};
use orrery_testkit::TempWorkspace;

const AUTHENTICATION: &str = "authentication: ";

/// The program, to be started in this workspace with nothing of its caller's settings.
pub fn program(workspace: &TempWorkspace) -> Command {
    in_workspace(Command::new(env!("CARGO_BIN_EXE_orrery-daemon")), workspace)
}

pub fn in_workspace(mut program: Command, workspace: &TempWorkspace) -> Command {
    // It would name each of these on standard error.
    let old = std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("ORCA_")); // rename-keep: the old prefix
    for (name, _) in old {
        program.env_remove(name);
    }
    program
        .current_dir(workspace.path())
        .env_remove("ORRERY_EXPERIMENTAL")
        .env_remove("ORRERY_INCUBATING")
        .env("HOME", workspace.path())
        .env("LOCALAPPDATA", workspace.path())
        .env("XDG_STATE_HOME", workspace.path());
    program
}

pub struct Daemon {
    pub child: Child,
    out: BufReader<ChildStdout>,
    pub input: ChildStdin,
    /// What it said up to the line about authentication, its last one before it waits.
    pub said: Vec<String>,
    /// Holds what it writes to standard error, outside its workspace.
    errors: TempWorkspace,
}

impl Daemon {
    /// `serve` with these options, once it answers.
    pub fn serve(workspace: &TempWorkspace, options: &[&str]) -> Self {
        Daemon::start(program(workspace).args(["serve", "--port", "0"]).args(options))
    }

    pub fn start(program: &mut Command) -> Self {
        let mut daemon = Daemon::spawned(program);
        while !(daemon.said.last()).is_some_and(|line| line.starts_with(AUTHENTICATION)) {
            daemon.says();
        }
        daemon
    }

    /// The program, which may not serve yet.
    pub fn spawned(program: &mut Command) -> Self {
        let errors = TempWorkspace::new();
        let log = File::create(errors.join("log")).unwrap();
        let mut child = program
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .unwrap();
        Daemon {
            out: BufReader::new(child.stdout.take().unwrap()),
            input: child.stdin.take().unwrap(),
            child,
            said: Vec::new(),
            errors,
        }
    }

    /// Its next line.
    pub fn says(&mut self) -> &str {
        let mut line = String::new();
        if self.out.read_line(&mut line).unwrap() == 0 {
            panic!("the daemon ended: {:?}: {}", self.said, self.logged());
        }
        self.said.push(line.trim_end().to_owned());
        self.said.last().unwrap()
    }

    /// `127.0.0.1:<port>`, from the line that says where it listens.
    pub fn address(&self) -> &str {
        let mut addresses = self.said.iter().filter_map(|line| line.split("http://").nth(1));
        addresses.next().unwrap().split(' ').next().unwrap()
    }

    /// What it wrote to standard error so far.
    pub fn logged(&self) -> String {
        self.errors.read("log")
    }

    /// The token it wrote for whoever runs it.
    #[cfg(unix)]
    pub fn token(&self) -> String {
        let (_, file) = self.said.last().unwrap().rsplit_once("token file: ").unwrap();
        std::fs::read_to_string(file).unwrap().trim().to_owned()
    }

    /// The status and the text of one request.
    pub fn request(&self, method: &str, path: &str, token: Option<&str>, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(self.address()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let authorization = token.map_or_else(String::new, |token| format!("Authorization: Bearer {token}\r\n"));
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\
             {authorization}Content-Length: {}\r\n\r\n{body}",
            self.address(),
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), body.to_owned())
    }

    pub fn call(&self, method: &str, token: Option<&str>, params: Json) -> (u16, Json) {
        let body = json!({ "kind": "request", "id": 1, "method": method, "params": params });
        let (status, answer) = self.request("POST", "/rpc", token, &stringify(&body));
        (status, parse(&answer).unwrap())
    }

    pub fn hello(&self, token: Option<&str>) -> (u16, Json) {
        let params = json!({ "client": "test/1", "protocol": { "major": 2, "minor": 0 } });
        self.call("hello", token, params)
    }

    #[cfg(target_os = "linux")]
    pub fn pid(&self) -> rustix::process::Pid {
        rustix::process::Pid::from_child(&self.child)
    }

    /// Tell it to stop, and give how it ended with all it wrote.
    #[cfg(unix)]
    pub fn stop(self) -> (std::process::ExitStatus, String) {
        use rustix::process::{Pid, Signal, kill_process};
        kill_process(Pid::from_child(&self.child), Signal::TERM).unwrap();
        self.ended()
    }

    /// Wait until it has ended, and give how with all it wrote.
    pub fn ended(mut self) -> (std::process::ExitStatus, String) {
        let mut said = self.said.join("\n") + "\n";
        self.out.read_to_string(&mut said).unwrap();
        let status = self.child.wait().unwrap();
        (status, said + &self.logged())
    }
}

/// A test that fails leaves no daemon behind.
impl Drop for Daemon {
    fn drop(&mut self) {
        _ = self.child.kill();
        _ = self.child.wait();
    }
}

/// How a program that does not stay ended, with its standard output and error.
pub fn ran(program: &mut Command) -> (Option<i32>, String, String) {
    let output = program.stdin(Stdio::null()).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (output.status.code(), text(output.stdout), text(output.stderr))
}
