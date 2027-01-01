//! `orrery serve` as a program, with the hooks flag on and off: what `hooks-serve-1950.test.ts` says of
//! the daemon itself, over a run without an agent. With the flag on it finds this host's containment on
//! its own, so its hooks are held together by the same program (`HookHolder`), and the owner acts on
//! them through its `hooks.*` methods.

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::time::Duration;

use orrery_base::{Json, json};
use orrery_js::json::{parse, stringify};
use orrery_protocol::{HOOK_ACT_METHODS, HOOK_READ_METHODS, HOOKS_DELIVERIES_LIST_METHOD, PROTOCOL_VERSION};
use orrery_testkit::{assert_includes, local, past_the_first_look, until};
use rustix::process::{Pid, Signal, kill_process};

use crate::daemon::{HOOK_FILES, Host, Route};

struct Program {
    child: Child,
    out: BufReader<ChildStdout>,
    err: ChildStderr,
    address: String,
    /// The local owner's, where callers sign in.
    token: Option<String>,
}

impl Program {
    /// Serve the host's workspace, whose configuration file says `config`, until it waits to be told to
    /// stop.
    fn start(host: &Host, config: &Json) -> Self {
        Self::start_with(host, config, &[], None)
    }

    /// `start` with more options, and with what the environment opts into.
    fn start_with(host: &Host, config: &Json, options: &[&str], experimental: Option<&str>) -> Self {
        host.workspace.write("orrery.config.yaml", &stringify(config));
        let mut command = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"));
        command
            .args(["serve", "--port", "0"])
            .args(options)
            .current_dir(host.workspace.path())
            .env_remove("ORRERY_EXPERIMENTAL")
            .envs(experimental.map(|named| ("ORRERY_EXPERIMENTAL", named)))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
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
        let token = said.contains("authentication: token").then(|| {
            let file = host.workspace.join("auth/local-client.token");
            fs::read_to_string(file).unwrap().trim().to_owned()
        });
        let program = Program {
            child,
            out,
            err,
            address: address.to_owned(),
            token,
        };
        // It answers once it has nothing left to do but wait for a signal.
        assert!(program.methods().contains(&"hello".to_owned()));
        program
    }

    /// The answer to one request, as the wire has it.
    fn call(&self, method: &str, params: Json) -> Json {
        let body = stringify(&json!({ "kind": "request", "id": 1, "method": method, "params": params }));
        past_the_first_look(|| {
            let mut stream = TcpStream::connect(&self.address).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
            let signed = self.token.as_ref();
            let signed = signed.map(|token| format!("Authorization: Bearer {token}\r\n"));
            write!(
                stream,
                "POST /rpc HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n{}Content-Type: application/json\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                self.address,
                signed.unwrap_or_default(),
                body.len()
            )
            .unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            parse(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
        })
    }

    /// The result of a request that must succeed.
    fn ask(&self, method: &str, params: Json) -> Json {
        let answer = self.call(method, params);
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        answer["result"].clone()
    }

    /// The error of a request that must not.
    fn refusal(&self, method: &str, params: Json) -> Json {
        let answer = self.call(method, params);
        assert_eq!(answer["ok"], json!(false), "{method}: {answer}");
        answer["error"].clone()
    }

    /// The methods that its `hello` offers.
    fn methods(&self) -> Vec<String> {
        let hello = self.ask("hello", json!({ "client": "test/1", "protocol": PROTOCOL_VERSION }));
        let methods = hello["methods"].as_array().unwrap().iter();
        methods.map(|method| method.as_str().unwrap().to_owned()).collect()
    }

    /// Those of them that are about hooks, in the order of their names.
    fn hook_methods(&self) -> Vec<String> {
        let mut methods = self.methods();
        methods.retain(|method| method.starts_with("hooks."));
        methods.sort();
        methods
    }

    /// The owner's two acts: the review, then trust exactly what it showed.
    fn trust(&self, hook_ref: &str) {
        let answer = self.ask("hooks.trust", json!({ "hookRef": hook_ref }));
        assert_eq!(answer["trusted"], json!(false));
        let mut reviewed = answer["review"].as_object().unwrap().clone();
        reviewed.shift_remove("hookRef");
        reviewed.shift_remove("programPath");
        let answer = self.ask("hooks.trust", json!({ "hookRef": hook_ref, "reviewed": reviewed }));
        assert_eq!(
            (&answer["trusted"], &answer["hookRef"]),
            (&json!(true), &json!(hook_ref))
        );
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

/// What a daemon is asked of its runs and their deliveries.
impl Program {
    /// A run of the host's workflow, once it has ended.
    async fn run_to_end(&self) -> String {
        let started = self.ask("runs.start", json!({ "workflowId": "gated", "vars": {} }));
        let run_id = started["runId"].as_str().unwrap().to_owned();
        let status = || self.ask("runs.get", json!({ "runId": run_id }))["run"]["status"].clone();
        until(|| status() == json!("succeeded")).await;
        run_id
    }

    fn events(&self, run_id: &str) -> Vec<Json> {
        let params = json!({ "runId": run_id, "protocol": PROTOCOL_VERSION });
        self.ask("runs.events", params)["events"].as_array().unwrap().clone()
    }

    /// The run's deliveries by hook, once each of `hooks` has ended one.
    async fn settled(&self, run_id: &str, hooks: usize) -> Vec<Json> {
        let ended = |delivery: &Json| {
            let state = delivery["state"].as_str().unwrap();
            ["succeeded", "failed", "skipped"].contains(&state)
        };
        let settling = async {
            loop {
                let listed = self.ask("hooks.deliveries.list", json!({ "runId": run_id }));
                let mut deliveries = listed["deliveries"].as_array().unwrap().clone();
                if deliveries.len() >= hooks && deliveries.iter().all(ended) {
                    deliveries.sort_by_key(|delivery| delivery["hookRef"].as_str().unwrap().to_owned());
                    return deliveries;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let deliveries = tokio::time::timeout(Duration::from_secs(60), settling).await;
        deliveries.expect("the deliveries end")
    }
}

fn sorted(names: &[&[&str]]) -> Vec<String> {
    let mut names: Vec<_> = names.concat().into_iter().map(str::to_owned).collect();
    names.sort();
    names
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
        let program = Program::start(&host, &config);
        program.trust("daemon/told");
        let said = program.stop();
        assert!(said.contains("hook daemon/told is not trusted (untrusted)"), "{said}");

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
            until(|| events() == ["daemon.stopping", "daemon.started"]).await;
        }
        let said = program.stop();
        assert!(
            said.contains("hooks: live dispatch and gates are on (experimental)"),
            "{said}"
        );
        if host.route() == Route::Refused {
            assert!(host.notified().is_empty());
        } else {
            assert_eq!(events(), ["daemon.stopping", "daemon.started", "daemon.stopping"]);
        }
        let verified = host.stored("hook-journal").contains("\"verified\"");
        assert_eq!(verified, host.route() == Route::Verified);
    });
}

/// The host's configuration with `notify`, and `plain`, an `http` hook on the same event that needs no
/// secret.
fn observing(host: &Host) -> Json {
    let mut config = host.config(true);
    let notify = config["hooks"]["list"][0].clone();
    let url = format!("{}/hook", host.sink.origin);
    let plain = json!({ "id": "plain", "event": "run.finished", "http": { "url": url } });
    config["hooks"]["list"] = json!([notify, plain]);
    config
}

#[test]
fn the_hooks_of_a_run_that_the_daemon_drove_fire_once_and_a_restart_repeats_nothing() {
    local(async {
        let host = Host::new().await;
        let config = observing(&host);
        let program = Program::start(&host, &config);
        for hook in ["daemon/notify", "daemon/plain"] {
            program.trust(hook);
        }
        let run_id = program.run_to_end().await;
        let deliveries = program.settled(&run_id, 2).await;
        let [notify, sent] = &deliveries[..] else {
            panic!("one of each: {deliveries:?}");
        };
        assert_includes(notify, json!({ "hookRef": "daemon/notify", "event": "run.finished" }));
        let notified = host.notified();
        match host.route() {
            Route::Verified => {
                let ended = json!({ "state": "succeeded", "attempts": 1, "completion": "verified" });
                assert_includes(notify, ended);
                assert_eq!(notified.len(), 1);
                assert_includes(
                    &notified[0],
                    json!({ "event": "run.finished", "hookId": "notify", "run": { "id": run_id } }),
                );
                assert_eq!(notified[0]["deliveryId"], notify["deliveryId"]);
            }
            // It ran once, and its end is only observed, so it is not counted or retried.
            Route::Observed => {
                let ended = json!({ "state": "failed", "reasonCode": "completion-unverified", "attempts": 1 });
                assert_includes(notify, ended);
                assert_eq!(notified.len(), 1);
            }
            Route::Refused => {
                assert_includes(notify, json!({ "state": "failed", "reasonCode": "refused" }));
                assert!(notified.is_empty());
            }
        }
        assert_includes(
            sent,
            json!({ "hookRef": "daemon/plain", "state": "succeeded", "attempts": 1 }),
        );
        let requests = host.sink.received();
        let [request] = &requests[..] else {
            panic!("{} requests", requests.len());
        };
        let envelope = request.envelope();
        assert_includes(&envelope, json!({ "event": "run.finished", "run": { "id": run_id } }));
        assert_eq!(envelope["deliveryId"], sent["deliveryId"]);
        assert_eq!(json!(request.headers["orrery-delivery"]), sent["deliveryId"]);
        program.stop();

        // Nothing live is delivered before the journal's recovery is done, so once a new run's
        // deliveries have ended, whatever recovery repeated would show.
        let program = Program::start(&host, &config);
        let next = program.run_to_end().await;
        program.settled(&next, 2).await;
        assert_eq!(program.settled(&run_id, 2).await, deliveries);
        let requests = host.sink.received();
        let runs: Vec<_> = requests
            .iter()
            .map(|sent| sent.envelope()["run"]["id"].clone())
            .collect();
        assert_eq!(runs, [json!(run_id), json!(next)]);
        assert_eq!(host.notified().len(), notified.len() * 2);
        program.stop();
    });
}

#[test]
fn the_daemon_tests_a_hook_on_an_event_that_a_run_recorded_and_records_nothing() {
    local(async {
        let host = Host::new().await;
        let program = Program::start(&host, &observing(&host));
        let deliveries = [HOOKS_DELIVERIES_LIST_METHOD];
        let offered = sorted(&[HOOK_READ_METHODS, HOOK_ACT_METHODS, &deliveries]);
        assert_eq!(program.hook_methods(), offered);
        // No hook is trusted yet, so the run's own deliveries run nothing.
        let run_id = program.run_to_end().await;
        let deliveries = program.settled(&run_id, 2).await;
        assert_includes(&deliveries[0], json!({ "state": "skipped", "reasonCode": "untrusted" }));
        program.trust("daemon/notify");
        let got = program.ask("hooks.get", json!({ "hookRef": "daemon/notify" }));
        assert_eq!(got["hook"]["trust"], json!({ "state": "trusted" }));
        assert_eq!(got["hook"]["lastOutcome"]["deliveryId"], deliveries[0]["deliveryId"]);

        let stored = || (host.stored("hook-journal"), host.stored("hook-effects"));
        let before = stored();
        let test_at = |seq: Json| {
            let recorded = json!({ "runId": run_id, "seq": seq, "index": 0 });
            json!({ "hookRef": "daemon/notify", "recorded": recorded })
        };
        // A cursor with no event behind it: refused before anything starts.
        assert_includes(
            &program.refusal("hooks.test", test_at(json!(999_999))),
            json!({ "code": "HOOK_REFUSED", "details": { "reason": "event-unavailable" } }),
        );
        assert!(host.notified().is_empty());
        let events = program.events(&run_id);
        let finished = events.iter().find(|event| event["type"] == json!("run.completed"));
        let finished = test_at(finished.unwrap()["seq"].clone());
        match host.route() {
            Route::Verified => {
                let result = program.ask("hooks.test", finished);
                assert_includes(
                    &result,
                    json!({ "event": "run.finished", "outcome": "ok", "completion": "verified" }),
                );
                // The real program ran once, with the run's own context, under the test's own id.
                let notified = host.notified();
                let [envelope] = &notified[..] else {
                    panic!("it ran once: {notified:?}");
                };
                assert_eq!(envelope["run"]["id"], json!(run_id));
                assert_eq!(envelope["deliveryId"], result["deliveryId"]);
            }
            Route::Observed => {
                let ended = json!({ "outcome": "failed", "reasonCode": "completion-unverified" });
                assert_includes(&program.ask("hooks.test", finished), ended);
            }
            Route::Refused => {
                let refused = json!({ "code": "HOOK_REFUSED", "details": { "reason": "no-containment" } });
                assert_includes(&program.refusal("hooks.test", finished), refused);
                assert!(host.notified().is_empty());
            }
        }
        assert_eq!(stored(), before);
        let revoked = program.ask("hooks.revoke", json!({ "hookRef": "daemon/notify" }));
        assert_eq!(revoked["revoked"], json!(true));
        program.stop();

        // Each act that changes trust is in the audit log.
        let audit = host.workspace.read("auth/audit.jsonl");
        let lines: Vec<_> = audit.lines().map(|line| parse(line).unwrap()).collect();
        for operation in ["hooks.trust", "hooks.revoke"] {
            let of = lines.iter().filter(|line| line["operation"] == json!(operation));
            let [line] = of.collect::<Vec<_>>()[..] else {
                panic!("one line of {operation}: {audit}");
            };
            assert_includes(line, json!({ "event": "operation", "outcome": "succeeded" }));
            assert_eq!(line["target"]["ref"], json!("daemon/notify"));
        }
    });
}

#[test]
fn a_read_only_daemon_reads_hooks_and_does_not_act_on_them() {
    local(async {
        let host = Host::new().await;
        let program = Program::start_with(&host, &host.config(true), &["--read-only"], None);
        let deliveries = [HOOKS_DELIVERIES_LIST_METHOD];
        assert_eq!(program.hook_methods(), sorted(&[HOOK_READ_METHODS, &deliveries]));
        let listed = program.ask("hooks.list", json!({}));
        assert_eq!(listed["hooks"].as_array().unwrap().len(), 4);
        let params = json!({ "hookRef": "daemon/notify" });
        assert_eq!(program.refusal("hooks.trust", params)["code"], "PROTOCOL_METHOD");
        program.stop();
    });
}

/// Without a credential the caller's grants are fixed before a configuration is read.
#[test]
fn a_loopback_caller_without_a_credential_acts_only_where_the_environment_opts_into_hooks() {
    local(async {
        let host = Host::new().await;
        let open = ["--unauthenticated-loopback"];
        let config = host.config(true);
        let program = Program::start_with(&host, &config, &open, None);
        let params = json!({ "hookRef": "daemon/notify" });
        assert_eq!(program.refusal("hooks.trust", params)["code"], "AUTH_FORBIDDEN");
        program.stop();
        let program = Program::start_with(&host, &config, &open, Some("hooks"));
        program.trust("daemon/notify");
        program.stop();
    });
}

#[test]
fn with_the_flag_off_the_daemon_offers_and_makes_nothing_of_hooks() {
    local(async {
        let host = Host::with_features(&[]).await;
        let program = Program::start(&host, &host.config(false));
        assert_eq!(program.hook_methods(), [""; 0]);
        assert_eq!(program.refusal("hooks.list", json!({}))["code"], "PROTOCOL_METHOD");
        let events = program.events(&program.run_to_end().await);
        assert!(events.iter().all(|event| event["type"] != json!("hook.ran")));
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
