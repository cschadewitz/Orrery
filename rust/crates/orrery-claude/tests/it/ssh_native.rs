//! Claude Code on an SSH host through the Claude Agent SDK (#1130), over a real SSH connection: a throwaway
//! loopback sshd, the real `ssh` client and the default `bash -lc` remote shell. From
//! packages/agents/test/claude-sdk-ssh-native-1130.test.ts.
//!
//! `claude` there is the SDK stand-in behind a script that also answers `--version` and `auth status`. Both ends
//! are on this machine, so a scan of every process's argument list covers the client and the server side, and a
//! process the remote side started can be checked gone. Without `/usr/sbin/sshd` each test says that it tested
//! nothing and passes, as the TypeScript suite is skipped, unless `ORRERY_REQUIRE_SSHD=1` (the Claude Agent SDK
//! acceptance workflow sets it).

mod loopback;

use std::cell::RefCell;
use std::pin::pin;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::child_process::Signal;
use orrery_base::{AbortController, ErrorCode, json};
use orrery_claude::remote::{CLAUDE_SDK_REMOTE_HEARTBEAT, ClaudeSdkRemoteHeartbeat};
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::AgentSession;
use orrery_js::buffer;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use self::loopback::{LoopbackSshd, over};
use crate::remote::machine::{
    LOG, Remote, SIGNED_IN, argv, kill, processes, run_within, runs, started, until_within, write_claude,
};
use crate::stand::{Stand, begin, fails_as, on_stand, turn};
use crate::support::{TempDir, agent};

const SECRET: &str = "native-claude-sdk-value-7a3f";
/// A `claude` that ignores the end of its input, with a process it started.
const STUBBORN: [(&str, &str); 2] = [("STAND_IN_STUBBORN", "1"), ("STAND_IN_DESCENDANT", "1")];
const FAST: ClaudeSdkRemoteHeartbeat = ClaudeSdkRemoteHeartbeat {
    interval_ms: 500,
    timeout_s: 2,
    grace_s: 1,
};
/// How long the host has to stop Claude Code by itself.
const ITSELF: Duration = Duration::from_secs(15);

/// A test over an sshd of its own, which outlives the sessions over it. The TypeScript gives one up to 90 s.
fn over_sshd(test: impl AsyncFnOnce(&Stand, &mut Loopback)) {
    let Some(sshd) = LoopbackSshd::start() else { return };
    let dir = TempDir::new();
    let claude = write_claude(&dir, "claude", SIGNED_IN);
    let mut loopback = Loopback { sshd, dir, claude };
    run_within(
        Duration::from_secs(90),
        on_stand(async |s| test(s, &mut loopback).await),
    );
}

/// This machine as an SSH host, with a `claude` and a directory for it to work in.
struct Loopback {
    sshd: LoopbackSshd,
    dir: TempDir,
    claude: String,
}

impl Loopback {
    /// Claude Code here, the stand-in with `extra` in the agent's own environment.
    fn remote(&self, extra: &[(&str, &str)], heartbeat: ClaudeSdkRemoteHeartbeat) -> Remote {
        let extra: serde_json::Map<_, _> = extra
            .iter()
            .map(|(name, value)| ((*name).to_owned(), json!(value)))
            .collect();
        Remote {
            host: over(self.sshd.host("loopback")),
            agent: agent(json!({ "command": self.claude, "env": extra })),
            cwd: self.dir.path().to_owned(),
            heartbeat,
        }
    }

    /// [`remote`](Self::remote) as a host that is given up on sooner, for one that cannot be connected to.
    fn soon_lost(&self, id: &str, extra: &[(&str, &str)]) -> Remote {
        let mut spec = self.sshd.host(id);
        spec.connect_timeout_ms = 2_000;
        Remote {
            host: over(spec),
            ..self.remote(extra, FAST)
        }
    }

    /// This process's own `ssh` to this sshd that carries a launch: the session's connection.
    fn connection(&self) -> i32 {
        let ours = |pid: &i32| parent(*pid) == Some(orrery_sys::process::pid());
        let carries = |pid: &i32| {
            let argv = argv(*pid);
            argv.contains(self.sshd.dir()) && argv.contains("orrery_env") && argv.contains("orrery_relay")
        };
        let mut found = processes();
        found.retain(|pid| ours(pid) && carries(pid));
        assert_eq!(found.len(), 1, "one connection: {found:?}");
        found[0]
    }
}

/// The process that started another; none once that has ended.
fn parent(pid: i32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after_name) = stat.rsplit_once(") ")?;
    after_name.split(' ').nth(1)?.parse().ok()
}

fn signal(pid: i32, signal: Signal) {
    orrery_sys::process::kill(pid, signal.number().unwrap()).unwrap();
}

fn as_natively(o: &mut ClaudeSdkSessionOptions) {
    o.startup_timeout_ms = 15_000;
    o.exit_grace_ms = 500;
}

async fn open(s: &Stand, remote: &Remote) -> Rc<dyn AgentSession> {
    remote.try_open(s, &[], as_natively).await.expect("a session")
}

async fn until_none_runs(limit: Duration, pids: [i32; 2]) {
    until_within(limit, || pids.map(runs) == [false, false]).await;
}

#[test]
fn hands_claude_its_environment_without_a_value_in_any_argument_list_on_either_side() {
    over_sshd(async |s, here| {
        let leaks = RefCell::new(Vec::new());
        let encoded = buffer::to_base64(SECRET.as_bytes());
        let sampling = async {
            loop {
                let seen = processes().into_iter().map(argv);
                let leaking = seen.filter(|argv| argv.contains(SECRET) || argv.contains(&encoded));
                leaks.borrow_mut().extend(leaking);
                sleep(Duration::from_millis(2)).await;
            }
        };
        let remote = here.remote(
            &[("ANTHROPIC_API_KEY", SECRET), ("STAND_IN_DESCENDANT", "1")],
            CLAUDE_SDK_REMOTE_HEARTBEAT,
        );
        let session = async {
            let session = open(s, &remote).await;
            assert_eq!(turn(&session, "hello").await.unwrap().stop_reason, StopReason::EndTurn);
            let [_, left] = started(s).await;
            assert_eq!(s.logged(LOG, "env")[0]["ANTHROPIC_API_KEY"], SECRET);
            session.close().await.unwrap();
            kill(left);
        };
        tokio::select! {
            () = sampling => {}
            () = session => {}
        }
        assert_eq!(leaks.take(), Vec::<String>::new());
    });
}

#[test]
fn close_stops_claude_there_and_leaves_what_it_started_also_when_it_ignores_the_end_of_its_input() {
    for env in [&STUBBORN[..], &[("STAND_IN_DESCENDANT", "1")]] {
        over_sshd(async |s, here| {
            let session = open(s, &here.remote(env, CLAUDE_SDK_REMOTE_HEARTBEAT)).await;
            turn(&session, "hello").await.unwrap();
            let pids = started(s).await;
            session.close().await.unwrap();
            assert_eq!(pids.map(runs), [false, true]);
            kill(pids[1]);
        });
    }
}

#[test]
fn a_lost_connection_does_not_leave_claude_running_there_the_stop_reaches_it_over_a_new_one() {
    over_sshd(async |s, here| {
        let session = open(s, &here.remote(&STUBBORN, CLAUDE_SDK_REMOTE_HEARTBEAT)).await;
        turn(&session, "hello").await.unwrap();
        let pids = started(s).await;
        // Orrery's own ssh, the session's connection, killed as a dropped link would end it.
        signal(here.connection(), Signal::KILL);
        session.terminated().unwrap().await.unwrap();
        assert_eq!(pids.map(runs), [false, false]);
    });
}

#[test]
fn an_unreachable_controller_the_host_stops_claude_by_itself_with_no_connection_back() {
    over_sshd(async |s, here| {
        let session = open(s, &here.remote(&STUBBORN, FAST)).await;
        turn(&session, "hello").await.unwrap();
        let pids = started(s).await;
        // Orrery's ssh frozen: the connection stays up and nothing arrives, no EOF and no stop.
        let ssh = here.connection();
        signal(ssh, Signal::parse("SIGSTOP").unwrap());
        until_none_runs(ITSELF, pids).await;
        signal(ssh, Signal::KILL);
        session.terminated().unwrap().await.unwrap();
    });
}

#[test]
fn a_cleanup_connection_that_cannot_be_made_close_reports_it_unconfirmed_and_the_host_still_stops_claude() {
    over_sshd(async |s, here| {
        let session = open(s, &here.soon_lost("doomed", &STUBBORN)).await;
        turn(&session, "hello").await.unwrap();
        let pids = started(s).await;
        // No new connection can be made any more; the session's own stays up.
        here.sshd.stop_listening();
        let closing = session.close().await;
        let error = fails_as(closing, ErrorCode::AgentTransport, "could not confirm");
        assert_includes(
            &json!(error.details()),
            json!({ "reason": "remote-cleanup-unconfirmed", "host": "doomed" }),
        );
        let terminated = session.terminated().unwrap().await;
        fails_as(terminated, ErrorCode::AgentTransport, "could not confirm");
        // The host's own stop: the session's connection ended, so after the grace claude is gone. It was a
        // normal close, so what it started is left.
        until_within(ITSELF, || !runs(pids[0])).await;
        assert!(runs(pids[1]));
        kill(pids[1]);
    });
}

#[test]
fn a_claude_that_stopped_reading_the_host_stops_it_with_no_cleanup_connection_to_be_had() {
    over_sshd(async |s, here| {
        let deaf = [&STUBBORN[..], &[("STAND_IN_DEAF", "1")]].concat();
        let session = open(s, &here.soon_lost("deaf-box", &deaf)).await;
        let pids = started(s).await;
        // No new connection can be made: only the host itself can stop it.
        here.sshd.stop_listening();
        // More than any pipe holds, to a claude that no longer reads: Orrery stays alive and beating.
        let turn = begin(&session, &"x".repeat(1 << 20));
        until_none_runs(Duration::from_secs(20), pids).await;
        assert!(turn.await.is_err());
        let _unconfirmed = session.close().await;
    });
}

#[test]
fn a_cancelled_open_leaves_nothing_running_there() {
    over_sshd(async |s, here| {
        let silent = [&STUBBORN[..], &[("STAND_IN_STARTUP", "silent")]].concat();
        let remote = here.remote(&silent, CLAUDE_SDK_REMOTE_HEARTBEAT);
        let cancel = AbortController::new();
        let mut opening = pin!(remote.try_open(s, &[], |o| {
            as_natively(o);
            o.signal = cancel.signal();
        }));
        // It first asks the `claude` there whether it can be used, over connections of its own, so how long it
        // takes to start one hangs on what else this machine does.
        let named = until_within(Duration::from_secs(60), || !s.logged(LOG, "descendant").is_empty());
        tokio::select! {
            opened = &mut opening => panic!("over before it was cancelled: {:?}", opened.err()),
            () = named => {}
        }
        let pids = started(s).await;
        cancel.abort_default();
        assert!(opening.await.is_err());
        until_none_runs(ITSELF, pids).await;
    });
}
