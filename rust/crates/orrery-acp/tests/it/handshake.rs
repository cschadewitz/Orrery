//! From packages/agents/test/handshake.test.ts: a silent but open ACP transport must time out at either
//! handshake boundary.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, LogLevel, OrreryError, Result, spawn};
use orrery_contracts::agents::model::AgentSpec;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, HostLayer, OpenSessionOptions, ProcessExit, ProcessLayer, Signal, SpawnAgentOptions,
    startup_termination,
};
use orrery_testkit::agents::{Obeys, ScriptedHost, ScriptedProcess};
use orrery_testkit::{Lines, local, local_paused, settle};
use serde_json::json;

use crate::common::{Here, agent, node_agent, open, options, sleep};

/// A process that answers `initialize`, unless that is what it is silent at, and nothing after it.
fn silent(at: &'static str, starts: impl Fn(&ScriptedProcess) + 'static) -> Rc<ScriptedHost> {
    ScriptedHost::new(move |mut script| {
        script.process.write_stderr("silent transport");
        starts(&script.process);
        async move {
            while let Some(message) = script.read().await {
                if message["method"] == "initialize" && at != "initialize" {
                    let result = json!({ "protocolVersion": 1, "agentCapabilities": {} });
                    script.answer(&message, result).await;
                }
            }
            std::future::pending().await
        }
    })
}

fn opening(host: Rc<ScriptedHost>) -> OpenSessionOptions {
    let mut options = options(&Here::new(), agent(json!({ "id": "silent", "command": "unused" })));
    options.host = host;
    options.handshake_timeout_ms = Some(20);
    options
}

fn exit_code_0() -> Result<ProcessExit> {
    Ok(ProcessExit {
        code: Some(0),
        signal: None,
    })
}

#[track_caller]
fn timed_out(error: &OrreryError, message: &str) {
    assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
    assert_eq!(error.message(), message);
}

fn cleanup_is_incomplete(error: &OrreryError) -> bool {
    error
        .detail("cleanup")
        .is_some_and(|cleanup| cleanup["details"]["cleanupIncomplete"] == true)
}

/// `ends` is how the process ends, or not, when it is sent signals; `signals` how many it is sent.
fn rejects_a_silent(starts: fn(&ScriptedProcess), signals: usize, cleaned_up: bool) {
    for at in ["initialize", "session/new"] {
        local_paused(async move {
            let host = silent(at, starts);
            let lines = Lines::new();
            let mut options = opening(host.clone());
            options.logger = Some(lines.clone());
            let error = open_acp_session(options).await.err().expect("a failure");
            timed_out(&error, &format!("{at} timed out after 20ms"));
            assert_eq!(host.processes()[0].signals().len(), signals);
            assert_eq!(cleanup_is_incomplete(&error), !cleaned_up);
            if !cleaned_up {
                let cause = error.cause_ref::<OrreryError>().expect("a cause");
                timed_out(cause, &format!("{at} timed out after 20ms"));
            }
            assert_eq!(lines.at(LogLevel::Warn).len(), usize::from(!cleaned_up));
        });
    }
}

#[test]
fn rejects_a_silent_process_that_has_exited() {
    rejects_a_silent(|process| process.exit(exit_code_0()), 0, true);
}

#[test]
fn rejects_a_silent_process_that_ends_when_it_is_told() {
    rejects_a_silent(|process| process.obey(Obeys::Every), 1, true);
}

#[test]
fn rejects_a_silent_process_that_no_signal_ends() {
    rejects_a_silent(|process| process.obey(Obeys::None), 2, false);
}

#[test]
fn rejects_a_silent_process_that_cannot_be_sent_a_signal() {
    rejects_a_silent(|process| process.obey(Obeys::Refuses), 2, false);
}

#[test]
fn waits_the_exit_grace_it_was_opened_with_after_each_signal() {
    local_paused(async {
        let host = silent("initialize", |process| process.obey(Obeys::None));
        let mut options = opening(host.clone());
        options.exit_grace_ms = Some(50);
        let opened = spawn(open_acp_session(options));
        sleep(20 + 49).await;
        settle().await;
        let process = host.processes().remove(0);
        assert_eq!(process.signals(), ["SIGTERM"]);
        sleep(1).await;
        settle().await;
        assert_eq!(process.signals(), ["SIGTERM", "SIGKILL"]);
        sleep(50).await;
        settle().await;
        assert!(opened.is_finished());
        let error = opened.await.unwrap().err().expect("a failure");
        timed_out(&error, "initialize timed out after 20ms");
        assert!(cleanup_is_incomplete(&error));
    });
}

/// This machine, whose agents are handed over once they ignore SIGTERM. The handshake timeout is to be
/// what ends the wait, so the child must already be ignoring SIGTERM when the clock starts: a child that is
/// still starting when SIGTERM arrives dies of it, and the escalation to SIGKILL never happens.
struct Armed {
    host: Rc<Here>,
    signals: Rc<RefCell<Vec<&'static str>>>,
}

#[async_trait(?Send)]
impl HostLayer for Armed {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        self.host.inner()
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let process = HostLayer::spawn_agent(&*self.host, agent, options).await?;
        while !process.stderr_tail().contains("sigterm-ignored") {
            assert!(
                !process.exited().is_settled(),
                "the child exited before it ignored SIGTERM"
            );
            sleep(5).await;
        }
        let signals = self.signals.clone();
        Ok(Rc::new(Told { process, signals }))
    }
}

struct Told {
    process: Rc<dyn AgentProcessHandle>,
    signals: Rc<RefCell<Vec<&'static str>>>,
}

impl ProcessLayer for Told {
    fn inner(&self) -> &Rc<dyn AgentProcessHandle> {
        &self.process
    }

    fn kill(&self, signal: Signal) -> Result<()> {
        self.signals.borrow_mut().push(signal.as_str());
        self.process.kill(signal)
    }
}

/// These are disposable direct children; an unrelated one proves cleanup is scoped.
fn observes_the_exit_of_a_real_child_silent_at(at: &'static str) {
    local(async move {
        let host = Here::new();
        let sentinel = node_agent("sentinel", "silent", &[], json!({}));
        let in_this_directory = SpawnAgentOptions {
            cwd: ".".to_owned(),
            ..SpawnAgentOptions::default()
        };
        let sentinel = HostLayer::spawn_agent(&*host, &sentinel, in_this_directory);
        let sentinel = sentinel.await.unwrap();
        let child_host = Here::new();
        let signals = Rc::default();
        let armed = Armed {
            host: child_host.clone(),
            signals: Rc::clone(&signals),
        };
        let mut options = options(&host, node_agent("silent", "silent", &[("SILENT", at)], json!({})));
        options.host = Rc::new(armed);
        options.handshake_timeout_ms = Some(1_000);
        // The child shrugs off SIGTERM, so the default two seconds would be waited out once.
        options.exit_grace_ms = Some(200);
        let started = Instant::now();
        let error = open_acp_session(options).await.err().expect("a failure");
        timed_out(&error, &format!("{at} timed out after 1000ms"));
        assert!(started.elapsed() < Duration::from_secs(6));
        let exit = child_host.process().exited().await.unwrap();
        let (ended_by, sent) = if cfg!(windows) {
            (Signal::TERM, vec!["SIGTERM"])
        } else {
            (Signal::KILL, vec!["SIGTERM", "SIGKILL"])
        };
        assert_eq!(exit.signal, Some(ended_by));
        assert_eq!(*signals.borrow(), sent);
        assert!(!sentinel.exited().is_settled());
        sentinel.kill(Signal::KILL).unwrap();
        sentinel.exited().await.unwrap();
    });
}

#[test]
fn observes_the_exit_of_a_real_sigterm_ignoring_child_silent_at_initialize() {
    observes_the_exit_of_a_real_child_silent_at("initialize");
}

#[test]
fn observes_the_exit_of_a_real_sigterm_ignoring_child_silent_at_session_new() {
    observes_the_exit_of_a_real_child_silent_at("session/new");
}

#[test]
fn carries_the_process_exit_on_a_failed_open_whose_cleanup_could_not_observe_it() {
    // #873
    local_paused(async {
        let host = silent("initialize", |process| process.obey(Obeys::None));
        let mut options = opening(host.clone());
        options.exit_grace_ms = Some(10);
        let error = open_acp_session(options).await.err().expect("a failure");
        assert!(cleanup_is_incomplete(&error));
        let terminated = startup_termination(&error).expect("the exit still to come");
        // It is not one of the details: the error's serialized shape is what it was.
        assert_eq!(error.detail("terminated"), None);
        settle().await;
        assert!(!terminated.is_settled());
        host.processes()[0].exit(exit_code_0());
        settle().await;
        assert!(terminated.is_settled());
    });
}

#[test]
fn an_exit_that_cannot_be_observed_fails_terminated() {
    // #873
    local_paused(async {
        let host = ScriptedHost::new(|mut script| async move {
            while let Some(message) = script.read().await {
                match message["method"].as_str() {
                    Some("initialize") => {
                        let result = json!({ "protocolVersion": 1, "agentCapabilities": {} });
                        script.answer(&message, result).await;
                    }
                    Some("session/new") => script.answer(&message, json!({ "sessionId": "s1" })).await,
                    _ => {}
                }
            }
        });
        let session = open(opening(host.clone())).await;
        host.processes()[0].exit(Err(OrreryError::plain("exit unobservable")));
        let error = session.terminated().expect("a process").await.unwrap_err();
        assert_eq!(error.message(), "exit unobservable");
        settle().await;
    });
}
