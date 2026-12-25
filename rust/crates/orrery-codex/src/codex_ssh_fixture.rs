//! `beforeEach` of `codex-app-server-ssh-1166.test.ts`: a stand-in for an SSH host.
//!
//! `ssh` here records its arguments, drops everything up to `--` and runs the remote command line
//! with the local shell and nothing of the daemon's environment beyond `PATH` and `HOME` (as a login
//! shell on another machine would start). The "Codex" there is a package whose `bin/codex` is a copy
//! of bash running the app-server stand-in (fixtures/codex-app-server-stand-in.mjs) as a child, so
//! the host's image checks and binding run for real against pins the tests set; no account and no
//! model are involved.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::json;
use orrery_contracts::agents::SshTransport;
use orrery_testkit::TempWorkspace;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::codex_app_server_remote::{CODEX_SSH_LAUNCH_VARIABLE, CodexSshPins};
use crate::json::{parse, quote, stringify};

/// A value that must not show up in an argument list.
pub(crate) const SECRET_VALUE: &str = "sk-orrery-1166-it's $HOME";

pub(crate) struct RemoteMachine {
    pub dir: TempWorkspace,
    pub ws: String,
    /// The remote `codex`: a copy of bash.
    pub codex_bin: String,
    /// Its first argument: the script that runs the stand-in.
    pub stand_in: String,
    pub pins: CodexSshPins,
    pub host: Rc<TestSshHost>,
}

pub(crate) struct TestSshHost {
    ssh: String,
}

impl SshTransport for TestSshHost {
    fn id(&self) -> &str {
        "build-box"
    }

    fn ssh_binary(&self) -> &str {
        &self.ssh
    }

    fn connect_timeout_ms(&self) -> i64 {
        15_000
    }

    fn base_args(&self) -> Vec<String> {
        vec!["-T".to_owned(), "build-box.invalid".to_owned()]
    }

    fn remote_command(&self, script: &str) -> Vec<String> {
        vec!["bash -c".to_owned(), orrery_contracts::agents::shell_quote(script)]
    }
}

pub(crate) fn target() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "linux-arm64"
    } else {
        "linux-x64"
    }
}

/// An executable on this machine's `PATH`.
fn program(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").expect("a PATH"))
        .map(|dir| dir.join(name))
        .find(|path| path.exists())
        .unwrap_or_else(|| panic!("no {name} on PATH"))
        .canonicalize()
        .expect("its real path")
}

pub(crate) fn bash() -> PathBuf {
    program("bash")
}

pub(crate) fn sha(path: impl AsRef<Path>) -> String {
    hex::encode(Sha256::digest(std::fs::read(path).expect("a file")))
}

/// Makes a file that was just written a program. Another process writes the copy that runs: a child that
/// another test starts while the file is open for writing here holds it open, and running it would fail
/// with "text file busy".
pub(crate) fn executable(path: impl AsRef<Path>) {
    let copy = r#"cp "$0" "$0.new" && chmod 755 "$0.new" && mv "$0.new" "$0""#;
    let made = std::process::Command::new("/bin/sh")
        .args(["-c", copy])
        .arg(path.as_ref())
        .status();
    assert!(made.expect("a shell").success());
}

fn text(path: impl AsRef<Path>) -> String {
    path.as_ref().to_str().expect("a UTF-8 path").to_owned()
}

/// The command line that runs the stand-in.
pub(crate) fn stand_in_command() -> String {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/agents/test/fixtures/codex-app-server-stand-in.mjs")
        .canonicalize()
        .expect("the stand-in");
    format!("\"{}\" \"{}\"", program("node").display(), script.display())
}

pub(crate) fn images(sha256: &str) -> IndexMap<String, IndexMap<String, String>> {
    let target = IndexMap::from([(target().to_owned(), sha256.to_owned())]);
    IndexMap::from([("0.180.0".to_owned(), target)])
}

impl RemoteMachine {
    /// `answers` is what the stand-in says to each method.
    pub(crate) fn new(answers: &Value) -> Self {
        let dir = TempWorkspace::new();
        for made in ["remote-ws", "remote-bin", "remote-codex/bin"] {
            std::fs::create_dir_all(dir.join(made)).expect("a directory");
        }
        let codex_bin = dir.join("remote-codex/bin/codex");
        std::fs::copy(bash(), &codex_bin).expect("a copy of bash");
        executable(&codex_bin);
        let package = dir.write("remote-codex/codex-package.json", "{\"name\":\"stand-in\"}\n");
        let stand_in = dir.write(
            "remote-codex/stand-in.sh",
            &format!("{} \"$@\"\nexit $?\n", stand_in_command()),
        );
        let files = IndexMap::from([("codex-package.json".to_owned(), sha(package))]);
        let pins = CodexSshPins {
            images: images(&sha(&codex_bin)),
            package_files: IndexMap::from([("0.180.0".to_owned(), IndexMap::from([(target().to_owned(), files)]))]),
        };
        let machine = RemoteMachine {
            ws: text(dir.join("remote-ws")),
            codex_bin: text(codex_bin),
            stand_in: text(stand_in),
            pins,
            host: Rc::new(TestSshHost {
                ssh: text(dir.join("ssh")),
            }),
            dir,
        };
        machine.answer(answers);
        machine.write_ssh();
        machine
    }

    /// Like ssh, it holds the only ends of Orrery's pipes: when it dies the connection is gone,
    /// while what it started there runs on.
    fn write_ssh(&self) {
        let path = format!("{}:/usr/bin:/bin", self.path("remote-bin"));
        let ssh = format!(
            r#"#!{node}
const {{ appendFileSync, existsSync, readFileSync }} = require("node:fs");
const {{ spawn }} = require("node:child_process");
const args = process.argv.slice(2);
const line = args.join(" ");
appendFileSync({log}, line.replace(/\n/g, " ") + "\n");
if (!line.includes("orrery_relay") && line.includes("orrery_stop") && existsSync({no_stop})) process.exit(255);
const remote = args.slice(args.indexOf("--") + 1).join(" ");
const child = spawn("bash", ["-c", remote], {{
  env: {{ PATH: {path}, HOME: {home} }},
  stdio: ["pipe", "pipe", "inherit"],
}});
if (existsSync({deaf})) child.stdin.write(readFileSync({deaf}));
else process.stdin.pipe(child.stdin);
child.stdin.on("error", () => {{}});
child.stdout.pipe(process.stdout);
child.on("close", (code) => process.exit(code ?? 255));
"#,
            node = program("node").display(),
            log = quote(&self.path("ssh.log")),
            no_stop = quote(&self.path("no-stop")),
            deaf = quote(&self.path("deaf")),
            path = quote(&path),
            home = quote(&text(self.dir.path())),
        );
        executable(self.dir.write("ssh", &ssh));
    }

    pub(crate) fn path(&self, relative: &str) -> String {
        text(self.dir.join(relative))
    }

    pub(crate) fn answer(&self, answers: &Value) {
        self.dir.write("answers.json", &stringify(answers));
    }

    /// While set, ssh cannot reach the host to stop a launch.
    pub(crate) fn stops_reach_it(&self, reach: bool) {
        if reach {
            std::fs::remove_file(self.dir.join("no-stop")).expect("the mark");
        } else {
            self.dir.write("no-stop", "");
        }
    }

    /// From now on ssh reads nothing of what Orrery writes to it, and the host gets `input` instead.
    pub(crate) fn hears_only(&self, input: &str) {
        self.dir.write("deaf", input);
    }

    /// The agent's environment: the stand-in's, and a value to look for.
    pub(crate) fn env(&self) -> IndexMap<String, String> {
        [
            ("ORRERY_STAND_IN_ANSWERS", self.path("answers.json")),
            ("ORRERY_STAND_IN_LOG", self.path("stand-in.log")),
            ("ORRERY_STAND_IN_ECHO", "ORRERY_1166_KEY".to_owned()),
            ("ORRERY_1166_KEY", SECRET_VALUE.to_owned()),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
    }

    /// Every command line ssh was started with, or `None` when it never was.
    pub(crate) fn ssh_log(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join("ssh.log")).ok()
    }

    pub(crate) fn stand_in_entries(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.join("stand-in.log"))
            .unwrap_or_default()
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(|line| parse(line).expect("a JSON line"))
            .collect()
    }

    /// Every process on this machine that carries a launch marker of this host's launches.
    pub(crate) fn marked(&self) -> Vec<i32> {
        let mark = format!("{CODEX_SSH_LAUNCH_VARIABLE}=");
        let ours = text(self.dir.path());
        pids()
            .into_iter()
            .filter(|pid| {
                // Tests run at the same time here, each with its own HOME.
                std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|environ| {
                    let environ = String::from_utf8_lossy(&environ);
                    environ.contains(&mark) && environ.contains(&ours)
                })
            })
            .collect()
    }

    /// Kill the ssh that carries a launch to this host, as a dropped network would end it.
    pub(crate) fn drop_connection(&self) {
        let ssh = self.path("ssh");
        let carries = |pid: &i32| {
            std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmdline| {
                let cmdline = String::from_utf8_lossy(&cmdline);
                cmdline.contains(&ssh) && cmdline.contains("orrery_relay")
            })
        };
        let pid = pids().into_iter().find(carries).expect("an ssh that carries a launch");
        kill(pid);
    }
}

fn kill(pid: i32) {
    let _ = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status();
}

fn pids() -> Vec<i32> {
    std::fs::read_dir("/proc")
        .expect("/proc")
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect()
}

impl Drop for RemoteMachine {
    /// A failed case must not leave a stand-in behind for the next one to find. The watchdog of a
    /// case that passed reads once a second whether its launch is over. The files that say so are
    /// deleted here, so it would go on for ever.
    fn drop(&mut self) {
        let works_here =
            |pid: &i32| std::fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|cwd| cwd == Path::new(&self.ws));
        for pid in self.marked().into_iter().chain(pids().into_iter().filter(works_here)) {
            kill(pid);
        }
    }
}

/// What the stand-in answers where a test only starts it.
pub(crate) fn no_answers() -> Value {
    json!({})
}
