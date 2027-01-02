//! A directory that stands for the other machine, reached by a stand-in for `ssh`, and what `/proc` says
//! about the processes there.

use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::Result;
use orrery_claude::launch::{BoundedResult, Env, RunBounded, run_bounded};
use orrery_claude::remote::{
    CLAUDE_SDK_REMOTE_HEARTBEAT, ClaudeSdkRemoteHeartbeat, ClaudeSdkSshPreflightOptions, claude_sdk_ssh_launch,
    claude_sdk_ssh_preflight,
};
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::agents::model::{AgentSpec, SshHost as SshSpec};
use orrery_contracts::agents::{AgentHost, AgentSession, SshTransport};
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};

use crate::stand::Stand;
use crate::support::{TempDir, env, repository};

/// How long the TypeScript suite gives one test, and one wait.
pub const TEST: Duration = Duration::from_secs(30);
pub const WAIT: Duration = Duration::from_secs(10);

/// The stand-in's log, in the stand's directory.
pub const LOG: &str = "stand-in.log";

/// What `claude auth status` prints for someone who is signed in, and for someone who is not.
pub const SIGNED_IN: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty"}"#;
pub const SIGNED_OUT: &str = r#"{"loggedIn":false}"#;

/// Runs a test on one thread, as the daemon runs, and fails it if it takes longer than `limit`.
pub fn run_within(limit: Duration, test: impl Future<Output = ()>) {
    let done = orrery_testkit::local(async { tokio::time::timeout(limit, test).await });
    done.expect("the test hangs");
}

/// `orrery_testkit::until` with a limit of its own: the scripts here wait and poll for seconds.
#[track_caller]
pub fn until_within(limit: Duration, ready: impl Fn() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = Instant::now() + limit;
        while !ready() {
            assert!(Instant::now() < deadline, "still not so after {limit:?}, at {caller}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// Where the shell finds `program`.
pub fn which(program: &str) -> String {
    let found = std::process::Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .output()
        .unwrap();
    String::from_utf8(found.stdout).unwrap().trim().to_owned()
}

/// Puts a `claude` in `dir` that answers `--version`, and `auth status` with `auth`, and is the SDK stand-in for
/// everything else.
pub fn write_claude(dir: &TempDir, path: &str, auth: &str) -> String {
    let stand_in = repository().join("packages/agents/test/fixtures/claude-sdk-stand-in.mjs");
    let script = format!(
        r#"if [ "$1" = "--version" ]; then echo "2.1.358 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then echo '{auth}'; exit 0; fi
exec "{}" "{}" "$@""#,
        which("node"),
        stand_in.display()
    );
    dir.script(path, &script)
}

/// A test over a new [`Machine`].
pub fn on_machine(test: impl AsyncFnOnce(&Machine)) {
    let machine = Machine::new();
    run_within(TEST, test(&machine));
}

/// The other machine: a home directory of its own, with a workspace in it.
pub struct Machine {
    dir: TempDir,
    workspace: String,
}

impl Machine {
    pub fn new() -> Self {
        let dir = TempDir::new();
        let workspace = dir.join("remote-ws");
        std::fs::create_dir(&workspace).unwrap();
        // This `ssh` records its arguments, drops everything up to `--` and runs the remote command line
        // (joined, as ssh sends it) with the local shell, in a session of its own (so that a kill of the local
        // `ssh` does not reach it, as on another machine), with nothing of the daemon's environment beyond a
        // `PATH` and a `HOME`, as a login shell on another machine would start. It also records whether it leads a
        // session of its own. With a file `no-stop` there, no stop reaches the machine.
        let home = dir.path();
        dir.script(
            "ssh",
            &format!(
                r#"printf '%s' "$*" | tr '\n' ' ' >> "{home}/ssh.log"; echo >> "{home}/ssh.log"
[ "$(cut -d ' ' -f 6 /proc/self/stat)" = "$$" ]; echo "$?" >> "{home}/leads.log"
case "$*" in *orrery_relay*) ;; *orrery_reap*) [ -e "{home}/no-stop" ] && exit 255 ;; esac
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
exec setsid -w env -i PATH="{home}/remote-bin:/usr/bin:/bin" HOME="{home}" bash -c "$*""#
            ),
        );
        Self { dir, workspace }
    }

    pub fn dir(&self) -> &TempDir {
        &self.dir
    }

    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    pub fn has(&self, path: &str) -> bool {
        Path::new(&self.dir.join(path)).exists()
    }

    /// The text of a file there; none while there is no such file.
    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.dir.join(path)).unwrap_or_default()
    }

    /// Installs `claude` there, signed in or not.
    pub fn install_claude(&self, auth: &str) {
        write_claude(&self.dir, "remote-bin/claude", auth);
    }

    /// The command line of each `ssh` started so far.
    pub fn ssh_log(&self) -> Vec<String> {
        self.read("ssh.log").lines().map(str::to_owned).collect()
    }

    /// This machine as an agent host.
    pub fn host(&self) -> Rc<SshHost> {
        let mut spec = SshSpec::new("build-box".to_owned(), "build-box.invalid".to_owned());
        spec.ssh_binary = self.dir.join("ssh");
        spec.remote_shell = "bash -c".to_owned();
        Rc::new(SshHost::new(spec, SshHostOptions::default()))
    }

    /// Claude Code on this machine, as an agent runs it.
    pub fn remote(&self, agent: AgentSpec) -> Remote {
        Remote {
            host: self.host(),
            agent,
            cwd: self.workspace.clone(),
            heartbeat: CLAUDE_SDK_REMOTE_HEARTBEAT,
        }
    }

    /// The environment a script there starts with, its `PATH` the test's own after `first`.
    pub fn environment(&self, first: &str) -> Env {
        let path = std::env::var("PATH").unwrap();
        let path = if first.is_empty() {
            path
        } else {
            format!("{first}:{path}")
        };
        env([("PATH", &path), ("HOME", self.dir.path())])
    }

    /// Everything that runs there.
    pub fn processes(&self) -> Vec<i32> {
        with_variable(&format!("HOME={}", self.dir.path()))
    }

    /// Runs a script with the local shell, as the stand-in `ssh` would, with `input` on its stdin.
    pub fn run(&self, script: &str, input: Option<String>) -> orrery_base::Promise<BoundedResult> {
        let bounded = RunBounded {
            cwd: self.dir.path().to_owned(),
            env: self.environment(""),
            timeout_ms: i64::try_from(TEST.as_millis()).unwrap(),
            signal: None,
            input,
        };
        run_bounded("bash", &["-c", script], bounded)
    }
}

impl Drop for Machine {
    /// Switches the machine off. What a test left running (a launch still ending, its watchdog) would otherwise
    /// go on writing state while the directory is removed, or poll for a state that is never written.
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let left = self.processes();
            if left.is_empty() || Instant::now() > deadline {
                return;
            }
            for pid in left {
                kill(pid);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Claude Code over SSH as one agent has it.
pub struct Remote {
    pub host: Rc<SshHost>,
    pub agent: AgentSpec,
    pub cwd: String,
    pub heartbeat: ClaudeSdkRemoteHeartbeat,
}

impl Remote {
    fn transport(&self) -> Rc<dyn SshTransport> {
        self.host.ssh_transport().unwrap()
    }

    pub fn preflight(&self, orrery_env: Env) -> ClaudeSdkSshPreflightOptions<'_> {
        ClaudeSdkSshPreflightOptions {
            orrery_env,
            ..ClaudeSdkSshPreflightOptions::new(self.transport(), &self.agent, self.cwd.clone())
        }
    }

    /// Makes a session's options those of a session there.
    pub fn place(&self, o: &mut ClaudeSdkSessionOptions) {
        o.host_id = self.host.id().to_owned();
        o.cwd.clone_from(&self.cwd);
        o.remote = Some(claude_sdk_ssh_launch(
            self.transport(),
            &self.agent.id,
            Vec::new(),
            self.heartbeat,
        ));
    }

    /// Asks the `claude` there whether it can be used, then opens a session over it. The stand-in logs to [`LOG`]
    /// and runs with `extra`, which Orrery adds to the session's environment.
    pub async fn try_open(
        &self,
        s: &Stand,
        extra: &[(&str, &str)],
        change: impl FnOnce(&mut ClaudeSdkSessionOptions),
    ) -> Result<Rc<dyn AgentSession>> {
        let mut orrery_env = env([("STAND_IN_LOG", &s.dir.join(LOG))]);
        orrery_env.extend(
            extra
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
        );
        let preflight = claude_sdk_ssh_preflight(self.preflight(orrery_env)).await?;
        s.try_open(&[], |o| {
            o.preflight = preflight;
            self.place(o);
            change(o);
        })
        .await
    }
}

/// The stand-in's own process and the one it started, once its log names both.
pub async fn started(s: &Stand) -> [i32; 2] {
    until_within(WAIT, || !s.logged(LOG, "descendant").is_empty()).await;
    ["pid", "descendant"].map(|key| {
        let pid = s.logged(LOG, key)[0].as_i64().unwrap();
        i32::try_from(pid).unwrap()
    })
}

/// Every process now.
pub fn processes() -> Vec<i32> {
    let entries = std::fs::read_dir("/proc").unwrap();
    entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect()
}

/// The entries of `environ` or `cmdline`; none for a process that has ended.
fn entries(pid: i32, file: &str) -> Vec<String> {
    let bytes = std::fs::read(format!("/proc/{pid}/{file}")).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    text.split_terminator('\0').map(str::to_owned).collect()
}

pub fn argv(pid: i32) -> String {
    entries(pid, "cmdline").join(" ")
}

/// Every process with `entry` in its environment.
pub fn with_variable(entry: &str) -> Vec<i32> {
    let mut found = processes();
    found.retain(|pid| entries(*pid, "environ").iter().any(|own| own == entry));
    found
}

/// Whether a process still runs. One that has given its memory back does not: it runs nothing of its own any
/// more, whether it is a zombie nobody waited for or still on its way there. A stop looks at the same thing (a
/// process without memory shows no marker), so this holds as soon as a stop has confirmed it, with no wait.
pub fn runs(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/statm")).is_ok_and(|size| !size.starts_with("0 "))
}

pub fn kill(pid: i32) {
    let _gone = orrery_sys::process::kill(pid, 9);
}
