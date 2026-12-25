//! Command steps (#1180). No model turn is involved:
//!
//! - a command Orrery's policy allows runs with Codex's `command/exec` in the thread's own sandbox,
//!   its exit code and output captured: it writes in the workspace, and a write outside the
//!   sandbox's writable roots fails;
//! - a command a rule denies, or a person declines, does not run, and only the person's ask is
//!   asked;
//! - a command only the policy's fallthrough allows does not run either: an explicit rule or a
//!   person must allow it;
//! - a command stopped by the step is terminated.
//!
//! From packages/cli/test/codex-app-server-command-real-1180.test.ts.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, ErrorCode, Result};
use orrery_codex::codex_app_server_session::options::OpenCodexAppServerSessionOptions;
use orrery_contracts::agents::{AgentSession, CommandOptions, CommandResult};
use orrery_js::json::{Value, json};
use pretty_assertions::assert_eq;

use crate::callbacks::{answering, titles};
use crate::support::{Place, open, real, text};

fn with_permissions(place: &Place, permissions: Value) -> OpenCodexAppServerSessionOptions {
    let mut options = place.options();
    options.agent = place.agent(json!({ "permissions": permissions }));
    options
}

fn ruled(place: &Place) -> OpenCodexAppServerSessionOptions {
    let rules = json!([
        { "match": { "kind": "execute", "titlePattern": r"^sh -c 'echo ran > denied\.txt'$" }, "decision": "deny" },
        { "match": { "kind": "execute", "titlePattern": "^sh -c" }, "decision": "allow" },
    ]);
    with_permissions(place, json!({ "rules": rules, "default": "ask" }))
}

async fn run_with(session: &Rc<dyn AgentSession>, argv: &[&str], options: CommandOptions) -> Result<CommandResult> {
    let argv: Vec<_> = argv.iter().map(|&arg| arg.to_owned()).collect();
    let runner = session.command_runner().expect("a session that runs commands");
    runner.run_command(&argv, options).await
}

async fn run(session: &Rc<dyn AgentSession>, argv: &[&str]) -> CommandResult {
    let result = run_with(session, argv, CommandOptions::default()).await;
    result.expect("a command's result")
}

/// The exit code, stdout and stderr of a command that ran.
#[track_caller]
fn ran(result: CommandResult) -> (i64, String, String) {
    match result {
        CommandResult::Ran {
            exit_code,
            stdout,
            stderr,
            ..
        } => (exit_code, stdout, stderr),
        denied @ CommandResult::Denied { .. } => panic!("the command did not run: {denied:?}"),
    }
}

/// The decision that kept a command from running.
#[track_caller]
fn denied(result: CommandResult) -> String {
    match result {
        CommandResult::Denied { decision, .. } => decision,
        ran @ CommandResult::Ran { .. } => panic!("the command ran: {ran:?}"),
    }
}

#[test]
fn runs_an_allowed_command_in_the_threads_sandbox_and_captures_what_it_printed() {
    real(30, async {
        let place = Place::new().await;
        // Outside every writable root of the thread: not the workspace, and not under /tmp.
        let outside = tempfile::Builder::new()
            .prefix(".orrery-codex-outside-")
            .tempdir_in(std::env::home_dir().expect("a home directory"))
            .expect("a directory outside");
        let mut options = ruled(&place);
        let (ask, asked) = answering(|_| "accept");
        options.ask_permission = Some(ask);
        let session = open(options).await;
        let script = "echo hello > made.txt; cat made.txt; echo oops >&2; exit 3";
        assert_eq!(
            ran(run(&session, &["sh", "-c", script]).await),
            (3, "hello\n".to_owned(), "oops\n".to_owned())
        );
        assert_eq!(place.read("work/made.txt"), "hello\n");
        // The sandbox is the thread's: outside its writable roots the write fails.
        let escaped = outside.path().join("escaped.txt");
        let blocked = run(&session, &["sh", "-c", &format!("echo no > {}", text(&escaped))]).await;
        assert_ne!(ran(blocked).0, 0);
        assert!(!escaped.exists());
        session.close().await.expect("a close");
        // The rule allowed both: nobody was asked.
        assert_eq!(asked.all(), []);
    });
}

#[test]
fn does_not_run_a_command_a_rule_denies_or_a_person_declines() {
    real(30, async {
        let place = Place::new().await;
        let mut options = ruled(&place);
        let (ask, asked) = answering(|_| "decline");
        options.ask_permission = Some(ask);
        let session = open(options).await;
        assert_eq!(
            denied(run(&session, &["sh", "-c", "echo ran > denied.txt"]).await),
            "deny"
        );
        denied(run(&session, &["touch", "declined.txt"]).await);
        session.close().await.expect("a close");
        assert_eq!(titles(&asked), ["touch declined.txt"]);
        assert!(!place.exists("work/denied.txt"));
        assert!(!place.exists("work/declined.txt"));
    });
}

#[test]
fn does_not_run_a_command_the_policys_fallthrough_alone_allows() {
    real(30, async {
        let place = Place::new().await;
        let session = open(with_permissions(&place, json!({ "default": "allow" }))).await;
        assert_eq!(
            denied(run(&session, &["touch", "implicit.txt"]).await),
            "allow:not-explicit"
        );
        session.close().await.expect("a close");
        assert!(!place.exists("work/implicit.txt"));
    });
}

#[test]
fn terminates_a_command_the_step_stops_and_runs_the_next_one() {
    real(30, async {
        let place = Place::new().await;
        let session = open(ruled(&place)).await;
        let stop = AbortController::new();
        let options = CommandOptions {
            signal: Some(stop.signal()),
            ..CommandOptions::default()
        };
        let running = run_with(&session, &["sh", "-c", "sleep 30; echo late > late.txt"], options);
        let stopping = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            stop.abort("stopped by the test");
        };
        let (stopped, ()) = tokio::join!(running, stopping);
        let error = stopped.expect_err("a cancelled command");
        assert_eq!(error.code(), &ErrorCode::Cancelled);
        assert_eq!(error.detail("cancel"), Some(&json!("confirmed")));
        let (_, stdout, _) = ran(run(&session, &["sh", "-c", "echo next"]).await);
        assert_eq!(stdout, "next\n");
        session.close().await.expect("a close");
        assert!(!place.exists("work/late.txt"));
    });
}
