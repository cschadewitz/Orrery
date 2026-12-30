//! `orrery serve` as a child process.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify};
use orrery_testkit::{TempWorkspace, past_the_first_look, without_old_names};

const AUTHENTICATION: &str = "authentication: ";

/// The program, to be started in this workspace with nothing of its caller's settings.
pub fn program(workspace: &TempWorkspace) -> Command {
    in_workspace(Command::new(env!("CARGO_BIN_EXE_orrery-daemon")), workspace)
}

pub fn in_workspace(mut program: Command, workspace: &TempWorkspace) -> Command {
    without_old_names(&mut program)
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
    /// Both of these until whoever started it is gone.
    out: Option<BufReader<ChildStdout>>,
    pub input: Option<ChildStdin>,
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
        Daemon::spawned(program).answering()
    }

    /// This one, once it answers.
    pub fn answering(mut self) -> Self {
        while !(self.said.last()).is_some_and(|line| line.starts_with(AUTHENTICATION)) {
            self.says();
        }
        self
    }

    /// The program, which may not serve yet.
    pub fn spawned(program: &mut Command) -> Self {
        let errors = TempWorkspace::new();
        let log = File::create(errors.join("log")).unwrap();
        Daemon::logging_to(program, log.into(), errors)
    }

    /// The program, whose standard error nobody reads.
    #[cfg(unix)]
    pub fn unread(program: &mut Command) -> Self {
        let (reader, log) = std::io::pipe().unwrap();
        drop(reader);
        let errors = TempWorkspace::new();
        errors.write("log", "");
        Daemon::logging_to(program, log.into(), errors)
    }

    fn logging_to(program: &mut Command, log: Stdio, errors: TempWorkspace) -> Self {
        program.stderr(log);
        let mut child = program.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        Daemon {
            out: Some(BufReader::new(child.stdout.take().unwrap())),
            input: child.stdin.take(),
            child,
            said: Vec::new(),
            errors,
        }
    }

    /// Its next line.
    pub fn says(&mut self) -> &str {
        let mut line = String::new();
        if self.out.as_mut().unwrap().read_line(&mut line).unwrap() == 0 {
            panic!("the daemon ended: {:?}: {}", self.said, self.logged());
        }
        self.said.push(line.trim_end().to_owned());
        self.said.last().unwrap()
    }

    /// Close what whoever started it holds: the system does that when the desktop app crashes.
    pub fn abandon(&mut self) {
        self.input = None;
        self.out = None;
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
        let mut status = 0;
        let answer = past_the_first_look(|| {
            let (code, answer) = self.request("POST", "/rpc", token, &stringify(&body));
            status = code;
            parse(&answer).unwrap()
        });
        (status, answer)
    }

    pub fn hello(&self, token: Option<&str>) -> (u16, Json) {
        let params = json!({ "client": "test/1", "protocol": { "major": 2, "minor": 0 } });
        self.call("hello", token, params)
    }

    #[cfg(unix)]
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
        if let Some(out) = &mut self.out {
            out.read_to_string(&mut said).unwrap();
        }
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
