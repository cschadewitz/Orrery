//! `orrery serve` as a program, for what depends on its environment or on the whole of it.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::Duration;

use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify};
use orrery_testkit::{TempWorkspace, past_the_first_look};
use pretty_assertions::assert_eq;

/// The program with these arguments, in an environment that names no feature, release or task directory.
pub fn program(home: &TempWorkspace, args: &[&str]) -> Command {
    let mut program = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"));
    program
        .args(args)
        .env("ORRERY_EXPERIMENTAL", "")
        .env("ORRERY_INCUBATING", "")
        .env_remove("ORRERY_RELEASE")
        .env_remove("KEPLER_TASK_DIR")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("LOCALAPPDATA", home.path())
        .env("XDG_STATE_HOME", home.join("state"));
    program
}

/// What it says on standard error when it does not start.
pub fn refusal(program: &mut Command) -> String {
    let output = program.output().unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{error}");
    error
}

/// A daemon that waits for callers. A test that fails leaves none behind.
pub struct Served {
    program: Child,
    address: String,
    token: String,
    _out: BufReader<ChildStdout>,
    _home: TempWorkspace,
}

impl Drop for Served {
    fn drop(&mut self) {
        _ = self.program.kill();
        _ = self.program.wait();
    }
}

impl Served {
    pub fn start(workspace: &TempWorkspace, env: &[(&str, &str)]) -> Served {
        let home = TempWorkspace::new();
        let mut child = program(&home, &["serve", "--port", "0"])
            .current_dir(workspace.path())
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut said = String::new();
        // The last thing it says, once everything is open.
        while !said.contains("token file: ") {
            if out.read_line(&mut said).unwrap() == 0 {
                let mut error = String::new();
                child.stderr.take().unwrap().read_to_string(&mut error).unwrap();
                panic!("the daemon ended with {:?}: {error}", child.wait().unwrap());
            }
        }
        let address = said.split("http://").nth(1).unwrap().split(' ').next().unwrap();
        Served {
            address: address.to_owned(),
            token: workspace.read("auth/local-client.token").trim().to_owned(),
            program: child,
            _out: out,
            _home: home,
        }
    }

    /// The result of a call that is answered.
    pub fn call(&self, method: &str, params: Json) -> Json {
        let answer = self.ask(method, params);
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        answer["result"].clone()
    }

    /// The error of a call that is refused.
    pub fn refused(&self, method: &str, params: Json) -> Json {
        let answer = self.ask(method, params);
        assert_eq!(answer["ok"], json!(false), "{method}: {answer}");
        answer["error"].clone()
    }

    fn ask(&self, method: &str, params: Json) -> Json {
        let body = stringify(&json!({ "kind": "request", "id": 1, "method": method, "params": params }));
        past_the_first_look(|| {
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
        })
    }

    pub fn hello(&self) -> Json {
        let params = json!({ "client": "test/1", "protocol": { "major": 2, "minor": 0 } });
        self.call("hello", params)
    }

    /// End it, and give what it logged.
    pub fn stopped(mut self) -> String {
        self.program.kill().unwrap();
        let mut logged = String::new();
        let mut error = self.program.stderr.take().unwrap();
        error.read_to_string(&mut logged).unwrap();
        self.program.wait().unwrap();
        logged
    }
}
