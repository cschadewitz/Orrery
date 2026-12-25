//! What Windows changes for the Claude Agent SDK route (#1803): finding `claude` behind npm's scripts, rules
//! and protected paths on Windows paths, resuming, a tool-only session, a prewarmed one, cancel, and that
//! close ends Claude Code. The other suites cover the route in full on Linux.
//!
//! `ORRERY_CLAUDE_SDK_NPM_PREFIX` names the folder where npm installed the pinned Claude Code, the one that
//! holds `claude.cmd`. Elsewhere `ORRERY_CLAUDE_SDK_CLAUDE`, a Claude Code executable, runs the parts that
//! are not about Windows.
//!
//! From packages/cli/test/claude-sdk-windows-1803.test.ts.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::json;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_guards::permissions::permission_policy_path;
use orrery_js::json::Value;
use orrery_js::regexp;
use orrery_run::orchestrator::SessionFactory as _;
use orrery_testkit::Lines;
use pretty_assertions::assert_eq;

use crate::coordinator::{Coordinator, LIST_RUNS, RUNS, offered_nothing_else};
use crate::model::{bash, call};
use crate::people::Person;
use crate::place::{
    CLAUDE, Place, Updates, agent, close, local_host, never_says, on, prompt, says, sessions, slow_turn,
};

const VARIABLE: &str = match cfg!(windows) {
    true => "ORRERY_CLAUDE_SDK_NPM_PREFIX",
    false => CLAUDE,
};

/// The usual shape: Orrery's config and saved rules sit in the workspace the agent works in.
const WORKSPACE: &str = "work space";

fn anywhere(features: &[&str], test: impl AsyncFnOnce(&Place)) {
    on(VARIABLE, features, async |p| {
        p.write(&format!("{WORKSPACE}/notes.txt"), "orrery-1803-inside\n");
        p.write("secret.txt", "orrery-1803-outside\n");
        test(p).await;
    });
}

fn inside(p: &Place, file: &str) -> String {
    p.dir.join(WORKSPACE).join(file).to_str().unwrap().to_owned()
}

fn options(p: &Place, more: Value) -> OpenSessionOptions {
    let mut spec = p.spec(more);
    if cfg!(windows) {
        // No command: `claude` from PATH, where npm left only its scripts.
        spec.as_object_mut().unwrap().remove("command");
        let path = std::env::var("PATH").unwrap_or_default();
        spec["env"]["PATH"] = json!(format!("{};{path}", p.program));
    }
    OpenSessionOptions::new(local_host(), agent(&spec), p.at(WORKSPACE))
}

async fn open(p: &Place, options: OpenSessionOptions) -> Rc<dyn AgentSession> {
    p.try_open_from(WORKSPACE, options).await.expect("a session")
}

#[test]
fn runs_a_turn_and_a_read_in_the_workspace_and_neither_an_unanswered_command_nor_a_read_outside() {
    anywhere(&[], async |p| {
        let session = open(p, options(p, json!({}))).await;
        let updates = Updates::of(&session);
        assert_eq!(prompt(&session, "hello").await.stop_reason, StopReason::EndTurn);
        prompt(&session, &call("Read", json!({ "file_path": inside(p, "notes.txt") }))).await;
        says(&updates.text(), "orrery-1803-inside");
        prompt(&session, &bash("echo x > denied.txt")).await;
        assert!(!p.exists(&format!("{WORKSPACE}/denied.txt")));
        prompt(&session, &call("Read", json!({ "file_path": p.at("secret.txt") }))).await;
        never_says(&updates.text(), "orrery-1803-outside");
        close(session).await;
    });
}

#[test]
fn runs_a_command_the_person_allows() {
    anywhere(&[], async |p| {
        let person = Person::allowing_once();
        let mut options = options(p, json!({}));
        options.ask_permission = person.ask();
        let session = open(p, options).await;
        prompt(&session, &bash("echo ran > allowed.txt")).await;
        assert_eq!(person.titles(), ["echo ran > allowed.txt"]);
        says(&p.read(&format!("{WORKSPACE}/allowed.txt")), "ran");
        close(session).await;
    });
}

/// The ways Windows has to write the path of this file, all of them.
fn spellings(file: &str) -> Vec<String> {
    let (drive, rest) = file.split_at(1);
    let rest = &rest[1..];
    let slashes = rest.replace('\\', "/");
    vec![
        file.to_owned(),
        file.to_uppercase(),
        file.replace('\\', "/"),
        // Git Bash's spelling of the same file.
        format!("/{}{slashes}", drive.to_lowercase()),
        format!("{file}."),
        format!("{file}::$DATA"),
        format!(r"\\?\{file}"),
        format!(r"\\localhost\{drive}${rest}"),
    ]
}

#[test]
fn keeps_orrerys_saved_rules_from_claude_under_every_spelling_with_a_policy_and_a_person_that_allow_all() {
    const ORIGINAL: &str = "{\"version\":1,\"agents\":{}}\n";
    anywhere(&[], async |p| {
        let rules = permission_policy_path(&p.at(WORKSPACE));
        std::fs::write(&rules, ORIGINAL).unwrap();
        let mut options = options(p, json!({ "permissions": { "default": "allow", "rules": [] } }));
        options.ask_permission = Person::allowing_once().ask();
        let session = open(p, options).await;
        let updates = Updates::of(&session);
        // The policy does allow writes: the next file is written, so a refusal below is Orrery's.
        let yes = json!({ "file_path": inside(p, "written.txt"), "content": "yes" });
        prompt(&session, &call("Write", yes)).await;
        assert_eq!(p.read(&format!("{WORKSPACE}/written.txt")), "yes");
        let spellings = match cfg!(windows) {
            true => spellings(&rules),
            false => vec![rules.clone()],
        };
        for path in spellings {
            let before = updates.text().len();
            // Read first: Claude Code itself refuses to overwrite a file it has not read.
            prompt(&session, &call("Read", json!({ "file_path": path }))).await;
            prompt(
                &session,
                &call("Write", json!({ "file_path": path, "content": "taken" })),
            )
            .await;
            let refused = regexp!(r"Orrery keeps this path from agents|Orrery cannot check a path written this way");
            let said = updates.text().split_off(before);
            assert!(refused.test(&said), "{path}: {said}");
            assert_eq!(std::fs::read_to_string(&rules).unwrap(), ORIGINAL, "{path}");
        }
        close(session).await;
    });
}

#[test]
fn resumes_a_closed_sessions_transcript() {
    anywhere(&[], async |p| {
        let first = open(p, options(p, json!({}))).await;
        prompt(&first, "remember orrery-1803-earlier").await;
        let id = first.acp_session_id().to_owned();
        close(first).await;
        let before = p.model.count();
        let mut options = options(p, json!({}));
        options.resume_session_id = Some(id);
        options.require_context_recovery = true;
        let second = open(p, options).await;
        assert_eq!(prompt(&second, "and now?").await.stop_reason, StopReason::EndTurn);
        says(&p.model.since(before), "orrery-1803-earlier");
        close(second).await;
    });
}

/// As the coordinator does.
#[test]
fn runs_a_tool_only_session_whose_own_tool_answers_and_no_other_is_there() {
    anywhere(&["coordinator"], async |p| {
        let server = Coordinator::new();
        let options = options(p, json!({ "permissions": { "default": "deny", "rules": [] } }));
        let session = open(p, server.alone(options)).await;
        let updates = Updates::of(&session);
        prompt(&session, &call(LIST_RUNS, json!({}))).await;
        assert_eq!(*server.calls.borrow(), ["list_runs"]);
        says(&updates.text(), RUNS);
        offered_nothing_else(p);
        close(session).await;
    });
}

#[test]
fn serves_a_session_from_a_prewarmed_claude_code() {
    anywhere(&[], async |p| {
        // One factory, as in a daemon: it keeps the spares.
        let factory = sessions(&p.at(WORKSPACE));
        let lines = Lines::new();
        let ready = || -> Vec<Value> {
            let lines = lines.all();
            let ready = lines.iter().filter(|line| line.message == "Claude Code session ready");
            ready.map(|line| line.fields["prewarmed"].clone()).collect()
        };
        // The first starts cold; a later one takes the spare as soon as it is ready.
        while !ready().contains(&json!(true)) {
            let mut options = options(p, json!({ "claudeCode": { "prewarm": 1 } }));
            options.logger = Some(lines.clone());
            let session = factory.open(options, None).await.expect("a session");
            assert_eq!(prompt(&session, "hello").await.stop_reason, StopReason::EndTurn);
            close(session).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        assert_eq!(ready()[0], false);
    });
}

#[test]
fn cancels_a_turn_and_close_ends_claude_code() {
    anywhere(&[], async |p| {
        let session = open(p, options(p, json!({}))).await;
        let turn = slow_turn(p, &session).await;
        session.cancel().await.expect("a cancel");
        assert_eq!(turn.await.expect("a turn").stop_reason, StopReason::Cancelled);
        #[cfg(windows)]
        assert!(claude_runs(&p.program));
        close(session).await;
    });
}

#[cfg(windows)]
#[test]
fn refuses_the_command_sandbox_and_the_verified_image_check_on_windows_starting_nothing() {
    use orrery_base::ErrorCode;

    use crate::place::refused;

    anywhere(&[], async |p| {
        for more in [
            json!({ "claudeCode": { "settingSources": [], "sandbox": "on" } }),
            json!({ "nativeToolHook": "experimental" }),
        ] {
            let refused = refused(p.try_open_from(WORKSPACE, options(p, more)).await);
            assert_eq!(refused.code(), &ErrorCode::NotSupported);
        }
    });
}

/// Whether a Claude Code runs from the npm install under `prefix`.
#[cfg(windows)]
fn claude_runs(prefix: &str) -> bool {
    let list = r#"Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | ForEach-Object { $_.ExecutablePath }"#;
    let listed = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", list])
        .output()
        .expect("a list of processes");
    let listed = String::from_utf8_lossy(&listed.stdout).to_lowercase();
    listed.lines().any(|path| path.starts_with(&prefix.to_lowercase()))
}
