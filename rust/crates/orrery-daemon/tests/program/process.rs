//! packages/cli/test/main.test.ts, its cases that the daemon's own program has too: its version, what it
//! says without a command, and an error nothing caught. launcher-watch-2424.test.ts: the launcher's word.
//! serve-output-closed.test.ts: nobody reads what it says any more.
//! installed-plugin-serve-guards.test.ts: an update that is not whole is refused before anything is made.

use std::io::{BufRead as _, Write as _};
use std::net::TcpListener;
use std::process::Command;
use std::time::Duration;

use orrery_base::json;
use orrery_daemon::launch::Launch;
use orrery_js::json::{parse, stringify};
use orrery_testkit::{TempWorkspace, repository};
use pretty_assertions::assert_eq;

use crate::daemon::{Daemon, in_workspace, program, ran};

const HERE: &str = "process::child_serves_and_panics_when_told_to";
const CHILD: &str = "ORRERY_TEST_SERVES_AND_PANICS";

/// The number in the repository's own manifest, the only source of it (#229).
fn released() -> String {
    let manifest = std::fs::read_to_string(repository().join("package.json")).unwrap();
    let version = parse(&manifest).unwrap()["version"].take();
    version.as_str().unwrap().to_owned()
}

#[test]
fn prints_the_release_version_which_is_the_one_it_hands_out() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let printed = ran(program(&workspace).arg("--version"));
    assert_eq!(printed, (Some(0), format!("{}\n", released()), String::new()));
    let daemon = Daemon::serve(&workspace, &["--unauthenticated-loopback"]);
    let hello = daemon.hello(None).1;
    assert_eq!(hello["result"]["orreryVersion"], json!(released()));
    assert!(daemon.said[0].contains(&released()), "{:?}", daemon.said);
}

#[test]
fn prints_its_usage_when_asked_and_as_an_error_when_no_command_is_known() {
    let workspace = TempWorkspace::new();
    let (code, usage, error) = ran(program(&workspace).arg("--help"));
    assert_eq!((code, error.as_str()), (Some(0), ""));
    assert!(usage.contains("usage: orrery-daemon serve"), "{usage}");
    let with_command = ran(program(&workspace).args(["serve", "--help"]));
    assert_eq!(with_command, (Some(0), usage.clone(), String::new()));
    assert_eq!(ran(&mut program(&workspace)), (Some(1), String::new(), usage.clone()));
    let unknown = ran(program(&workspace).arg("nonsense"));
    let error = format!("unknown command 'nonsense'\n\n{usage}");
    assert_eq!(unknown, (Some(1), String::new(), error));
}

/// Does nothing unless the test below started it: `orrery serve` with this workspace, whose process
/// panics at each line of its input.
#[test]
fn child_serves_and_panics_when_told_to() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let words = ["serve", "--port", "0", "--unauthenticated-loopback"];
    std::thread::spawn(move || {
        _ = orrery_daemon::program::run(Ok(Launch::default()), words.map(Into::into).into());
    });
    for line in std::io::stdin().lock().lines() {
        let message = line.unwrap();
        assert!(std::thread::spawn(move || panic!("{message}")).join().is_err());
    }
}

/// #268: one bug must not end the daemon, which would lapse every lease it holds.
#[test]
fn logs_an_error_that_nothing_caught_and_goes_on_serving() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let mut again = in_workspace(Command::new(std::env::current_exe().unwrap()), &workspace);
    again.args(["--exact", HERE, "--nocapture"]).env(CHILD, "1");
    let mut daemon = Daemon::start(&mut again);
    let caught = |daemon: &Daemon| {
        let logged = daemon.logged();
        let lines = logged.split_inclusive('\n').filter(|line| line.ends_with('\n'));
        let fields = lines.filter_map(|line| line.split_once(" ERROR uncaught exception "));
        fields.map(|(_, fields)| parse(fields).unwrap()).collect::<Vec<_>>()
    };
    for times in 1..=2 {
        writeln!(daemon.input.as_mut().unwrap(), "boom").unwrap();
        while caught(&daemon).len() < times {
            // It answers all the while, and a dead one would fail this.
            assert_eq!(
                daemon.request("GET", "/health", None, ""),
                (200, r#"{"ok":true}"#.to_owned())
            );
        }
    }
    for line in caught(&daemon) {
        assert_eq!(line["component"], json!("cli"));
        assert_eq!(line["error"]["message"], json!("boom"));
        assert_eq!(line["serving"], json!(true));
    }
    assert_eq!(daemon.hello(None).1["ok"], json!(true));
}

#[test]
fn ends_with_its_launcher_only_when_that_says_exactly_so() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let before = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = before.local_addr().unwrap().port().to_string();
    let serve = |told: &str| {
        let mut serve = program(&workspace);
        serve.args(["serve", "--unauthenticated-loopback", "--port", &port]);
        serve.env("ORRERY_STOP_WITH_LAUNCHER", told);
        serve
    };
    // Told so, it takes over from the daemon before it, whose port it waits for. Otherwise it does not wait.
    for other in ["0", "true", ""] {
        let (code, said, error) = ran(&mut serve(other));
        assert_eq!(code, Some(1), "{other:?}: {said}");
        assert!(!said.contains("waiting for the daemon before this one"), "{said}");
        assert!(error.contains(&port), "{error}");
    }
    let mut daemon = Daemon::spawned(&mut serve("1"));
    let waiting = format!("port {port} is in use; waiting for the daemon before this one to give it up");
    assert_eq!(daemon.says(), waiting);
    drop(before);
    while !daemon.says().starts_with("authentication: ") {}
    assert_eq!(daemon.hello(None).1["ok"], json!(true));
}

/// Its inspector is what Node opens on this signal; it goes on, and so does this daemon.
#[cfg(target_os = "linux")]
#[test]
fn goes_on_after_the_signal_that_opens_nodes_inspector() {
    use rustix::process::{Signal, kill_process};
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let daemon = Daemon::serve(&workspace, &["--unauthenticated-loopback"]);
    kill_process(daemon.pid(), Signal::USR1).unwrap();
    assert_eq!(daemon.hello(None).1["ok"], json!(true));
    assert_eq!(daemon.stop().0.code(), Some(0));
}

/// The CLI says it for a daemon that it starts. One that was started by itself has nobody else to.
#[test]
fn names_a_variable_from_before_the_rename_unless_the_cli_did() {
    let workspace = TempWorkspace::new();
    let old = "ORCA_DATA"; // rename-keep: the name that is no longer read
    let (_, _, error) = ran(program(&workspace).arg("--version").env(old, "secret"));
    assert!(error.starts_with(&format!("warning: {old} ignored: ")), "{error}");
    assert!(!error.contains("secret"), "{error}");
    let host = json!({
        "node": "node", "nodeArgs": [], "cli": "cli.js", "pluginHost": "host.js", "assets": "/", "version": "9.9.9",
    });
    let mut started = program(&workspace);
    started
        .arg("--version")
        .env(old, "secret")
        .env("ORRERY_DAEMON_HOST", stringify(&host));
    assert_eq!(ran(&mut started).2, "");
}

/// Who owns a run and who may use a secret are read by every start, one that asks nobody to sign in too.
#[test]
fn refuses_to_start_over_records_of_access_that_it_cannot_read() {
    for (file, sign_in) in [
        ("ownership.json", true),
        ("credentials.json", true),
        ("ownership.json", false),
    ] {
        let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
        workspace.write(&format!("auth/{file}"), "{ broken");
        let mut serve = program(&workspace);
        serve.args(["serve", "--port", "0"]);
        if !sign_in {
            serve.arg("--unauthenticated-loopback");
        }
        let (code, said, error) = ran(&mut serve);
        assert_eq!((code, said.as_str()), (Some(1), ""), "{error}");
        assert!(!workspace.join("auth/.gitignore").exists());
    }
}

/// Windows ends what a CLI there started together with the CLI. So the daemon looks after the launcher itself,
/// and the CLI waits for it: no daemon would close otherwise when a managed server stops.
#[test]
fn closes_once_the_process_that_the_cli_names_is_gone() {
    let before = TempWorkspace::with_config("storeDir: .orrery\n");
    let launcher = Daemon::serve(&before, &["--unauthenticated-loopback"]);
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let daemon = child_of_a_cli(&workspace, launcher.child.id());
    assert_eq!(
        (daemon.hello(None).1["ok"].clone(), writers(&workspace)),
        (json!(true), 1)
    );
    drop(launcher);
    let (status, said) = daemon.ended();
    assert!(status.success(), "{status}: {said}");
    assert_eq!(writers(&workspace), 0, "it ended without closing: {said}");
}

/// A terminal, and systemd for a service, signal every process of theirs: the CLI, which hands it on, and this one.
#[cfg(unix)]
#[test]
fn closes_when_it_is_sent_the_signal_that_the_cli_hands_on_as_well() {
    use rustix::process::{Signal, kill_process};
    for signals in [[Signal::INT, Signal::USR2], [Signal::USR2, Signal::TERM]] {
        let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
        let daemon = child_of_a_cli(&workspace, std::process::id());
        for signal in signals {
            kill_process(daemon.pid(), signal).unwrap();
            // Each is heard by itself.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let (status, said) = daemon.ended();
        assert!(status.success(), "{signals:?}: {status}: {said}");
        assert_eq!(writers(&workspace), 0, "{signals:?}: it ended without closing: {said}");
    }
}

/// A daemon that serves `workspace` and ends with the process `ends_with`.
fn child_of_a_cli(workspace: &TempWorkspace, ends_with: u32) -> Daemon {
    let host = json!({
        "node": "node",
        "nodeArgs": [],
        "cli": "main.js",
        "pluginHost": "plugin-host.js",
        "assets": repository().to_str().unwrap(),
        "version": "1.2.3",
        "endsWith": ends_with,
    });
    let mut serve = program(workspace);
    serve.args(["serve", "--unauthenticated-loopback", "--port", "0"]);
    Daemon::start(serve.env("ORRERY_DAEMON_HOST", stringify(&host)))
}

/// How many processes say that they write to the store of `workspace`. One that has closed says so no more.
fn writers(workspace: &TempWorkspace) -> usize {
    let marks = std::fs::read_dir(workspace.join(".orrery/.store-writers"));
    marks.unwrap().count()
}

/// The desktop app asks for it, and holds the other end of the daemon's standard input. An app that crashed
/// closes it as well, and nobody reads the output any more by then.
#[test]
fn closes_once_the_app_that_holds_its_standard_input_is_gone() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\n");
    let writers = || {
        std::fs::read_dir(workspace.join(".orrery/.store-writers"))
            .unwrap()
            .count()
    };
    let serve = |told: &str| {
        let mut serve = program(&workspace);
        serve.args(["serve", "--unauthenticated-loopback", "--port", "0"]);
        serve.env("ORRERY_STOP_WITH_OWNER", told);
        serve
    };
    let mut daemon = Daemon::start(&mut serve("1"));
    assert_eq!((daemon.hello(None).1["ok"].clone(), writers()), (json!(true), 1));
    daemon.abandon();
    let (status, said) = daemon.ended();
    assert!(status.success(), "{status}: {said}");
    assert_eq!(writers(), 0, "it ended without closing: {said}");
    // For any other daemon that input means nothing.
    for other in ["0", "true", ""] {
        let mut daemon = Daemon::start(&mut serve(other));
        daemon.abandon();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(daemon.hello(None).1["ok"], json!(true), "{other:?}");
    }
}

/// Its starter crashed, or `| head` has its line. A run is something the daemon writes about.
#[cfg(unix)]
#[test]
fn serves_and_stops_as_before_once_its_output_is_closed() {
    let workspace = TempWorkspace::with_config("storeDir: .orrery\nworkflows: [short.json]\n");
    let short = json!({
        "id": "short", "name": "Short", "version": "1", "start": "start",
        "nodes": { "start": { "type": "start" }, "end": { "type": "end", "outcome": "success" } },
        "edges": [{ "from": "start", "to": "end" }],
    });
    workspace.write("short.json", &stringify(&short));
    let mut serve = program(&workspace);
    let mut daemon = Daemon::unread(serve.args(["serve", "--unauthenticated-loopback", "--port", "0"])).answering();
    daemon.abandon();
    for _ in 0..2 {
        let (_, started) = daemon.call("runs.start", None, json!({ "workflowId": "short" }));
        let run = started["result"]["runId"]
            .as_str()
            .unwrap_or_else(|| panic!("{started}"));
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while daemon.call("runs.get", None, json!({ "runId": run })).1["result"]["run"]["status"] != "succeeded" {
            assert!(std::time::Instant::now() < deadline, "the run does not end");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let (status, _) = daemon.stop();
    assert_eq!(status.code(), Some(0), "{status}");
}

/// The trusted composition with an installed plugin is the TypeScript daemon's alone. The guard that both
/// share is this one.
#[test]
fn an_update_that_is_not_whole_or_not_read_only_is_refused_before_anything_is_made() {
    let workspace = TempWorkspace::new();
    let validating = &["--read-only", "--no-resume"][..];
    for (attempt, options) in [("", validating), ("synthetic-attempt", &[]), ("", &[])] {
        let mut serve = program(&workspace);
        serve.args(["serve", "--port", "0"]).args(options);
        serve.env("ORRERY_UPDATE_LAUNCH", "synthetic-closed-launch");
        serve.env("ORRERY_UPDATE_ATTEMPT", attempt);
        let (code, said, error) = ran(&mut serve);
        assert_eq!((code, said.as_str()), (Some(1), ""), "{attempt:?} {options:?}");
        let refusal = "error: Closed replacement bootstrap requires authenticated read-only validation\n";
        assert!(error.starts_with(refusal), "{error}");
        assert_eq!(workspace.list("."), [""; 0]);
    }
}
