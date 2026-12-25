//! Account and usage limits (#1164).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::AbortController;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::PromptOptions;
use orrery_js::date::to_iso_string;
use orrery_js::json::to_value;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_app_server_account::{CodexAccountStatus, CodexRateLimits};
use crate::codex_session_fixture::*;

fn chatgpt(user_id: &str) -> Value {
    json!({
        "account": { "type": "chatgpt", "email": "someone@example.com", "planType": "pro", "workspaceName": null },
        "userId": user_id,
        "requiresOpenaiAuth": true,
    })
}

fn api_key() -> Value {
    json!({ "account": { "type": "apiKey" }, "userId": null, "requiresOpenaiAuth": true })
}

fn signed_out() -> Value {
    json!({ "account": null, "userId": null, "requiresOpenaiAuth": true })
}

fn window(used_percent: i64) -> Value {
    window_of(used_percent, 300)
}

fn window_of(used_percent: i64, minutes: i64) -> Value {
    json!({ "usedPercent": used_percent, "windowDurationMins": minutes, "resetsAt": 1_795_000_000 })
}

/// A usage-limit snapshot with this primary window.
fn snapshot(primary: Value) -> Value {
    json!({
        "limitId": "codex",
        "limitName": null,
        "primary": primary,
        "secondary": null,
        "credits": null,
        "planType": "pro",
        "rateLimitReachedType": null,
    })
}

/// `account/rateLimits/updated` with this primary window.
fn report_limits(peer: &Proc, limits: Value) {
    peer.notify("account/rateLimits/updated", json!({ "rateLimits": limits }));
}

fn chatgpt_updated(peer: &Proc) {
    peer.notify(
        "account/updated",
        json!({ "authMode": "chatgpt", "planType": "pro", "reason": null }),
    );
}

fn failed_on_limit(peer: &Rc<Proc>, turn_id: &str) {
    let error = json!({ "message": "limit", "codexErrorInfo": "usageLimitExceeded", "additionalDetails": null });
    peer.notify(
        "turn/completed",
        json!({ "threadId": "thr_1", "turn": { "id": turn_id, "status": "failed", "error": error } }),
    );
}

/// Keeps each account the session reports.
fn accounts_to(seen: &Seen<Value>) -> Option<Rc<dyn Fn(&CodexAccountStatus)>> {
    let seen = seen.clone();
    Some(Rc::new(move |account| seen.push(to_value(account))))
}

/// Keeps the usage limits the session reports, `null` when it withdraws them.
fn limits_to(seen: &Seen<Value>) -> Option<Rc<dyn Fn(Option<&CodexRateLimits>)>> {
    let seen = seen.clone();
    Some(Rc::new(move |limits| seen.push(limits.map_or(Value::Null, to_value))))
}

/// Keeps each request for the test to answer.
fn held(requests: &Seen<Value>) -> impl Fn(&Value, &Rc<Proc>) -> Option<Value> + 'static {
    let requests = requests.clone();
    move |request, _| {
        requests.push(request.clone());
        None
    }
}

/// `account/read` answered with what `account` holds then.
fn current(account: &Rc<RefCell<Value>>) -> impl Fn(&Value, &Rc<Proc>) -> Option<Value> + 'static {
    let account = account.clone();
    move |_, _| Some(account.borrow().clone())
}

#[test]
fn reports_the_account_at_open_and_reads_a_chatgpt_logins_usage_limits_in_the_background() {
    local(async {
        let (accounts, limits) = (Seen::new(), Seen::new());
        let s = scripted(base().with("account/read", chatgpt("user-1")).with(
            "account/rateLimits/read",
            json!({ "rateLimits": snapshot(window(42)), "rateLimitsByLimitId": null }),
        ));
        let session = open(&s, |o| {
            o.on_account = accounts_to(&accounts);
            o.on_rate_limits = limits_to(&limits);
        })
        .await
        .unwrap();
        assert_eq!(accounts.all(), [json!({ "kind": "chatgpt", "planType": "pro" })]);
        until(|| limits.len() == 1).await;
        assert_eq!(
            limits.at(0),
            json!({
                "limitId": "codex",
                "limitName": null,
                "primary": { "usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1_795_000_000 },
                "secondary": null,
                "planType": "pro",
                "rateLimitReachedType": null,
            })
        );
        assert_eq!(
            s.peer().params("account/rateLimits/read"),
            json!({ "excludeResetCreditDetails": true })
        );
        session.close().await.unwrap();
        // an API-key login has no usage limits to read
        let k = scripted(base());
        open(&k, |_| {}).await.unwrap().close().await.unwrap();
        assert!(!k.peer().was_sent("account/rateLimits/read"));
    });
}

#[test]
fn names_the_window_and_its_reset_time_when_a_turn_ends_on_the_usage_limit() {
    local(async {
        let limits = Seen::new();
        let s = scripted(turns(|peer, turn_id| {
            report_limits(peer, snapshot(window(100)));
            failed_on_limit(peer, turn_id);
        }));
        let session = open(&s, |o| o.on_rate_limits = limits_to(&limits)).await.unwrap();
        let error = failure(prompt(&session, "go").await);
        assert_contains(
            error.message(),
            &format!(
                "the usage limit of its login is reached: the 5-hour window is 100% used and resets at {}",
                to_iso_string(1_795_000_000_000)
            ),
        );
        assert_has(
            &error_json(&error),
            json!({ "details": { "reason": "codex-usage-limit" } }),
        );
        assert_eq!(limits.len(), 1);
        // the session goes on: the next turn runs once the limit allows
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_new_turns_while_codex_reports_the_user_signed_out_and_takes_them_again_once_signed_in() {
    local(async {
        let account = Rc::new(RefCell::new(api_key()));
        let accounts = Seen::new();
        let s = scripted(turns(completed).on("account/read", current(&account)));
        let session = open(&s, |o| o.on_account = accounts_to(&accounts)).await.unwrap();
        *account.borrow_mut() = signed_out();
        s.peer().notify(
            "account/updated",
            json!({ "authMode": null, "planType": null, "reason": null }),
        );
        until(|| accounts.len() == 2).await;
        let error = failure(prompt(&session, "go").await);
        assert_has(&error_json(&error), json!({ "code": "NOT_SUPPORTED" }));
        assert_contains(error.message(), "Codex is no longer signed in. Run `codex login`");
        assert!(!s.peer().was_sent("turn/start"));
        *account.borrow_mut() = api_key();
        s.peer().notify(
            "account/updated",
            json!({ "authMode": "apikey", "planType": null, "reason": null }),
        );
        until(|| accounts.len() == 3).await;
        assert_eq!(
            prompt(&session, "again").await.unwrap().stop_reason,
            StopReason::EndTurn
        );
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_new_turns_once_codex_reports_another_account_than_the_session_started_on() {
    local(async {
        let account = Rc::new(RefCell::new(chatgpt("user-1")));
        let accounts = Seen::new();
        let s = scripted(turns(completed).on("account/read", current(&account)).with(
            "account/rateLimits/read",
            json!({ "rateLimits": snapshot(window(42)) }),
        ));
        let session = open(&s, |o| o.on_account = accounts_to(&accounts)).await.unwrap();
        *account.borrow_mut() = chatgpt("user-2");
        chatgpt_updated(&s.peer());
        until(|| accounts.len() == 2).await;
        assert_fails(
            prompt(&session, "go").await,
            json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-account-switched" } }),
        );
        session.close().await.unwrap();
    });
}

#[test]
fn ends_the_session_on_a_malformed_usage_limit_update_or_account_update() {
    local(async {
        for (method, params) in [
            (
                "account/rateLimits/updated",
                json!({ "rateLimits": { "primary": { "usedPercent": "full" } } }),
            ),
            (
                "account/updated",
                json!({ "authMode": 1, "planType": null, "reason": null }),
            ),
        ] {
            let s = scripted(base());
            let session = open(&s, |_| {}).await.unwrap();
            s.peer().notify(method, params);
            until(|| s.peer().was_killed()).await;
            assert_fails(prompt(&session, "go").await, json!({ "code": "AGENT_PROTOCOL" }));
        }
    });
}

#[test]
fn keeps_each_limit_bucket_apart_and_names_no_window_when_two_buckets_are_at_their_limit() {
    local(async {
        let other = |primary| merged(snapshot(primary), json!({ "limitId": "codex_other" }));
        let limits: Seen<Value> = Seen::new();
        let both = Rc::new(Cell::new(false));
        let also = both.clone();
        let s = scripted(
            turns(move |peer, turn_id| {
                report_limits(peer, snapshot(window(100)));
                if also.get() {
                    report_limits(peer, other(window_of(100, 60)));
                }
                failed_on_limit(peer, turn_id);
            })
            .with("account/read", chatgpt("user-1"))
            .with(
                "account/rateLimits/read",
                json!({
                    "rateLimits": snapshot(window(42)),
                    "rateLimitsByLimitId": { "codex": snapshot(window(42)), "codex_other": other(window_of(7, 60)) },
                }),
            ),
        );
        let session = open(&s, |o| o.on_rate_limits = limits_to(&limits)).await.unwrap();
        let ids = || limits.all().iter().map(|l| l["limitId"].clone()).collect::<Vec<_>>();
        until(|| ids() == ["codex", "codex_other"]).await;
        // one bucket at its limit during the turn names its window
        let one = failure(prompt(&session, "go").await);
        assert_contains(one.message(), "the 5-hour window is 100% used");
        // the other bucket's update does not overwrite the first: the evidence now names two windows
        both.set(true);
        let two = failure(prompt(&session, "again").await);
        assert_contains(
            two.message(),
            "Codex reported no single window at its limit for this turn",
        );
        assert_has(
            &error_json(&two),
            json!({ "details": { "reason": "codex-usage-limit", "window": null } }),
        );
        let mut others = limits.all();
        others.retain(|l| l["limitId"] == "codex_other");
        assert_has(others.last().unwrap(), json!({ "primary": window_of(100, 60) }));
        session.close().await.unwrap();
    });
}

#[test]
fn names_no_window_from_before_the_turn() {
    local(async {
        let limits = Seen::new();
        let s = scripted(turns(failed_on_limit).with("account/read", chatgpt("user-1")).with(
            "account/rateLimits/read",
            json!({ "rateLimits": snapshot(window(100)) }),
        ));
        let session = open(&s, |o| o.on_rate_limits = limits_to(&limits)).await.unwrap();
        until(|| limits.len() == 1).await;
        let error = failure(prompt(&session, "go").await);
        assert_contains(
            error.message(),
            "Codex reported no single window at its limit for this turn",
        );
        session.close().await.unwrap();
    });
}

#[test]
fn never_lets_a_usage_limit_read_overwrite_an_update_codex_sent_after_it_began() {
    local(async {
        let (limits, reads) = (Seen::new(), Seen::new());
        let s = scripted(
            base()
                .with("account/read", chatgpt("user-1"))
                .on("account/rateLimits/read", held(&reads)),
        );
        let session = open(&s, |o| o.on_rate_limits = limits_to(&limits)).await.unwrap();
        until(|| reads.len() == 1).await;
        report_limits(&s.peer(), snapshot(window(90)));
        until(|| limits.len() == 1).await;
        // the read answers late, with what Codex knew before its update
        s.peer()
            .answer(&reads.at(0), json!({ "rateLimits": snapshot(window(10)) }));
        settle().await;
        assert_eq!(limits.len(), 1);
        assert_has(&limits.at(0), json!({ "primary": window(90) }));
        session.close().await.unwrap();
    });
}

/// `account/read` answered the first time, and kept for the test to answer from then on.
fn first_then_held(requests: &Seen<Value>) -> impl Fn(&Value, &Rc<Proc>) -> Option<Value> + 'static {
    let (reads, held) = (Cell::new(0), held(requests));
    move |request, peer| {
        reads.set(reads.get() + 1);
        if reads.get() == 1 {
            Some(chatgpt("user-1"))
        } else {
            held(request, peer)
        }
    }
}

#[test]
fn holds_new_turns_while_the_account_is_read_again_and_runs_them_once_it_is_the_same() {
    local(async {
        let reads = Seen::new();
        let s = scripted(turns(completed).on("account/read", first_then_held(&reads)));
        let session = open(&s, |_| {}).await.unwrap();
        chatgpt_updated(&s.peer());
        until(|| reads.len() == 1).await;
        let turn = prompt(&session, "go");
        settle().await;
        assert!(!s.peer().was_sent("turn/start"));
        s.peer().answer(&reads.at(0), chatgpt("user-1"));
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
    });
}

#[test]
fn ends_a_turn_held_on_an_account_re_read_when_it_is_cancelled_or_its_deadline_passes_sending_no_turn_start() {
    local(async {
        let reads = Seen::new();
        let s = scripted(turns(completed).on("account/read", first_then_held(&reads)));
        let session = open(&s, |o| o.cancel_grace_ms = Some(20)).await.unwrap();
        chatgpt_updated(&s.peer());
        until(|| reads.len() == 1).await;
        let abort = AbortController::new();
        let cancelled = prompt_until(&session, "go", abort.signal());
        settle().await;
        abort.abort("stop");
        assert_eq!(cancelled.await.unwrap().stop_reason, StopReason::Cancelled);
        let soon = PromptOptions {
            timeout_ms: Some(30),
            ..PromptOptions::default()
        };
        let late = prompt_with(&session, "late", soon).await.unwrap();
        assert_eq!(late.stop_reason, StopReason::Cancelled);
        // past the cancel grace: the session was not stopped, and the held re-read still decides
        pause(60).await;
        assert!(!s.peer().was_sent("turn/start"));
        assert!(!s.peer().was_killed());
        s.peer().answer(&reads.at(0), chatgpt("user-1"));
        assert_eq!(prompt(&session, "now").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(s.peer().count("turn/start"), 1);
        session.close().await.unwrap();
    });
}

#[test]
fn drops_a_usage_limit_read_begun_before_the_account_was_read_again_unread_and_reads_anew() {
    local(async {
        let (limits, reads) = (Seen::new(), Seen::new());
        let s = scripted(
            base()
                .with("account/read", chatgpt("user-1"))
                .on("account/rateLimits/read", held(&reads)),
        );
        let session = open(&s, |o| o.on_rate_limits = limits_to(&limits)).await.unwrap();
        until(|| reads.len() == 1).await;
        chatgpt_updated(&s.peer());
        // the same account: its usage limits are read anew
        until(|| reads.len() == 2).await;
        // the first read answers late, malformed: dropped before it is even checked
        s.peer().answer(
            &reads.at(0),
            json!({ "rateLimits": { "primary": { "usedPercent": "full" } } }),
        );
        settle().await;
        assert!(limits.is_empty());
        assert!(!s.peer().was_killed());
        s.peer()
            .answer(&reads.at(1), json!({ "rateLimits": snapshot(window(30)) }));
        until(|| !limits.is_empty()).await;
        assert_eq!(limits.len(), 1);
        assert_has(&limits.at(0), json!({ "primary": window(30) }));
        session.close().await.unwrap();
    });
}

#[test]
fn reports_no_usage_while_the_account_is_being_read_again_or_is_refused_and_withdraws_what_it_reported() {
    local(async {
        let limits = Seen::new();
        let account = Rc::new(RefCell::new(chatgpt("user-1")));
        let hold = Rc::new(Cell::new(false));
        let requests = Seen::new();
        let (holding, keep, now) = (hold.clone(), held(&requests), current(&account));
        let s = scripted(
            base()
                .on("account/read", move |request, peer| {
                    if holding.replace(false) {
                        keep(request, peer)
                    } else {
                        now(request, peer)
                    }
                })
                .with(
                    "account/rateLimits/read",
                    json!({ "rateLimits": snapshot(window(42)) }),
                ),
        );
        let session = open(&s, |o| o.on_rate_limits = limits_to(&limits)).await.unwrap();
        until(|| limits.len() == 1).await;
        // pending: what was reported is withdrawn, and updates are not reported
        hold.set(true);
        chatgpt_updated(&s.peer());
        until(|| requests.len() == 1).await;
        report_limits(&s.peer(), snapshot(window(77)));
        settle().await;
        assert_eq!(limits.len(), 2);
        assert_has(&limits.at(0), json!({ "primary": window(42) }));
        assert_eq!(limits.at(1), Value::Null);
        // refused: another account's usage is never reported on this session
        *account.borrow_mut() = chatgpt("user-2");
        s.peer().answer(&requests.at(0), chatgpt("user-2"));
        assert_fails(
            prompt(&session, "go").await,
            json!({ "details": { "reason": "codex-account-switched" } }),
        );
        report_limits(&s.peer(), snapshot(window(88)));
        settle().await;
        assert_eq!(limits.len(), 2);
        session.close().await.unwrap();
    });
}

#[test]
fn drops_the_refresh_one_account_check_scheduled_once_another_account_update_came_in() {
    local(async {
        let (limits, reads, account_reads) = (Seen::new(), Seen::new(), Seen::<Value>::new());
        let asked = account_reads.clone();
        let s = scripted(
            base()
                .on("account/read", move |request, _| {
                    asked.push(request.clone());
                    (asked.len() != 3).then(|| chatgpt("user-1"))
                })
                .on("account/rateLimits/read", held(&reads)),
        );
        let session = open(&s, |o| o.on_rate_limits = limits_to(&limits)).await.unwrap();
        until(|| reads.len() == 1).await;
        // the first update: confirmed at once, and its refresh is sent and held
        chatgpt_updated(&s.peer());
        until(|| reads.len() == 2).await;
        // a second update before the refresh answers: its re-read is held
        chatgpt_updated(&s.peer());
        until(|| account_reads.len() == 3).await;
        s.peer()
            .answer(&reads.at(1), json!({ "rateLimits": snapshot(window(99)) }));
        settle().await;
        // no refresh goes out while the second check is pending
        assert_eq!(reads.len(), 2);
        s.peer().answer(&account_reads.at(2), chatgpt("user-1"));
        // the first refresh's answer stays dropped once the second check settles; the second refreshes
        until(|| reads.len() == 3).await;
        s.peer()
            .answer(&reads.at(2), json!({ "rateLimits": snapshot(window(12)) }));
        until(|| !limits.is_empty()).await;
        assert_eq!(limits.len(), 1);
        assert_has(&limits.at(0), json!({ "primary": window(12) }));
        session.close().await.unwrap();
    });
}

#[test]
fn never_takes_a_usage_limit_read_that_answers_during_a_turn_as_evidence_about_it() {
    local(async {
        let (limits, reads) = (Seen::new(), Seen::<Value>::new());
        let read = reads.clone();
        let s = scripted(
            turns(move |peer, turn_id| {
                peer.answer(&read.at(0), json!({ "rateLimits": snapshot(window(100)) }));
                let (peer, turn_id) = (peer.clone(), turn_id.to_owned());
                after(10, move || failed_on_limit(&peer, &turn_id));
            })
            .with("account/read", chatgpt("user-1"))
            .on("account/rateLimits/read", held(&reads)),
        );
        let session = open(&s, |o| o.on_rate_limits = limits_to(&limits)).await.unwrap();
        until(|| reads.len() == 1).await;
        let error = failure(prompt(&session, "go").await);
        assert_eq!(limits.len(), 1);
        assert_contains(
            error.message(),
            "Codex reported no single window at its limit for this turn",
        );
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_new_turns_when_the_account_cannot_be_read_again_until_a_read_succeeds() {
    local(async {
        let fail = Rc::new(Cell::new(false));
        let failing = fail.clone();
        let s = scripted(turns(completed).on("account/read", move |request, peer| {
            if !failing.get() {
                return Some(chatgpt("user-1"));
            }
            peer.refuse(request, -32603, "internal");
            None
        }));
        let session = open(&s, |_| {}).await.unwrap();
        fail.set(true);
        chatgpt_updated(&s.peer());
        settle().await;
        assert_fails(
            prompt(&session, "go").await,
            json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-account-unconfirmed" } }),
        );
        assert!(!s.peer().was_sent("turn/start"));
        fail.set(false);
        chatgpt_updated(&s.peer());
        until(|| s.peer().count("account/read") == 3).await;
        assert_eq!(
            prompt(&session, "again").await.unwrap().stop_reason,
            StopReason::EndTurn
        );
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_new_turns_when_the_account_re_read_times_out() {
    local(async {
        let reads = Seen::new();
        let s = scripted(turns(completed).on("account/read", first_then_held(&reads)));
        let session = open(&s, |o| o.request_timeout_ms = Some(50)).await.unwrap();
        chatgpt_updated(&s.peer());
        until(|| reads.len() == 1).await;
        assert_fails(
            prompt(&session, "go").await,
            json!({ "details": { "reason": "codex-account-unconfirmed" } }),
        );
        assert!(!s.peer().was_sent("turn/start"));
        session.close().await.unwrap();
    });
}

#[test]
fn reads_an_account_update_codex_sent_during_the_open_before_the_session_starts() {
    local(async {
        let account = Rc::new(RefCell::new(chatgpt("user-1")));
        let answers = |then: Value| {
            let changing = account.clone();
            base()
                .on("account/read", current(&account))
                .on("thread/start", move |_, peer| {
                    *changing.borrow_mut() = then.clone();
                    peer.notify(
                        "account/updated",
                        json!({ "authMode": null, "planType": null, "reason": null }),
                    );
                    Some(thread(json!({})))
                })
        };
        // signed out while the thread started: the open is refused
        let out = scripted(answers(signed_out()));
        assert_fails(
            open(&out, |_| {}).await,
            json!({ "details": { "reason": "codex-login-required" } }),
        );
        // another account: the session starts on the account Codex reports now
        *account.borrow_mut() = chatgpt("user-1");
        let other = scripted(answers(chatgpt("user-2")));
        let accounts = Seen::new();
        let session = open(&other, |o| o.on_account = accounts_to(&accounts)).await.unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(other.peer().count("account/read"), 2);
        session.close().await.unwrap();
    });
}
