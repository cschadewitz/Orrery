//! `packages/daemon/test/link-proof-2011.test.ts`: the workspace proof on a running daemon. Who may
//! ask is `src/server/routes/tests.rs`; the store's side is orrery-auth's.

use std::rc::Rc;

use http::Method;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::link_proof::{
    LinkProofInput, LinkProofOutcome, ask_link_proof, link_proof, link_proof_key, link_proof_nonce,
};
use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_protocol::generated::remotes::{
    LINK_PROOF_CREDENTIAL_HEADER, LINK_PROOF_NONCE_HEADER, LINK_PROOF_PATH, LINK_PROOF_RESULT_SCHEMA,
};
use orrery_server::{DaemonHandle, DaemonOptions, start_daemon};
use pretty_assertions::{assert_eq, assert_ne};

use crate::support::{Answered, TokenAuth, fetch, get, hello, loopback, run, sources};

const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_WORKSPACE: &str = "33333333-3333-4333-8333-333333333333";

fn flag_on() -> OnlyFeatures {
    only_features(&["daemon-dashboard"])
}

async fn start(auth: DaemonAuthOptions, workspace_id: Option<&str>) -> Rc<DaemonHandle> {
    let options = DaemonOptions {
        workspace_id: workspace_id.map(str::to_owned),
        ..DaemonOptions::new(sources(), auth)
    };
    Rc::new(start_daemon(options).await.unwrap())
}

/// A dashboard credential, as a hub's enrollment has the member issue it.
struct Held {
    token: String,
    id: String,
    secret: String,
}

async fn issued(auth: &TokenAuth) -> Held {
    let token = auth.token("dashboard-hub", PresetName::Dashboard).await;
    let mut parts = token.split('.').skip(1).map(str::to_owned);
    let (id, secret) = (parts.next().unwrap(), parts.next().unwrap());
    Held { token, id, secret }
}

fn asking<'a>(id: &'a str, nonce: &'a str) -> Vec<(&'static str, &'a str)> {
    vec![(LINK_PROOF_CREDENTIAL_HEADER, id), (LINK_PROOF_NONCE_HEADER, nonce)]
}

async fn post(daemon: &DaemonHandle, path: &str, headers: &[(&str, &str)]) -> Answered {
    fetch(daemon, Method::POST, path, headers, "").await
}

async fn ask(daemon: &DaemonHandle, headers: &[(&str, &str)]) -> Answered {
    post(daemon, LINK_PROOF_PATH, headers).await
}

fn proof_of(answered: &Answered) -> String {
    assert_eq!(answered.status, 200);
    answered.json()["proof"].as_str().unwrap().to_owned()
}

/// The hub's side of the exchange, against the running daemon.
async fn proven(daemon: &DaemonHandle, token: &str, workspace_id: &str) -> LinkProofOutcome {
    let asked = |path: &'static str, headers: Vec<(&'static str, String)>| async move {
        // What leaves the holder: the public id and a nonce. Never the secret half.
        let secret = token.split('.').nth(2).unwrap();
        let names: Vec<_> = headers.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, [LINK_PROOF_CREDENTIAL_HEADER, LINK_PROOF_NONCE_HEADER]);
        assert!(headers.iter().all(|(_, value)| !value.contains(secret)));
        let headers: Vec<_> = headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
        let answered = post(daemon, path, &headers).await;
        Ok((answered.status.as_u16(), answered.json()))
    };
    ask_link_proof(asked, token, workspace_id).await.unwrap()
}

fn assert_refused(answered: &Answered, status: u16, code: &str) {
    let body = answered.json();
    assert_eq!(answered.status, status, "{body:?}");
    assert_eq!(body["kind"], json!("response"));
    assert_eq!(body["ok"], json!(false));
    assert_eq!(body["error"]["code"], json!(code));
}

fn not_found() -> Json {
    json!({ "kind": "response", "id": 0, "ok": false, "error": { "code": "PROTOCOL_METHOD", "message": "not found" } })
}

#[test]
fn answers_the_proof_for_a_credential_it_holds_to_a_request_that_carries_no_credential() {
    run(async {
        let _flag = flag_on();
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), Some(WORKSPACE)).await;
        let held = issued(&auth).await;
        let nonce = link_proof_nonce().unwrap();
        let answered = ask(&daemon, &asking(&held.id, &nonce)).await;
        let input = LinkProofInput {
            credential_id: &held.id,
            nonce: &nonce,
            workspace_id: WORKSPACE,
        };
        assert_eq!(proof_of(&answered), link_proof(&link_proof_key(&held.secret), input));
        // The holder's check: this workspace, and no other.
        assert_eq!(proven(&daemon, &held.token, WORKSPACE).await, LinkProofOutcome::Proven);
        assert_eq!(
            proven(&daemon, &held.token, OTHER_WORKSPACE).await,
            LinkProofOutcome::Mismatch
        );
        daemon.close().await.unwrap();
    });
}

#[test]
fn says_nothing_an_uncredentialed_caller_can_read() {
    run(async {
        let _flag = flag_on();
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), Some(WORKSPACE)).await;
        let held = issued(&auth).await;
        let nonce = link_proof_nonce().unwrap();
        let known = ask(&daemon, &asking(&held.id, &nonce)).await;
        let unheld = ask(&daemon, &asking("AAAAAAAAAAAA", &nonce)).await;
        for answered in [&known, &unheld] {
            assert_eq!(answered.status, 200);
            let body = answered.json();
            assert_eq!(body.as_object().unwrap().keys().collect::<Vec<_>>(), ["proof"]);
            assert!(LINK_PROOF_RESULT_SCHEMA.accepts(&body));
            let text = std::str::from_utf8(&answered.body).unwrap();
            assert!(!text.contains(WORKSPACE) && !text.contains(&held.secret));
        }
        // An id it does not hold is answered under a key of the daemon's own: no key a caller could
        // have checks it, and it is stable for one request as a held one's is.
        let again = ask(&daemon, &asking("AAAAAAAAAAAA", &nonce)).await;
        assert_eq!(again.json(), unheld.json());
        for guess in ["", &held.secret] {
            let input = LinkProofInput {
                credential_id: "AAAAAAAAAAAA",
                nonce: &nonce,
                workspace_id: WORKSPACE,
            };
            assert_ne!(proof_of(&unheld), link_proof(&link_proof_key(guess), input));
        }
        // Nothing was authorized, so nothing is in the audit log: the answer granted nothing.
        assert!(auth.audit.records.borrow().is_empty());
        daemon.close().await.unwrap();
    });
}

/// `hello` with this bearer token, and with headers of a proof beside it.
async fn call(daemon: &DaemonHandle, authorization: Option<&str>, more: &[(&str, &str)]) -> Answered {
    let mut headers = vec![("content-type", "application/json")];
    headers.extend(more);
    headers.extend(authorization.map(|value| ("authorization", value)));
    let body = orrery_js::json::stringify(&hello(1));
    fetch(daemon, Method::POST, "/rpc", &headers, &body).await
}

#[test]
fn still_proves_for_a_revoked_credential_which_rpc_then_refuses_like_any_other() {
    run(async {
        let _flag = flag_on();
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), Some(WORKSPACE)).await;
        let held = issued(&auth).await;
        assert!(auth.credentials.revoke(&held.id).await.unwrap());
        assert_eq!(proven(&daemon, &held.token, WORKSPACE).await, LinkProofOutcome::Proven);
        let rpc = call(&daemon, Some(&format!("Bearer {}", held.token)), &[]).await;
        assert_refused(&rpc, 401, "AUTH_INVALID");
        daemon.close().await.unwrap();
    });
}

#[test]
fn is_not_a_way_in_the_proof_is_no_credential_and_rpc_still_needs_one() {
    run(async {
        let _flag = flag_on();
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), Some(WORKSPACE)).await;
        let held = issued(&auth).await;
        let nonce = link_proof_nonce().unwrap();
        let headers = asking(&held.id, &nonce);
        let proof = proof_of(&ask(&daemon, &headers).await);
        assert_refused(&call(&daemon, None, &headers).await, 401, "AUTH_REQUIRED");
        for token in [proof.clone(), format!("orca1.{}.{proof}", held.id)] {
            let answered = call(&daemon, Some(&format!("Bearer {token}")), &headers).await;
            assert_refused(&answered, 401, "AUTH_INVALID");
        }
        daemon.close().await.unwrap();
    });
}

#[test]
fn reads_headers_only_and_refuses_a_request_without_a_well_formed_id_and_nonce() {
    run(async {
        let _flag = flag_on();
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), Some(WORKSPACE)).await;
        let held = issued(&auth).await;
        let nonce = link_proof_nonce().unwrap();
        let headers = asking(&held.id, &nonce);
        // A body is never parsed.
        let body = json!({ "credentialId": "BBBBBBBBBBBB", "nonce": "x", "workspaceId": OTHER_WORKSPACE });
        let body = orrery_js::json::stringify(&body);
        let with_body = fetch(&daemon, Method::POST, LINK_PROOF_PATH, &headers, &body).await;
        let input = LinkProofInput {
            credential_id: &held.id,
            nonce: &nonce,
            workspace_id: WORKSPACE,
        };
        assert_eq!(proof_of(&with_body), link_proof(&link_proof_key(&held.secret), input));
        let (long_id, padded) = (format!("{}x", held.id), format!("{nonce}="));
        let malformed: [&[(&str, &str)]; 7] = [
            &[],
            &headers[..1],
            &headers[1..],
            &asking("short", &nonce),
            &asking(&long_id, &nonce),
            &asking(&held.id, "too-short"),
            &asking(&held.id, &padded),
        ];
        for bad in malformed {
            let answered = ask(&daemon, bad).await;
            assert_refused(&answered, 400, "PROTOCOL_MESSAGE");
            assert_eq!(answered.json()["id"], json!(0));
        }
        // Only POST is the proof; any other method on the path is an unknown path.
        for method in [Method::GET, Method::PUT, Method::DELETE] {
            let answered = fetch(&daemon, method, LINK_PROOF_PATH, &headers, "").await;
            assert_eq!((answered.status.as_u16(), answered.json()), (404, not_found()));
        }
        daemon.close().await.unwrap();
    });
}

#[test]
fn passes_the_listeners_gate_first_and_then_refuses_a_browser_by_its_own_guard() {
    run(async {
        let _flag = flag_on();
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), Some(WORKSPACE)).await;
        let held = issued(&auth).await;
        let nonce = link_proof_nonce().unwrap();
        let headers = asking(&held.id, &nonce);
        let with = |name: &'static str, value: &'static str| {
            let mut headers = headers.clone();
            headers.push((name, value));
            headers
        };
        // The gate: a name that is not loopback (DNS rebinding), a relay the policy does not name,
        // and a credential in the URL.
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", daemon.port))
            .await
            .unwrap();
        let rebound = with("host", "member.example");
        let answered = crate::support::fetch_over(stream, Method::POST, LINK_PROOF_PATH, &rebound, "").await;
        assert_refused(&answered, 403, "AUTH_FORBIDDEN");
        let answered = ask(&daemon, &with("x-forwarded-for", "203.0.113.9")).await;
        assert_refused(&answered, 403, "AUTH_FORBIDDEN");
        let answered = post(&daemon, "/link/proof?token=x", &headers).await;
        assert_refused(&answered, 401, "AUTH_INVALID");
        // The route's own: no page asks this, whatever its origin, the daemon's own included.
        for origin in ["https://evil.example", &daemon.url, "null"] {
            let mut headers = headers.clone();
            headers.push(("origin", origin));
            assert_refused(&ask(&daemon, &headers).await, 403, "AUTH_FORBIDDEN");
        }
        let reasons: Vec<_> = {
            let records = auth.audit.records.borrow();
            records.iter().map(|record| record.reason.clone().unwrap()).collect()
        };
        assert_eq!(
            reasons,
            [
                "host-not-loopback",
                "forwarded-by-undeclared-proxy",
                "credential-in-url",
                "link-proof-origin",
                "link-proof-origin",
                "link-proof-origin",
            ]
        );
        daemon.close().await.unwrap();
    });
}

#[test]
fn leaves_health_and_every_other_path_as_they_were() {
    run(async {
        let _flag = flag_on();
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), Some(WORKSPACE)).await;
        let health = get(&daemon, "/health").await;
        assert_eq!((health.status.as_u16(), health.json()), (200, json!({ "ok": true })));
        for path in ["/link", "/link/", "/link/proof/", "/link/proof/x", "/link/prove"] {
            let answered = post(&daemon, path, &[]).await;
            assert_eq!(
                (answered.status.as_u16(), answered.json()),
                (404, not_found()),
                "{path}"
            );
        }
        daemon.close().await.unwrap();
    });
}

/// The path is what any unknown path is there: nothing says the route exists elsewhere.
async fn expect_not_found(daemon: &DaemonHandle, id: &str) {
    let unknown = post(daemon, "/no-such-path", &[]).await;
    assert_eq!((unknown.status.as_u16(), unknown.json()), (404, not_found()));
    let nonce = link_proof_nonce().unwrap();
    let mut browser = asking(id, &nonce);
    browser.push(("origin", "https://evil.example"));
    for headers in [asking(id, &nonce), browser, Vec::new()] {
        let answered = ask(daemon, &headers).await;
        assert_eq!((answered.status, &answered.body), (unknown.status, &unknown.body));
        // `date` is the clock, not the reply.
        let headers = |answered: &Answered| {
            let mut headers = answered.headers.clone();
            headers.remove("date");
            headers
        };
        assert_eq!(headers(&answered), headers(&unknown));
    }
    // And a holder that asks reads it as a daemon it cannot confirm.
    let token = format!("orca1.{id}.{}", "s".repeat(43));
    assert_eq!(
        proven(daemon, &token, WORKSPACE).await,
        LinkProofOutcome::Unanswered { status: 404 }
    );
}

#[test]
fn is_not_found_with_the_flag_off_as_on_a_release_from_before_the_proof() {
    run(async {
        let _flag = only_features(&[]);
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), Some(WORKSPACE)).await;
        expect_not_found(&daemon, &issued(&auth).await.id).await;
        assert!(auth.audit.records.borrow().is_empty());
        daemon.close().await.unwrap();
    });
}

#[test]
fn is_not_found_on_a_daemon_that_does_not_authenticate_by_credential_or_know_its_workspace() {
    run(async {
        let _flag = flag_on();
        let daemon = start(loopback(), Some(WORKSPACE)).await;
        expect_not_found(&daemon, "AAAAAAAAAAAA").await;
        daemon.close().await.unwrap();
        let auth = TokenAuth::new();
        let daemon = start(auth.options(), None).await;
        expect_not_found(&daemon, &issued(&auth).await.id).await;
        daemon.close().await.unwrap();
    });
}
