//! Kill points of the effect outbox (#1852): a writer process SIGKILLed right after an intent was
//! acknowledged, and right after its outcome was. After the restart the store holds exactly what
//! was acknowledged: a pending effect to reconcile (never a settled one, never none), or the settled
//! outcome; and replaying the same writes adds nothing.
//!
//! The writer is this test program itself, started on `writer` below with its directory and mode in
//! the environment.

use std::process::{Command, Stdio};
use std::rc::Rc;

use orrery_store::{
    EffectOutbox, EffectState, FeedbackEffectOutbox, InboxWriteOptions, JsonlDurableInbox, JsonlDurableInboxOptions,
    feedback_effect_record_schema,
};
use pretty_assertions::assert_eq;

use crate::effect_outbox_conformance::{push, pushed, uncertain};
use crate::support::{TempDir, read, write};

const ID: &str = "github-42";
const DIR: &str = "ORRERY_TEST_OUTBOX_DIR";
const MODE: &str = "ORRERY_TEST_OUTBOX_MODE";

fn open(dir: &str) -> FeedbackEffectOutbox {
    let options = JsonlDurableInboxOptions::default();
    let inbox = JsonlDurableInbox::new(dir, feedback_effect_record_schema, options);
    EffectOutbox::new(Rc::new(inbox))
}

fn any() -> InboxWriteOptions {
    InboxWriteOptions::default()
}

/// The writer process: it records a push intent and, for `after-outcome`, its success, then kills
/// itself. A kill runs no destructor, so the store holds exactly what a crash there leaves.
#[tokio::test(flavor = "local")]
async fn writer() {
    let (Ok(dir), Ok(mode)) = (std::env::var(DIR), std::env::var(MODE)) else {
        return;
    };
    let outbox = open(&dir);
    outbox.record_intent(ID, push("push-1"), any()).await.unwrap();
    if mode == "after-outcome" {
        outbox.record_outcome(ID, pushed("push-1"), any()).await.unwrap();
    }
    std::process::abort();
}

fn run_writer(dir: &str, mode: &str) {
    let writer = format!("{}::writer", module_path!().split_once("::").unwrap().1);
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &writer])
        .env(DIR, dir)
        .env(MODE, mode)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    // Aborted, not finished: a test that ran to its end exits with 0, and one that failed with 101.
    assert!(!matches!(status.code(), Some(0 | 101)), "{status}");
}

#[tokio::test(flavor = "local")]
async fn a_writer_killed_after_its_intent_leaves_a_pending_effect_that_replays_without_a_second_record() {
    let dir = TempDir::new();
    run_writer(dir.path(), "after-intent");
    let outbox = open(dir.path());
    let view = outbox.get(ID, "push-1").await.unwrap().unwrap();
    assert_eq!((view.state, view.intent), (EffectState::Pending, push("push-1")));
    assert_eq!(outbox.list(ID).await.unwrap().len(), 1);
    // The restarted publisher rebuilds the same intent and gets the stored one back.
    assert!(!outbox.record_intent(ID, push("push-1"), any()).await.unwrap().fresh);
    // A torn line from a later crash mid-append is no record; the next write settles it.
    let log = dir.join("github-42.jsonl");
    write(&log, read(&log) + "{\"type\":\"inbox.item\",\"seq\":1");
    let states: Vec<_> = outbox.list(ID).await.unwrap().iter().map(|view| view.state).collect();
    assert_eq!(states, [EffectState::Pending]);
    outbox.record_outcome(ID, uncertain("push-1"), any()).await.unwrap();
    let view = outbox.get(ID, "push-1").await.unwrap().unwrap();
    assert_eq!(view.state, EffectState::Uncertain);
    assert_eq!(read(&log).lines().count(), 2);
}

#[tokio::test(flavor = "local")]
async fn a_writer_killed_after_its_outcome_leaves_the_effect_settled() {
    let dir = TempDir::new();
    run_writer(dir.path(), "after-outcome");
    let view = open(dir.path()).get(ID, "push-1").await.unwrap().unwrap();
    assert_eq!(
        (view.state, view.outcome),
        (EffectState::Success, Some(pushed("push-1")))
    );
}
