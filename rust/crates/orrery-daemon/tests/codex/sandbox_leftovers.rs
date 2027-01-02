//! What a stopped command's sandbox leaves in the workspace (#1068). A command runs in Codex's own
//! workspace-write sandbox, which makes empty `.agents`, `.aws`, `.codex` and `.git` directories
//! for the run. Codex kills it when the turn is cancelled, when its terminal is stopped and when
//! the session closes, and leaves them; once the session is closed, Orrery has removed them. A
//! directory of the workspace's own stays, empty or not. The ACP route's case is `shell_cancel` in
//! [`crate::adapter`].
//!
//! From packages/cli/test/codex-sandbox-leftovers-real-1068.test.ts.

use std::fs;
use std::rc::Rc;

use orrery_base::{Promise, Result};
use orrery_codex::codex_app_server_config::CodexSandboxMode;
use orrery_codex::codex_app_server_session::options::CodexOfferedOrreryTools;
use orrery_contracts::agents::{AgentSession, LiveSessionControl, PromptOptions, TurnResult};
use orrery_js::json::json;
use pretty_assertions::assert_eq;

use crate::support::model::{Step, script};
use crate::support::{Place, open, real, within};

const MADE: [&str; 4] = [".agents", ".aws", ".codex", ".git"];

async fn session(place: &Place) -> Rc<dyn AgentSession> {
    let mut options = place.options_for(CodexSandboxMode::WorkspaceWrite);
    options.agent = place.agent(json!({ "permissions": { "default": "allow" } }));
    // For the experimental API, which stopping a terminal needs (#1652).
    options.orrery_tools = Some(CodexOfferedOrreryTools::default());
    open(options).await
}

fn files(place: &Place) -> Vec<String> {
    let entries = fs::read_dir(place.workspace()).expect("the workspace");
    let mut names: Vec<String> = entries
        .map(|entry| entry.expect("an entry").file_name().into_string().expect("text"))
        .collect();
    names.sort();
    names
}

/// Starts a command in the sandbox and returns once it runs, with the prompt's own end.
async fn running(place: &Place, session: &Rc<dyn AgentSession>, yield_ms: u32) -> Promise<Result<TurnResult>> {
    let cmd = "echo started > started.txt; sleep 30; echo done > done.txt";
    let step = Step::tool("exec_command", json!({ "cmd": cmd, "yield_time_ms": yield_ms }));
    let (session, text) = (session.clone(), script(&[step]));
    let turn = Promise::spawn(async move { session.prompt(text.into(), PromptOptions::default()).await });
    within(20, || place.exists("work/started.txt")).await;
    let there = files(place);
    assert!(MADE.iter().all(|name| there.iter().any(|one| one == name)), "{there:?}");
    turn
}

async fn cancel_and_close(place: &Place) {
    let session = session(place).await;
    let turn = running(place, &session, 25_000).await;
    session.cancel().await.expect("a cancel");
    drop(turn.await);
    session.close().await.expect("a close");
}

#[test]
fn clears_the_workspace_after_a_cancelled_turn() {
    real(60, async {
        let place = Place::new().await;
        cancel_and_close(&place).await;
        assert_eq!(files(&place), ["started.txt"]);
    });
}

#[test]
fn clears_it_after_a_background_terminal_is_stopped_or_still_runs_when_the_session_closes() {
    real(90, async {
        let place = Place::new().await;
        for stop in [true, false] {
            let session = session(&place).await;
            running(&place, &session, 500).await.await.expect("a turn");
            if stop {
                let live = session.live_controls().expect("live controls");
                let tasks = live.diagnostics().await.expect("diagnostics").tasks;
                let task_id = tasks[0].task_id.clone();
                let stopped = live.apply(LiveSessionControl::StopTask { task_id }, None).await;
                stopped.expect("a stop");
            }
            session.close().await.expect("a close");
            assert_eq!(files(&place), ["started.txt"]);
            fs::remove_file(place.join("work/started.txt")).expect("removed");
        }
    });
}

#[test]
fn keeps_an_empty_directory_of_that_name_that_was_there_before() {
    real(60, async {
        let place = Place::new().await;
        fs::create_dir(place.join("work/.codex")).expect("a directory");
        cancel_and_close(&place).await;
        assert_eq!(files(&place), [".codex", "started.txt"]);
    });
}
