//! When a closing session looks for what a stopped command's sandbox left in the workspace (#1068).
//! What it then removes is for `orrery_guards::codex_sandbox_leftovers` to test.
//!
//! From packages/cli/test/codex-sandbox-leftovers-real-1068.test.ts, which needs a real Codex.

use orrery_contracts::agents::{CommandOptions, shell_quote};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::codex_session_fixture::*;

/// Only Linux has that sandbox, so nothing is looked for on another system.
fn once_after_codex_is_gone() -> Vec<Cleared> {
    let look = Cleared {
        command: format!("bash -s -- {} /tmp", shell_quote(&cwd())),
        after_every_exit: true,
    };
    cfg!(target_os = "linux").then_some(look).into_iter().collect()
}

#[test]
fn looks_once_when_codex_is_gone_after_a_cancelled_turn() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none"));
        let session = open(&s, |_| {}).await.unwrap();
        let turn = prompt(&session, "go");
        started(&s.peer(), 1).await;
        session.cancel().await.unwrap();
        turn.await.unwrap();
        assert_eq!(s.cleared(), []);
        session.close().await.unwrap();
        session.close().await.unwrap();
        assert_eq!(s.cleared(), once_after_codex_is_gone());
    });
}

#[test]
fn looks_after_a_command_step() {
    local(async {
        let answer = json!({ "exitCode": 0, "stdout": "", "stderr": "" });
        let s = scripted(base().with("command/exec", answer));
        let session = open(&s, |_| {}).await.unwrap();
        let argv = ["true".to_owned()];
        let runner = session.command_runner().unwrap();
        runner.run_command(&argv, CommandOptions::default()).await.unwrap();
        session.close().await.unwrap();
        assert_eq!(s.cleared(), once_after_codex_is_gone());
    });
}

#[test]
fn does_not_look_when_codex_ran_nothing() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |_| {}).await.unwrap();
        session.close().await.unwrap();
        assert_eq!(s.cleared(), []);
    });
}
