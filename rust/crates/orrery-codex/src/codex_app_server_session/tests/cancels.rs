//! Whether a cancel ended the turn's commands (#1299).

use std::rc::Rc;

use orrery_base::{Promise, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, TurnCancel, TurnResult};
use orrery_testkit::{Lines, local};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_session_fixture::*;

fn command(id: &str, status: &str) -> Value {
    json!({
        "type": "commandExecution",
        "id": id,
        "command": "/bin/bash -lc 'sleep 4; echo done > done.txt'",
        "cwd": cwd(),
        "commandActions": [{ "type": "unknown", "command": "sleep 4; echo done > done.txt" }],
        "status": status,
        "aggregatedOutput": null,
        "exitCode": null,
    })
}

/// Codex says that a command started or ended.
fn say(peer: &Proc, turn_id: &str, method: &str, id: &str, status: &str) {
    peer.notify(
        method,
        json!({ "threadId": "thr_1", "turnId": turn_id, "item": command(id, status) }),
    );
}

fn starts(peer: &Proc, id: &str) {
    say(peer, "turn_1", "item/started", id, "inProgress");
}

fn ends(peer: &Proc, id: &str, status: &str) {
    say(peer, "turn_1", "item/completed", id, status);
}

/// A Codex whose turn `turn_n` starts command `c<n>` and runs until interrupted.
fn running_commands() -> Answers {
    playing(
        |peer, turn_id| {
            let id = turn_id.replace("turn_", "c");
            say(peer, turn_id, "item/started", &id, "inProgress");
        },
        "none",
    )
}

/// Prompts, and cancels once the turn runs: how it ends.
async fn start_and_cancel(session: &Rc<dyn AgentSession>, peer: &Rc<Proc>, n: usize) -> Promise<Result<TurnResult>> {
    let turn = prompt(session, "go");
    started(peer, n).await;
    session.cancel().await.unwrap();
    turn
}

fn assert_cancelled(turn: &TurnResult, cancel: TurnCancel) {
    assert_eq!(turn.stop_reason, StopReason::Cancelled);
    assert_eq!(turn.cancel, Some(cancel));
}

/// The next prompt is taken, and cancelled.
async fn takes_another(session: &Rc<dyn AgentSession>, peer: &Rc<Proc>) {
    start_and_cancel(session, peer, 2).await.await.unwrap();
}

/// The session takes no prompt, for `reason`.
async fn refuses_another(session: &Rc<dyn AgentSession>, reason: &str) {
    assert_fails(
        prompt(session, "again").await,
        json!({ "code": "RUN_STATE", "details": { "reason": reason } }),
    );
}

/// The fields of the warning that says `part`, without those of the session's own logger.
#[track_caller]
fn warned(lines: &Lines, part: &str) -> Value {
    let all = lines.all();
    let line = all.iter().find(|line| line.message.contains(part));
    let line = line.unwrap_or_else(|| panic!("no line says {part}: {all:?}"));
    assert_eq!(line.level.as_str(), "warn");
    let mut fields = line.fields.clone();
    fields.retain(|name, _| name != "agent" && name != "host");
    fields.into()
}

#[test]
fn a_cancel_with_no_command_in_flight_is_confirmed() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none"));
        let session = open(&s, |_| {}).await.unwrap();
        let turn = start_and_cancel(&session, &s.peer(), 1).await.await.unwrap();
        assert_cancelled(&turn, TurnCancel::Confirmed);
        session.close().await.unwrap();
    });
}

#[test]
fn a_command_codex_reports_failed_after_the_interrupt_is_confirmed_ended_and_the_session_goes_on() {
    local(async {
        let s = scripted(running_commands());
        let session = open(&s, |o| o.cancel_grace_ms = Some(2_000)).await.unwrap();
        let turn = start_and_cancel(&session, &s.peer(), 1).await;
        settle().await;
        ends(&s.peer(), "c1", "failed");
        assert_cancelled(&turn.await.unwrap(), TurnCancel::Confirmed);
        // the next prompt is taken
        let next = start_and_cancel(&session, &s.peer(), 2).await;
        say(&s.peer(), "turn_2", "item/completed", "c2", "failed");
        next.await.unwrap();
        session.close().await.unwrap();
    });
}

#[test]
fn a_command_codex_reports_completed_after_the_interrupt_means_the_cancel_was_not_carried_out() {
    local(async {
        let lines = Lines::new();
        let s = scripted(running_commands());
        let session = open(&s, |o| {
            o.cancel_grace_ms = Some(2_000);
            o.logger = Some(lines.clone());
        })
        .await
        .unwrap();
        let turn = start_and_cancel(&session, &s.peer(), 1).await;
        settle().await;
        ends(&s.peer(), "c1", "completed");
        assert_cancelled(&turn.await.unwrap(), TurnCancel::NotCarriedOut);
        assert_eq!(
            warned(&lines, "reported a command in flight at the cancel as completed"),
            json!({ "agentId": "codex", "completed": ["c1"], "stillOpen": [] })
        );
        // the person expected it to stop: nothing continues on this session, though it has ended
        refuses_another(&session, "codex-cancel-not-carried-out").await;
        assert_eq!(s.peer().count("turn/start"), 1);
        session.close().await.unwrap();
    });
}

#[test]
fn a_command_codex_reports_starting_while_the_cancel_settles_is_waited_for_too() {
    local(async {
        let s = scripted(running_commands());
        let session = open(&s, |o| o.cancel_grace_ms = Some(300)).await.unwrap();
        let peer = s.peer();
        let turn = start_and_cancel(&session, &peer, 1).await;
        settle().await;
        // c2 starts during the wait, then c1 ends: c2 is still open, so nothing is confirmed
        starts(&peer, "c2");
        ends(&peer, "c1", "failed");
        pause(30).await;
        assert!(!turn.is_settled());
        assert_cancelled(&turn.await.unwrap(), TurnCancel::Unconfirmed);
        refuses_another(&session, "codex-cancel-unconfirmed").await;
        // c2 ends without completing: the fence lifts
        ends(&peer, "c2", "failed");
        settle().await;
        takes_another(&session, &peer).await;
        session.close().await.unwrap();
    });
}

#[test]
fn a_late_start_whose_end_is_reported_in_time_leaves_the_cancel_confirmed_only_once_both_ended() {
    local(async {
        let s = scripted(running_commands());
        let session = open(&s, |o| o.cancel_grace_ms = Some(2_000)).await.unwrap();
        let peer = s.peer();
        let turn = start_and_cancel(&session, &peer, 1).await;
        settle().await;
        starts(&peer, "c2");
        ends(&peer, "c1", "failed");
        ends(&peer, "c2", "declined");
        assert_cancelled(&turn.await.unwrap(), TurnCancel::Confirmed);
        session.close().await.unwrap();
    });
}

#[test]
fn a_report_with_a_nonterminal_or_unknown_status_does_not_settle_a_command() {
    local(async {
        for status in ["inProgress", "somethingNew"] {
            let s = scripted(running_commands());
            let session = open(&s, |o| o.cancel_grace_ms = Some(100)).await.unwrap();
            let peer = s.peer();
            let turn = start_and_cancel(&session, &peer, 1).await;
            settle().await;
            ends(&peer, "c1", status);
            assert_cancelled(&turn.await.unwrap(), TurnCancel::Unconfirmed);
            refuses_another(&session, "codex-cancel-unconfirmed").await;
            // a terminal report still settles it
            ends(&peer, "c1", "failed");
            settle().await;
            takes_another(&session, &peer).await;
            session.close().await.unwrap();
        }
    });
}

#[test]
fn a_late_start_in_an_earlier_cancelled_turn_stays_that_turns_fence_while_a_later_cancel_settles() {
    local(async {
        let s = scripted(running_commands());
        let session = open(&s, |o| o.cancel_grace_ms = Some(2_000)).await.unwrap();
        let peer = s.peer();
        let first = start_and_cancel(&session, &peer, 1).await;
        settle().await;
        ends(&peer, "c1", "failed");
        assert_cancelled(&first.await.unwrap(), TurnCancel::Confirmed);
        let second = start_and_cancel(&session, &peer, 2).await;
        settle().await;
        // during turn_2's settling, Codex reports a start in turn_1: turn_1's fence, not turn_2's
        starts(&peer, "c9");
        say(&peer, "turn_2", "item/completed", "c2", "failed");
        assert_cancelled(&second.await.unwrap(), TurnCancel::Confirmed);
        refuses_another(&session, "codex-cancel-unconfirmed").await;
        assert_eq!(peer.count("turn/start"), 2);
        session.close().await.unwrap();
    });
}

#[test]
fn a_command_started_in_a_cancelled_turn_after_it_returned_is_fenced_and_one_reported_completed_fences_for_good() {
    local(async {
        let s = scripted(running_commands());
        let session = open(&s, |o| o.cancel_grace_ms = Some(2_000)).await.unwrap();
        let peer = s.peer();
        let turn = start_and_cancel(&session, &peer, 1).await;
        settle().await;
        ends(&peer, "c1", "failed");
        assert_cancelled(&turn.await.unwrap(), TurnCancel::Confirmed);
        starts(&peer, "c3");
        settle().await;
        refuses_another(&session, "codex-cancel-unconfirmed").await;
        // it ran to completion: blocked for good, not lifted
        ends(&peer, "c3", "completed");
        settle().await;
        refuses_another(&session, "codex-cancel-not-carried-out").await;
        assert_eq!(peer.count("turn/start"), 1);
        session.close().await.unwrap();
    });
}

#[test]
fn a_command_codex_never_reports_ended_leaves_the_cancel_unconfirmed_and_no_further_prompt_is_taken_until_it_does() {
    local(async {
        let lines = Lines::new();
        let s = scripted(running_commands());
        let session = open(&s, |o| {
            o.cancel_grace_ms = Some(50);
            o.logger = Some(lines.clone());
        })
        .await
        .unwrap();
        let turn = start_and_cancel(&session, &s.peer(), 1).await.await.unwrap();
        assert_cancelled(&turn, TurnCancel::Unconfirmed);
        assert_eq!(
            warned(&lines, "without reporting that its commands ended"),
            json!({ "agentId": "codex", "completed": [], "stillOpen": ["c1"] })
        );
        refuses_another(&session, "codex-cancel-unconfirmed").await;
        assert_eq!(s.peer().count("turn/start"), 1);
        // Codex reports it ended: the session takes prompts again
        ends(&s.peer(), "c1", "failed");
        let finished = "command from a cancelled turn finished";
        until(|| lines.all().iter().any(|line| line.message.contains(finished))).await;
        warned(&lines, finished);
        takes_another(&session, &s.peer()).await;
        session.close().await.unwrap();
    });
}

#[test]
fn closing_with_a_command_never_reported_ended_warns_that_it_may_still_run() {
    local(async {
        let lines = Lines::new();
        let s = scripted(running_commands());
        let session = open(&s, |o| {
            o.cancel_grace_ms = Some(50);
            o.logger = Some(lines.clone());
        })
        .await
        .unwrap();
        start_and_cancel(&session, &s.peer(), 1).await.await.unwrap();
        session.close().await.unwrap();
        assert_eq!(
            warned(&lines, "never reported ended"),
            json!({ "agentId": "codex", "commands": ["c1"] })
        );
    });
}
