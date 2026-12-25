//! `packages/daemon/test/dashboard-watch-2007.test.ts`: `dashboard.watch` on the socket of a running
//! daemon, and the `dashboard.invalidated` frames its caller is sent. The rules and the timing of the
//! frames themselves are tested in orrery-dashboard, on a clock the test moves.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_auth::audit::AuditEvent;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Json, json};
use orrery_dashboard::dashboard::invalidations::DASHBOARD_WATCH_LIMITS;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::features::only_features;
use orrery_protocol::{
    DASHBOARD_INVALIDATED, DASHBOARD_INVALIDATED_PARAMS_SCHEMA, DASHBOARD_WATCH_METHOD, PROTOCOL_VERSION,
};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_testkit::{TempWorkspace, until};
use pretty_assertions::assert_eq;

use super::fleet_fixture::EventStream;
use crate::dashboard::{Browser, WORKSPACE, flag_on, with_dashboard};
use crate::harness::{Harness, harness, harness_with};
use crate::support::{Arrived, Client, run, sources};

/// The harness's daemon with an identity, so that it has the dashboard's reads while the flag is on.
async fn start(revalidate_ms: Option<u64>) -> Harness {
    harness_with(|_, options| {
        options.sources.identity = Some(create_daemon_identity(WORKSPACE));
        if let Some(DaemonAuthOptions::Token(auth)) = &mut options.auth {
            auth.revalidate_ms = revalidate_ms;
        }
    })
    .await
}

async fn watching(daemon: &DaemonHandle, token: &str) -> Client {
    let mut client = Client::open_as(daemon, token).await;
    let answer = client.call(DASHBOARD_WATCH_METHOD, json!({})).await;
    assert_eq!(answer["ok"], json!(true), "{answer}");
    client
}

/// Every invalidation read so far, each with nothing beside the contract's members.
fn invalidations(client: &Client) -> Vec<Json> {
    let mut told = client.notifications.clone();
    told.retain(|message| message["method"] == json!(DASHBOARD_INVALIDATED));
    let params = told.into_iter().map(|mut message| message["params"].take());
    params
        .inspect(|params| {
            assert_eq!(
                DASHBOARD_INVALIDATED_PARAMS_SCHEMA.safe_parse(params).as_ref(),
                Ok(params)
            )
        })
        .collect()
}

/// Every invalidation the daemon has sent by now: those it sent before it answered this call.
async fn sent(client: &mut Client) -> Vec<Json> {
    client.call("hello", hello()).await;
    invalidations(client)
}

/// The first invalidation of `collection`, once there is one.
async fn told_of(client: &mut Client, collection: &str) -> Json {
    loop {
        let told = invalidations(client);
        if let Some(found) = told
            .into_iter()
            .find(|params| params["collection"] == json!(collection))
        {
            return found;
        }
        if let Arrived::Closed(frame) = client.next().await {
            panic!("closed: {frame:?}");
        }
    }
}

/// The code the daemon closes the connection with.
async fn closed(client: &mut Client) -> Option<u16> {
    loop {
        if let Arrived::Closed(frame) = client.next().await {
            return frame.map(|(code, _)| code);
        }
    }
}

fn hello() -> Json {
    json!({ "client": "test", "protocol": PROTOCOL_VERSION })
}

async fn lists_the_watch(h: &Harness, token: &str) -> bool {
    let hello = h.result(token, "hello", hello()).await;
    let methods = hello["methods"].as_array().unwrap();
    methods.contains(&json!(DASHBOARD_WATCH_METHOD))
}

async fn paused(h: &Harness, run_id: &str) -> i64 {
    h.append("run.paused", run_id, json!({ "reason": "manual" })).await
}

async fn scheduled(h: &Harness, run_id: &str, step_run_id: &str) -> i64 {
    let step = json!({ "stepRunId": step_run_id, "nodeId": "n", "nodeType": "agent", "attempt": 1 });
    h.append("step.scheduled", run_id, step).await
}

/// What a paused run makes stale.
fn moved(run_id: &str, seq: i64) -> [Json; 3] {
    [
        json!({ "collection": "runs", "runId": run_id, "seq": seq, "reason": "changed" }),
        json!({ "collection": "attention", "runId": run_id, "seq": seq, "reason": "changed" }),
        json!({ "collection": "overview", "reason": "changed" }),
    ]
}

// ---------------------------------------------------------------- the flag

#[test]
fn with_the_flag_off_no_one_may_watch_and_no_subscription_hears_an_invalidation() {
    run(async {
        let _off = only_features(&[]);
        let h = start(None).await;
        assert!(!lists_the_watch(&h, &h.tokens.owner).await);
        let refused = h.rpc(&h.tokens.owner, DASHBOARD_WATCH_METHOD, json!({})).await;
        assert_eq!(refused["error"]["code"], json!("PROTOCOL_METHOD"));
        let mut owner = Client::open_as(&h.daemon, &h.tokens.owner).await;
        let refused = owner.call(DASHBOARD_WATCH_METHOD, json!({})).await;
        assert_eq!(refused["error"]["code"], json!("PROTOCOL_METHOD"));
        // A subscription to everything, and one naming the notification, hear the run and never this.
        owner.subscribe(json!({ "methods": [] })).await;
        owner.subscribe(json!({ "methods": [DASHBOARD_INVALIDATED] })).await;
        paused(&h, &h.runs.alice).await;
        scheduled(&h, &h.runs.alice, "after").await;
        while !stringify(&json!(owner.notifications)).contains("\"after\"") {
            owner.next().await;
        }
        assert_eq!(sent(&mut owner).await, [Json::Null; 0]);
        h.close().await;
    });
}

#[test]
fn a_daemon_without_an_identity_has_no_watch() {
    run(async {
        let _flag = flag_on();
        let h = harness().await;
        assert!(!lists_the_watch(&h, &h.tokens.owner).await);
        let mut owner = Client::open_as(&h.daemon, &h.tokens.owner).await;
        let refused = owner.call(DASHBOARD_WATCH_METHOD, json!({})).await;
        assert_eq!(refused["error"]["code"], json!("PROTOCOL_METHOD"));
        h.close().await;
    });
}

#[test]
fn every_caller_is_offered_the_watch_which_the_socket_answers_and_rpc_refuses_with_the_reason() {
    run(async {
        let _flag = flag_on();
        let h = start(None).await;
        for token in [&h.tokens.owner, &h.tokens.viewer, &h.tokens.alice, &h.tokens.narrow] {
            assert!(lists_the_watch(&h, token).await);
        }
        // HTTP has nowhere to push to.
        let refused = h.rpc(&h.tokens.owner, DASHBOARD_WATCH_METHOD, json!({})).await;
        assert_eq!(refused["error"]["code"], json!("NOT_SUPPORTED"));
        let mut owner = Client::open_as(&h.daemon, &h.tokens.owner).await;
        let answer = owner.call(DASHBOARD_WATCH_METHOD, json!({})).await;
        let collections = ["overview", "runs", "attention", "agents", "session"];
        assert_eq!(
            answer["result"],
            json!({ "collections": collections, "intervalMs": 1000 })
        );
        let params = json!({ "runId": h.runs.alice });
        let refused = owner.call(DASHBOARD_WATCH_METHOD, params).await;
        assert_eq!(refused["error"]["code"], json!("PROTOCOL_MESSAGE"));
        h.close().await;
    });
}

// ---------------------------------------------------------------- who is told

#[test]
fn sends_a_runs_change_once_to_each_caller_that_can_see_the_run_and_to_no_other() {
    run(async {
        let _flag = flag_on();
        let h = start(None).await;
        let mut alice = watching(&h.daemon, &h.tokens.alice).await;
        let mut bob = watching(&h.daemon, &h.tokens.bob).await;
        let mut owner = watching(&h.daemon, &h.tokens.owner).await;
        let mut viewer = watching(&h.daemon, &h.tokens.viewer).await;
        let mut narrow = watching(&h.daemon, &h.tokens.narrow).await;

        let seq = paused(&h, &h.runs.alice).await;
        for client in [&mut alice, &mut owner, &mut viewer] {
            told_of(client, "overview").await;
            assert_eq!(invalidations(client), moved(&h.runs.alice, seq));
        }
        // Bob's own run moves next. By the time he hears of it, anything of alice's would have
        // arrived first: he was sent nothing of it, not her run and not an overview it moved.
        let seq = paused(&h, &h.runs.bob).await;
        told_of(&mut bob, "overview").await;
        assert_eq!(invalidations(&bob), moved(&h.runs.bob, seq));
        assert_eq!(sent(&mut alice).await.len(), 3);
        // A caller scoped to the runs it started was told of neither.
        assert_eq!(sent(&mut narrow).await, [Json::Null; 0]);
        h.close().await;
    });
}

#[test]
fn a_connection_has_one_watch_so_asking_twice_sends_each_change_once() {
    run(async {
        let _flag = flag_on();
        let h = start(None).await;
        let mut owner = watching(&h.daemon, &h.tokens.owner).await;
        let again = owner.call(DASHBOARD_WATCH_METHOD, json!({})).await;
        assert_eq!(again["ok"], json!(true));
        let seq = paused(&h, &h.runs.alice).await;
        told_of(&mut owner, "overview").await;
        assert_eq!(sent(&mut owner).await, moved(&h.runs.alice, seq));
        h.close().await;
    });
}

#[test]
fn announces_an_answered_gate_with_nothing_of_the_gate_or_the_answer() {
    run(async {
        let _flag = flag_on();
        let h = start(None).await;
        let mut owner = watching(&h.daemon, &h.tokens.owner).await;
        let mut bob = watching(&h.daemon, &h.tokens.bob).await;
        let answer = json!({ "requestId": h.gates.alice, "optionId": "ship" });
        h.result(&h.tokens.alice, "inputs.answer", answer).await;
        // The answer is announced at once. The steps and the run's end that follow it inside the same
        // second arrive together when the interval ends.
        assert_eq!(told_of(&mut owner, "attention").await["runId"], json!(h.runs.alice));
        let last = h.stores.events.read(&h.runs.alice).await.unwrap().pop().unwrap().seq;
        assert_eq!(told_of(&mut owner, "runs").await, moved(&h.runs.alice, last)[0]);
        let sent_to_owner = stringify(&json!(invalidations(&owner)));
        for word in ["Ship it?", "ship", "hold", "completed", "success", &h.gates.alice] {
            assert!(!sent_to_owner.contains(word), "{word}: {sent_to_owner}");
        }
        assert_eq!(sent(&mut bob).await, [Json::Null; 0]);
        h.close().await;
    });
}

#[test]
fn a_browsers_event_stream_open_beside_the_socket_names_the_same_changes() {
    run(async {
        let _flag = flag_on();
        let h = with_dashboard().await;
        let browser = Browser::signed_in(&h.daemon, &h.tokens.owner).await;
        let page = EventStream::open(&h.daemon, browser.cookie.as_deref().unwrap()).await;
        let mut socket = watching(&h.daemon, &h.tokens.owner).await;
        let seq = paused(&h, &h.runs.alice).await;
        let later = scheduled(&h, &h.runs.bob, "s").await;
        told_of(&mut socket, "agents").await;
        until(|| {
            page.events()
                .iter()
                .any(|params| params["collection"] == json!("agents"))
        })
        .await;
        // The overview both runs moved is held to one a second, so it comes once more to each.
        tokio::time::sleep(Duration::from_millis(1300)).await;
        let named = |events: &[Json]| events.iter().map(stringify).collect::<HashSet<_>>();
        let heard = sent(&mut socket).await;
        assert_eq!(named(&page.events()), named(&heard));
        let changes = [
            moved(&h.runs.alice, seq).to_vec(),
            vec![moved(&h.runs.bob, later)[0].clone()],
        ];
        for change in changes.concat() {
            assert!(heard.contains(&change), "{change} is not in {heard:?}");
        }
        // The session's own call may not start a watch.
        let refused = browser.rpc(DASHBOARD_WATCH_METHOD, json!({})).await;
        assert_eq!(refused["error"]["code"], json!("AUTH_FORBIDDEN"));
        h.close().await;
    });
}

// ---------------------------------------------------------------- the credential behind a watch

#[test]
fn closes_an_idle_connection_within_the_revalidation_interval_of_the_revocation() {
    run(async {
        let _flag = flag_on();
        let h = start(Some(20)).await;
        let mut alice = watching(&h.daemon, &h.tokens.alice).await;
        let began = Instant::now();
        h.credentials.revoke(&h.ids.alice).await.unwrap();
        // No event is needed.
        assert_eq!(closed(&mut alice).await, Some(4401));
        assert!(began.elapsed() < Duration::from_secs(2));
        assert_eq!(invalidations(&alice), [Json::Null; 0]);
        let records = h.audit.records.borrow().clone();
        let closing = records
            .iter()
            .find(|record| record.event == AuditEvent::ConnectionClosed);
        let closing = closing.unwrap();
        assert_eq!(to_value(&closing.actor)["principal"], json!("alice"));
        assert_eq!(closing.reason.as_deref(), Some("revoked"));
        h.close().await;
    });
}

#[test]
fn sends_nothing_of_a_change_after_the_revocation_before_the_interval_notices() {
    run(async {
        let _flag = flag_on();
        let h = start(Some(60_000)).await;
        let mut alice = watching(&h.daemon, &h.tokens.alice).await;
        h.credentials.revoke(&h.ids.alice).await.unwrap();
        paused(&h, &h.runs.alice).await;
        // The frame's own check of the credential closes the connection.
        assert_eq!(closed(&mut alice).await, Some(4401));
        assert_eq!(invalidations(&alice), [Json::Null; 0]);
        h.close().await;
    });
}

/// Another daemon on the harness's engine, whose credentials are in a file.
struct Filed {
    daemon: DaemonHandle,
    credentials: Rc<CredentialStore>,
    dir: TempWorkspace,
}

impl Filed {
    async fn beside(h: &Harness, revalidate_ms: Option<u64>) -> Self {
        let dir = TempWorkspace::new();
        let credentials = Rc::new(CredentialStore::open(dir.join("credentials.json")).unwrap());
        let engine = EngineSource::new(h.orchestrator.clone());
        let sources = MethodSources {
            identity: Some(create_daemon_identity(WORKSPACE)),
            source: Some(engine.clone()),
            ..sources()
        };
        let auth = TokenAuthOptions {
            revalidate_ms,
            ..TokenAuthOptions::new(credentials.clone(), h.ownership.clone(), engine)
        };
        let options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        Filed {
            daemon: start_daemon(options).await.unwrap(),
            credentials,
            dir,
        }
    }

    async fn viewer(&self, principal: &str) -> Issued {
        let options = IssueOptions {
            principal: principal.to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap()
    }

    /// Another process takes `permission` away. The file is replaced whole, as the daemon writes it: one
    /// read half-written would refuse the credential instead.
    fn withdraw(&self, issued: &Issued, permission: &str) {
        let mut stored = parse(&self.dir.read("credentials.json")).unwrap();
        let mut records = stored["credentials"].as_array_mut().unwrap().iter_mut();
        let record = records.find(|record| record["id"] == json!(issued.credential.id));
        let held = record.unwrap()["permissions"].as_array_mut().unwrap();
        held.retain(|one| one != permission);
        let next = self.dir.write("credentials.json.tmp", &stringify(&stored));
        std::fs::rename(next, self.dir.join("credentials.json")).unwrap();
    }
}

fn grant_changed() -> Json {
    json!({ "collection": "session", "reason": "grant-changed" })
}

#[test]
fn a_narrowed_grant_ends_the_watch_with_one_session_frame_and_a_new_watch_runs_under_it() {
    run(async {
        let _flag = flag_on();
        let h = start(None).await;
        let filed = Filed::beside(&h, None).await;
        let narrowed = filed.viewer("narrowed").await;
        let mut client = watching(&filed.daemon, &narrowed.token).await;
        let seq = paused(&h, &h.runs.alice).await;
        told_of(&mut client, "overview").await;

        filed.withdraw(&narrowed, "runs.read");
        paused(&h, &h.runs.bob).await;
        told_of(&mut client, "session").await;
        let mut told = moved(&h.runs.alice, seq).to_vec();
        told.push(grant_changed());
        assert_eq!(sent(&mut client).await, told);

        // The connection is still good; the caller watches again, now without `runs.read`.
        let again = client.call(DASHBOARD_WATCH_METHOD, json!({})).await;
        assert_eq!(again["ok"], json!(true));
        let mut other = watching(&filed.daemon, &filed.viewer("other").await.token).await;
        scheduled(&h, &h.runs.bob, "later").await;
        assert_eq!(told_of(&mut other, "runs").await["runId"], json!(h.runs.bob));
        assert_eq!(sent(&mut client).await, told);
        filed.daemon.close().await.unwrap();
        h.close().await;
    });
}

#[test]
fn an_idle_watch_ends_on_the_revalidation_interval_when_its_grant_changes() {
    run(async {
        let _flag = flag_on();
        let h = start(None).await;
        let filed = Filed::beside(&h, Some(20)).await;
        let narrowed = filed.viewer("narrowed").await;
        let mut client = watching(&filed.daemon, &narrowed.token).await;
        filed.withdraw(&narrowed, "agents.read");
        told_of(&mut client, "session").await;
        assert_eq!(sent(&mut client).await, [grant_changed()]);
        filed.daemon.close().await.unwrap();
        h.close().await;
    });
}

// ---------------------------------------------------------------- how many may watch

#[test]
fn refuses_a_credentials_watch_past_its_limit_for_now_and_frees_a_place_on_close() {
    run(async {
        let _flag = flag_on();
        let h = start(None).await;
        let mut held = Vec::new();
        for _ in 0..DASHBOARD_WATCH_LIMITS.max_per_credential {
            held.push(watching(&h.daemon, &h.tokens.viewer).await);
        }
        let mut extra = Client::open_as(&h.daemon, &h.tokens.viewer).await;
        let refused = extra.call(DASHBOARD_WATCH_METHOD, json!({})).await;
        assert_eq!(refused["error"]["code"], json!("WATCH_LIMITED"));
        assert_eq!(
            refused["error"]["details"],
            json!({ "retryable": true, "limit": "credential" })
        );
        // Another credential is not affected.
        watching(&h.daemon, &h.tokens.owner).await;
        drop(held.pop());
        while extra.call(DASHBOARD_WATCH_METHOD, json!({})).await["ok"] != json!(true) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        h.close().await;
    });
}
