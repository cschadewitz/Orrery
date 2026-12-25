//! packages/daemon/test/push-adapters.test.ts: `apns-direct` against a local HTTP/2 server
//! standing in for APNs, `relay` against a local HTTP server standing in for the relay Worker, and
//! the `mobile.push` config that picks one.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::Response;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::Frame;
use orrery_base::{Clock, FakeClock, iso_from_ms, json};
use orrery_js::buffer::from_base64;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use p256::pkcs8::{EncodePrivateKey, LineEnding};
use pretty_assertions::assert_eq;

use super::*;
use crate::http_client::Trust;
use crate::testing::{self, Body, Seen, TestServer, TlsFixture, run, self_signed_localhost};
use orrery_model::{MobilePushConfig, MobilePushConfigApns, MobilePushConfigNone, MobilePushConfigRelay};
use orrery_protocol::{
    MOBILE_PUSH_COLLAPSE_KEY, MobilePushEnvironment, MobilePushErrorClass, MobilePushErrorReason, MobilePushTemplate,
};

const HINT: &str = "AAAAAAAAAAAAAAAAAAAAAA";
/// 2026-12-10T12:00:00.000Z
const T0: i64 = 1_796_904_000_000;
const KEY_ID: &str = "ABC123DEFG";
const TEAM_ID: &str = "TEAM123456";
const TOPIC: &str = "com.schadewitz.orrery.companion";
const FCM_TOPIC: &str = "com.example.orrery_android";

fn device() -> String {
    "ab".repeat(32)
}
fn relay_token() -> String {
    "r".repeat(43)
}
fn fcm_device() -> String {
    format!("fcmTok00001:APA91b{}", "Qw_3-".repeat(28))
}

fn request_for(environment: MobilePushEnvironment) -> PushSend {
    PushSend {
        address: PushAddress::Apns {
            token: device(),
            environment,
            topic: TOPIC.into(),
        },
        template: MobilePushTemplate::AttentionWaiting {
            waiting: 3,
            hint: HINT.into(),
        },
        badge: 3,
        collapse_key: MOBILE_PUSH_COLLAPSE_KEY.into(),
        expires_at: iso_from_ms(T0 + 3_600_000),
    }
}
fn request() -> PushSend {
    request_for(MobilePushEnvironment::Production)
}
fn fcm_request() -> PushSend {
    PushSend {
        address: PushAddress::Fcm {
            token: fcm_device(),
            topic: FCM_TOPIC.into(),
        },
        ..request()
    }
}

fn retry(error_class: MobilePushErrorClass, retry_after_ms: Option<f64>) -> PushSendResult {
    PushSendResult::Retry {
        error_class,
        retry_after_ms,
        reason: None,
    }
}
fn server_error() -> PushSendResult {
    retry(MobilePushErrorClass::Server, None)
}
fn network_error() -> PushSendResult {
    retry(MobilePushErrorClass::Network, None)
}
fn server_error_because(reason: MobilePushErrorReason) -> PushSendResult {
    PushSendResult::Retry {
        error_class: MobilePushErrorClass::Server,
        retry_after_ms: None,
        reason: Some(reason),
    }
}

#[derive(Clone, Default)]
struct Answers(Rc<RefCell<VecDeque<Response<Body>>>>);

impl Answers {
    fn push(&self, status: u16, headers: &[(&str, &str)], text: impl Into<Bytes>) {
        let mut answer = Response::builder().status(status);
        for (name, value) in headers {
            answer = answer.header(*name, *value);
        }
        self.0
            .borrow_mut()
            .push_back(answer.body(testing::body(text)).expect("an answer"));
    }

    fn next(&self, default: u16) -> Response<Body> {
        let next = self.0.borrow_mut().pop_front();
        next.unwrap_or_else(|| {
            let mut plain = Response::new(testing::body("{}"));
            *plain.status_mut() = http::StatusCode::from_u16(default).expect("a status");
            plain
        })
    }
}

// ---------------------------------------------------------------- apns-direct

struct FakeApns {
    server: TestServer,
    answers: Answers,
}

impl FakeApns {
    async fn start(tls: &TlsFixture) -> Self {
        let answers = Answers::default();
        let own = answers.clone();
        let server = TestServer::start(Some(tls.server(b"h2")), move |_| own.next(200)).await;
        FakeApns { server, answers }
    }
    fn origin(&self) -> String {
        format!("https://localhost:{}", self.server.address.port())
    }
    fn answer(&self, status: u16, reason: &str, headers: &[(&str, &str)]) {
        self.answers.push(
            status,
            headers,
            orrery_js::json::stringify(&json!({ "reason": reason })),
        );
    }
}

struct Apns {
    production: FakeApns,
    sandbox: FakeApns,
    clock: FakeClock,
    key: SigningKey,
    tls: TlsFixture,
}

fn new_key() -> SigningKey {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("random bytes");
    SigningKey::from_slice(&bytes).expect("a key")
}
fn pem(key: &SigningKey) -> String {
    key.to_pkcs8_pem(LineEnding::LF).expect("a PEM").to_string()
}

impl Apns {
    async fn start() -> Self {
        let tls = self_signed_localhost();
        Apns {
            production: FakeApns::start(&tls).await,
            sandbox: FakeApns::start(&tls).await,
            clock: FakeClock::at(T0),
            key: new_key(),
            tls,
        }
    }

    fn options(&self) -> ApnsDirectOptions {
        ApnsDirectOptions {
            origins: HashMap::from([
                (MobilePushEnvironment::Production, self.production.origin()),
                (MobilePushEnvironment::Sandbox, self.sandbox.origin()),
            ]),
            trust: Trust::only(&self.tls.cert).expect("a certificate"),
            clock: Rc::new(self.clock.clone()),
            ..ApnsDirectOptions::new(&pem(&self.key), KEY_ID, TEAM_ID, TOPIC)
        }
    }

    fn provider(&self) -> ApnsDirectProvider {
        ApnsDirectProvider::new(self.options()).expect("a provider")
    }
}

fn authorization(seen: &Seen) -> String {
    seen.header("authorization").expect("a token").to_owned()
}

#[test]
fn posts_the_fixed_payload_with_every_apns_header_and_a_signed_es256_provider_token() {
    run(async {
        let apns = Apns::start().await;
        assert_eq!(
            apns.provider().send(&request()).await.unwrap(),
            PushSendResult::Accepted
        );
        let seen = apns.production.server.take();
        assert_eq!(seen.len(), 1);
        let seen = &seen[0];
        assert_eq!(seen.method, "POST");
        assert_eq!(seen.uri.path(), format!("/3/device/{}", device()));
        for (name, value) in [
            ("content-type", "application/json"),
            ("apns-topic", TOPIC),
            ("apns-push-type", "alert"),
            ("apns-priority", "10"),
            ("apns-expiration", &((T0 + 3_600_000) / 1000).to_string()),
            ("apns-collapse-id", MOBILE_PUSH_COLLAPSE_KEY),
        ] {
            assert_eq!(seen.header(name), Some(value), "{name}");
        }
        assert_eq!(
            seen.body,
            r#"{"aps":{"alert":{"loc-key":"ATTENTION_WAITING","loc-args":["3"]},"badge":3,"thread-id":"attention","category":"ORRERY_ATTENTION"},"h":"AAAAAAAAAAAAAAAAAAAAAA"}"#
        );
        let auth = authorization(seen);
        let jwt = auth.strip_prefix("bearer ").expect("a bearer");
        let parts: Vec<&str> = jwt.split('.').collect();
        let [header, claims, signature] = parts[..] else {
            panic!("not a JWT: {jwt}")
        };
        let part = |text| orrery_js::json::parse_slice(&from_base64(text)).unwrap();
        assert_eq!(part(header), json!({ "alg": "ES256", "kid": KEY_ID }));
        assert_eq!(part(claims), json!({ "iss": TEAM_ID, "iat": T0 / 1000 }));
        let raw = from_base64(signature);
        assert_eq!(raw.len(), 64);
        VerifyingKey::from(&apns.key)
            .verify(
                format!("{header}.{claims}").as_bytes(),
                &Signature::from_slice(&raw).unwrap(),
            )
            .expect("the key's own signature");
    });
}

#[test]
fn sends_to_the_host_of_the_addresss_registered_environment() {
    run(async {
        let apns = Apns::start().await;
        let provider = apns.provider();
        provider
            .send(&request_for(MobilePushEnvironment::Sandbox))
            .await
            .unwrap();
        provider.send(&request()).await.unwrap();
        assert_eq!(apns.sandbox.server.take().len(), 1);
        assert_eq!(apns.production.server.take().len(), 1);
    });
}

#[test]
fn reuses_the_provider_token_for_fifty_minutes_then_signs_a_new_one() {
    run(async {
        let apns = Apns::start().await;
        let provider = apns.provider();
        provider.send(&request()).await.unwrap();
        apns.clock.advance(APNS_TOKEN_TTL_MS - 1);
        provider.send(&request()).await.unwrap();
        apns.clock.advance(1);
        provider.send(&request()).await.unwrap();
        let tokens: Vec<String> = apns.production.server.take().iter().map(authorization).collect();
        assert_eq!(tokens[1], tokens[0]);
        assert_ne!(tokens[2], tokens[0]);
        const { assert!(APNS_TOKEN_TTL_MS < 60 * 60_000) };
    });
}

#[test]
fn signs_a_new_token_at_once_after_apns_refuses_the_current_one() {
    run(async {
        let apns = Apns::start().await;
        let provider = apns.provider();
        apns.production.answer(403, "ExpiredProviderToken", &[]);
        assert_eq!(provider.send(&request()).await.unwrap(), server_error());
        apns.clock.advance(1000);
        provider.send(&request()).await.unwrap();
        let tokens: Vec<String> = apns.production.server.take().iter().map(authorization).collect();
        assert_ne!(tokens[1], tokens[0]);
    });
}

#[test]
fn maps_each_apns_answer() {
    run(async {
        let apns = Apns::start().await;
        let provider = apns.provider();
        for (status, reason, headers, expected) in [
            (410, "Unregistered", &[][..], PushSendResult::Unregistered),
            (400, "BadDeviceToken", &[], PushSendResult::Unregistered),
            // A wrong configured topic gives this for every token: kept, and reported (#1848).
            (
                400,
                "DeviceTokenNotForTopic",
                &[],
                server_error_because(MobilePushErrorReason::ProviderRejectedConfig),
            ),
            (400, "BadTopic", &[], server_error()),
            (
                429,
                "TooManyRequests",
                &[("retry-after", "30")],
                retry(MobilePushErrorClass::RateLimited, Some(30_000.0)),
            ),
            (503, "ServiceUnavailable", &[], server_error()),
            (500, "InternalServerError", &[], server_error()),
        ] {
            apns.production.answer(status, reason, headers);
            assert_eq!(provider.send(&request()).await.unwrap(), expected, "{status} {reason}");
        }
    });
}

#[test]
fn hands_apns_nothing_once_the_alert_has_expired_and_answers_expired() {
    run(async {
        let apns = Apns::start().await;
        let provider = apns.provider();
        apns.clock.set(T0 + 3_600_000);
        assert_eq!(provider.send(&request()).await.unwrap(), PushSendResult::Expired);
        assert_eq!(apns.production.server.take().len(), 0);
        apns.clock.advance(-1);
        assert_eq!(provider.send(&request()).await.unwrap(), PushSendResult::Accepted);
    });
}

#[test]
fn answers_retry_with_the_class_network_when_apns_cannot_be_reached() {
    run(async {
        let apns = Apns::start().await;
        let provider = apns.provider();
        assert_eq!(provider.send(&request()).await.unwrap(), PushSendResult::Accepted);
        let unreachable = ApnsDirectProvider::new(ApnsDirectOptions {
            origins: HashMap::from([(MobilePushEnvironment::Production, "https://localhost:1".to_owned())]),
            ..apns.options()
        })
        .unwrap();
        assert_eq!(unreachable.send(&request()).await.unwrap(), network_error());
    });
}

#[test]
fn opens_a_new_connection_after_the_old_one_closed() {
    run(async {
        let tls = self_signed_localhost();
        let server = TestServer::start(Some(tls.server(b"h2")), |_| Response::new(testing::body(""))).await;
        let provider = ApnsDirectProvider::new(ApnsDirectOptions {
            origins: HashMap::from([(
                MobilePushEnvironment::Production,
                format!("https://localhost:{}", server.address.port()),
            )]),
            trust: Trust::only(&tls.cert).unwrap(),
            clock: Rc::new(FakeClock::at(T0)),
            ..ApnsDirectOptions::new(&pem(&new_key()), KEY_ID, TEAM_ID, TOPIC)
        })
        .unwrap();
        assert_eq!(provider.send(&request()).await.unwrap(), PushSendResult::Accepted);
        provider.close();
        assert_eq!(provider.send(&request()).await.unwrap(), PushSendResult::Accepted);
        assert_eq!(server.take().len(), 2);
    });
}

#[test]
fn refuses_an_untrusted_certificate_as_a_network_failure() {
    run(async {
        let apns = Apns::start().await;
        let untrusting = ApnsDirectProvider::new(ApnsDirectOptions {
            trust: Trust::only(&self_signed_localhost().cert).unwrap(),
            ..apns.options()
        })
        .unwrap();
        assert_eq!(untrusting.send(&request()).await.unwrap(), network_error());
        assert_eq!(apns.production.server.take().len(), 0);
    });
}

#[test]
fn never_sends_an_fcm_address_to_apns_and_answers_provider_not_configured() {
    run(async {
        let apns = Apns::start().await;
        assert_eq!(
            apns.provider().send(&fcm_request()).await.unwrap(),
            server_error_because(MobilePushErrorReason::ProviderNotConfigured)
        );
        assert_eq!(apns.production.server.take().len(), 0);
        assert_eq!(apns.sandbox.server.take().len(), 0);
    });
}

#[test]
fn refuses_a_key_that_is_not_p256() {
    let ed25519 = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIDyvUL04NKiLWUvXOlFVsREkhQsjLL/zzFcBMcdxk3TE\n-----END PRIVATE KEY-----\n";
    let error = ApnsDirectProvider::new(ApnsDirectOptions::new(ed25519, KEY_ID, TEAM_ID, TOPIC)).err();
    assert!(error.expect("a refusal").message().contains("P-256"));
}

/// The files `createPrivateKey` takes, beside the one Apple gives.
#[test]
fn takes_a_key_file_with_other_things_in_it() {
    let key = new_key();
    let pkcs8 = pem(&key);
    let one_line = pkcs8
        .replace('\n', "")
        .replace("KEY-----M", "KEY-----\nM")
        .replace("-----END", "\n-----END");
    let sec1 = p256::SecretKey::from(&key)
        .to_sec1_pem(LineEnding::LF)
        .unwrap()
        .to_string();
    let parameters = "-----BEGIN EC PARAMETERS-----\nBggqhkjOPQMBBw==\n-----END EC PARAMETERS-----\n";
    for file in [
        pkcs8.clone(),
        pkcs8.replace('\n', "\r\n"),
        one_line,
        format!("\u{feff}{pkcs8}"),
        format!("the key of the app\n{pkcs8}"),
        format!("{pkcs8}kept since 2025\n"),
        sec1.clone(),
        format!("{parameters}{sec1}"),
    ] {
        let read = ApnsDirectProvider::new(ApnsDirectOptions::new(&file, KEY_ID, TEAM_ID, TOPIC))
            .unwrap_or_else(|_| panic!("{file}"));
        assert_eq!(read.provider_token().split('.').count(), 3);
    }
}

// ---------------------------------------------------------------- relay

struct Relay {
    server: TestServer,
    answers: Answers,
}

impl Relay {
    async fn start() -> Self {
        let answers = Answers::default();
        let own = answers.clone();
        let server = TestServer::start(None, move |_| own.next(202)).await;
        Relay { server, answers }
    }
    fn provider(&self) -> RelayPushProvider {
        relay_at(&format!("http://{}", self.server.address)).expect("a provider")
    }
}

fn relay_at(url: &str) -> orrery_base::Result<RelayPushProvider> {
    RelayPushProvider::new(RelayPushOptions::new(url, &relay_token()))
}

#[test]
fn sends_the_template_id_and_its_numbers_with_the_daemons_bearer_and_nothing_else() {
    run(async {
        let relay = Relay::start().await;
        let sandbox = request_for(MobilePushEnvironment::Sandbox);
        assert_eq!(relay.provider().send(&sandbox).await.unwrap(), PushSendResult::Accepted);
        let seen = relay.server.take();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].uri.path(), "/v1/push");
        assert_eq!(authorization(&seen[0]), format!("Bearer {}", relay_token()));
        assert_eq!(
            seen[0].body,
            format!(
                r#"{{"token":"{}","environment":"sandbox","template":"attention-waiting","count":3,"badge":3,"collapseKey":"orrery-attention","expiresAt":"{}","hint":"{HINT}"}}"#,
                device(),
                iso_from_ms(T0 + 3_600_000)
            )
        );
    });
}

#[test]
fn maps_each_relay_answer() {
    run(async {
        let relay = Relay::start().await;
        let provider = relay.provider();
        for (status, headers, expected) in [
            (200, &[][..], PushSendResult::Accepted),
            (410, &[], PushSendResult::Unregistered),
            (
                429,
                &[("retry-after", "12")],
                retry(MobilePushErrorClass::RateLimited, Some(12_000.0)),
            ),
            (502, &[], server_error()),
            (401, &[], server_error()),
            // `redirect: "error"`: the credential is never sent on.
            (307, &[("location", "/elsewhere")], network_error()),
        ] {
            relay.answers.push(status, headers, "{}");
            assert_eq!(provider.send(&request()).await.unwrap(), expected, "{status}");
        }
        relay.answers.push(422, &[], r#"{"status":"expired"}"#);
        assert_eq!(provider.send(&request()).await.unwrap(), PushSendResult::Expired);
        relay.answers.push(422, &[], "{}");
        assert_eq!(provider.send(&request()).await.unwrap(), server_error());
    });
}

#[test]
fn sends_an_fcm_address_with_its_provider_and_no_environment_or_topic() {
    run(async {
        let relay = Relay::start().await;
        assert_eq!(
            relay.provider().send(&fcm_request()).await.unwrap(),
            PushSendResult::Accepted
        );
        let seen = relay.server.take();
        assert_eq!(
            seen[0].json(),
            json!({
                "provider": "fcm",
                "token": fcm_device(),
                "template": "attention-waiting",
                "count": 3,
                "badge": 3,
                "collapseKey": MOBILE_PUSH_COLLAPSE_KEY,
                "expiresAt": iso_from_ms(T0 + 3_600_000),
                "hint": HINT,
            })
        );
        assert!(!seen[0].body.contains(FCM_TOPIC));
    });
}

#[test]
fn a_failed_run_goes_as_its_own_template_with_no_count() {
    let failed = PushSend {
        template: MobilePushTemplate::AttentionFailed { hint: HINT.into() },
        badge: 0,
        ..request()
    };
    let sent = relay_push_request(&failed).unwrap();
    assert_eq!((sent.template, sent.count, sent.badge), (RELAY_TEMPLATE_FAILED, 0, 0));
    let wrong_badge = PushSend { badge: 1, ..failed };
    let error = relay_push_request(&wrong_badge).unwrap_err();
    assert_eq!(error.message(), "push badge does not match the alert template");
}

#[test]
fn reads_the_relays_typed_provider_not_configured_answer_and_only_that_from_a_503() {
    run(async {
        let relay = Relay::start().await;
        let provider = relay.provider();
        let typed = r#"{"status":"provider-not-configured","provider":"fcm"}"#;
        relay.answers.push(503, &[], typed);
        relay.answers.push(503, &[], "{}");
        relay.answers.push(502, &[], typed);
        let long = format!(r#"{{"status":"provider-not-configured","pad":"{}"}}"#, "x".repeat(2048));
        relay.answers.push(503, &[], long);
        assert_eq!(
            provider.send(&fcm_request()).await.unwrap(),
            server_error_because(MobilePushErrorReason::ProviderNotConfigured)
        );
        for _ in 0..3 {
            assert_eq!(provider.send(&fcm_request()).await.unwrap(), server_error());
        }
    });
}

#[test]
fn reads_the_relays_typed_provider_rejected_answer_as_a_kept_reported_retry() {
    run(async {
        let relay = Relay::start().await;
        let provider = relay.provider();
        let typed = r#"{"status":"provider-rejected","provider":"fcm","reason":"SENDER_ID_MISMATCH"}"#;
        relay.answers.push(503, &[], typed);
        relay.answers.push(502, &[], typed);
        assert_eq!(
            provider.send(&fcm_request()).await.unwrap(),
            server_error_because(MobilePushErrorReason::ProviderRejectedConfig)
        );
        assert_eq!(provider.send(&fcm_request()).await.unwrap(), server_error());
    });
}

struct Cancel(Arc<AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// 256 bytes at a time, for ever, with no declared length: it can only end by being cancelled.
fn endless(pulled: Arc<AtomicUsize>, cancelled: Arc<AtomicBool>) -> impl Fn(&Seen) -> Response<Body> {
    move |_| {
        let pulled = pulled.clone();
        let chunks = futures_util::stream::unfold(Cancel(cancelled.clone()), move |guard| {
            pulled.fetch_add(1, Ordering::Relaxed);
            async move {
                tokio::time::sleep(Duration::from_millis(2)).await;
                Some((Ok(Frame::data(Bytes::from(vec![b' '; 256]))), guard))
            }
        });
        let mut answer = Response::new(StreamBody::new(chunks).boxed_unsync());
        *answer.status_mut() = http::StatusCode::GONE;
        answer
    }
}

#[test]
fn reads_at_most_1_kib_of_an_answer_cancels_the_stream_there_and_retries_it_as_a_server_error() {
    run(async {
        let (pulled, cancelled) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let server = TestServer::start(None, endless(pulled.clone(), cancelled.clone())).await;
        let relay = relay_at(&format!("http://{}", server.address)).unwrap();
        // A 410 whose body is not the relay's never deletes the address.
        assert_eq!(relay.send(&request()).await.unwrap(), server_error());
        while !cancelled.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // Four chunks fit and the fifth passes the cap. The server may be a few ahead, never the body.
        let pulled = pulled.load(Ordering::Relaxed);
        assert!((5..50).contains(&pulled), "{pulled}");

        // A declared length over the cap is refused; exactly 1 KiB is still read.
        let relay = Relay::start().await;
        relay.answers.push(503, &[("content-length", "4096")], " ".repeat(4096));
        assert_eq!(relay.provider().send(&request()).await.unwrap(), server_error());
        relay.answers.push(200, &[], " ".repeat(1024));
        assert_eq!(
            relay.provider().send(&request()).await.unwrap(),
            PushSendResult::Accepted
        );
    });
}

#[test]
fn answers_retry_with_the_class_network_when_the_relay_cannot_be_reached() {
    run(async {
        let relay = relay_at("http://127.0.0.1:1").unwrap();
        assert_eq!(relay.send(&request()).await.unwrap(), network_error());
    });
}

#[test]
fn refuses_plain_http_to_anything_but_loopback_a_url_with_a_password_and_a_malformed_credential() {
    let message = |url: &str| relay_at(url).err().expect("a refusal").message().to_owned();
    assert!(message("http://relay.example.test").contains("https"));
    assert!(message("https://u:p@relay.example.test").contains("password"));
    let short = RelayPushProvider::new(RelayPushOptions::new("https://relay.example.test", "short"));
    assert!(short.err().expect("a refusal").message().contains("token"));
    for loopback in ["http://localhost:1", "http://[::1]:1", "http://127.9.9.9"] {
        assert!(relay_at(loopback).is_ok(), "{loopback}");
    }
}

#[test]
fn refuses_a_payload_outside_the_template_before_anything_is_sent() {
    run(async {
        let relay = Relay::start().await;
        let bad = PushSend {
            template: MobilePushTemplate::AttentionWaiting {
                waiting: 3,
                hint: "not a hint".into(),
            },
            ..request()
        };
        assert!(relay.provider().send(&bad).await.is_err());
        assert_eq!(relay.server.take().len(), 0);
    });
}

// ---------------------------------------------------------------- mobile.push config

fn relay_config(credential_file: &str) -> MobilePushConfig {
    MobilePushConfigRelay {
        url: "https://relay.example.test".into(),
        credential_file: credential_file.into(),
    }
    .into()
}

#[test]
fn builds_no_provider_for_none_or_an_absent_section() {
    let dir = tempfile::tempdir().unwrap();
    assert!(configured_push_provider(None, dir.path()).unwrap().is_none());
    let none = configured_push_provider(Some(&MobilePushConfigNone {}.into()), dir.path());
    assert!(none.unwrap().is_none());
}

#[test]
fn reads_the_relay_credential_from_its_file_relative_to_the_config_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("relay.token"), format!("{}\n", relay_token())).unwrap();
    let provider = configured_push_provider(Some(&relay_config("sub/../relay.token")), dir.path()).unwrap();
    assert_eq!(provider.expect("a provider").name(), "relay");
}

/// Only a relative path is resolved: through a link, `..` in an absolute one names another file.
#[cfg(unix)]
#[test]
fn uses_an_absolute_path_as_it_is_written() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("kept/inner")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("kept/inner"), dir.path().join("link")).unwrap();
    std::fs::write(dir.path().join("kept/relay.token"), relay_token()).unwrap();
    let written = format!("{}/link/../relay.token", dir.path().display());
    let provider = configured_push_provider(Some(&relay_config(&written)), std::path::Path::new("/")).unwrap();
    assert_eq!(provider.expect("a provider").name(), "relay");
}

#[test]
fn refuses_a_credential_file_that_holds_anything_but_one_relay_token() {
    let dir = tempfile::tempdir().unwrap();
    let other = "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n";
    std::fs::write(dir.path().join("other"), other).unwrap();
    let message = |file: &str| {
        let refused = configured_push_provider(Some(&relay_config(file)), dir.path());
        refused.err().expect("a refusal").message().to_owned()
    };
    assert_eq!(
        message("other"),
        "mobile.push.credentialFile: the file must hold one relay token and nothing else"
    );
    assert_eq!(
        message("missing"),
        "mobile.push.credentialFile: cannot read the file it names"
    );
}

#[test]
fn reads_the_apns_key_from_its_file_and_refuses_one_that_is_not_a_p256_key() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("AuthKey.p8"), pem(&new_key())).unwrap();
    std::fs::write(dir.path().join("not-a-key.p8"), "nope").unwrap();
    let config = |key_file: String| {
        MobilePushConfig::from(MobilePushConfigApns {
            key_file,
            key_id: KEY_ID.into(),
            team_id: TEAM_ID.into(),
            topic: TOPIC.into(),
        })
    };
    let absolute = dir.path().join("AuthKey.p8").to_string_lossy().into_owned();
    let provider = configured_push_provider(Some(&config(absolute)), std::path::Path::new("/")).unwrap();
    assert_eq!(provider.expect("a provider").name(), "apns-direct");
    let refused = configured_push_provider(Some(&config("not-a-key.p8".into())), dir.path());
    assert!(refused.err().expect("a refusal").message().contains("keyFile"));
}

#[test]
fn the_clock_the_tests_use_is_the_one_the_typescript_tests_use() {
    assert_eq!(FakeClock::at(T0).iso_now(), "2026-12-10T12:00:00.000Z");
}
