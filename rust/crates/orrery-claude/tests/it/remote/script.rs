//! "the remote command line": the shell text itself, run with the local shell.

use std::time::Duration;

use orrery_base::child_process::{ChildProcess, ProcessExit, SpawnOptions, StdinQueue, Stdio};
use orrery_base::{ErrorCode, Promise, json};
use orrery_claude::launch::BoundedResult;
use orrery_claude::remote::{
    CLAUDE_SDK_LAUNCH_VARIABLE, CLAUDE_SDK_REMOTE_PING, ClaudeSdkRemoteHeartbeat, ClaudeSdkRemoteScriptOptions,
    claude_sdk_remote_env_input, claude_sdk_remote_environment, claude_sdk_remote_script,
    claude_sdk_remote_stop_script, claude_sdk_remote_token,
};
use orrery_js::regexp;
use orrery_js::string::from_units;
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use super::machine::*;
use crate::stand::fails_as;
use crate::support::{agent, env};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
/// No process.
const NOTHING: [i32; 0] = [];

/// `sh -c` and what it runs.
fn shell(command: impl Into<String>) -> [String; 2] {
    ["-c".to_owned(), command.into()]
}

/// A launch of `sh` with `args` in the machine's workspace.
fn launch_of<'a>(m: &'a Machine, token: &'a str, args: &'a [String]) -> ClaudeSdkRemoteScriptOptions<'a> {
    ClaudeSdkRemoteScriptOptions {
        agent_id: "a",
        host_id: "h",
        command: "sh",
        args,
        cwd: m.workspace(),
        token,
        ..ClaudeSdkRemoteScriptOptions::default()
    }
}

fn text(o: &ClaudeSdkRemoteScriptOptions<'_>) -> String {
    claude_sdk_remote_script(o).unwrap()
}

/// How a launch ended, and what it printed.
async fn ran(m: &Machine, o: &ClaudeSdkRemoteScriptOptions<'_>, input: String) -> (Option<i64>, String) {
    let ended = m.run(&text(o), Some(input)).await;
    (ended.code, ended.stdout)
}

/// How a launch of `command` with no environment ends.
async fn exit_of(m: &Machine, token: &str, command: &str) -> Option<i64> {
    ran(m, &launch_of(m, token, &shell(command)), no_env()).await.0
}

fn no_env() -> String {
    claude_sdk_remote_env_input(&env([]))
}

fn stop(m: &Machine, token: &str) -> Promise<BoundedResult> {
    m.run(&claude_sdk_remote_stop_script(token, true).unwrap(), None)
}

async fn stopped(m: &Machine, token: &str) -> Option<i64> {
    stop(m, token).await.code
}

/// Every process of the launch `token`, by its marker.
fn marked_by(token: &str) -> Vec<i32> {
    with_variable(&format!("{CLAUDE_SDK_LAUNCH_VARIABLE}={token}"))
}

fn state_file(token: &str) -> String {
    format!(".cache/orrery/claude-sdk/{token}.state")
}

fn state_of(m: &Machine, token: &str) -> String {
    m.read(&state_file(token)).trim().to_owned()
}

fn set_state(m: &Machine, token: &str, state: &str) {
    m.dir().write(&state_file(token), state);
}

/// A launch that goes on, its input held open.
struct Launch {
    shell: ChildProcess,
    input: StdinQueue,
}

impl Launch {
    fn start(m: &Machine, o: &ClaudeSdkRemoteScriptOptions<'_>, path: &str) -> Self {
        let options = SpawnOptions {
            env: Some(m.environment(path).into_iter().collect()),
            stdout: Stdio::Ignore,
            stderr: Stdio::Ignore,
            detached: true,
            ..SpawnOptions::default()
        };
        let shell = ChildProcess::spawn("bash", &["-c", &text(o)], &options).unwrap();
        let input = StdinQueue::new(shell.take_stdin());
        input.write(no_env());
        Self { shell, input }
    }

    /// Orrery's heartbeat, for as long as this is awaited.
    async fn beat(&self) {
        loop {
            sleep(Duration::from_millis(300)).await;
            self.input.write(format!("{CLAUDE_SDK_REMOTE_PING}\n"));
        }
    }
}

fn heartbeat(interval_ms: u64, timeout_s: u32, grace_s: u32) -> Option<ClaudeSdkRemoteHeartbeat> {
    Some(ClaudeSdkRemoteHeartbeat {
        interval_ms,
        timeout_s,
        grace_s,
    })
}

/// A launch that ignores the end of its input and SIGTERM, with a `sleep` it started, and those two processes
/// once they run.
async fn stubborn(m: &Machine, token: &str, beat: Option<ClaudeSdkRemoteHeartbeat>) -> (Launch, [i32; 2]) {
    let args = stubborn_args(m, token);
    let options = ClaudeSdkRemoteScriptOptions {
        heartbeat: beat,
        ..launch_of(m, token, &args)
    };
    let launch = Launch::start(m, &options, "");
    (launch, stubborn_pids(m, token).await)
}

fn stubborn_args(m: &Machine, token: &str) -> [String; 2] {
    let pids = m.dir().join(&format!("{token}.pids"));
    shell(format!(
        "trap '' TERM; sleep 600 & echo \"$$ $!\" > {pids}; while :; do sleep 1; done"
    ))
}

async fn stubborn_pids(m: &Machine, token: &str) -> [i32; 2] {
    let file = format!("{token}.pids");
    until_within(WAIT, || m.read(&file).ends_with('\n')).await;
    let pids: Vec<i32> = m
        .read(&file)
        .split_whitespace()
        .map(|pid| pid.parse().unwrap())
        .collect();
    pids.try_into().unwrap()
}

fn all_run(pids: &[i32]) -> bool {
    pids.iter().all(|pid| runs(*pid))
}

fn none_runs(pids: &[i32]) -> bool {
    !pids.iter().any(|pid| runs(*pid))
}

/// A process there that no launch started.
fn stranger(m: &Machine) -> ChildProcess {
    let options = SpawnOptions {
        env: Some(m.environment("").into_iter().collect()),
        stdin: Stdio::Ignore,
        stdout: Stdio::Ignore,
        stderr: Stdio::Ignore,
        ..SpawnOptions::default()
    };
    ChildProcess::spawn("sleep", &["600"], &options).unwrap()
}

fn pid_of(process: &ChildProcess) -> i32 {
    process.pid().unwrap().try_into().unwrap()
}

/// Field 22 of `/proc/<pid>/stat`: the start time that, with the pid, names one process.
fn start_time(pid: i32) -> String {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let (_, after_name) = stat.rsplit_once(") ").unwrap();
    after_name.split(' ').nth(19).unwrap().to_owned()
}

#[test]
fn holds_names_the_directory_the_command_and_its_arguments_all_quoted_and_no_value() {
    let args = ["--print".to_owned(), "it's $HOME".to_owned()];
    let script = text(&ClaudeSdkRemoteScriptOptions {
        agent_id: "a",
        host_id: "h",
        command: "/opt/claude code/claude",
        args: &args,
        cwd: "/work/o'brien",
        names: vec!["FOO"],
        withheld: &["TOKEN".to_owned()],
        token: TOKEN,
        heartbeat: None,
    });
    for held in [
        "unset TOKEN || exit 125",
        r"cd '/work/o'\''brien' || exit 125",
        "export \"$orrery_k\"\n  exec '/opt/claude code/claude' --print 'it'\\''s $HOME'\n) < <(",
        "case $orrery_n in FOO) ;;",
    ] {
        assert!(script.contains(held), "{held} in {script}");
    }
    assert!(!regexp!(r"\benv [A-Z]").test(&script));
}

#[test]
fn reads_exactly_the_environment_from_stdin_values_intact_and_hands_the_rest_of_stdin_on() {
    on_machine(async |m| {
        let value = "a b\n$(touch x)\n'\"é ";
        let args = shell(r#"printf '%s|%s|' "$FOO" "$BAR"; cat"#);
        let options = ClaudeSdkRemoteScriptOptions {
            names: vec!["FOO", "BAR"],
            ..launch_of(m, TOKEN, &args)
        };
        let environment = claude_sdk_remote_env_input(&env([("FOO", value), ("BAR", "")]));
        assert_eq!(
            ran(m, &options, format!("{environment}rest of stdin")).await,
            (Some(0), format!("{value}||rest of stdin"))
        );
        // Half of a pair is sent as Node writes it.
        let half = env([("FOO", &from_units(&[0xD800]))]);
        let options = ClaudeSdkRemoteScriptOptions {
            token: &"f".repeat(32),
            ..options
        };
        assert_eq!(
            ran(m, &options, claude_sdk_remote_env_input(&half)).await,
            (Some(0), "\u{FFFD}||".to_owned())
        );
    });
}

#[test]
fn refuses_a_name_it_was_not_told_of_a_line_without_the_end_and_an_unknown_command() {
    on_machine(async |m| {
        let args = shell("echo ran");
        let told_of_foo = ClaudeSdkRemoteScriptOptions {
            names: vec!["FOO"],
            ..launch_of(m, TOKEN, &args)
        };
        let nothing = |code| (Some(code), String::new());
        let bar = claude_sdk_remote_env_input(&env([("BAR", "x")]));
        assert_eq!(ran(m, &told_of_foo, bar).await, nothing(125));
        assert_eq!(ran(m, &told_of_foo, "FOO eA==\n".to_owned()).await, nothing(125));
        let unknown = ClaudeSdkRemoteScriptOptions {
            command: "orrery-no-such-claude",
            ..launch_of(m, TOKEN, &args)
        };
        assert_eq!(ran(m, &unknown, no_env()).await, nothing(127));
    });
}

#[test]
fn refuses_a_variable_name_the_remote_shell_would_read_as_something_else_and_a_malformed_token() {
    let claude = ClaudeSdkRemoteScriptOptions {
        agent_id: "a",
        host_id: "h",
        command: "claude",
        cwd: "/",
        token: TOKEN,
        ..ClaudeSdkRemoteScriptOptions::default()
    };
    for name in ["A;rm", "1X", "A B", ""] {
        let named = ClaudeSdkRemoteScriptOptions {
            names: vec![name],
            ..claude.clone()
        };
        let refused = claude_sdk_remote_script(&named);
        fails_as(refused, ErrorCode::ConfigInvalid, "cannot be set on host 'h'");
    }
    let withheld = ["$(x)".to_owned()];
    let withholding = ClaudeSdkRemoteScriptOptions {
        withheld: &withheld,
        ..claude
    };
    let refused = claude_sdk_remote_script(&withholding);
    fails_as(refused, ErrorCode::ConfigInvalid, "cannot be set");
    fails_as(
        claude_sdk_remote_stop_script("../x", true),
        ErrorCode::Internal,
        "token",
    );
}

#[test]
fn a_stop_kills_every_process_of_the_launch_found_by_its_marker_and_confirms_it() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let (launch, pids) = stubborn(m, &token, None).await;
        assert!(all_run(&pids));
        assert_eq!(stopped(m, &token).await, Some(0));
        assert!(none_runs(&pids));
        drop(launch);
        // A second stop finds nothing to do.
        assert_eq!(stopped(m, &token).await, Some(0));
    });
}

#[test]
fn never_signals_a_process_it_cannot_show_is_the_launchs_anothers_or_one_with_no_marker() {
    on_machine(async |m| {
        let [mine, theirs] = [claude_sdk_remote_token(), claude_sdk_remote_token()];
        let (_launch, pids) = stubborn(m, &theirs, None).await;
        let stranger = pid_of(&stranger(m));
        assert_eq!(stopped(m, &mine).await, Some(0));
        assert!(all_run(&pids) && runs(stranger));
    });
}

#[test]
fn stops_everything_by_itself_when_orrerys_heartbeat_stops_arriving_with_no_connection_back() {
    on_machine(async |m| {
        // Input stays open and silent, as a connection to an unreachable daemon would.
        let (launch, pids) = stubborn(m, &claude_sdk_remote_token(), heartbeat(500, 1, 0)).await;
        until_within(WAIT, || none_runs(&pids)).await;
        until_within(WAIT, || !launch.shell.is_running()).await;
    });
}

#[test]
fn stops_a_claude_that_stopped_reading_though_orrerys_heartbeat_still_arrives() {
    on_machine(async |m| {
        let (launch, pids) = stubborn(m, &claude_sdk_remote_token(), heartbeat(300, 2, 1)).await;
        // More than any pipe holds, then the heartbeat as a live Orrery would keep sending it: the relay stuck
        // writing cannot hold the watchdog.
        launch.input.write(format!("{}\n", "x".repeat(1023)).repeat(1024));
        tokio::select! {
            () = launch.beat() => {}
            () = until_within(Duration::from_secs(15), || none_runs(&pids)) => {}
        }
        launch.input.destroy();
    });
}

#[test]
fn keeps_claude_while_the_heartbeat_arrives_and_stops_it_a_grace_after_its_input_ends() {
    on_machine(async |m| {
        // A timeout well above the beat, so a runner that stalls this process for a moment does not look like a
        // lost heartbeat; the wait still spans more than the timeout.
        let (launch, pids) = stubborn(m, &claude_sdk_remote_token(), heartbeat(300, 3, 1)).await;
        let beaten = tokio::time::timeout(Duration::from_millis(4_500), launch.beat()).await;
        assert!(beaten.is_err() && all_run(&pids));
        drop(launch.input);
        until_within(WAIT, || none_runs(&pids)).await;
    });
}

const LEAVE: &str = "Orrery-CLAUDE-SDK-LEAVE\n";

/// A normal close from Orrery's own connection.
async fn closed_alone(m: &Machine, token: &str) -> Option<i64> {
    m.run(&claude_sdk_remote_stop_script(token, false).unwrap(), None)
        .await
        .code
}

/// A launch that ends with its input and leaves a `sleep`, run with this input; its exit, and the two processes.
async fn polite(m: &Machine, token: &str, input: &str) -> (Option<i64>, [i32; 2]) {
    let file = m.dir().join(token);
    let args = shell(format!(
        "sleep 600 > /dev/null & echo \"$$ $!\" > {file}.pids; cat > {file}.in; exit 3"
    ));
    let (code, _) = ran(m, &launch_of(m, token, &args), format!("{}{input}", no_env())).await;
    (code, stubborn_pids(m, token).await)
}

#[test]
fn a_normal_close_leaves_what_claude_started_and_passes_the_line_on_to_nobody() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let (code, pids) = polite(m, &token, &format!("a line\n{LEAVE}")).await;
        assert_eq!((code, pids.map(runs)), (Some(3), [false, true]));
        assert_eq!(state_of(m, &token), "done");
        assert_eq!(m.read(&format!("{token}.in")), "a line\n");
        assert_eq!(closed_alone(m, &token).await, Some(0));
        assert!(runs(pids[1]));
        // A full stop still finds it, also after a normal close.
        assert_eq!(stopped(m, &token).await, Some(0));
        assert!(none_runs(&pids));
    });
}

#[test]
fn stops_everything_when_the_input_ends_without_that_line_as_a_lost_connections_does() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let (code, pids) = polite(m, &token, "").await;
        assert_eq!((code, pids.map(runs)), (Some(3), [false, false]));
        assert_eq!(state_of(m, &token), "done");
    });
}

#[test]
fn ends_a_claude_that_stays_alone_from_orrerys_own_connection_or_by_the_host_itself() {
    on_machine(async |m| {
        for by_orrery in [true, false] {
            let token = claude_sdk_remote_token();
            let (launch, pids) = stubborn(m, &token, heartbeat(500, 30, if by_orrery { 30 } else { 1 })).await;
            until_within(WAIT, || state_of(m, &token).starts_with("running ")).await;
            launch.input.write(LEAVE.to_owned());
            drop(launch.input);
            if by_orrery {
                assert_eq!(closed_alone(m, &token).await, Some(0));
            }
            until_within(WAIT, || state_of(m, &token) == "done").await;
            assert_eq!(pids.map(runs), [false, true]);
            assert_eq!(stopped(m, &token).await, Some(0));
            assert!(none_runs(&pids));
        }
    });
}

#[test]
fn a_normal_close_finishes_a_full_stop_that_was_already_asked_for() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let (_launch, pids) = stubborn(m, &token, None).await;
        until_within(WAIT, || state_of(m, &token).starts_with("running ")).await;
        let stopping = state_of(m, &token).replace("running", "stopping");
        set_state(m, &token, &format!("{stopping}\n"));
        assert_eq!(closed_alone(m, &token).await, Some(0));
        assert!(none_runs(&pids));
        assert_eq!(state_of(m, &token), "stopped");
    });
}

#[test]
fn a_normal_close_signals_no_other_process_that_has_claudes_pid_by_now() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let other = stranger(m);
        set_state(m, &token, &format!("running {} 1\n", pid_of(&other)));
        assert_eq!(closed_alone(m, &token).await, Some(0));
        assert!(runs(pid_of(&other)));
        assert_eq!(state_of(m, &token), "done");
    });
}

#[test]
fn starts_nothing_once_a_stop_came_first() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        assert_eq!(stopped(m, &token).await, Some(0));
        let marker = m.dir().join("ran");
        assert_eq!(
            exit_of(m, &token, &format!("sleep 0.3; touch {marker}")).await,
            Some(137)
        );
        sleep(Duration::from_millis(500)).await;
        assert!(!m.has("ran"));
    });
}

/// A launch held inside admission: a `grep` first on its `PATH` blocks while the state is `admitted` and the
/// `hold` file exists, so the remote shell stops in the middle of its check for the marker, holding the lock.
/// The admitted process, which never calls `grep`, goes on.
async fn held_launch(m: &Machine, token: &str) -> Launch {
    let home = m.dir().path();
    m.dir().write("hold", "");
    let grep = format!(
        r#"if [ -e "{home}/hold" ]; then
  for f in "$HOME"/.cache/orrery/claude-sdk/*.state; do
    case "$(cat "$f" 2>/dev/null)" in
      admitted*) : > "{home}/held"; while [ -e "{home}/hold" ]; do sleep 0.05; done ;;
    esac
  done
fi
exec {} "$@""#,
        which("grep")
    );
    m.dir().script("hold-bin/grep", &grep);
    let args = stubborn_args(m, token);
    let launch = Launch::start(m, &launch_of(m, token, &args), &m.dir().join("hold-bin"));
    until_within(WAIT, || m.has("held")).await;
    let state = state_of(m, token);
    assert!(regexp!(r"^admitted \d+ \d+$").test(&state), "{state}");
    launch
}

fn release(m: &Machine) {
    std::fs::remove_file(m.dir().join("hold")).unwrap();
}

#[test]
fn a_stop_during_admission_waits_for_the_lock_then_stops_claude_and_nothing_is_left() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let launch = held_launch(m, &token).await;
        let stopping = stop(m, &token);
        // The launch has the lock already, so the one process that asks for it is the stop's.
        let asks = || m.processes().into_iter().any(|pid| argv(pid) == "flock -w 20 9");
        until_within(WAIT, asks).await;
        sleep(Duration::from_millis(700)).await;
        assert!(!stopping.is_settled());
        release(m);
        assert_eq!(stopping.await.code, Some(0));
        assert_eq!(marked_by(&token), NOTHING);
        assert_eq!(state_of(m, &token), "stopped");
        assert_eq!(launch.shell.exited().await, ProcessExit::code(137));
        sleep(Duration::from_millis(500)).await;
        assert_eq!(marked_by(&token), NOTHING);
    });
}

#[test]
fn a_remote_shell_that_died_after_admitting_claude_the_stop_watches_the_admitted_process_and_stops_it() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let launch = held_launch(m, &token).await;
        // The admitted process goes on to become claude while the shell that admitted it is gone.
        kill(pid_of(&launch.shell));
        launch.shell.exited().await;
        release(m);
        let pids = stubborn_pids(m, &token).await;
        let marked = marked_by(&token);
        assert!(pids.iter().all(|pid| marked.contains(pid)), "{pids:?} in {marked:?}");
        assert_eq!(stopped(m, &token).await, Some(0));
        assert_eq!(marked_by(&token), NOTHING);
        assert_eq!(state_of(m, &token), "stopped");
    });
}

#[test]
fn before_admission_nothing_may_start_claude_stopped_at_once_and_the_launch_never_starts() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        set_state(m, &token, "starting\n");
        assert_eq!(stopped(m, &token).await, Some(0));
        assert_eq!(state_of(m, &token), "stopped");
        let marker = m.dir().join("ran");
        assert_eq!(exit_of(m, &token, &format!("touch {marker}")).await, Some(137));
        assert!(!m.has("ran"));
    });
}

#[test]
fn keeps_a_stop_unconfirmed_while_the_admitted_process_neither_goes_nor_takes_the_marker_and_never_signals_it() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let other = stranger(m);
        let pid = pid_of(&other);
        let named = format!("{pid} {}", start_time(pid));
        set_state(m, &token, &format!("admitted {named}\n"));
        assert_eq!(stopped(m, &token).await, Some(4));
        assert_eq!(state_of(m, &token), format!("stopping {named}"));
        assert!(runs(pid));
        // A launch asked to stop does not start while that is unconfirmed.
        assert_eq!(exit_of(m, &token, "true").await, Some(137));
        // Once it is gone, the next stop confirms.
        kill(pid);
        other.exited().await;
        assert_eq!(stopped(m, &token).await, Some(0));
        assert_eq!(state_of(m, &token), "stopped");
    });
}

#[test]
fn takes_a_pid_with_another_start_time_for_another_process_it_is_not_the_admitted_one() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let other = pid_of(&stranger(m));
        set_state(m, &token, &format!("admitted {other} 1\n"));
        assert_eq!(stopped(m, &token).await, Some(0));
        assert_eq!(state_of(m, &token), "stopped");
        assert!(runs(other));
    });
}

#[test]
fn fails_closed_on_a_state_record_it_cannot_read_the_stop_stays_unconfirmed_and_no_launch_starts() {
    on_machine(async |m| {
        for record in [
            "admitted 12",
            "",
            "running x 1\n",
            "done extra\n",
            "admitted 12 34 56\n",
            "maybe\n",
        ] {
            let token = claude_sdk_remote_token();
            set_state(m, &token, record);
            assert_eq!(stopped(m, &token).await, Some(6), "{record:?}");
            let kept = std::fs::read_to_string(m.dir().join(&state_file(&token)));
            assert_eq!(kept.unwrap(), record);
            assert_eq!(exit_of(m, &token, "true").await, Some(125), "{record:?}");
        }
        // One that cannot be read at all (a directory where the record belongs).
        let token = claude_sdk_remote_token();
        std::fs::create_dir(m.dir().join(&state_file(&token))).unwrap();
        assert_eq!(stopped(m, &token).await, Some(6));
    });
}

#[test]
fn kills_what_carries_the_marker_even_when_the_record_is_unreadable_and_still_reports_it_unconfirmed() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        let (_launch, pids) = stubborn(m, &token, None).await;
        // The launch records `running` only once it has seen its command start, which can be after the command
        // wrote its pids: the record is spoiled after that write, never before it.
        until_within(WAIT, || state_of(m, &token).starts_with("running ")).await;
        set_state(m, &token, "garbage");
        assert_eq!(stopped(m, &token).await, Some(6));
        assert!(none_runs(&pids));
        assert_eq!(marked_by(&token), NOTHING);
    });
}

#[test]
fn propagates_a_state_it_cannot_write_no_stopped_no_launch_unconfirmed() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        // A directory where the new record is written first: every write fails.
        std::fs::create_dir_all(m.dir().join(&format!("{}.new", state_file(&token)))).unwrap();
        assert_eq!(stopped(m, &token).await, Some(6));
        assert!(!m.has(&state_file(&token)));
        let marker = m.dir().join("ran");
        assert_eq!(exit_of(m, &token, &format!("touch {marker}")).await, Some(125));
        assert!(!m.has("ran"));
    });
}

#[test]
fn writes_done_only_after_the_end_under_the_lock_and_a_later_stop_confirms_it() {
    on_machine(async |m| {
        let token = claude_sdk_remote_token();
        assert_eq!(exit_of(m, &token, "exit 3").await, Some(3));
        assert_eq!(state_of(m, &token), "done");
        assert_eq!(stopped(m, &token).await, Some(0));
        assert_eq!(state_of(m, &token), "done");
    });
}

#[test]
fn carries_the_agents_literal_env_and_orrerys_without_credentials_orrery_would_carry_and_refuses_a_secret() {
    let own = agent(json!({ "id": "a", "env": { "ANTHROPIC_MODEL": "mine", "FOO": "1" } }));
    let orrerys = env([
        ("ORRERY_RUN", "r"),
        ("ANTHROPIC_API_KEY", "daemon"),
        ("CLAUDE_CODE_USE_BEDROCK", "1"),
        ("HIDDEN", "x"),
    ]);
    assert_eq!(
        claude_sdk_remote_environment(&own, &orrerys, &["HIDDEN".to_owned()]).unwrap(),
        env([("ORRERY_RUN", "r"), ("ANTHROPIC_MODEL", "mine"), ("FOO", "1")])
    );
    let referring = agent(json!({ "id": "a", "env": { "TOKEN": { "secret": "t" } } }));
    fails_as(
        claude_sdk_remote_environment(&referring, &env([]), &[]),
        ErrorCode::NotSupported,
        "secrets are read only on Orrery's own machine",
    );
}
