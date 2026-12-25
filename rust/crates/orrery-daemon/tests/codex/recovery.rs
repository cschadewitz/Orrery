//! Recovery and resume of the driver (#1158):
//!
//! - killing the app-server mid-turn fails that turn, and the next prompt runs on the same thread in
//!   a new app-server;
//! - a new session that resumes the thread, as after a daemon restart, replays its history and takes
//!   a prompt on it.
//!
//! From packages/cli/test/codex-app-server-recovery-real-1158.test.ts.

use std::rc::Rc;

use orrery_base::{ErrorCode, Signal};
use orrery_codex::codex_app_server_session::options::{CodexSessionContinuity, OpenCodexAppServerSessionOptions};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::PromptOptions;
use pretty_assertions::assert_eq;

use crate::callbacks::Seen;
use crate::support::model::{script, shell};
use crate::support::{Place, Updates, WatchedHost, open, prompt, real, within};

fn on_host(place: &Place, host: Rc<WatchedHost>) -> OpenCodexAppServerSessionOptions {
    let mut options = place.options();
    options.host = host;
    options
}

#[test]
fn fails_the_turn_when_the_app_server_is_killed_mid_turn_and_runs_the_next_prompt_on_the_same_thread() {
    real(120, async {
        let place = Place::new().await;
        let host = WatchedHost::new();
        let session = open(on_host(&place, host.clone())).await;
        let updates = Updates::of(&session);
        let sleeping = PromptOptions {
            timeout_ms: Some(90_000),
            ..PromptOptions::default()
        };
        let turn = session.prompt(script(&[shell("sleep 60")]).into(), sleeping);
        let killing = async {
            within(60, || {
                updates.any(|event| {
                    event.summary.kind == "tool_call" && event.summary.tool_kind.as_deref() == Some("execute")
                })
            })
            .await;
            let started = host.started.borrow();
            assert_eq!(started.len(), 1);
            started[0].kill(Signal::KILL).expect("a kill");
        };
        let (killed, ()) = tokio::join!(turn, killing);
        let error = killed.expect_err("a failed turn");
        assert_eq!(error.code(), &ErrorCode::AgentTransport);
        let exited = host.started.borrow()[0].exited();
        exited.await.expect("an exit");

        let updates = Updates::of(&session);
        let next = prompt(&session, &script(&[])).await;
        assert_eq!(next.stop_reason, StopReason::EndTurn);
        let said = updates.all().into_iter().map(|event| event.summary);
        let texts = said
            .filter(|summary| summary.kind == "agent_message_chunk")
            .filter_map(|summary| summary.text);
        assert_eq!(texts.collect::<String>(), "done");
        assert_eq!(host.started.borrow().len(), 2);
        session.close().await.expect("a close");
    });
}

#[test]
fn resumes_the_thread_in_a_new_session_replays_its_history_and_takes_a_prompt_on_it() {
    real(120, async {
        let place = Place::new().await;
        let profile = place.read("codex-home/config.toml");
        let first = open(on_host(&place, WatchedHost::new())).await;
        let thread_id = first.acp_session_id().to_owned();
        let turn = prompt(&first, &script(&[shell("echo orrery-1158")])).await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        first.close().await.expect("a close");

        let (history, continuity) = (Seen::new(), Seen::new());
        let mut options = on_host(&place, WatchedHost::new());
        options.resume_thread_id = Some(thread_id.clone());
        options.require_context_recovery = true;
        let seen = history.clone();
        options.on_update = Some(Rc::new(move |event| seen.push(event.clone())));
        let seen = continuity.clone();
        options.on_session_continuity = Some(Rc::new(move |how| seen.push(how)));
        let second = open(options).await;
        assert_eq!(second.acp_session_id(), thread_id);
        assert_eq!(continuity.all(), [CodexSessionContinuity::Loaded]);
        let replayed: Vec<_> = history
            .all()
            .into_iter()
            .map(|event| {
                let summary = event.summary;
                let begins: Option<String> = summary.text.map(|text| text.chars().take(8).collect());
                (summary.kind, summary.tool_kind, summary.status, begins)
            })
            .collect();
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            replayed,
            [
                ("user_message_chunk".to_owned(), None, None, some("SCRIPT: ")),
                ("tool_call".to_owned(), some("execute"), some("in_progress"), None),
                ("tool_call_update".to_owned(), None, some("completed"), None),
                ("agent_message_chunk".to_owned(), None, None, some("done")),
            ]
        );
        let turn = prompt(&second, &script(&[])).await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        second.close().await.expect("a close");
        // Neither the start nor the resume changed the user's Codex profile (#1160).
        assert_eq!(place.read("codex-home/config.toml"), profile);
    });
}
