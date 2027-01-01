//! Forking a Claude Agent SDK session (#1140): a fork shares the source's history up to the point it names and
//! diverges after it, works in its own workspace, and is never opened as a fresh session that silently lost
//! the shared history. From packages/agents/test/claude-sdk-fork-1140.test.ts.
//!
//! The stand-in keeps each session's prompts under the id it was given, marks every main-chain entry, and
//! copies a forked session's file up to `--resume-session-at` as Claude Code copies its transcript. Source
//! roots that were never given (`unknown-source-roots`) are a missing field here, so nothing to refuse.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_claude::session::{ClaudeSdkSessionOptions, claude_sdk_dirs_overlap};
use orrery_contracts::agents::{
    AgentSession, ForkSession, ForkedFrom, PromptOptions, SessionContinuity, SessionContinuityMode,
    SessionContinuityReason, startup_termination,
};
use orrery_js::json::from_value;
use orrery_sys::crypto::random_uuid;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::stand::{Stand, history, is_uuid, shown, stand};

const LOG: &str = "stand-in.log";

/// Opens a session in the source's workspace, one per session.
async fn try_open(
    s: &Stand,
    change: impl FnOnce(&mut ClaudeSdkSessionOptions),
) -> Result<Rc<dyn AgentSession>, OrreryError> {
    for name in ["transcripts", "source", "fork-a", "fork-b"] {
        std::fs::create_dir_all(s.dir.join(name)).unwrap();
    }
    let env = [
        ("STAND_IN_TRANSCRIPTS", s.dir.join("transcripts")),
        ("STAND_IN_LOG", s.dir.join(LOG)),
    ];
    let env = env.each_ref().map(|(name, value)| (*name, value.as_str()));
    s.try_open(&env, |o| {
        o.cwd = s.dir.join("source");
        o.startup_timeout_ms = 3_000;
        change(o);
    })
    .await
}

async fn open(s: &Stand, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Rc<dyn AgentSession> {
    try_open(s, change).await.unwrap()
}

async fn refused(s: &Stand, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> OrreryError {
    try_open(s, change).await.err().expect("the open to fail")
}

async fn turn(session: &Rc<dyn AgentSession>, text: &str) -> Option<String> {
    let turn = session.prompt(text.into(), PromptOptions::default()).await.unwrap();
    turn.fork_point
}

fn fork_of(s: &Stand, session_id: &str, at: Option<&str>) -> ForkSession {
    ForkSession {
        session_id: session_id.to_owned(),
        at: at.map(str::to_owned),
        source_cwd: s.dir.join("source"),
        source_additional_directories: Vec::new(),
    }
}

/// Each Claude Code that started: its arguments and directory.
fn launches(s: &Stand) -> Vec<(Vec<String>, Value)> {
    let start = |mut line: serde_json::Map<String, Value>| {
        Some((from_value(line.remove("argv")?).unwrap(), line.remove("cwd")?))
    };
    s.log(LOG).into_iter().filter_map(start).collect()
}

fn forks(s: &Stand) -> Vec<(Vec<String>, Value)> {
    let mut started = launches(s);
    started.retain(|(argv, _)| argv.iter().any(|word| word == "--fork-session"));
    started
}

#[test]
fn reports_where_a_fork_would_branch_at_the_start_and_after_each_turn() {
    stand(async |s| {
        let session = open(s, |_| {}).await;
        assert!(session.forkable());
        assert_eq!(session.fork_point(), None);
        let first = turn(&session, "hello one").await;
        assert!(first.is_some());
        assert_eq!(session.fork_point(), first);
        assert_ne!(turn(&session, "hello two").await, first);
        assert_eq!(session.forked_from(), None);
    });
}

#[test]
fn gives_two_forks_from_one_point_the_shared_history_then_lets_them_diverge() {
    stand(async |s| {
        let source = open(s, |_| {}).await;
        let point = turn(&source, "shared step").await.unwrap();
        turn(&source, "source only").await;
        let source_id = source.acp_session_id();

        let mut both = Vec::new();
        for name in ["fork-a", "fork-b"] {
            let told: Rc<RefCell<Vec<SessionContinuity>>> = Rc::default();
            let tell = told.clone();
            let fork = open(s, |o| {
                o.cwd = s.dir.join(name);
                o.fork = Some(fork_of(s, source_id, Some(&point)));
                o.on_session_continuity = Some(Rc::new(move |continuity| tell.borrow_mut().push(continuity)));
            })
            .await;
            assert!(is_uuid(fork.acp_session_id()));
            assert_ne!(fork.acp_session_id(), source_id);
            let from = ForkedFrom {
                session_id: source_id.to_owned(),
                at: Some(point.clone()),
            };
            assert_eq!(fork.forked_from(), Some(&from));
            assert_eq!(fork.fork_point().as_ref(), Some(&point));
            let loaded = SessionContinuity {
                mode: SessionContinuityMode::Loaded,
                reason: SessionContinuityReason::LoadSupported,
            };
            assert_eq!(told.take(), [loaded]);
            both.push(fork);
        }
        let [a, b] = &both[..] else { panic!("two forks") };
        assert_ne!(a.acp_session_id(), b.acp_session_id());

        turn(a, "approach A").await;
        turn(b, "approach B").await;
        // Each sees what came before the point, and only its own turns after it.
        assert_eq!(history(a).await, ["shared step", "approach A", "history"]);
        assert_eq!(history(b).await, ["shared step", "approach B", "history"]);
        // The source's own transcript is untouched by its forks.
        assert_eq!(history(&source).await, ["shared step", "source only", "history"]);

        // Claude Code was asked for a fork of the source, under Orrery's id, in the fork's workspace.
        let started = forks(s);
        let places = started.iter().map(|(_, cwd)| cwd.clone());
        assert_eq!(
            places.collect::<Vec<_>>(),
            [json!(s.dir.join("fork-a")), json!(s.dir.join("fork-b"))]
        );
        for (argv, _) in started {
            assert!(argv.contains(&format!("--resume={source_id}")));
            assert!(argv.contains(&format!("--resume-session-at={point}")));
            assert_eq!(argv.iter().filter(|word| word.starts_with("--session-id=")).count(), 1);
        }
    });
}

#[test]
fn takes_the_whole_history_when_no_point_is_named() {
    stand(async |s| {
        let source = open(s, |_| {}).await;
        turn(&source, "one").await;
        turn(&source, "two").await;
        let fork = open(s, |o| {
            o.cwd = s.dir.join("fork-a");
            o.fork = Some(fork_of(s, source.acp_session_id(), None));
        })
        .await;
        assert_eq!(history(&fork).await, ["one", "two", "history"]);
        let (argv, _) = &forks(s)[0];
        assert!(!argv.iter().any(|word| word.starts_with("--resume-session-at")));
    });
}

#[track_caller]
fn refused_for(error: &OrreryError, reason: &str) {
    assert!(error.is(ErrorCode::ConfigInvalid), "{reason}: {error:?}");
    assert_eq!(error.detail("forkRefusal"), Some(&json!(reason)));
}

#[test]
fn never_opens_a_fork_in_inside_or_around_the_sources_workspace() {
    stand(async |s| {
        let source = open(s, |_| {}).await;
        turn(&source, "one").await;
        let before = launches(s).len();
        let (own, a) = (s.dir.join("source"), s.dir.join("fork-a"));
        for (cwd, more) in [
            (own.clone(), Vec::new()),
            (format!("{own}/."), Vec::new()),
            (s.dir.path().to_owned(), Vec::new()),
            (a, vec![own]),
        ] {
            let error = refused(s, |o| {
                o.cwd = cwd;
                o.additional_directories = more;
                o.fork = Some(fork_of(s, source.acp_session_id(), None));
            })
            .await;
            refused_for(&error, "shared-workspace");
        }
        assert_eq!(launches(s).len(), before);
    });
}

#[test]
fn compares_workspaces_by_whole_path_components_never_by_text() {
    let overlap = |a: &str, b: &str| claude_sdk_dirs_overlap(a, b);
    assert!(overlap("/d/w", "/d/w"));
    assert!(overlap("/d/w/a", "/d/w"));
    assert!(overlap("/d/w", "/d/w/a/b"));
    // A child named `..foo` is inside, not a parent: refused as overlapping.
    assert!(overlap("/d/w/..foo", "/d/w"));
    // Siblings that only share a prefix are apart.
    assert!(!overlap("/d/w-other", "/d/w"));
    assert!(!overlap("/d/x", "/d/w"));
}

#[test]
fn refuses_a_fork_whose_or_whose_sources_write_roots_are_unverified_or_shared() {
    stand(async |s| {
        let source = open(s, |_| {}).await;
        turn(&source, "one").await;
        let extra = s.dir.join("source-extra");
        std::fs::create_dir(&extra).unwrap();
        std::fs::create_dir(s.dir.join("source/..foo")).unwrap();
        let before = launches(s).len();
        let a = s.dir.join("fork-a");
        let cases = [
            // A root that does not exist on disk cannot be shown to be apart.
            (a.clone(), vec![], vec![s.dir.join("gone")], "unverified-workspace"),
            (a, vec![s.dir.join("missing")], vec![], "unverified-workspace"),
            // The fork's checkout is one the source could also write to.
            (extra.clone(), vec![], vec![extra], "shared-workspace"),
            // A `..foo` directory inside the source's checkout is still the source's.
            (s.dir.join("source/..foo"), vec![], vec![], "shared-workspace"),
        ];
        for (cwd, more, source_more, reason) in cases {
            let error = refused(s, |o| {
                o.cwd = cwd;
                o.additional_directories = more;
                o.fork = Some(ForkSession {
                    source_additional_directories: source_more,
                    ..fork_of(s, source.acp_session_id(), None)
                });
            })
            .await;
            refused_for(&error, reason);
        }
        assert_eq!(launches(s).len(), before);
    });
}

#[test]
fn refuses_a_fork_it_cannot_name_exactly_before_anything_starts() {
    stand(async |s| {
        let unknown = random_uuid();
        let cases = [
            (None, fork_of(s, "my session title", None), "source-id"),
            (
                None,
                fork_of(s, &unknown, Some("--dangerously-skip-permissions")),
                "fork-point",
            ),
            (Some(random_uuid()), fork_of(s, &unknown, None), "resume-and-fork"),
        ];
        for (resume, fork, reason) in cases {
            let error = refused(s, |o| {
                o.cwd = s.dir.join("fork-a");
                o.resume_session_id = resume;
                o.fork = Some(fork);
            })
            .await;
            refused_for(&error, reason);
        }
        assert_eq!(launches(s), []);
    });
}

#[test]
fn refuses_a_fork_of_an_unknown_session_or_point_instead_of_opening_a_fresh_one() {
    stand(async |s| {
        let source = open(s, |_| {}).await;
        turn(&source, "one").await;
        for fork in [
            fork_of(s, &random_uuid(), None),
            fork_of(s, source.acp_session_id(), Some("no-such-entry")),
        ] {
            let error = refused(s, |o| {
                o.cwd = s.dir.join("fork-a");
                o.fork = Some(fork);
                o.on_session_continuity = Some(Rc::new(|continuity| panic!("told {continuity:?}")));
            })
            .await;
            assert!(error.is(ErrorCode::AgentProtocol), "{error:?}");
            assert_eq!(
                json!(error.details()),
                json!({ "contextRecoveryReason": "load-failed" })
            );
            assert!(!shown(&error).contains("SENTINEL"));
            startup_termination(&error).unwrap().await.unwrap();
        }
        // One source, two refused forks, and no fresh session after either.
        assert_eq!(launches(s).len() - forks(s).len(), 1);
    });
}
