//! One bounded POST to the pinned destination: from
//! packages/agents/test/review-judge-https-sender-701.test.ts. Which destinations and headers are
//! accepted is in `vectors`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{AbortController, AbortSignal, OrreryError, Result, json};
use orrery_contracts::agents::AuthorizeSecretUse;
use orrery_judge::connection::{
    ConsumeCredential, JUDGE_DISCLOSURE_PURPOSE, JudgeCredentialService, JudgeCredentialUse, JudgeDelivery,
};
use orrery_judge::https_sender::{
    HTTPS_JUDGE_SENDER_VERSION, HttpsJudgeAuth, HttpsJudgeSender, HttpsJudgeSenderOptions, JudgeSenderFailed,
    JudgeSenderFailure,
};
use orrery_judge::secret_credentials::{
    JudgeSecretCredential, SecretJudgeCredentialOptions, SecretJudgeCredentials, judge_secret_ref,
};
use orrery_testkit::{local, until};
use tokio::io::AsyncReadExt;

use crate::support::{Handler, Provider, aborted, loopback, response, send, signal};

const JSON: (&str, &str) = ("content-type", "application/json");
const KEY: &str = "sk-test-0123456789";

fn sender(destination: &str, auth: HttpsJudgeAuth) -> HttpsJudgeSender {
    HttpsJudgeSender::new(HttpsJudgeSenderOptions {
        destination: destination.into(),
        auth,
        headers: IndexMap::from([("provider-version".to_owned(), "2026-01-01".to_owned())]),
        fetch: Some(loopback()),
    })
    .unwrap()
}

/// Leases `value`, pinned to `pinned`, for as long as `consume` takes.
async fn with_key(
    value: &str,
    pinned: &str,
    consume: impl AsyncFnOnce(JudgeSecretCredential) -> Result<String> + 'static,
) -> Result<String> {
    let secrets = serde_json::from_value(json!({
        "judge-key": { "host": "local", "provider": "env", "name": "X", "destination": pinned },
    }))
    .unwrap();
    let secrets: orrery_model::SecretsConfig = secrets;
    let authorize: AuthorizeSecretUse = Rc::new(|_| Box::pin(async { Ok(()) }));
    let value = value.to_owned();
    let service = SecretJudgeCredentials::new(SecretJudgeCredentialOptions {
        secrets: Rc::new(move || Some(secrets.clone())),
        host: serde_json::from_value(json!({ "id": "local", "type": "local" })).unwrap(),
        authorize,
        authorized_now: Rc::new(|_| true),
        agent_id: "agent-a".into(),
        read: Some(Rc::new(move |_, _, _| {
            let value = value.clone();
            Box::pin(async move { Ok(value) })
        })),
    });
    let usage = JudgeCredentialUse {
        purpose: JUDGE_DISCLOSURE_PURPOSE.into(),
        destination: pinned.into(),
        grant_ref: "g".into(),
    };
    let consume: ConsumeCredential = Box::new(move |credential| Box::pin(consume(credential)));
    service
        .with_credential(&judge_secret_ref("judge-key"), &usage, &signal(), consume, None)
        .await
}

struct Post<'a> {
    provider: &'a Provider,
    auth: HttpsJudgeAuth,
    frame: &'a str,
    key: &'a str,
    signal: AbortSignal,
    max_response_bytes: i64,
}

impl<'a> Post<'a> {
    fn to(provider: &'a Provider) -> Self {
        Self {
            provider,
            auth: HttpsJudgeAuth::Bearer,
            frame: "{}",
            key: KEY,
            signal: signal(),
            max_response_bytes: 1_024,
        }
    }

    async fn send(self) -> Result<String> {
        let sender = sender(&self.provider.destination, self.auth);
        let (frame, signal, max_response_bytes) = (self.frame.to_owned(), self.signal, self.max_response_bytes);
        with_key(self.key, &self.provider.destination, async move |credential| {
            sender
                .send(JudgeDelivery {
                    frame,
                    credential,
                    signal,
                    max_response_bytes,
                })
                .await
        })
        .await
    }

    async fn failure(self) -> JudgeSenderFailed {
        failed(&self.send().await.unwrap_err())
    }
}

fn failed(error: &OrreryError) -> JudgeSenderFailed {
    *error.downcast_ref::<JudgeSenderFailed>().unwrap()
}

#[test]
fn posts_the_frame_once_with_the_key_only_in_the_auth_header() {
    local(async {
        let provider = Provider::answering(200, &[JSON], r#"{"ok":true}"#).await;
        let frame = r#"{"schema":"é","requestId":"r1"}"#;
        let answer = Post {
            frame,
            ..Post::to(&provider)
        };
        assert_eq!(answer.send().await.unwrap(), r#"{"ok":true}"#);
        let seen = provider.seen.borrow()[0].clone();
        assert_eq!((seen.method.as_str(), seen.path.as_str()), ("POST", "/v1/judge"));
        assert_eq!(seen.body, frame);
        for (name, value) in [
            ("authorization", format!("Bearer {KEY}")),
            ("content-type", "application/json".into()),
            ("accept", "application/json".into()),
            ("accept-encoding", "identity".into()),
            ("provider-version", "2026-01-01".into()),
            ("connection", "close".into()),
            ("content-length", frame.len().to_string()),
        ] {
            assert_eq!(seen.header(name), Some(value.as_str()), "{name}");
        }
        assert_eq!(seen.header("x-api-key"), None);
        assert_eq!(provider.seen.borrow().len(), 1);

        let answer = Post {
            auth: HttpsJudgeAuth::XApiKey,
            ..Post::to(&provider)
        };
        answer.send().await.unwrap();
        let seen = provider.seen.borrow()[1].clone();
        assert_eq!(
            (seen.header("x-api-key"), seen.header("authorization")),
            (Some(KEY), None)
        );

        let bearer = sender(&provider.destination, HttpsJudgeAuth::Bearer);
        assert_eq!(bearer.destination(), provider.destination);
        assert!(
            bearer
                .version()
                .starts_with(&format!("{HTTPS_JUDGE_SENDER_VERSION}:sha256:"))
        );
        assert_ne!(
            bearer.version(),
            sender(&provider.destination, HttpsJudgeAuth::XApiKey).version()
        );
    });
}

#[test]
fn refuses_any_other_answer_with_a_fixed_code_after_one_request() {
    use JudgeSenderFailure::{ContentEncoding, ContentType, HttpStatus, MalformedUtf8, ResponseTooLarge};
    local(async {
        let elsewhere = ("location", "https://elsewhere.invalid/");
        let leak: &[u8] = br#"{"error":{"message":"sk-leak"}}"#;
        let cases: [(u16, &[(&str, &str)], &[u8], JudgeSenderFailure, Option<u16>); 12] = [
            (302, &[elsewhere, JSON], leak, HttpStatus, Some(302)),
            (500, &[JSON], leak, HttpStatus, Some(500)),
            (401, &[JSON], leak, HttpStatus, Some(401)),
            (429, &[JSON], leak, HttpStatus, Some(429)),
            (201, &[JSON], leak, HttpStatus, Some(201)),
            (200, &[("content-type", "text/html")], b"{}", ContentType, None),
            (200, &[("content-type", "application/jsonp")], b"{}", ContentType, None),
            (200, &[], b"{}", ContentType, None),
            (200, &[JSON, ("content-encoding", "gzip")], b"{}", ContentEncoding, None),
            (200, &[JSON], b"{\xff}", MalformedUtf8, None),
            (
                200,
                &[JSON, ("content-length", "5000")],
                &[b'x'; 5_000],
                ResponseTooLarge,
                None,
            ),
            (200, &[JSON], &[b'x'; 1_025], ResponseTooLarge, None),
        ];
        for (status, headers, body, code, kept) in cases {
            let provider = Provider::answering(status, headers, body).await;
            let error = Post::to(&provider).send().await.unwrap_err();
            assert_eq!(failed(&error), JudgeSenderFailed { code, status: kept });
            assert!(!format!("{error:?} {error}").contains("sk-leak"));
            assert!(!error.message().contains(&status.to_string()));
            assert_eq!(provider.seen.borrow().len(), 1, "{status} {code:?}");
        }
        for headers in [
            ("content-type", "Application/JSON; charset=utf-8"),
            ("content-type", "application/json;"),
        ] {
            let provider = Provider::answering(200, &[headers, ("content-encoding", "Identity")], "{}").await;
            assert_eq!(Post::to(&provider).send().await.unwrap(), "{}");
        }
        let provider = Provider::answering(200, &[JSON], vec![b'x'; 1_024]).await;
        assert_eq!(Post::to(&provider).send().await.unwrap().len(), 1_024);
    });
}

#[test]
fn keeps_a_status_only_for_an_http_status_failure_and_only_a_real_one() {
    let kept = |code, status| JudgeSenderFailed::new(code, Some(status)).status;
    assert_eq!(kept(JudgeSenderFailure::Network, 500), None);
    assert_eq!(kept(JudgeSenderFailure::HttpStatus, 99), None);
    assert_eq!(kept(JudgeSenderFailure::HttpStatus, 600), None);
    assert_eq!(kept(JudgeSenderFailure::HttpStatus, 503), Some(503));
}

#[test]
fn cuts_off_a_streamed_body_past_the_bound() {
    local(async {
        let head = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n";
        let handler: Handler = Rc::new(move |_, mut stream| {
            Box::pin(async move {
                use tokio::io::AsyncWriteExt;
                stream.write_all(head).await.unwrap();
                let chunk = format!("200\r\n{}\r\n", "x".repeat(512));
                while stream.write_all(chunk.as_bytes()).await.is_ok() {
                    tokio::task::yield_now().await;
                }
            })
        });
        let provider = Provider::start("/v1/judge", handler).await;
        let post = Post {
            max_response_bytes: 2_048,
            ..Post::to(&provider)
        };
        assert_eq!(post.failure().await.code, JudgeSenderFailure::ResponseTooLarge);
    });
}

#[test]
fn never_carries_the_providers_words_or_the_key_into_the_failure() {
    local(async {
        let handler: Handler = Rc::new(|seen, stream| {
            let key = seen.header("authorization").unwrap().to_owned();
            let answer = response(401, &[JSON, ("x-echo", &key)], format!("bad key {key}").as_bytes());
            Box::pin(async move { send(stream, &answer).await })
        });
        let provider = Provider::start("/v1/judge", handler).await;
        let error = Post::to(&provider).send().await.unwrap_err();
        let text = format!("{error} {error:?} {:?}", failed(&error));
        assert!(!text.contains(KEY) && !text.contains("bad key"), "{text}");
    });
}

#[test]
fn settles_at_once_when_cancelled_and_closes_the_connection() {
    local(async {
        let closed = Rc::new(Cell::new(false));
        let gone = Rc::clone(&closed);
        let handler: Handler = Rc::new(move |_, mut stream| {
            let gone = Rc::clone(&gone);
            Box::pin(async move {
                // Nothing is answered: the read ends only when the client hangs up.
                let _ = stream.read(&mut [0; 1]).await;
                gone.set(true);
            })
        });
        let provider = Provider::start("/v1/judge", handler).await;
        let controller = AbortController::new();
        let post = Post {
            signal: controller.signal(),
            ..Post::to(&provider)
        };
        let (failed, ()) = tokio::join!(post.failure(), async {
            until(|| provider.seen.borrow().len() == 1).await;
            controller.abort_default();
        });
        assert_eq!(failed.code, JudgeSenderFailure::Cancelled);
        until(|| closed.get()).await;

        let post = Post {
            signal: aborted(),
            ..Post::to(&provider)
        };
        assert_eq!(post.failure().await.code, JudgeSenderFailure::Cancelled);
        assert_eq!(provider.seen.borrow().len(), 1);
    });
}

#[test]
fn is_a_network_failure_when_the_server_hangs_up_or_is_not_there() {
    local(async {
        let cut = [
            &b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n"[..],
            br#"{"partial":"#,
        ]
        .concat();
        let handler: Handler = Rc::new(move |_, stream| {
            let cut = cut.clone();
            Box::pin(async move { send(stream, &cut).await })
        });
        let provider = Provider::start("/v1/judge", handler).await;
        assert_eq!(Post::to(&provider).failure().await.code, JudgeSenderFailure::Network);
        let nobody = Provider {
            // Nothing listens on the discard port here.
            destination: "https://127.0.0.1:9/v1".into(),
            seen: Rc::default(),
        };
        assert_eq!(Post::to(&nobody).failure().await.code, JudgeSenderFailure::Network);
    });
}

#[test]
fn sends_nothing_with_a_key_that_is_not_for_it_or_could_split_a_header() {
    local(async {
        let provider = Provider::answering(200, &[JSON], "{}").await;
        for key in ["", "sk-a\r\nx-injected: 1", "sk a", "sk-é", &"k".repeat(4_097)] {
            let post = Post {
                key,
                ..Post::to(&provider)
            };
            assert_eq!(
                post.failure().await.code,
                JudgeSenderFailure::CredentialInvalid,
                "{key:?}"
            );
        }
        let delivery = |credential| JudgeDelivery {
            frame: "{}".into(),
            credential,
            signal: signal(),
            max_response_bytes: 1_024,
        };
        let other = sender(&provider.destination, HttpsJudgeAuth::Bearer);
        let mismatched = with_key(KEY, "https://other.example/", async move |credential| {
            other.send(delivery(credential)).await
        });
        assert_eq!(
            failed(&mismatched.await.unwrap_err()).code,
            JudgeSenderFailure::CredentialMismatch
        );
        // A lease that has ended.
        let kept = Rc::new(Cell::new(None));
        let handle = Rc::clone(&kept);
        with_key(KEY, &provider.destination, async move |credential| {
            handle.set(Some(credential));
            tokio::time::sleep(Duration::ZERO).await;
            Ok(String::new())
        })
        .await
        .unwrap();
        let late = sender(&provider.destination, HttpsJudgeAuth::Bearer);
        let error = late.send(delivery(kept.take().unwrap())).await.unwrap_err();
        assert_eq!(failed(&error).code, JudgeSenderFailure::CredentialInvalid);
        assert!(provider.seen.borrow().is_empty());
    });
}
