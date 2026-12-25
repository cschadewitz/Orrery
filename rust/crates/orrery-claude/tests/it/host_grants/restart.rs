//! The restart after a revoked host grant, with sessions that run nothing: a new Claude Code only once the old one
//! and what it started are confirmed gone, and a session that is terminated only once all of them are.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Promise, Result, Subscription};
use orrery_contracts::agents::{
    FileCheckpoints, FileEditListener, FileEditObservation, FileEditPhase, FileRewindApplied, FileRewindPreview,
    PromptInput, SubagentTask, SubagentTaskStatus,
};
use orrery_testkit::{local, settle};
use pretty_assertions::assert_eq;

use super::{Inert, Restarted, Session, restart_failure};

#[test]
fn starts_no_new_claude_code_while_the_old_ones_stop_is_not_confirmed_and_ends_the_session() {
    local(async {
        let first = Inert::new(&[]);
        let restarted = Restarted::new(&first, &Inert::new(&[]));
        restarted.revoke(Promise::resolved(false));
        first.end();
        restart_failure(restarted.prompt("hello").await, "failed");
        restart_failure(restarted.prompt("again").await, "failed");
        assert_eq!(restarted.reopened.get(), 0);
        restarted.session.closed().await;
    });
}

#[test]
fn ends_the_session_when_the_new_claude_code_does_not_offer_an_option_the_old_one_had() {
    local(async {
        let first = Inert::new(&[("model", "sonnet"), ("effort", "high")]);
        let next = Inert::new(&[("model", "sonnet")]);
        let restarted = Restarted::new(&first, &next);
        restarted.revoke(Promise::resolved(true));
        first.end();
        restart_failure(restarted.prompt("hello").await, "failed");
        assert_eq!(next.closes.get(), 1);
        assert_eq!(next.prompted(), 0);
    });
}

#[test]
fn restarts_once_the_stop_is_confirmed_and_every_option_is_back() {
    local(async {
        let first = Inert::new(&[("model", "sonnet")]);
        let next = Inert::new(&[("model", "sonnet")]);
        let restarted = Restarted::new(&first, &next);
        restarted.revoke(Promise::resolved(true));
        first.end();
        restarted.prompt("hello").await.unwrap();
        assert_eq!(next.prompts.take(), [PromptInput::from("hello")]);
        assert_eq!(first.prompted(), 0);
        // What the session reports of its history and subagents comes from the Claude Code running now.
        let task = SubagentTask {
            task_id: "t1".into(),
            role: "reviewer".into(),
            tool_use_id: None,
            background: false,
            status: SubagentTaskStatus::Running,
        };
        next.fork_point.replace(Some("m-2".into()));
        next.tasks.replace(vec![task.clone()]);
        let session = &restarted.session;
        assert!(session.forkable());
        assert_eq!(session.fork_point().as_deref(), Some("m-2"));
        assert_eq!(session.subagents().unwrap().tasks(), [task]);
    });
}

/// In JavaScript whoever waited first for the old connection's end hears it first. Here the restart could come
/// before the session's own watch, which would then take the old Claude Code for one that ended by itself.
#[test]
fn a_restart_that_is_ready_as_the_old_connection_ends_does_not_end_the_session() {
    local(async {
        let first = Inert::new(&[]);
        let next = Inert::new(&[]);
        let started = next.clone();
        let restarted = Restarted::over(&first, async move || {
            settle().await;
            started.clone()
        });
        let (stopped, confirm) = Promise::with_resolver();
        restarted.revoke(stopped);
        let session = restarted.session.clone();
        let prompt = Promise::spawn(async move { session.prompt("hello".into(), Default::default()).await });
        settle().await;
        confirm.resolve(true);
        first.end();
        prompt.await.unwrap();
        settle().await;
        assert_eq!(next.prompted(), 1);
        assert!(!restarted.session.closed().is_settled());
    });
}

/// How the session's `terminated` stands once everything that can run has run.
async fn terminated(session: &Session) -> &'static str {
    settle().await;
    match session.terminated().unwrap().peek() {
        None => "pending",
        Some(Ok(())) => "resolved",
        Some(Err(_)) => "rejected",
    }
}

#[test]
fn never_reports_the_session_terminated_when_a_revoked_grants_stop_is_unconfirmed() {
    local(async {
        let first = Inert::new(&[]);
        let restarted = Restarted::new(&first, &Inert::new(&[]));
        restarted.revoke(Promise::resolved(false));
        first.end();
        // The process's own exit is seen, but its commands are not confirmed gone.
        first.exits();
        restart_failure(restarted.prompt("hello").await, "failed");
        restarted.session.closed().await;
        restart_failure(restarted.session.terminated().unwrap().await, "unconfirmed");
    });
}

#[test]
fn keeps_the_same_rule_for_a_revoked_session_closed_with_no_prompt_since() {
    local(async {
        for confirmed in [false, true] {
            let first = Inert::new(&[]);
            let restarted = Restarted::new(&first, &Inert::new(&[]));
            restarted.revoke(Promise::resolved(confirmed));
            let session = &restarted.session;
            session.close().await.unwrap();
            session.closed().await;
            let before_the_exit = if confirmed { "pending" } else { "rejected" };
            assert_eq!(terminated(session).await, before_the_exit);
            first.exits();
            let after_it = if confirmed { "resolved" } else { "rejected" };
            assert_eq!(terminated(session).await, after_it);
        }
    });
}

#[test]
fn keeps_the_slot_when_a_failed_replacements_cleanup_is_not_confirmed() {
    local(async {
        let first = Inert::new(&[("model", "sonnet")]);
        let next = Inert::new(&[]);
        let restarted = Restarted::new(&first, &next);
        restarted.revoke(Promise::resolved(true));
        first.end();
        first.exits();
        restart_failure(restarted.prompt("hello").await, "failed");
        restarted.session.closed().await;
        assert_eq!(terminated(&restarted.session).await, "pending");
        next.exit_is_not_observed();
        assert_eq!(terminated(&restarted.session).await, "rejected");
    });
}

#[test]
fn reports_terminated_only_once_every_claude_code_it_started_is_confirmed_gone() {
    local(async {
        let first = Inert::new(&[]);
        let next = Inert::new(&[]);
        let restarted = Restarted::new(&first, &next);
        restarted.revoke(Promise::resolved(true));
        first.end();
        restarted.prompt("hello").await.unwrap();
        let session = &restarted.session;
        session.close().await.unwrap();
        session.closed().await;
        assert_eq!(terminated(session).await, "pending");
        next.exits();
        assert_eq!(terminated(session).await, "pending");
        first.exits();
        assert_eq!(terminated(session).await, "resolved");
    });
}

/// The file checkpoints of one Claude Code.
#[derive(Default)]
struct Checkpoints {
    hears: Rc<RefCell<Option<FileEditListener>>>,
    rewound: RefCell<Vec<String>>,
}

impl Checkpoints {
    /// One of its edit tools changes a file.
    async fn edit(&self, path: &str) {
        let hears = self.hears.borrow().clone();
        if let Some(hears) = hears {
            hears(edit(path)).await;
        }
    }
}

fn edit(path: &str) -> FileEditObservation {
    FileEditObservation {
        tool_use_id: "t".into(),
        phase: FileEditPhase::Before,
        path: path.into(),
        digest: "absent".into(),
    }
}

#[async_trait(?Send)]
impl FileCheckpoints for Checkpoints {
    fn session_id(&self) -> &str {
        "acp-1"
    }

    fn observe(&self, listener: FileEditListener) -> Subscription {
        self.hears.replace(Some(listener));
        let hears = self.hears.clone();
        Subscription::new(move || drop(hears.take()))
    }

    async fn preview(&self, _: &str) -> Result<FileRewindPreview> {
        Ok(FileRewindPreview {
            can_rewind: true,
            ..FileRewindPreview::default()
        })
    }

    async fn rewind(&self, checkpoint: &str) -> Result<FileRewindApplied> {
        self.rewound.borrow_mut().push(checkpoint.to_owned());
        Ok(FileRewindApplied {
            can_rewind: true,
            ..FileRewindApplied::default()
        })
    }
}

fn checkpointed() -> (Rc<Checkpoints>, Rc<Inert>) {
    let checkpoints = Rc::new(Checkpoints::default());
    let session = Inert {
        file_checkpoints: Some(checkpoints.clone()),
        ..Inert::made(&[])
    };
    (checkpoints, Rc::new(session))
}

#[test]
fn winds_back_through_the_claude_code_running_now_and_edits_reach_the_same_listeners() {
    local(async {
        let ((a, first), (b, next)) = (checkpointed(), checkpointed());
        let restarted = Restarted::new(&first, &next);
        let files = restarted.session.file_checkpoints().unwrap();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let into = heard.clone();
        let _observing = files.observe(Rc::new(move |edit| {
            into.borrow_mut().push(edit.path);
            Promise::resolved(())
        }));
        a.edit("a").await;
        restarted.revoke(Promise::resolved(true));
        first.end();
        files.rewind("cp").await.unwrap();
        assert_eq!(b.rewound.take(), ["cp"]);
        assert_eq!(a.rewound.take(), [""; 0]);
        a.edit("stale").await;
        b.edit("b").await;
        assert_eq!(heard.take(), ["a", "b"]);
    });
}
