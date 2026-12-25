//! `orrery serve` as a program, with the hooks flag on and off: what `hooks-serve-1950.test.ts` says of
//! the daemon itself, without a run. With the flag on it finds this host's containment on its own, so
//! its hooks are held together by the same program (`HookHolder`).

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::time::Duration;

use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify};
use orrery_testkit::{local, until};
use rustix::process::{Pid, Signal, kill_process};

use crate::daemon::{HOOK_FILES, Host, Route};

struct Program {
    child: Child,
    out: BufReader<ChildStdout>,
    err: ChildStderr,
    /// The methods that its `hello` offers.
    methods: Vec<String>,
}

impl Program {
    /// Serve the host's workspace, whose configuration file says `config`, until it waits to be told to
    /// stop.
    fn start(host: &Host, config: &Json) -> Self {
        host.workspace.write("orrery.config.yaml", &stringify(config));
        let mut child = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"))
            .args(["serve", "--port", "0", "--unauthenticated-loopback"])
            .current_dir(host.workspace.path())
            .env_remove("ORRERY_EXPERIMENTAL")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut err = child.stderr.take().unwrap();
        let mut said = String::new();
        while !said.contains("authentication: ") {
            if out.read_line(&mut said).unwrap() == 0 {
                err.read_to_string(&mut said).unwrap();
                panic!("the daemon ended with {:?}: {said}", child.wait().unwrap());
            }
        }
        let address = said.split("http://").nth(1).unwrap().split(' ').next().unwrap();
        // It answers once it has nothing left to do but wait for a signal.
        let methods = hello(address);
        Program {
            child,
            out,
            err,
            methods,
        }
    }

    /// Tell it to stop, and give what it logged.
    fn stop(mut self) -> String {
        kill_process(Pid::from_child(&self.child), Signal::TERM).unwrap();
        let mut said = String::new();
        self.err.read_to_string(&mut said).unwrap();
        self.out.read_to_string(&mut said).unwrap();
        assert_eq!(self.child.wait().unwrap().code(), Some(0), "{said}");
        said
    }
}

/// A test that fails leaves no daemon behind.
impl Drop for Program {
    fn drop(&mut self) {
        _ = self.child.kill();
        _ = self.child.wait();
    }
}

/// The methods that the daemon at `address` offers.
fn hello(address: &str) -> Vec<String> {
    let params = json!({ "client": "test/1", "protocol": { "major": 2, "minor": 0 } });
    let body = stringify(&json!({ "kind": "request", "id": 1, "method": "hello", "params": params }));
    let mut stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        stream,
        "POST /rpc HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let answer = parse(answer.split_once("\r\n\r\n").unwrap().1).unwrap();
    let methods = answer["result"]["methods"].as_array().unwrap().iter();
    methods.map(|method| method.as_str().unwrap().to_owned()).collect()
}

#[test]
fn the_daemon_runs_its_own_hooks_as_it_starts_and_stops() {
    local(async {
        let host = Host::new().await;
        let mut config = host.config(true);
        let mut told = config["hooks"]["list"][0].clone();
        told["id"] = json!("told");
        told["event"] = json!(["daemon.started", "daemon.stopping"]);
        config["hooks"]["list"] = json!([told]);
        let said = Program::start(&host, &config).stop();
        assert!(said.contains("hook daemon/told is not trusted (untrusted)"), "{said}");
        assert!(host.notified().is_empty());
        // The daemon does not offer the owner's acts yet, so this process does them on its store.
        let owner = host.start().await;
        owner.apply(&config).await;
        owner.trust("daemon/told").await;
        owner.stop().await;

        let program = Program::start(&host, &config);
        let events = || {
            host.notified()
                .iter()
                .map(|line| line["event"].clone())
                .collect::<Vec<_>>()
        };
        if host.route() == Route::Refused {
            until(|| host.stored("hook-journal").contains("\"refused\"")).await;
        } else {
            until(|| events() == ["daemon.started"]).await;
        }
        let said = program.stop();
        assert!(
            said.contains("hooks: live dispatch and gates are on (experimental)"),
            "{said}"
        );
        if host.route() == Route::Refused {
            assert!(host.notified().is_empty());
        } else {
            assert_eq!(events(), ["daemon.started", "daemon.stopping"]);
        }
        let verified = host.stored("hook-journal").contains("\"verified\"");
        assert_eq!(verified, host.route() == Route::Verified);
    });
}

#[test]
fn with_the_flag_off_the_daemon_offers_and_makes_nothing_of_hooks() {
    local(async {
        let host = Host::with_features(&[]).await;
        let program = Program::start(&host, &host.config(false));
        let methods = &program.methods;
        assert!(methods.contains(&"hello".to_owned()), "{methods:?}");
        assert!(
            !methods.iter().any(|method| method.starts_with("hooks.")),
            "{methods:?}"
        );
        let said = program.stop();
        assert!(!said.contains("hooks: live dispatch"), "{said}");
        let made = host.workspace.list(".orrery");
        assert!(
            !made
                .iter()
                .any(|path| path.split('/').any(|part| HOOK_FILES.contains(&part))),
            "{made:?}"
        );
        assert!(host.notified().is_empty() && host.sink.received().is_empty());
    });
}
