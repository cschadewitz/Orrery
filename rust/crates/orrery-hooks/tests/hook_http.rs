//! `hook-runner-http-1942.test.ts`: the `http` hook runner (#1942) against local sinks. The signature
//! verifies; a redirect, a URL the allow-list does not take, an oversized answer and a TLS failure are
//! failures (TLS never falls back to plain http); a header secret is put to the use check, sent, and
//! kept out of the result; a gate's answer is read only from a 200 decision body or a 204.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{AbortController, AbortReason, ErrorCode, OrreryError, Result, json};
use orrery_core::features::only_features;
use orrery_hooks::hook_runner::{
    HookCommandOutcome as Outcome, HookHttpFailure as Failure, HookHttpOptions, HookHttpRequest, HookHttpResult,
    HookHttpSent as Sent, hook_http_signature, run_hook_http,
};
use orrery_model::HookEventName as Event;
use orrery_model::hooks::{EnvValue, HookDecisionValue as Decision, serialize_hook_envelope};
use orrery_testkit::local;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

mod sink;

use sink::{CANARY, SIGNING, Sink, answer, secret, secrets};

const DELIVERY: &str = "hd_01JF8ZC003D3E4F5G6H7J8K9MN";

/// The contract's golden envelope for `event`, as this hook's delivery.
fn envelope(event: Event, delivery: &str) -> Vec<u8> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/core/test/fixtures/hooks");
    let text = fs::read_to_string(fixtures.join(format!("{event}.json"))).unwrap();
    let mut envelope = orrery_js::json::parse(&text).unwrap();
    envelope["hookId"] = "notify".into();
    envelope["deliveryId"] = delivery.into();
    serialize_hook_envelope(&envelope)
}

fn request(event: Event, url: &str) -> HookHttpRequest {
    HookHttpRequest {
        hook_id: "notify".to_owned(),
        event,
        delivery_id: DELIVERY.to_owned(),
        on_failure: None,
        url: url.to_owned(),
        headers: IndexMap::new(),
        signing_key: None,
        allowed_urls: Some(vec![
            "http://127.0.0.1:*/*".to_owned(),
            "https://127.0.0.1:*/*".to_owned(),
        ]),
        envelope: envelope(event, DELIVERY),
        timeout_seconds: 5,
    }
}

fn token(mut request: HookHttpRequest) -> HookHttpRequest {
    request.headers.insert("X-Token".to_owned(), secret("tok").into());
    request
}

async fn post(request: HookHttpRequest, options: HookHttpOptions) -> HookHttpResult {
    let _on = only_features(&["hooks"]);
    run_hook_http(request, options).await.unwrap()
}

async fn send(event: Event, url: &str) -> HookHttpResult {
    post(request(event, url), HookHttpOptions::default()).await
}

fn assert_failed(result: &HookHttpResult, failure: Failure, sent: Sent) {
    assert_eq!(result.outcome, Outcome::Failed, "{result:?}");
    assert_eq!(result.failure, Some(failure), "{result:?}");
    assert_eq!(result.sent, sent, "{result:?}");
}

/// Nothing of `result` holds a secret's value.
fn assert_quiet(result: &HookHttpResult) {
    let shown = format!("{result:?}");
    assert!(!shown.contains(CANARY) && !shown.contains(SIGNING), "{shown}");
}

#[test]
fn refuses_with_the_flag_off() {
    local(async {
        let _off = only_features(&[]);
        let request = request(Event::DaemonStarted, "http://127.0.0.1:1/hook");
        let error = run_hook_http(request, HookHttpOptions::default()).await.unwrap_err();
        assert_eq!(*error.code(), ErrorCode::NotSupported);
    });
}

#[test]
fn posts_the_envelope_with_its_delivery_and_a_signature_that_verifies() {
    local(async {
        let sink = Sink::new(answer(204, "")).await;
        let (secrets, asked) = secrets();
        let request = HookHttpRequest {
            signing_key: Some(secret("sign")),
            ..request(Event::DaemonStarted, &sink.url)
        };
        let body = request.envelope.clone();
        let options = HookHttpOptions {
            secrets: Some(secrets),
            ..HookHttpOptions::default()
        };
        let result = post(request, options).await;
        assert_eq!(result.outcome, Outcome::Ok, "{result:?}");
        assert_eq!(result.decision, Decision::Continue);
        assert_eq!(result.sent, Sent::Answered);
        assert_eq!(result.http_status, Some(204));
        assert_eq!(sink.count(), 1);
        assert_eq!(sink.header("orrery-delivery").as_deref(), Some(DELIVERY));
        assert_eq!(sink.header("content-type").as_deref(), Some("application/json"));
        assert_eq!(sink.header("user-agent").as_deref(), Some("Orrery-Hooks/1"));
        assert_eq!(sink.header("connection").as_deref(), Some("close"));
        assert_eq!(sink.header("host"), Some(format!("127.0.0.1:{}", sink.port)));
        let received = sink.received.borrow();
        assert_eq!(received[0].line, "POST /hook HTTP/1.1");
        assert_eq!(received[0].body, body);
        // A receiver verifies the exact bytes it got with the shared key.
        assert_eq!(
            received[0].headers["orrery-signature"],
            hook_http_signature(SIGNING, &received[0].body)
        );
        let asked: Vec<_> = asked.borrow().iter().map(|used| used.secret.clone()).collect();
        assert_eq!(asked, ["sign"]);
    });
}

#[test]
fn sends_no_signature_without_a_signing_key() {
    local(async {
        let sink = Sink::new(answer(200, "")).await;
        send(Event::DaemonStarted, &sink.url).await;
        assert_eq!(sink.header("orrery-signature"), None);
    });
}

#[test]
fn a_header_secret_is_put_to_the_use_check_once_sent_and_kept_out_of_the_result() {
    local(async {
        // The receiver echoes the secret back in its reason: it is redacted from what the runner returns.
        let echo = json!({ "decision": "deny", "reason": format!("saw {CANARY}") }).to_string();
        let sink = Sink::new(answer(200, &echo)).await;
        let (secrets, asked) = secrets();
        let mut request = token(request(Event::ToolPre, &sink.url));
        request
            .headers
            .insert("X-Plain".to_owned(), EnvValue::String("literal".to_owned()));
        request.signing_key = Some(secret("sign"));
        let options = HookHttpOptions {
            secrets: Some(secrets),
            ..HookHttpOptions::default()
        };
        let result = post(request, options).await;
        let uses: Vec<_> = asked
            .borrow()
            .iter()
            .map(|used| {
                assert_eq!(used.provider, "env");
                assert_eq!((used.host_id.as_str(), used.hook_id.as_str()), ("local", "notify"));
                assert_eq!(used.delivery_id, DELIVERY);
                used.secret.clone()
            })
            .collect();
        assert_eq!(uses, ["tok", "sign"]);
        assert_eq!(sink.header("x-token").as_deref(), Some(CANARY));
        assert_eq!(sink.header("x-plain").as_deref(), Some("literal"));
        assert_eq!(result.decision, Decision::Deny);
        assert_eq!(result.reason.as_deref(), Some("saw [REDACTED]"));
        assert_quiet(&result);
    });
}

#[test]
fn sends_nothing_when_a_header_names_a_secret_and_there_is_no_use_check() {
    local(async {
        let sink = Sink::new(answer(200, "")).await;
        let request = token(request(Event::DaemonStarted, &sink.url));
        let result = post(request, HookHttpOptions::default()).await;
        assert_failed(&result, Failure::Secret, Sent::No);
        assert_eq!(sink.count(), 0);
    });
}

#[test]
fn refuses_a_redirect_and_follows_nothing() {
    local(async {
        let other = Sink::new(answer(200, "")).await;
        let location = format!(
            "HTTP/1.1 302 Found\r\nlocation: {}\r\ncontent-length: 0\r\n\r\n",
            other.url
        );
        let sink = Sink::new(Rc::new(move || Some(location.clone().into_bytes()))).await;
        let result = send(Event::DaemonStarted, &sink.url).await;
        assert_failed(&result, Failure::Redirect, Sent::Answered);
        assert_eq!(result.http_status, Some(302));
        assert_eq!(other.connections.get(), 0);
    });
}

#[test]
fn refuses_a_url_the_allow_list_does_not_take_before_the_intent_and_before_any_byte() {
    local(async {
        let sink = Sink::new(answer(200, "")).await;
        let intents = Rc::new(Cell::new(0));
        let options = || {
            let intents = intents.clone();
            HookHttpOptions {
                before_send: Some(Rc::new(move || {
                    intents.set(intents.get() + 1);
                    Box::pin(async { Ok(()) })
                })),
                ..HookHttpOptions::default()
            }
        };
        let other = format!("http://127.0.0.1:{}/other", sink.port);
        let lists = [
            None,
            Some(vec![]),
            Some(vec!["https://hooks.example.com/*".to_owned()]),
            Some(vec![other]),
        ];
        for allowed_urls in lists {
            let request = HookHttpRequest {
                allowed_urls,
                ..request(Event::DaemonStarted, &sink.url)
            };
            let result = post(request, options()).await;
            assert_failed(&result, Failure::UrlNotAllowed, Sent::No);
            assert!(!result.message.unwrap().contains("127.0.0.1"));
        }
        // Plain http to anything but loopback, and a URL with credentials, whatever the list says.
        let credentials = format!("http://u:p@127.0.0.1:{}/hook", sink.port);
        for url in ["http://hooks.example.com/x", &credentials] {
            let request = HookHttpRequest {
                allowed_urls: Some(vec!["http://*/*".to_owned()]),
                ..request(Event::DaemonStarted, url)
            };
            assert_failed(&post(request, options()).await, Failure::UrlNotAllowed, Sent::No);
        }
        assert_eq!(intents.get(), 0);
        assert_eq!(sink.connections.get(), 0);
    });
}

#[test]
fn records_the_intent_before_the_request_and_sends_nothing_if_it_cannot() {
    local(async {
        let sink = Sink::new(answer(200, "")).await;
        let order = Rc::new(RefCell::new(Vec::new()));
        let (seen, received) = (order.clone(), sink.received.clone());
        let options = HookHttpOptions {
            before_send: Some(Rc::new(move || {
                seen.borrow_mut().push(received.borrow().len());
                Box::pin(async { Ok(()) })
            })),
            ..HookHttpOptions::default()
        };
        let sent = post(request(Event::DaemonStarted, &sink.url), options).await;
        assert_eq!(sent.outcome, Outcome::Ok);
        assert_eq!(*order.borrow(), [0]);
        let options = HookHttpOptions {
            before_send: Some(Rc::new(|| {
                Box::pin(async { Result::Err(OrreryError::plain(format!("disk full {CANARY}"))) })
            })),
            ..HookHttpOptions::default()
        };
        let refused = post(request(Event::DaemonStarted, &sink.url), options).await;
        assert_failed(&refused, Failure::IntentUnrecorded, Sent::No);
        assert_quiet(&refused);
        assert_eq!(sink.count(), 1);
    });
}

#[test]
fn trust_revoked_after_the_intent_sends_nothing() {
    local(async {
        let sink = Sink::new(answer(200, r#"{"decision":"block"}"#)).await;
        let order = Rc::new(RefCell::new(Vec::new()));
        let current = Rc::new(Cell::new(true));
        let options = || {
            let (secrets, _) = secrets();
            let (intent, confirm) = (order.clone(), order.clone());
            let (revoked, trusted) = (current.clone(), current.clone());
            HookHttpOptions {
                secrets: Some(secrets),
                // The revocation lands after the intent is recorded, before the send.
                before_send: Some(Rc::new(move || {
                    intent.borrow_mut().push("intent");
                    revoked.set(false);
                    Box::pin(async { Ok(()) })
                })),
                confirm_trust: Some(Rc::new(move || {
                    confirm.borrow_mut().push("confirm");
                    if trusted.get() {
                        Ok(())
                    } else {
                        Err("untrusted".to_owned())
                    }
                })),
                ..HookHttpOptions::default()
            }
        };
        for event in [Event::DaemonStarted, Event::ToolPre, Event::RunAdmit] {
            let request = HookHttpRequest {
                signing_key: Some(secret("sign")),
                ..token(request(event, &sink.url))
            };
            let result = post(request, options()).await;
            assert_failed(&result, Failure::Untrusted, Sent::No);
            assert_eq!(result.http_status, None);
            assert_quiet(&result);
        }
        assert_eq!(
            *order.borrow(),
            ["intent", "confirm", "intent", "confirm", "intent", "confirm"]
        );
        assert_eq!(sink.connections.get(), 0);
    });
}

#[test]
fn a_request_already_sent_is_not_affected_by_a_revocation_after_it_left() {
    local(async {
        let current = Rc::new(Cell::new(true));
        let (revoked, deny) = (current.clone(), answer(200, r#"{"decision":"deny"}"#));
        let sink = Sink::new(Rc::new(move || {
            revoked.set(false);
            deny()
        }))
        .await;
        let asked = Rc::new(Cell::new(0));
        let confirms = asked.clone();
        let options = HookHttpOptions {
            confirm_trust: Some(Rc::new(move || {
                confirms.set(confirms.get() + 1);
                if current.get() {
                    Ok(())
                } else {
                    Err("untrusted".to_owned())
                }
            })),
            ..HookHttpOptions::default()
        };
        let result = post(request(Event::ToolPre, &sink.url), options).await;
        assert_eq!(result.outcome, Outcome::Blocked, "{result:?}");
        assert_eq!(result.decision, Decision::Deny);
        assert_eq!(result.sent, Sent::Answered);
        assert_eq!(result.http_status, Some(200));
        // Plain http asks twice: before the connection, and before the first request byte.
        assert_eq!(asked.get(), 2);
        assert_eq!(sink.count(), 1);
    });
}

#[test]
fn plain_http_a_grant_revoked_after_the_connection_opened_sends_no_byte() {
    local(async {
        // A raw listener counts every byte the runner hands to the socket.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}/hook", listener.local_addr().unwrap().port());
        let raw = orrery_base::spawn(async move {
            let mut bytes = Vec::new();
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = socket.read_to_end(&mut bytes).await;
            }
            bytes.len()
        });
        for event in [Event::DaemonStarted, Event::ToolPre, Event::RunAdmit] {
            let asked = Rc::new(Cell::new(0));
            let confirms = asked.clone();
            let options = HookHttpOptions {
                // Current at the check before the connection, revoked before the body is handed over.
                confirm_trust: Some(Rc::new(move || {
                    confirms.set(confirms.get() + 1);
                    if confirms.get() == 1 {
                        Ok(())
                    } else {
                        Err("untrusted".to_owned())
                    }
                })),
                ..HookHttpOptions::default()
            };
            let result = post(request(event, &url), options).await;
            assert_failed(&result, Failure::Untrusted, Sent::No);
            assert_eq!(result.http_status, None);
            assert_eq!(asked.get(), 2);
        }
        // Each connection was closed with nothing written to it.
        assert_eq!(raw.await.unwrap(), 0);
    });
}

#[test]
fn an_answer_over_64_kib_fails_declared_or_streamed() {
    local(async {
        let declared = Sink::new(answer(200, &"x".repeat(64 * 1024 + 1))).await;
        let result = send(Event::DaemonStarted, &declared.url).await;
        assert_failed(&result, Failure::ResponseOverBound, Sent::Answered);
        assert_eq!(result.response_bytes, Some(64 * 1024 + 1));
        let streamed = Sink::new(Rc::new(|| {
            let part = format!("a000\r\n{}\r\n", "x".repeat(40 * 1024));
            Some(format!("HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n{part}{part}0\r\n\r\n").into_bytes())
        }))
        .await;
        let result = send(Event::ToolPre, &streamed.url).await;
        assert_failed(&result, Failure::ResponseOverBound, Sent::Answered);
        assert_eq!(result.decision, Decision::Deny);
    });
}

/// The server's end of TLS as 127.0.0.1, and the certificate to trust it by: one that signs itself, as
/// `openssl req -x509` makes them.
fn tls_server() -> (TlsAcceptor, CertificateDer<'static>) {
    let mut params = rcgen::CertificateParams::new(["127.0.0.1".to_owned()]).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = params.self_signed(&key).unwrap().der().clone();
    let key = PrivateKeyDer::from_pem_slice(key.serialize_pem().as_bytes()).unwrap();
    #[allow(deprecated, reason = "the workspace is on ring; its successor needs a C toolchain")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    let tls = TlsAcceptor::from(Arc::new(server));
    (tls, cert)
}

#[test]
fn is_a_failure_never_a_downgrade_when_tls_does_not_verify() {
    local(async {
        let (tls, cert) = tls_server();
        let sink = Sink::with(answer(200, ""), Some(tls)).await;
        let result = send(Event::ToolPre, &sink.url).await;
        assert_failed(&result, Failure::Tls, Sent::No);
        assert_eq!(result.decision, Decision::Deny);
        // One handshake, and no second connection over plain http.
        assert_eq!(sink.connections.get(), 1);
        assert_eq!(sink.count(), 0);
        // The same server with its certificate trusted: https itself works.
        let options = HookHttpOptions {
            tls_ca: Some(vec![cert]),
            ..HookHttpOptions::default()
        };
        let trusted = post(request(Event::ToolPre, &sink.url), options).await;
        assert_eq!(trusted.outcome, Outcome::Ok, "{trusted:?}");
        assert_eq!(trusted.sent, Sent::Answered);
        assert_eq!(sink.count(), 1);
    });
}

#[test]
fn https_to_a_server_that_speaks_plain_http_is_a_tls_failure() {
    local(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("https://127.0.0.1:{}/hook", listener.local_addr().unwrap().port());
        orrery_base::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await.unwrap();
            let _ = socket.read_to_end(&mut Vec::new()).await;
        });
        assert_failed(&send(Event::DaemonStarted, &url).await, Failure::Tls, Sent::No);
    });
}

/// As a server does that never says the TLS session is over. Without a length its answer ends with the
/// connection, and is judged; with one, what came is not the answer.
#[test]
fn an_https_answer_may_end_with_its_connection() {
    local(async {
        let block = r#"{"decision":"deny","reason":"no"}"#;
        for (length, whole) in [
            (String::new(), true),
            (format!("content-length: {}\r\n", block.len() + 1), false),
        ] {
            let (tls, cert) = tls_server();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("https://127.0.0.1:{}/hook", listener.local_addr().unwrap().port());
            let answer = format!("HTTP/1.0 200 OK\r\ncontent-type: application/json\r\n{length}\r\n{block}");
            orrery_base::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = tls.accept(socket).await.unwrap();
                socket.read_buf(&mut Vec::with_capacity(64 * 1024)).await.unwrap();
                socket.write_all(answer.as_bytes()).await.unwrap();
                socket.flush().await.unwrap();
                socket.get_mut().0.shutdown().await.unwrap();
            });
            let options = HookHttpOptions {
                tls_ca: Some(vec![cert]),
                ..HookHttpOptions::default()
            };
            let result = post(request(Event::ToolPre, &url), options).await;
            if whole {
                assert_eq!(result.outcome, Outcome::Blocked, "{result:?}");
                assert_eq!(result.sent, Sent::Answered);
            } else {
                assert_failed(&result, Failure::ConnectionLost, Sent::Unknown);
            }
            assert_eq!(result.decision, Decision::Deny);
        }
    });
}

/// A port that nothing listens on.
async fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn a_connection_that_cannot_be_made_is_not_sent() {
    local(async {
        let url = format!("http://127.0.0.1:{}/hook", closed_port().await);
        assert_failed(&send(Event::DaemonStarted, &url).await, Failure::Connect, Sent::No);
    });
}

#[test]
fn an_answer_that_never_comes_times_out_as_possibly_seen() {
    local(async {
        let sink = Sink::new(Rc::new(|| None)).await;
        let request = HookHttpRequest {
            timeout_seconds: 1,
            ..request(Event::DaemonStarted, &sink.url)
        };
        let result = post(request, HookHttpOptions::default()).await;
        assert_eq!(result.outcome, Outcome::Timeout);
        assert_eq!(result.failure, Some(Failure::Timeout));
        assert_eq!(
            result.message.as_deref(),
            Some("no whole answer within 1 s (after connecting)")
        );
        assert_eq!(result.sent, Sent::Unknown);
        assert_eq!(sink.count(), 1);
    });
}

/// Not in the TypeScript suite: the daemon stopping, and answers that end too soon.
#[test]
fn a_cancelled_or_broken_exchange_is_possibly_seen() {
    local(async {
        let sink = Sink::new(Rc::new(|| None)).await;
        let controller = Rc::new(AbortController::new());
        let options = HookHttpOptions {
            signal: Some(controller.signal()),
            ..HookHttpOptions::default()
        };
        let received = sink.received.clone();
        orrery_base::spawn(async move {
            while received.borrow().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            controller.abort(AbortReason::Default);
        });
        let result = post(request(Event::ToolPre, &sink.url), options).await;
        assert_failed(&result, Failure::Cancelled, Sent::Unknown);
        assert_eq!(result.message.as_deref(), Some("cancelled after connecting"));

        for (said, message) in [
            ("", "the connection failed before a whole answer"),
            ("HTTP/1.1 200", "the connection failed before a whole answer"),
            (
                "HTTP/1.1 101 X\r\nconnection: upgrade\r\nupgrade: x\r\n\r\n",
                "the connection failed before a whole answer",
            ),
            (
                "HTTP/1.1 200 OK\r\ncontent-length: 9\r\n\r\n{}",
                "the answer was cut off",
            ),
            (
                "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n2\r\n{}\r\n",
                "the answer was cut off",
            ),
        ] {
            let sink = Sink::new(Rc::new(|| Some(said.as_bytes().to_vec()))).await;
            let result = send(Event::ToolPre, &sink.url).await;
            assert_failed(&result, Failure::ConnectionLost, Sent::Unknown);
            assert_eq!(result.message.as_deref(), Some(message), "{said:?}");
        }
    });
}

mod a_gates_answer_is_only_tighter_and_only_from_200_or_204 {
    use super::*;

    fn answers(status: u16, body: &'static str, decision: Decision, failure: Option<Failure>) {
        local(async {
            let sink = Sink::new(answer(status, body)).await;
            let result = send(Event::ToolPre, &sink.url).await;
            assert_eq!(result.failure, failure, "{result:?}");
            assert_eq!(result.decision, decision);
            let outcome = match (failure, decision) {
                (Some(_), _) => Outcome::Failed,
                (None, Decision::Continue) => Outcome::Ok,
                (None, _) => Outcome::Blocked,
            };
            assert_eq!(result.outcome, outcome);
        });
    }

    #[test]
    fn a_deny() {
        answers(200, r#"{"decision":"deny"}"#, Decision::Deny, None);
    }

    #[test]
    fn an_ask() {
        answers(200, r#"{"decision":"ask"}"#, Decision::Ask, None);
    }

    #[test]
    fn an_empty_200_and_a_204() {
        answers(200, "", Decision::Continue, None);
        answers(204, "", Decision::Continue, None);
    }

    #[test]
    fn an_allow_and_an_unknown_field() {
        let invalid = Some(Failure::DecisionInvalid);
        answers(200, r#"{"decision":"allow"}"#, Decision::Deny, invalid);
        answers(200, r#"{"decision":"deny","allow":true}"#, Decision::Deny, invalid);
    }

    #[test]
    fn text() {
        answers(200, "ok", Decision::Deny, Some(Failure::ResponseInvalid));
    }

    #[test]
    fn a_202_and_a_500() {
        let status = Some(Failure::HttpStatus);
        answers(202, "", Decision::Deny, status);
        answers(500, r#"{"decision":"continue"}"#, Decision::Deny, status);
    }

    #[test]
    fn an_observe_event_takes_any_2xx_and_no_decision() {
        local(async {
            let sink = Sink::new(answer(202, "accepted")).await;
            let result = send(Event::DaemonStarted, &sink.url).await;
            assert_eq!(result.outcome, Outcome::Ok, "{result:?}");
            assert_eq!(result.decision, Decision::Continue);
            let failing = Sink::new(answer(500, "")).await;
            let result = send(Event::DaemonStarted, &failing.url).await;
            assert_failed(&result, Failure::HttpStatus, Sent::Answered);
            assert_eq!(result.http_status, Some(500));
        });
    }
}

#[test]
fn refuses_an_envelope_for_another_delivery() {
    local(async {
        let sink = Sink::new(answer(200, "")).await;
        let request = HookHttpRequest {
            envelope: envelope(Event::DaemonStarted, "hd_01JF8ZC003D3E4F5G6H7J8K9MP"),
            ..request(Event::DaemonStarted, &sink.url)
        };
        let result = post(request, HookHttpOptions::default()).await;
        assert_failed(&result, Failure::Refused, Sent::No);
        assert_eq!(sink.connections.get(), 0);
    });
}

/// Not in the TypeScript suite: what Node's own parser takes and refuses, each asked of Node 24.
mod an_answer_is_read_as_strictly_as_node_reads_it {
    use super::*;

    const DENY: &str = r#"{"decision":"deny"}"#;

    /// What a gate makes of each of `answers`, sent whole and in one write.
    fn each(answers: &[&str], check: impl Fn(&str, &HookHttpResult)) {
        local(async {
            for said in answers {
                let bytes = said.as_bytes().to_vec();
                let sink = Sink::new(Rc::new(move || Some(bytes.clone()))).await;
                check(said, &send(Event::ToolPre, &sink.url).await);
            }
        });
    }

    fn refused(answers: &[&str]) {
        each(answers, |said, result| {
            assert_eq!(result.failure, Some(Failure::ConnectionLost), "{said:?}: {result:?}");
            assert_eq!(result.sent, Sent::Unknown, "{said:?}");
            assert_eq!((result.http_status, result.response_bytes), (None, None), "{said:?}");
            assert_eq!(result.decision, Decision::Deny, "{said:?}");
        });
    }

    fn a_yes(answers: &[&str]) {
        each(answers, |said, result| {
            assert_eq!(result.outcome, Outcome::Ok, "{said:?}: {result:?}");
            assert_eq!(result.sent, Sent::Answered, "{said:?}");
        });
    }

    #[test]
    fn more_than_line_ends_after_it() {
        refused(&[
            &format!("HTTP/1.1 204 No Content\r\n\r\n{DENY}"),
            &format!("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n{DENY}"),
            &format!("HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 0\r\n\r\n{DENY}"),
            "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{} ",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\nx",
            // More than hyper takes from the socket at once.
            &format!(
                "HTTP/1.1 200 OK\r\ncontent-length: 30000\r\n\r\n{}x",
                " ".repeat(30_000)
            ),
            // Node takes this one: a second answer, to no request.
            "HTTP/1.1 204 No Content\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n",
        ]);
        a_yes(&[
            "HTTP/1.1 204 No Content\r\n\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}\n",
        ]);
    }

    #[test]
    fn a_length_told_twice_or_in_two_ways() {
        refused(&[
            "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nContent-Length: 2\r\n\r\n{}",
            "HTTP/1.1 200 OK\r\ncontent-length: 2, 2\r\n\r\n{}",
            "HTTP/1.1 200 OK\r\ncontent-length: +2\r\n\r\n{}",
            "HTTP/1.1 200 OK\r\ncontent-length: \r\n\r\n{}",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\ncontent-length: 2\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-length: 2\r\ntransfer-encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
            "HTTP/1.1 100 Continue\r\ncontent-length: 0\r\ncontent-length: 0\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n",
            // Not `response-over-bound`: the head comes first.
            "HTTP/1.1 200 OK\r\ncontent-length: 99999\r\ncontent-length: 99999\r\n\r\n{}",
        ]);
        a_yes(&["HTTP/1.1 200 OK\r\ncontent-length: 2 \r\n\r\n{}"]);
    }

    #[test]
    fn a_line_of_the_head_or_of_a_chunk_that_ends_in_a_bare_lf() {
        refused(&[
            "HTTP/1.1 204 No Content\n\n",
            "HTTP/1.1 204 No Content\r\n\n",
            "HTTP/1.1 200 OK\ncontent-length: 2\r\n\r\n{}",
            "HTTP/1.1 200 OK\r\ncontent-length: 2\n\r\n{}",
            "HTTP/1.1 100 Continue\n\nHTTP/1.1 204 No Content\r\n\r\n",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n2\n{}\r\n0\r\n\r\n",
        ]);
        a_yes(&[
            "\nHTTP/1.1 204 No Content\r\n\r\n",
            "\r\nHTTP/1.1 204 No Content\r\n\r\n",
        ]);
    }

    #[test]
    fn interim_answers_are_passed_over_and_only_the_size_bounds_a_head() {
        let many: String = (0..150).map(|at| format!("x-{at}: 1\r\n")).collect();
        let small = "a:\r\n".repeat(3_900);
        a_yes(&[
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nlink: a\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n",
            &format!("HTTP/1.1 204 No Content\r\n{many}\r\n"),
            &format!("HTTP/1.1 204 No Content\r\n{small}\r\n"),
        ]);
        let large = "x".repeat(17_000);
        refused(&[&format!("HTTP/1.1 204 No Content\r\na: {large}\r\n\r\n")]);
    }

    /// Each byte in a read of its own.
    #[test]
    fn however_the_answer_arrives() {
        local(async {
            for (said, failure) in [
                (
                    "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}",
                    None,
                ),
                (
                    "HTTP/1.1 200 OK\r\ncontent-length: 2\n\r\n{}",
                    Some(Failure::ConnectionLost),
                ),
            ] {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://127.0.0.1:{}/hook", listener.local_addr().unwrap().port());
                orrery_base::spawn(async move {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    socket.set_nodelay(true).unwrap();
                    for byte in said.bytes() {
                        // The runner closes the connection on what it refuses.
                        if socket.write_all(&[byte]).await.is_err() {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    let _ = socket.read_to_end(&mut Vec::new()).await;
                });
                let result = send(Event::ToolPre, &url).await;
                assert_eq!(result.failure, failure, "{said:?}: {result:?}");
            }
        });
    }
}
