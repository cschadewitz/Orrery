//! `packages/daemon/test/session-tokens-1855.test.ts` and `session-token-boundary-1855.test.ts`: the
//! endpoint and what is refused there, with a toolset that only notes its calls. The token store's
//! tests are orrery-auth's.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use http::Method;
use indexmap::IndexMap;
use orrery_auth::audit::{AuditEvent, AuditOutcome, MemoryAuditSink};
use orrery_auth::principal::PresetName;
use orrery_auth::session_tokens::{
    SessionSubject, SessionTokenClaims, SessionTokenIssue, SessionTokenOptions, SessionTokenRequest,
    SessionTokenRevocation, SessionTokenStore, SessionToolset, SessionToolsets, SubjectRevocation,
};
use orrery_auth::transport::{IncomingRequest, TokenAuthOptions};
use orrery_auth::{DaemonAuthOptions, SubscriptionSource};
use orrery_base::{AbortSignal, FakeClock, Json, OrreryError, Promise, Resolver, Result, json};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::generated::peers::PEERS_TOOL_CALL_METHOD;
use orrery_protocol::generated::session_tools::{
    SESSION_RPC_PATH, SESSION_TOOLS_LIST_METHOD, SessionToolCallParams, SessionToolCallResult, SessionToolDefinition,
};
use orrery_protocol::session_tools::SessionToolsetName;
use orrery_server::session_rpc::{SessionRoute, SessionRpcAnswer, session_rpc, session_rpc_refusal};
use orrery_server::{DaemonHandle, DaemonOptions, SessionRpcOptions, start_daemon};
use pretty_assertions::assert_eq;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

use crate::support::{Answered, Feed, TokenAuth, fetch, request, run, sources};

const ALICE: &str = "ppt_0000000000000000000000000A";
const BOB: &str = "ppt_0000000000000000000000000B";
/// 2026-12-10T00:00:00Z.
const NOW: i64 = 1_796_860_800_000;

/// Notes which subject each call ran as.
#[derive(Default)]
struct Noted(RefCell<Vec<(String, String, i64)>>);

#[async_trait(?Send)]
impl SessionToolset for Noted {
    async fn list(&self, _claims: &SessionTokenClaims, _signal: &AbortSignal) -> Result<Vec<SessionToolDefinition>> {
        Ok(vec![SessionToolDefinition {
            name: "inbox_read".to_owned(),
            description: "Read the inbox.".to_owned(),
            input_schema: IndexMap::new(),
        }])
    }

    async fn call(
        &self,
        claims: &SessionTokenClaims,
        params: SessionToolCallParams,
        _signal: &AbortSignal,
        _live: Rc<dyn Fn() -> bool>,
    ) -> Result<SessionToolCallResult> {
        let subject = &claims.subject;
        self.0
            .borrow_mut()
            .push((params.tool.clone(), subject.id.clone(), subject.generation));
        Ok(SessionToolCallResult {
            text: stringify(&json!({ "ok": params.tool })),
            is_error: false,
        })
    }
}

fn serving(toolset: Rc<dyn SessionToolset>) -> SessionToolsets {
    SessionToolsets::from([(SessionToolsetName::Peers, toolset)])
}

fn issue(tokens: &SessionTokenStore, participant: &str, generation: i64) -> SessionTokenIssue {
    tokens
        .issue(SessionTokenRequest {
            toolset: SessionToolsetName::Peers,
            subject: SessionSubject {
                kind: "peer-participant".to_owned(),
                id: participant.to_owned(),
                generation,
                attributes: None,
            },
            pending: generation == 0,
        })
        .unwrap()
}

fn call_params(tool: &str) -> Json {
    json!({ "tool": tool, "callId": "c", "arguments": {} })
}

/// Why each session request was refused, or how it ended.
fn reasons(audit: &MemoryAuditSink) -> Vec<(AuditOutcome, Option<String>)> {
    let records = audit.records.borrow();
    records
        .iter()
        .filter(|record| record.event == AuditEvent::SessionTool)
        .map(|record| (record.outcome, record.reason.clone()))
        .collect()
}

fn denied(reason: &str) -> (AuditOutcome, Option<String>) {
    (AuditOutcome::Denied, Some(reason.to_owned()))
}

/// The status, and the error's code when there is one.
fn answer(answer: &SessionRpcAnswer) -> (u16, Option<String>) {
    let body = to_value(&answer.body);
    let code = body["error"]["code"].as_str().map(str::to_owned);
    (answer.status, code)
}

fn invalid() -> (u16, Option<String>) {
    (401, Some("AUTH_INVALID".to_owned()))
}

// ------------------------------------------------- a loopback peer on the TCP listener only

#[test]
fn takes_loopback_and_refuses_any_other_peer_the_ingress_a_browser_and_a_query_the_same_way() {
    let refusal = |peer: Option<&str>, url: &str, headers: &[(&str, &str)], route: SessionRoute| {
        let head = IncomingRequest::new("POST", url, headers.iter().copied(), peer.map(str::to_owned));
        session_rpc_refusal(&head, route).map(|answer| (answer.status, stringify(&to_value(&answer.body))))
    };
    let direct = SessionRoute::default();
    for loopback in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        assert_eq!(refusal(Some(loopback), SESSION_RPC_PATH, &[], direct), None);
    }
    let mut refusals = vec![
        refusal(Some("192.0.2.10"), SESSION_RPC_PATH, &[], direct),
        refusal(Some("100.64.0.7"), SESSION_RPC_PATH, &[], direct),
        refusal(Some("fe80::1"), SESSION_RPC_PATH, &[], direct),
        refusal(None, SESSION_RPC_PATH, &[], direct),
        // Loopback, but through `tailscale serve`: the real asker is elsewhere.
        refusal(
            Some("127.0.0.1"),
            SESSION_RPC_PATH,
            &[],
            SessionRoute {
                via_ingress: true,
                ..direct
            },
        ),
        refusal(
            Some("127.0.0.1"),
            SESSION_RPC_PATH,
            &[("origin", "http://127.0.0.1:1")],
            direct,
        ),
        refusal(Some("127.0.0.1"), "/session-rpc?token=x", &[], direct),
        // Loopback, but the peer is a reverse proxy the daemon trusts: it relays from elsewhere.
        refusal(
            Some("127.0.0.1"),
            SESSION_RPC_PATH,
            &[],
            SessionRoute {
                via_trusted_proxy: true,
                ..direct
            },
        ),
    ];
    // Loopback, but something relayed it there.
    for header in [
        "x-forwarded-for",
        "forwarded",
        "via",
        "x-real-ip",
        "cf-connecting-ip",
        "tailscale-user-login",
    ] {
        refusals.push(refusal(
            Some("127.0.0.1"),
            SESSION_RPC_PATH,
            &[(header, "192.0.2.10")],
            direct,
        ));
    }
    let (status, body) = refusals[0].clone().unwrap();
    assert_eq!(status, 401);
    assert!(body.contains(r#""code":"AUTH_INVALID""#));
    for refused in refusals {
        assert_eq!(refused, Some((401, body.clone())));
    }
}

#[test]
fn binds_every_call_to_the_tokens_own_participant_and_splices_verify_as_neither() {
    run(async {
        let tokens = Rc::new(SessionTokenStore::default());
        let noted = Rc::<Noted>::default();
        let options = SessionRpcOptions {
            tokens: tokens.clone(),
            toolsets: serving(noted.clone()),
            audit: None,
        };
        let (a, b) = (issue(&tokens, ALICE, 1), issue(&tokens, BOB, 3));
        let call = async |secret: &str| {
            let body = stringify(&request(1, PEERS_TOOL_CALL_METHOD, call_params("inbox_read")));
            session_rpc(Some(secret), &body, &options, &AbortSignal::never()).await
        };
        assert_eq!(answer(&call(&a.secret).await), (200, None));
        assert_eq!(answer(&call(&b.secret).await), (200, None));
        let read = "inbox_read".to_owned();
        assert_eq!(
            *noted.0.borrow(),
            [(read.clone(), ALICE.to_owned(), 1), (read, BOB.to_owned(), 3)]
        );
        // Splicing one token's id with another's secret, or swapping the ids, verifies as neither.
        let half = |secret: &str, index| secret.split('.').nth(index).unwrap().to_owned();
        for (id, hidden) in [(&a, &b), (&b, &a)] {
            let spliced = format!("orsess1.{}.{}", half(&id.secret, 1), half(&hidden.secret, 2));
            assert_eq!(answer(&call(&spliced).await), invalid());
        }
        // One participant's close ends its own tokens only.
        tokens.revoke_subject(SubjectRevocation {
            kind: "peer-participant",
            id: ALICE,
            below: None,
            reason: SessionTokenRevocation::SubjectEnded,
        });
        assert_eq!(answer(&call(&a.secret).await), invalid());
        assert_eq!(answer(&call(&b.secret).await), (200, None));
        assert_eq!(noted.0.borrow().len(), 3);
    });
}

// ---------------------------------------------------------------- on a daemon

struct Fixture {
    daemon: DaemonHandle,
    tokens: Rc<SessionTokenStore>,
    noted: Rc<Noted>,
    auth: TokenAuth,
}

async fn start(trusted_proxies: &[&str]) -> Fixture {
    let auth = TokenAuth::new();
    let tokens = Rc::new(SessionTokenStore::default());
    let noted = Rc::<Noted>::default();
    let DaemonAuthOptions::Token(token) = auth.options() else {
        unreachable!("the fixture authenticates by token");
    };
    let policy = DaemonAuthOptions::Token(TokenAuthOptions {
        trusted_proxies: trusted_proxies.iter().map(|proxy| (*proxy).to_owned()).collect(),
        ..token
    });
    let mut sources = sources();
    sources.source = Some(Feed::new() as Rc<dyn SubscriptionSource>);
    let options = DaemonOptions {
        session_tools: Some(SessionRpcOptions {
            tokens: tokens.clone(),
            toolsets: serving(noted.clone()),
            audit: Some(auth.audit.clone()),
        }),
        ..DaemonOptions::new(sources, policy)
    };
    Fixture {
        daemon: start_daemon(options).await.unwrap(),
        tokens,
        noted,
        auth,
    }
}

impl Fixture {
    async fn post(&self, path: &str, token: &str, method: &str, params: Json, more: &[(&str, &str)]) -> Answered {
        let bearer = format!("Bearer {token}");
        let mut headers = vec![("content-type", "application/json"), ("authorization", bearer.as_str())];
        headers.extend(more);
        let body = stringify(&request(7, method, params));
        fetch(&self.daemon, Method::POST, path, &headers, &body).await
    }

    fn assert_no_record_of(&self, secret: &str) {
        let records = self.auth.audit.records.borrow();
        assert!(
            records
                .iter()
                .all(|record| !stringify(&to_value(record)).contains(secret))
        );
    }
}

fn refused(answered: &Answered) -> (u16, Option<String>) {
    let code = answered.json()["error"]["code"].as_str().map(str::to_owned);
    (answered.status.as_u16(), code)
}

#[test]
fn lists_the_tools_and_calls_them_as_the_tokens_participant() {
    run(async {
        let f = start(&[]).await;
        let secret = issue(&f.tokens, ALICE, 2).secret;
        let list = f
            .post(SESSION_RPC_PATH, &secret, SESSION_TOOLS_LIST_METHOD, json!({}), &[])
            .await;
        assert_eq!(list.status, 200);
        assert_eq!(list.json()["id"], json!(7));
        assert_eq!(list.json()["result"]["tools"][0]["name"], json!("inbox_read"));
        let params = call_params("inbox_read");
        let call = f
            .post(SESSION_RPC_PATH, &secret, PEERS_TOOL_CALL_METHOD, params, &[])
            .await;
        assert_eq!(
            call.json()["result"],
            json!({ "text": r#"{"ok":"inbox_read"}"#, "isError": false })
        );
        assert_eq!(*f.noted.0.borrow(), [("inbox_read".to_owned(), ALICE.to_owned(), 2)]);
        assert_eq!(reasons(&f.auth.audit), [(AuditOutcome::Succeeded, None)]);
        f.daemon.close().await.unwrap();
    });
}

#[test]
fn refuses_the_token_everywhere_else_and_anything_but_a_live_session_token_here_the_same_way() {
    run(async {
        let f = start(&[]).await;
        let SessionTokenIssue { claims, secret } = issue(&f.tokens, ALICE, 2);
        let owner = f.auth.token("owner", PresetName::Owner).await;
        // Not on /rpc.
        assert_eq!(f.post("/rpc", &secret, "hello", json!({}), &[]).await.status, 401);
        // Not for another method.
        let other = f.post(SESSION_RPC_PATH, &secret, "runs.list", json!({}), &[]).await;
        assert_eq!(refused(&other), invalid());
        // A principal credential is not a session token.
        let list = async |token: &str, more: &[(&str, &str)]| {
            f.post(SESSION_RPC_PATH, token, SESSION_TOOLS_LIST_METHOD, json!({}), more)
                .await
        };
        assert_eq!(refused(&list(&owner, &[]).await), invalid());
        // Not from a browser.
        let browser = [("origin", "http://localhost:1")];
        assert_eq!(refused(&list(&secret, &browser).await), invalid());
        // Revoked: gone.
        f.tokens.revoke(&claims.token_id, SessionTokenRevocation::SubjectEnded);
        assert_eq!(refused(&list(&secret, &[]).await), invalid());
        assert_eq!(
            reasons(&f.auth.audit),
            [
                denied("method-outside-toolset"),
                denied("not-a-session-token"),
                denied("token-invalid")
            ]
        );
        f.assert_no_record_of(&secret);
        f.daemon.close().await.unwrap();
    });
}

#[test]
fn a_leaked_token_is_refused_on_the_socket_by_bearer_and_by_subprotocol_as_an_unknown_credential() {
    run(async {
        let f = start(&[]).await;
        let secret = issue(&f.tokens, ALICE, 2).secret;
        let rpc = f.post("/rpc", &secret, "runs.list", json!({}), &[]).await;
        assert_eq!(rpc.status, 401);
        let bearer = format!("Bearer {secret}");
        let subprotocols = format!("orrery.v1, orrery.bearer.{secret}");
        let by_header = [
            ("sec-websocket-protocol", "orrery.v1"),
            ("authorization", bearer.as_str()),
        ];
        let by_subprotocol = [("sec-websocket-protocol", subprotocols.as_str())];
        for headers in [&by_header[..], &by_subprotocol[..]] {
            let mut upgrade = f.daemon.socket_url.clone().unwrap().into_client_request().unwrap();
            for (name, value) in headers {
                let name = http::HeaderName::from_bytes(name.as_bytes()).unwrap();
                upgrade.headers_mut().insert(name, value.parse().unwrap());
            }
            let stream = tokio::net::TcpStream::connect(("127.0.0.1", f.daemon.port))
                .await
                .unwrap();
            match tokio_tungstenite::client_async(upgrade, stream).await {
                Err(tokio_tungstenite::tungstenite::Error::Http(response)) => assert_eq!(response.status(), 401),
                other => panic!("the socket opened: {other:?}"),
            }
        }
        // The same token is still good where it belongs: the refusals above took nothing from it.
        let listed = f
            .post(SESSION_RPC_PATH, &secret, SESSION_TOOLS_LIST_METHOD, json!({}), &[])
            .await;
        assert_eq!(listed.status, 200);
        f.assert_no_record_of(&secret);
        f.daemon.close().await.unwrap();
    });
}

/// Fail-closed, and documented as such: a direct local shim request from the proxy's loopback
/// address carries nothing that tells it from a relayed one, so it is refused too. This request is
/// exactly that (no relay headers, straight from 127.0.0.1), and it must stay refused.
#[test]
fn a_daemon_behind_a_trusted_proxy_refuses_the_proxys_loopback_address_even_a_direct_request() {
    run(async {
        let f = start(&["127.0.0.1"]).await;
        let secret = issue(&f.tokens, ALICE, 2).secret;
        let params = call_params("inbox_read");
        let answered = f
            .post(SESSION_RPC_PATH, &secret, PEERS_TOOL_CALL_METHOD, params, &[])
            .await;
        assert_eq!(answered.status, 401);
        assert!(f.noted.0.borrow().is_empty());
        f.daemon.close().await.unwrap();
    });
}

#[test]
fn a_provisional_token_lists_its_tools_and_nothing_else_which_the_session_takes_as_readiness() {
    run(async {
        let tokens = Rc::new(SessionTokenStore::default());
        let audit = Rc::new(MemoryAuditSink::default());
        let noted = Rc::<Noted>::default();
        let options = SessionRpcOptions {
            tokens: tokens.clone(),
            toolsets: serving(noted.clone()),
            audit: Some(audit.clone()),
        };
        let SessionTokenIssue { claims, secret } = issue(&tokens, ALICE, 0);
        let ask = async |method: &str, params: Json| {
            let body = stringify(&request(1, method, params));
            session_rpc(Some(&secret), &body, &options, &AbortSignal::never()).await
        };
        let served = tokens.when_served(&claims.token_id, std::time::Duration::from_secs(1));
        // A call before the open bound it: refused as an unknown token, and the handler never runs.
        let early = ask(PEERS_TOOL_CALL_METHOD, call_params("inbox_read")).await;
        assert_eq!(answer(&early), invalid());
        assert!(noted.0.borrow().is_empty());
        // A listing made with the token: allowed, and the readiness the session waits for.
        assert_eq!(answer(&ask(SESSION_TOOLS_LIST_METHOD, json!({})).await), (200, None));
        assert!(served.await);
        assert!(tokens.bind(&claims.token_id, 2).unwrap().is_some());
        let call = ask(PEERS_TOOL_CALL_METHOD, call_params("inbox_read")).await;
        assert_eq!(answer(&call), (200, None));
        assert_eq!(noted.0.borrow()[0].2, 2);
        assert_eq!(
            reasons(&audit),
            [denied("token-not-bound"), (AuditOutcome::Succeeded, None)]
        );
    });
}

// ------------------------------------------------- a call in flight when its authority ends

const SECRET_RESULT: &str = "message body only the live session may read";

/// A toolset whose call waits until the test answers it.
struct Waiting {
    started: Resolver<AbortSignal>,
    answer: Promise<Result<SessionToolCallResult>>,
}

#[async_trait(?Send)]
impl SessionToolset for Waiting {
    async fn list(&self, _claims: &SessionTokenClaims, _signal: &AbortSignal) -> Result<Vec<SessionToolDefinition>> {
        Ok(Vec::new())
    }

    async fn call(
        &self,
        _claims: &SessionTokenClaims,
        _params: SessionToolCallParams,
        signal: &AbortSignal,
        _live: Rc<dyn Fn() -> bool>,
    ) -> Result<SessionToolCallResult> {
        self.started.resolve(signal.clone());
        self.answer.clone().await
    }
}

struct InFlight {
    clock: Rc<FakeClock>,
    tokens: Rc<SessionTokenStore>,
    audit: Rc<MemoryAuditSink>,
    claims: SessionTokenClaims,
    /// The call's own signal, once the toolset has it.
    signal: AbortSignal,
    resolve: Resolver<Result<SessionToolCallResult>>,
    answered: Promise<Rc<SessionRpcAnswer>>,
}

async fn in_flight() -> InFlight {
    let clock = Rc::new(FakeClock::at(NOW));
    let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions {
        clock: clock.clone(),
        ttl_ms: 60_000,
        ..SessionTokenOptions::default()
    }));
    let audit = Rc::new(MemoryAuditSink::default());
    let (started, starting) = {
        let (promise, resolver) = Promise::with_resolver();
        (resolver, promise)
    };
    let (answer, resolve) = Promise::with_resolver();
    let options = SessionRpcOptions {
        tokens: tokens.clone(),
        toolsets: serving(Rc::new(Waiting { started, answer })),
        audit: Some(audit.clone()),
    };
    let SessionTokenIssue { claims, secret } = issue(&tokens, ALICE, 2);
    let answered = Promise::spawn(async move {
        let body = stringify(&request(9, PEERS_TOOL_CALL_METHOD, call_params("inbox_read")));
        Rc::new(session_rpc(Some(&secret), &body, &options, &AbortSignal::never()).await)
    });
    InFlight {
        clock,
        tokens,
        audit,
        claims,
        signal: starting.await,
        resolve,
        answered,
    }
}

fn result(text: &str) -> Result<SessionToolCallResult> {
    Ok(SessionToolCallResult {
        text: text.to_owned(),
        is_error: false,
    })
}

fn assert_withheld(answer: &SessionRpcAnswer) {
    let body = to_value(&answer.body);
    assert_eq!(answer.status, 401);
    assert_eq!(body["id"], json!(9));
    assert_eq!(body["ok"], json!(false));
    assert_eq!(body["error"]["code"], json!("AUTH_INVALID"));
    assert!(!stringify(&body).contains(SECRET_RESULT));
}

#[test]
fn withholds_the_result_of_a_read_when_the_generation_advances_while_it_is_pending() {
    run(async {
        let t = in_flight().await;
        assert!(!t.signal.aborted());
        // The resumed step registers again: its older tokens are revoked, and the call's fence aborts.
        t.tokens.revoke_subject(SubjectRevocation {
            kind: "peer-participant",
            id: ALICE,
            below: Some(3),
            reason: SessionTokenRevocation::GenerationAdvanced,
        });
        assert!(t.signal.aborted());
        t.resolve.resolve(result(SECRET_RESULT));
        assert_withheld(&*t.answered.await);
        assert_eq!(reasons(&t.audit), [denied("revoked-in-flight")]);
    });
}

#[test]
fn withholds_a_result_or_an_error_when_the_token_is_closed_or_expires_mid_call() {
    run(async {
        // Closed: every token of the participant ends.
        let closed = in_flight().await;
        closed.tokens.revoke_subject(SubjectRevocation {
            kind: "peer-participant",
            id: ALICE,
            below: None,
            reason: SessionTokenRevocation::SubjectEnded,
        });
        closed.resolve.resolve(Err(OrreryError::plain(SECRET_RESULT)));
        assert_withheld(&*closed.answered.await);

        // Expired while the call ran (nothing renewed it): no abort, but the answer is still withheld.
        let expired = in_flight().await;
        expired.clock.advance(60_000);
        assert!(!expired.signal.aborted());
        expired.resolve.resolve(result(SECRET_RESULT));
        assert_withheld(&*expired.answered.await);

        // Still live at the end: released as usual, and the fence is gone.
        let live = in_flight().await;
        live.resolve.resolve(result("ok"));
        let answered = live.answered.await;
        assert_eq!(to_value(&answered.body)["result"]["text"], json!("ok"));
        assert!(live.tokens.is_live(&live.claims));
    });
}
