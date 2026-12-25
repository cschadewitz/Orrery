//! Resume and context recovery on the Claude Agent SDK route (#1121), with the guarantees of the ACP route's
//! `session/load`: a resumed session continues its transcript; a required recovery that fails is refused with
//! the same errors and opens nothing fresh; an optional one falls back to a fresh session and says so. From
//! packages/agents/test/claude-sdk-resume-1121.test.ts.
//!
//! The stand-in keeps each session's prompts under the id it was given and fails a resume of an unknown id as
//! Claude Code does. An observer that throws fails the open there; here an observer cannot fail.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, ErrorCode, OrreryError, json};
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::agents::{
    AgentSession, PromptOptions, SessionContinuity, SessionContinuityMode, SessionContinuityReason, startup_termination,
};
use orrery_sys::crypto::random_uuid;
use pretty_assertions::assert_eq;

use crate::stand::{Stand, history, is_uuid, shown, stand};

const LOG: &str = "stand-in.log";
const FRESH: SessionContinuity = SessionContinuity {
    mode: SessionContinuityMode::Fresh,
    reason: SessionContinuityReason::New,
};
const FELL_BACK: SessionContinuity = SessionContinuity {
    mode: SessionContinuityMode::Fresh,
    reason: SessionContinuityReason::LoadFailed,
};
const LOADED: SessionContinuity = SessionContinuity {
    mode: SessionContinuityMode::Loaded,
    reason: SessionContinuityReason::LoadSupported,
};

struct Opened {
    session: Rc<dyn AgentSession>,
    continuity: Vec<SessionContinuity>,
}

async fn try_open(
    s: &Stand,
    env: &[(&str, &str)],
    change: impl FnOnce(&mut ClaudeSdkSessionOptions),
) -> Result<Opened, OrreryError> {
    std::fs::create_dir_all(s.dir.join("transcripts")).unwrap();
    let (transcripts, log) = (s.dir.join("transcripts"), s.dir.join(LOG));
    let mut all = vec![("STAND_IN_TRANSCRIPTS", transcripts.as_str()), ("STAND_IN_LOG", &log)];
    all.extend(env);
    let told: Rc<RefCell<Vec<SessionContinuity>>> = Rc::default();
    let tell = told.clone();
    let session = s
        .try_open(&all, |o| {
            o.startup_timeout_ms = 3_000;
            o.on_session_continuity = Some(Rc::new(move |continuity| tell.borrow_mut().push(continuity)));
            change(o);
        })
        .await?;
    Ok(Opened {
        session,
        continuity: told.take(),
    })
}

async fn open(s: &Stand, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Opened {
    try_open(s, &[], change).await.unwrap()
}

async fn refused(s: &Stand, env: &[(&str, &str)], change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> OrreryError {
    try_open(s, env, change).await.err().expect("the open to fail")
}

fn starts_with(argv: &[String], flag: &str) -> bool {
    argv.iter().any(|word| word.starts_with(flag))
}

#[test]
fn gives_a_new_session_an_id_of_orrerys_choosing_and_says_it_is_fresh() {
    stand(async |s| {
        let Opened { session, continuity } = open(s, |_| {}).await;
        assert!(is_uuid(session.acp_session_id()));
        assert_eq!(continuity, [FRESH]);
        let argv = &s.argv(LOG)[0];
        assert!(argv.contains(&format!("--session-id={}", session.acp_session_id())));
        assert!(!starts_with(argv, "--no-session-persistence"));
    });
}

#[test]
fn continues_an_earlier_sessions_transcript_under_the_same_id_required_or_not() {
    stand(async |s| {
        let first = open(s, |_| {}).await.session;
        first
            .prompt("hello there".into(), PromptOptions::default())
            .await
            .unwrap();
        let id = first.acp_session_id().to_owned();
        first.close().await.unwrap();

        for required in [false, true] {
            let Opened { session, continuity } = open(s, |o| {
                o.resume_session_id = Some(id.clone());
                o.require_context_recovery = required;
            })
            .await;
            assert_eq!(session.acp_session_id(), id);
            assert_eq!(continuity, [LOADED]);
            // The earlier turn is part of what the resumed session sees.
            assert_eq!(history(&session).await[0], "hello there");
            session.close().await.unwrap();
        }
        let mut resumes = s.argv(LOG);
        resumes.retain(|argv| starts_with(argv, "--resume"));
        assert_eq!(resumes.len(), 2);
        for argv in resumes {
            assert!(argv.contains(&format!("--resume={id}")));
            assert!(!starts_with(&argv, "--session-id"));
        }
    });
}

#[test]
fn refuses_a_required_recovery_with_no_session_id_before_anything_starts() {
    stand(async |s| {
        for id in [None, Some(""), Some("   ")] {
            let error = refused(s, &[], |o| {
                o.require_context_recovery = true;
                o.resume_session_id = id.map(str::to_owned);
            })
            .await;
            assert!(error.is(ErrorCode::ConfigInvalid), "{error:?}");
            assert_eq!(
                error.detail("contextRecoveryReason"),
                Some(&json!("missing-session-id"))
            );
        }
        assert!(!std::fs::exists(s.dir.join(LOG)).unwrap());
    });
}

#[test]
fn refuses_a_required_recovery_of_an_unknown_session_with_nothing_fresh_and_no_cli_text() {
    stand(async |s| {
        let error = refused(s, &[], |o| {
            o.require_context_recovery = true;
            o.resume_session_id = Some(random_uuid());
        })
        .await;
        assert!(error.is(ErrorCode::AgentProtocol), "{error:?}");
        assert_eq!(
            json!(error.details()),
            json!({ "contextRecoveryReason": "load-failed" })
        );
        assert!(!shown(&error).contains("SENTINEL"));
        startup_termination(&error).unwrap().await.unwrap();
        assert_eq!(s.argv(LOG).len(), 1);
    });
}

#[test]
fn never_passes_on_an_id_that_is_not_a_claude_code_session_id() {
    // Claude would match it as a title.
    stand(async |s| {
        let title = || Some("my favourite session".to_owned());
        let error = refused(s, &[], |o| {
            o.require_context_recovery = true;
            o.resume_session_id = title();
        })
        .await;
        assert_eq!(
            json!(error.details()),
            json!({ "contextRecoveryReason": "load-failed" })
        );
        assert!(!std::fs::exists(s.dir.join(LOG)).unwrap());

        let Opened { session, continuity } = open(s, |o| o.resume_session_id = title()).await;
        assert_eq!(continuity, [FELL_BACK]);
        assert!(is_uuid(session.acp_session_id()));
        let argv = s.argv(LOG);
        assert_eq!(argv.len(), 1);
        assert!(!starts_with(&argv[0], "--resume"));
    });
}

#[test]
fn refuses_a_required_recovery_that_times_out_as_a_load_timeout() {
    stand(async |s| {
        let known = random_uuid();
        s.dir.write(&format!("transcripts/{known}"), "");
        let error = refused(s, &[("STAND_IN_RESUME_SILENT", "1")], |o| {
            o.require_context_recovery = true;
            o.resume_session_id = Some(known);
            o.startup_timeout_ms = 300;
        })
        .await;
        assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
        assert_eq!(
            json!(error.details()),
            json!({ "contextRecoveryReason": "load-timeout" })
        );
        startup_termination(&error).unwrap().await.unwrap();
    });
}

#[test]
fn falls_back_to_a_fresh_session_when_optional_recovery_fails() {
    stand(async |s| {
        let Opened { session, continuity } = open(s, |o| o.resume_session_id = Some(random_uuid())).await;
        assert_eq!(continuity, [FELL_BACK]);
        assert!(is_uuid(session.acp_session_id()));
        assert_eq!(history(&session).await, ["history"]);
        let argv = s.argv(LOG);
        assert_eq!(argv.len(), 2);
        assert!(starts_with(&argv[0], "--resume="));
        assert!(starts_with(&argv[1], "--session-id="));
    });
}

#[test]
fn does_not_fall_back_when_the_open_is_cancelled_while_resuming() {
    stand(async |s| {
        let known = random_uuid();
        s.dir.write(&format!("transcripts/{known}"), "");
        let stop = AbortController::new();
        let opening = refused(s, &[("STAND_IN_RESUME_SILENT", "1")], |o| {
            o.resume_session_id = Some(known);
            o.signal = stop.signal().clone();
            o.startup_timeout_ms = 5_000;
        });
        let abort = async {
            tokio::time::sleep(Duration::from_millis(600)).await;
            stop.abort_default();
        };
        let (error, ()) = tokio::join!(opening, abort);
        assert!(error.is(ErrorCode::Cancelled), "{error:?}");
        assert_eq!(s.argv(LOG).len(), 1);
    });
}
