//! packages/daemon/test/dashboard-events-2007.test.ts: the event stream as a browser opens it on each
//! listener. `events_test.rs` has the streams alone, `security_test.rs` what is refused at the route and
//! how a revoked or narrowed credential ends one, and orrery-server's tests the socket beside it.

use std::rc::Rc;
use std::time::Duration;

use orrery_auth::audit::AuditEvent;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_model::OrreryEvent;
use orrery_protocol::DASHBOARD_EVENTS_PATH;
use orrery_testkit::local_paused;
use pretty_assertions::assert_eq;

use super::methods::DASHBOARD_COLLECTION_READS;
use super::options::{DASHBOARD_LISTENERS, DashboardListener};
use super::site_testing::*;
use super::watch_testing::{advance, event};

/// A run's owner's credential: every read, of the runs it started.
async fn starter(site: &Site, principal: &str) -> String {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(PresetName::Client),
        ..IssueOptions::default()
    };
    site.issue_with(options).await.token
}

/// A site with a run of alice's and one of bob's.
async fn with_runs() -> (Rc<Site>, String) {
    let site = Site::new(SiteOptions::default());
    for owner in ["alice", "bob"] {
        site.run(&format!("run-{owner}"), "gated", owner);
    }
    let owner = site.issue("owner", PresetName::Owner).await.token;
    (site, owner)
}

fn paused(run_id: &str) -> OrreryEvent {
    event("run.paused", run_id, json!({ "reason": "synthetic" }))
}
fn scheduled(run_id: &str) -> OrreryEvent {
    let step = json!({ "stepRunId": "s", "nodeId": "n", "nodeType": "agent", "attempt": 1 });
    event("step.scheduled", run_id, step)
}
fn seq(event: &OrreryEvent) -> i64 {
    event.seq
}
fn names(events: &[Json], collection: &str) -> bool {
    events.iter().any(|params| params["collection"] == collection)
}
/// Every collection named is one a session can reread.
#[track_caller]
fn all_readable(events: &[Json]) {
    let readable = |params: &Json| {
        let collection = params["collection"].as_str().unwrap();
        collection == "session"
            || DASHBOARD_COLLECTION_READS
                .iter()
                .any(|(name, _)| name.as_str() == collection)
    };
    assert!(events.iter().all(readable), "{events:?}");
}

#[test]
fn opens_for_a_session_unbuffered_and_delivers_a_change_while_the_response_is_still_open() {
    local_paused(async {
        let (site, owner) = with_runs().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &owner).await;
            let ask = Ask::new(listener, "GET", DASHBOARD_EVENTS_PATH).cookie(&cookie);
            let answer = site.open(ask).await.unwrap();
            let header = |name: &str| answer.headers().get(name).map(|value| value.to_str().unwrap());
            assert_eq!(answer.status(), 200);
            assert_eq!(header("content-type"), Some("text/event-stream; charset=utf-8"));
            // Nothing on the way may hold an event back, rewrite it or keep it.
            assert_eq!(header("cache-control"), Some("no-store, no-transform"));
            assert_eq!(header("x-accel-buffering"), Some("no"));
            assert_eq!(header("x-content-type-options"), Some("nosniff"));
            assert!(
                header("content-security-policy")
                    .unwrap()
                    .contains("default-src 'none'")
            );
            for absent in ["content-length", "content-encoding", "set-cookie"] {
                assert_eq!(header(absent), None);
            }
            // The opening comment arrives before anything changed, and nothing else with it.
            let opened = Reading::of(answer);
            advance(1).await;
            assert_eq!(opened.text(), ": open\n\n");

            let change = paused("run-alice");
            site.announce(&change);
            advance(1_100).await;
            let events = opened.events();
            // The collections a session can reread (#2009): the overview, and the run by its id and position
            // in `runs` and `attention`.
            for collection in ["runs", "attention"] {
                let named = json!({
                    "collection": collection, "runId": "run-alice", "seq": seq(&change), "reason": "changed",
                });
                assert!(events.contains(&named), "{events:?}");
            }
            assert!(events.contains(&json!({ "collection": "overview", "reason": "changed" })));
            all_readable(&events);
            assert!(!opened.ended() && !opened.text().contains("fleet"));
            // A later change follows on the same response.
            let later = paused("run-alice");
            site.announce(&later);
            advance(1_100).await;
            let told = opened.events().split_off(events.len());
            assert!(
                told.iter()
                    .any(|params| params["collection"] == "runs" && params["seq"] == json!(seq(&later)))
            );
            // Every frame is one event holding the contract's params.
            for frame in opened.text().split_terminator("\n\n").skip(1) {
                assert!(frame.starts_with("event: dashboard.invalidated\ndata: {"), "{frame}");
                assert_eq!(frame.lines().count(), 2);
            }
        }
    });
}

#[test]
fn tells_a_session_of_a_run_it_can_see_and_nothing_of_one_it_cannot() {
    local_paused(async {
        let (site, _) = with_runs().await;
        let mut streams = Vec::new();
        for principal in ["alice", "bob"] {
            let cookie = site.sign_in(Main, &starter(&site, principal).await).await;
            streams.push(site.stream(Main, &cookie).await);
        }
        let [alice, bob] = &streams[..] else { unreachable!() };
        site.announce(&paused("run-alice"));
        advance(100).await;
        // Alice's run moved Alice's overview and nothing of Bob's.
        assert!(names(&alice.events(), "overview"));
        assert_eq!(bob.events(), Vec::<Json>::new());
        site.announce(&paused("run-bob"));
        advance(1_300).await;
        // Each names its own run and the overview, and nothing of the other's run.
        for (one, own, other) in [(alice, "run-alice", "run-bob"), (bob, "run-bob", "run-alice")] {
            assert!(one.text().contains(own) && !one.text().contains(other));
            assert!(names(&one.events(), "overview"));
            all_readable(&one.events());
        }
    });
}

#[test]
fn replays_nothing_a_stream_opened_after_a_change_starts_empty() {
    local_paused(async {
        let (site, owner) = with_runs().await;
        let cookie = site.sign_in(Main, &owner).await;
        let first = site.stream(Main, &cookie).await;
        site.announce(&paused("run-alice"));
        advance(100).await;
        assert!(names(&first.events(), "overview"));
        let late = site.stream(Main, &cookie).await;
        advance(1_200).await;
        assert_eq!(late.events(), Vec::<Json>::new());
    });
}

#[test]
fn takes_a_bearer_credential_for_no_session_and_answers_only_get() {
    local_paused(async {
        let (site, owner) = with_runs().await;
        for listener in DASHBOARD_LISTENERS {
            // A credential is no session here: the route reads the cookie and nothing else.
            let bearer =
                Ask::new(listener, "GET", DASHBOARD_EVENTS_PATH).with("authorization", format!("Bearer {owner}"));
            let reply = site.send(bearer).await;
            assert_eq!(reply.status, 401);
            assert_eq!(reply.header("content-type"), Some("application/json"));
            let cookie = site.sign_in(listener, &owner).await;
            for method in ["POST", "PUT", "DELETE"] {
                let ask = Ask::new(listener, method, DASHBOARD_EVENTS_PATH).cookie(&cookie);
                assert_eq!(site.send(ask).await.status, 404, "{method}");
            }
        }
    });
}

#[test]
fn is_no_route_on_a_daemon_that_does_not_know_its_identity() {
    local_paused(async {
        // It mounts no facade, so it has nothing to announce.
        let site = Site::new(SiteOptions {
            identity: false,
            ..SiteOptions::default()
        });
        let owner = site.issue("owner", PresetName::Owner).await.token;
        let cookie = site.sign_in(Main, &owner).await;
        let ask = Ask::new(Main, "GET", DASHBOARD_EVENTS_PATH).cookie(&cookie);
        assert!(site.open(ask).await.is_none());
    });
}

#[test]
fn ends_with_sign_out_and_leaves_another_session_of_the_credential_its_stream() {
    local_paused(async {
        let (site, owner) = with_runs().await;
        let cookie = site.sign_in(Main, &owner).await;
        let opened = site.stream(Main, &cookie).await;
        let other = site.stream(Main, &site.sign_in(Main, &owner).await).await;
        assert_eq!(site.send(sign_out(Main, &cookie)).await.status, 204);
        // At the next look at the session, `revalidate_ms` on.
        advance(5_000).await;
        assert!(opened.ended() && opened.events().is_empty());
        site.announce(&paused("run-alice"));
        advance(1).await;
        assert!(!other.ended() && names(&other.events(), "overview"));
    });
}

#[test]
fn refuses_the_fifth_with_a_retryable_refusal_and_the_four_still_hear_the_same_change() {
    local_paused(async {
        let (site, owner) = with_runs().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &owner).await;
            let mut held = Vec::new();
            for _ in 0..4 {
                held.push(site.stream(listener, &cookie).await);
            }
            let before = site.records().len();
            let fifth = Ask::new(listener, "GET", DASHBOARD_EVENTS_PATH).cookie(&cookie);
            let fifth = site.send(fifth).await;
            assert_eq!(fifth.status, 429);
            assert_eq!(fifth.header("content-type"), Some("application/json"));
            let error = &fifth.json()["error"];
            assert_eq!(error["code"], "WATCH_LIMITED");
            assert_eq!(error["details"], json!({ "retryable": true, "limit": "session" }));
            let since = &site.records()[before..];
            assert_eq!(since.len(), 1);
            assert_eq!(since[0].event, AuditEvent::AuthzDenied);
            assert_eq!(since[0].code.as_deref(), Some("WATCH_LIMITED"));
            assert_eq!(since[0].reason.as_deref(), Some("dashboard-streams-session"));
            // Another session is not affected.
            let other = site.sign_in(listener, &owner).await;
            site.stream(listener, &other).await.close();
            site.announce(&paused("run-alice"));
            advance(1).await;
            for one in &held {
                assert!(names(&one.events(), "overview"));
            }
            for one in held {
                one.close();
            }
            advance(1_100).await;
        }
    });
}

#[test]
fn holds_a_new_stream_to_the_grant_the_credential_was_narrowed_to() {
    local_paused(async {
        let (site, owner) = with_runs().await;
        // `runs: owned` with no run of its own: it sees neither run.
        let narrow = starter(&site, "narrow").await;
        let blind = site.stream(Main, &site.sign_in(Main, &narrow).await).await;
        let seeing = site.stream(Main, &site.sign_in(Main, &owner).await).await;
        site.announce(&paused("run-alice"));
        site.announce(&scheduled("run-bob"));
        advance(1_300).await;
        assert!(names(&seeing.events(), "agents"));
        assert_eq!(blind.events(), Vec::<Json>::new());
    });
}
