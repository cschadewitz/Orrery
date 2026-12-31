//! What a browser session and the owner's methods are on a running daemon: from
//! `packages/daemon/test/dashboard-sessions-2006.test.ts`, dashboard-session-management-2017.test.ts and
//! dashboard-signin-2018.test.ts. The rules of the sessions, of sign-in and of the browser's list are
//! tested in orrery-dashboard; here are a restart, a real store and what `hello` lists.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use http::Method;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::operations::OPERATIONS;
use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_dashboard::dashboard::methods::is_dashboard_method;
use orrery_dashboard::dashboard::options::DashboardListener::Main;
use orrery_js::json::stringify;
use orrery_model::features::only_features;
use orrery_protocol::{
    DASHBOARD_EVENTS_PATH, DASHBOARD_FLEET_METHOD, DASHBOARD_METHODS, DASHBOARD_RUN_METHOD,
    DASHBOARD_SESSIONS_LIST_METHOD, DASHBOARD_SESSIONS_REVOKE_METHOD, DASHBOARD_SIGNIN_APPROVE_METHOD,
    DASHBOARD_SIGNIN_DENY_METHOD, DASHBOARD_SIGNIN_PATH, DASHBOARD_SIGNIN_PENDING_METHOD, DASHBOARD_SIGNIN_WAIT_PATH,
    DASHBOARD_STATUS_METHOD, PROTOCOL_VERSION,
};
use orrery_run::orchestrator::OrchestratorControl as _;
use orrery_server::{DaemonHandle, DaemonOptions, start_daemon};
use orrery_store::file_stores;
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use super::fleet_fixture::daemon_for;
use crate::dashboard::{Browser, RPC, SESSION, WORKSPACE, dashboard_on, flag_on, with_dashboard};
use crate::harness::{harness_over, harness_with, rpc};
use crate::support::{TokenAuth, run, sources};

// ---------------------------------------------------------------- #2006: sessions

#[test]
fn every_session_ends_when_the_daemon_restarts() {
    run(async {
        let _flag = flag_on();
        let auth = TokenAuth::new();
        let start = async || {
            let options = DaemonOptions {
                dashboard: Some(dashboard_on(&[Main])),
                ..DaemonOptions::new(sources(), auth.options())
            };
            Rc::new(start_daemon(options).await.unwrap())
        };
        let token = auth.token("restarted", PresetName::Viewer).await;
        let first = start().await;
        let before = Browser::signed_in(&first, &token).await;
        assert_eq!(before.send(Method::GET, SESSION, "").await.status, 200);
        first.close().await.unwrap();

        // The same credentials, and the cookie of before.
        let second = start().await;
        let mut after = Browser::new(&second);
        after.cookie = before.cookie;
        let refused = after.send(Method::GET, SESSION, "").await;
        let code = &refused.json()["error"]["code"];
        assert_eq!((refused.status.as_u16(), code), (401, &json!("AUTH_INVALID")));
    });
}

/// With the paths of dashboard-events-2007.test.ts and dashboard-signin-2018.test.ts.
#[test]
fn with_the_flag_off_every_dashboard_path_answers_the_ordinary_404_to_every_method() {
    run(async {
        let _flag = only_features(&[]);
        let h = with_dashboard().await;
        let browser = Browser::new(&h.daemon);
        let credential = stringify(&json!({ "credential": h.tokens.viewer }));
        let unknown = browser.send(Method::GET, "/no-such-path", "").await;
        assert_eq!(unknown.status, 404);
        for path in [
            "/dashboard",
            "/dashboard/",
            SESSION,
            RPC,
            DASHBOARD_EVENTS_PATH,
            DASHBOARD_SIGNIN_PATH,
            DASHBOARD_SIGNIN_WAIT_PATH,
        ] {
            for method in [Method::GET, Method::POST, Method::DELETE] {
                let answer = browser.send(method.clone(), path, &credential).await;
                let same = (answer.status, &answer.body) == (unknown.status, &unknown.body);
                assert!(same, "{method} {path}: {} {:?}", answer.status, answer.body);
                assert!(!answer.headers.contains_key("set-cookie"), "{method} {path}");
            }
        }
        h.close().await;
    });
}

/// Every file under `dir` and what it holds.
fn files_of(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_of(&path));
        } else {
            let held = std::fs::read(&path).unwrap();
            found.insert(path, held);
        }
    }
    found
}

/// With the stack that the daemon's own thread has. A run that starts over files does not always fit in
/// the 2 MB of a test's thread in a debug build.
fn run_as_deep_as_a_daemon(test: impl AsyncFnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(16 << 20);
    let ended = thread.spawn(move || run(test())).unwrap().join();
    ended.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

/// With "nothing moved" of dashboard-security-2016.test.ts. What each refusal is audited as is in
/// orrery-dashboard's `routes_test.rs`.
#[test]
fn an_owners_session_runs_nothing_outside_the_browsers_list_and_changes_no_store_file() {
    run_as_deep_as_a_daemon(async || {
        let _flag = flag_on();
        let store = TempWorkspace::new();
        let dir = store.path().to_str().unwrap();
        let h = harness_over(
            |clock| file_stores(dir, Some(clock), None).unwrap(),
            |_, options| {
                options.sources.identity = Some(create_daemon_identity(WORKSPACE));
                options.dashboard = Some(dashboard_on(&[Main]));
            },
        )
        .await;
        let before = files_of(store.path());
        assert!(!before.is_empty());

        let outside: Vec<&str> = OPERATIONS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| !is_dashboard_method(name))
            .collect();
        assert!(outside.len() > 50);
        let browser = Browser::signed_in(&h.daemon, &h.tokens.owner).await;
        let error = json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" });
        let refused = json!({ "kind": "response", "id": 9, "ok": false, "error": error });
        for method in outside {
            let params = json!({ "runId": h.runs.alice, "workflowId": "gated" });
            assert_eq!(browser.rpc(method, params).await, refused, "{method}");
        }

        assert_eq!(files_of(store.path()), before);
        // Nothing moved in the engine either: both parked runs still wait on their gates.
        for (run_id, gate) in [(&h.runs.alice, &h.gates.alice), (&h.runs.bob, &h.gates.bob)] {
            let waiting = h.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
            let waiting: Vec<_> = waiting.iter().map(|input| &input.id).collect();
            assert_eq!(waiting, [gate]);
        }
        h.close().await;
    });
}

#[test]
fn a_session_reads_everything_on_the_browsers_list_as_its_principal() {
    run(async {
        let _flag = flag_on();
        let h = with_dashboard().await;
        let browser = Browser::signed_in(&h.daemon, &h.tokens.viewer).await;
        // Only a hub answers the fleet, and this daemon reads no members.
        for method in DASHBOARD_METHODS.iter().filter(|name| **name != DASHBOARD_FLEET_METHOD) {
            let params = if *method == DASHBOARD_RUN_METHOD {
                json!({ "runId": h.runs.alice })
            } else {
                json!({})
            };
            let answer = browser.rpc(method, params).await;
            assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
            let packet = &answer["result"];
            assert_eq!(packet["kind"], method.strip_prefix("dashboard.").unwrap());
            assert_eq!(packet["context"]["principalId"], "viewer", "{method}");
        }
        h.close().await;
    });
}

// ---------------------------------------------------------------- #2017 and #2018: the owner's methods

/// What a daemon has whether it writes or not, and what only one that writes has.
const READS: [&str; 2] = [DASHBOARD_STATUS_METHOD, DASHBOARD_SESSIONS_LIST_METHOD];
const WRITES: [&str; 4] = [
    DASHBOARD_SESSIONS_REVOKE_METHOD,
    DASHBOARD_SIGNIN_PENDING_METHOD,
    DASHBOARD_SIGNIN_APPROVE_METHOD,
    DASHBOARD_SIGNIN_DENY_METHOD,
];

/// Params each method takes.
fn params_for(method: &str) -> Json {
    match method {
        DASHBOARD_SESSIONS_REVOKE_METHOD => json!({ "id": "ds_AAAAAAAAAAAAAAAA" }),
        DASHBOARD_SIGNIN_APPROVE_METHOD | DASHBOARD_SIGNIN_DENY_METHOD => json!({ "code": "ABCD-EFGH" }),
        _ => json!({}),
    }
}

/// Which of the owner's methods `hello` lists. Each that it lists is answered, and no other is.
async fn listed(daemon: &DaemonHandle, owner: &str) -> Vec<&'static str> {
    let hello = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
    let hello = rpc(daemon, Some(owner), "hello", hello).await.json();
    let methods = hello["result"]["methods"].as_array().unwrap();
    let mut found = Vec::new();
    for method in READS.into_iter().chain(WRITES) {
        let answer = rpc(daemon, Some(owner), method, params_for(method)).await.json();
        let listed = methods.contains(&json!(method));
        assert_eq!(answer["ok"], json!(listed), "{method}: {answer}");
        if listed {
            found.push(method);
        }
    }
    found
}

#[test]
fn hello_lists_the_owners_methods_and_a_client_is_refused_each() {
    run(async {
        let _flag = flag_on();
        let h = with_dashboard().await;
        assert_eq!(listed(&h.daemon, &h.tokens.owner).await, [&READS[..], &WRITES].concat());
        for token in [&h.tokens.viewer, &h.tokens.alice] {
            for method in READS.into_iter().chain(WRITES) {
                let answer = h.rpc(token, method, params_for(method)).await;
                assert_eq!(answer["error"]["code"], "AUTH_FORBIDDEN", "{method}: {answer}");
            }
        }
        h.close().await;
    });
}

#[test]
fn the_owners_methods_are_there_without_a_listener_and_not_with_the_flag_off() {
    run(async {
        let off = only_features(&[]);
        let h = with_dashboard().await;
        assert_eq!(listed(&h.daemon, &h.tokens.owner).await, [""; 0]);
        h.close().await;
        drop(off);

        let _flag = flag_on();
        let h = harness_with(|_, _| {}).await;
        assert_eq!(listed(&h.daemon, &h.tokens.owner).await, [&READS[..], &WRITES].concat());
        let status = h.result(&h.tokens.owner, DASHBOARD_STATUS_METHOD, json!({})).await;
        assert_eq!((&status["served"], &status["listeners"]), (&json!(false), &json!([])));
        h.close().await;
    });
}

#[test]
fn a_read_only_daemon_lists_no_method_that_writes_and_has_no_route_to_ask_by() {
    run(async {
        let _flag = flag_on();
        let read_only = daemon_for(WORKSPACE, 0, |options| {
            options.dashboard = Some(dashboard_on(&[Main]));
        })
        .await;
        let owner = IssueOptions {
            principal: "owner".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        let owner = read_only.credentials.issue(owner).await.unwrap().token;
        assert_eq!(listed(&read_only.daemon, &owner).await, READS);
        let browser = Browser::new(&read_only.daemon);
        for path in [DASHBOARD_SIGNIN_PATH, DASHBOARD_SIGNIN_WAIT_PATH] {
            assert_eq!(browser.send(Method::POST, path, "{}").await.status, 404, "{path}");
        }
        read_only.daemon.close().await.unwrap();
    });
}
