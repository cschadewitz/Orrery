//! packages/engine/test/feedback-git-publisher-kill.test.ts: a publisher process killed just before
//! git pushes and just after the push returned, before the outcome was recorded. After restart a
//! reconcile settles the effect by reading the remote: pushed once in both cases, never twice.
//!
//! The publisher process is this test program itself, started on `publisher_process` below.

use std::process::{Command, Stdio};

use orrery_store::{JsonlDurableInbox, JsonlDurableInboxOptions, feedback_effect_record_schema};
use pretty_assertions::assert_eq;

use super::*;

const STORE: &str = "ORRERY_TEST_PUBLISHER_STORE";
const SCRATCH: &str = "ORRERY_TEST_PUBLISHER_SCRATCH";
const REMOTE: &str = "ORRERY_TEST_PUBLISHER_REMOTE";
const OBJECTS: &str = "ORRERY_TEST_PUBLISHER_OBJECTS";
const INTENT: &str = "ORRERY_TEST_PUBLISHER_INTENT";
const MODE: &str = "ORRERY_TEST_PUBLISHER_MODE";

fn outbox_in(dir: &str) -> FeedbackEffectOutbox {
    let options = JsonlDurableInboxOptions::default();
    let inbox = JsonlDurableInbox::new(dir, feedback_effect_record_schema, options);
    EffectOutbox::new(Rc::new(inbox))
}

/// packages/engine/test/feedback-git-publisher-child.ts: publishes the intent and ends itself without
/// unwinding around the push, so what it leaves is what a crash there leaves.
#[tokio::test(flavor = "local")]
async fn publisher_process() {
    let given = |name| std::env::var(name).unwrap_or_default();
    let mode = given(MODE);
    if mode.is_empty() {
        return;
    }
    let git: GitRunner = Rc::new(move |call| {
        let mode = mode.clone();
        Box::pin(async move {
            let push = call.args[0] == "push";
            if push && mode == "before-push" {
                std::process::abort();
            }
            let result = spawn_git()(call).await;
            if push && mode == "after-push" {
                std::process::abort();
            }
            result
        })
    });
    let publisher = GitPublisher::new(GitPublisherOptions {
        git,
        ..GitPublisherOptions::new(outbox_in(&given(STORE)), OUTBOX, given(SCRATCH))
    });
    let intent: FeedbackPushIntent = js::from_value(js::parse(&given(INTENT)).unwrap()).unwrap();
    let target = push_target(&given(REMOTE), &given(OBJECTS), Some);
    publisher.publish(&intent, &target).await.unwrap();
}

async fn settles_once_after_a_crash(mode: &str) {
    let f = PublishFixture::new();
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let (store, scratch) = (path("effects"), path("scratch"));
    let process = format!("{}::publisher_process", module_path!().split_once("::").unwrap().1);
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &process])
        .env(STORE, &store)
        .env(SCRATCH, &scratch)
        .env(REMOTE, &f.remote.url)
        .env(OBJECTS, &f.objects_dir)
        .env(INTENT, js::stringify(&f.intent))
        .env(MODE, mode)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    // Aborted, not finished: a test that ran to its end exits with 0, and one that failed with 101.
    assert_eq!(status.code(), None, "{status}");
    let landed = mode == "after-push";
    let expected = if landed { &f.candidate } else { &f.head };
    assert_eq!(f.feature().as_ref(), Some(expected));

    let outbox = outbox_in(&store);
    let view = outbox.get(OUTBOX, "push-1").await.unwrap().unwrap();
    assert_eq!(view.state, EffectState::Pending);
    let spy = SpyGit::new();
    let restarted = GitPublisher::new(GitPublisherOptions {
        git: spy.runner(),
        ..GitPublisherOptions::new(outbox, OUTBOX, scratch)
    });
    // The restarted daemon asks to publish the same intent again: it reconciles first.
    let result = restarted.publish(&f.intent, &f.target()).await.unwrap();
    assert_eq!(pushed(&result), f.candidate);
    assert_eq!(spy.count("push"), usize::from(!landed));
    assert_eq!(f.feature().as_ref(), Some(&f.candidate));
}

#[tokio::test(flavor = "local")]
async fn settles_once_after_a_crash_before_the_push() {
    settles_once_after_a_crash("before-push").await;
}

#[tokio::test(flavor = "local")]
async fn settles_once_after_a_crash_after_the_push() {
    settles_once_after_a_crash("after-push").await;
}
