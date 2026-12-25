//! There is no test of this file alone in the TypeScript: its suites drive it through whole daemons.
//! These hold it to what its comments promise, against a daemon the test plays over in-memory streams.

use std::cell::RefCell;

use orrery_testkit::{local, local_paused, settle};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::*;

/// The other ends of the streams the client opened.
#[derive(Clone, Default)]
struct Daemon(Rc<RefCell<Vec<Option<DuplexStream>>>>);

impl Daemon {
    fn connect(&self) -> StreamConnect {
        let daemon = self.clone();
        Rc::new(move || {
            let (near, far) = tokio::io::duplex(64 * 1024);
            daemon.0.borrow_mut().push(Some(far));
            Ok(Box::new(near))
        })
    }

    fn client(&self) -> RemoteDaemonClient {
        RemoteDaemonClient::new(RemoteClientOptions {
            connect: self.connect(),
            token: "orca1.id.secret".to_owned(),
            timeout_ms: None,
        })
    }

    fn opened(&self) -> usize {
        self.0.borrow().len()
    }

    fn take(&self, stream: usize) -> DuplexStream {
        self.0.borrow_mut()[stream].take().unwrap()
    }

    /// The next request on a stream, head and body.
    async fn request(&self, stream: usize) -> String {
        let mut far = self.take(stream);
        let text = read_request(&mut far).await;
        self.0.borrow_mut()[stream] = Some(far);
        text
    }

    async fn answer(&self, stream: usize, status: &str, body: &str) {
        let mut far = self.take(stream);
        let text = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        far.write_all(text.as_bytes()).await.unwrap();
        self.0.borrow_mut()[stream] = Some(far);
        settle().await;
    }

    async fn result(&self, stream: usize, result: Json) {
        let body = json!({ "kind": "response", "id": 1, "ok": true, "result": result });
        self.answer(stream, "200 OK", &body.to_string()).await;
    }
}

async fn read_request(far: &mut DuplexStream) -> String {
    let mut text = String::new();
    loop {
        let mut buffer = [0; 4096];
        let n = far.read(&mut buffer).await.unwrap();
        assert_ne!(n, 0, "the stream ended after {text:?}");
        text.push_str(std::str::from_utf8(&buffer[..n]).unwrap());
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head.lines().find_map(|line| line.strip_prefix("content-length: "));
            if body.len() >= length.map_or(0, |length| length.parse().unwrap()) {
                return text;
            }
        }
    }
}

fn call(
    client: &Rc<RemoteDaemonClient>,
    method: &'static str,
    options: CallOptions,
) -> orrery_base::Promise<Result<Json>> {
    let client = client.clone();
    orrery_base::Promise::spawn(async move { client.call(method, json!({}), options).await })
}

fn unreachable(answer: Result<Json>) -> String {
    let error = answer.unwrap_err();
    let unreachable = RemoteUnreachable::of(&error).expect("an answer never came");
    assert_eq!(
        error.message(),
        format!("{}: no answer from the remote daemon", unreachable.method)
    );
    unreachable.cause.message().to_owned()
}

#[test]
fn sends_the_credential_and_reads_the_result() {
    local(async {
        let daemon = Daemon::default();
        let client = Rc::new(daemon.client());
        let answer = call(&client, "runs.list", CallOptions::default());
        settle().await;
        let request = daemon.request(0).await;
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        let mut lines = head.lines();
        assert_eq!(lines.next(), Some("POST /rpc HTTP/1.1"));
        let headers: Vec<&str> = lines.collect();
        assert!(headers.contains(&"host: 127.0.0.1"));
        assert!(headers.contains(&"content-type: application/json"));
        assert!(headers.contains(&"authorization: Bearer orca1.id.secret"));
        assert_eq!(body, r#"{"kind":"request","id":1,"method":"runs.list","params":{}}"#);
        daemon.result(0, json!({ "runs": [] })).await;
        assert_eq!(answer.await.unwrap(), json!({ "runs": [] }));

        // The next call shares the stream.
        let answer = call(&client, "hello", CallOptions::default());
        settle().await;
        assert!(
            daemon
                .request(0)
                .await
                .ends_with(r#"{"kind":"request","id":2,"method":"hello","params":{}}"#)
        );
        daemon.result(0, json!(null)).await;
        assert_eq!(answer.await.unwrap(), json!(null));
        assert_eq!(daemon.opened(), 1);
    });
}

#[test]
fn tells_a_refusal_from_no_answer() {
    local(async {
        let daemon = Daemon::default();
        let client = Rc::new(daemon.client());
        let answer = call(&client, "runs.get", CallOptions::default());
        settle().await;
        daemon.request(0).await;
        let error = json!({ "code": "NOT_FOUND", "message": "no such run", "details": { "runId": "r1" } });
        let body = json!({ "kind": "response", "id": 1, "ok": false, "error": error });
        daemon.answer(0, "404 Not Found", &body.to_string()).await;
        let error = answer.await.unwrap_err();
        let fault = RemoteFault::of(&error).unwrap();
        assert_eq!(fault.code, "NOT_FOUND");
        assert_eq!(fault.detail("runId"), Some(&json!("r1")));
        assert_eq!(error.message(), "runs.get: NOT_FOUND: no such run");
        assert!(!error.is_orrery());

        for (status, body, cause) in [
            ("502 Bad Gateway", "{}", "HTTP 502 with no Orrery answer"),
            ("200 OK", r#"{"kind":"response"}"#, "HTTP 200 with no Orrery answer"),
        ] {
            let answer = call(&client, "runs.get", CallOptions::default());
            settle().await;
            daemon.request(0).await;
            daemon.answer(0, status, body).await;
            assert_eq!(unreachable(answer.await), cause);
        }
        let answer = call(&client, "runs.get", CallOptions::default());
        settle().await;
        daemon.request(0).await;
        daemon.answer(0, "200 OK", "<html>").await;
        assert!(unreachable(answer.await).contains("JSON"));
        assert_eq!(daemon.opened(), 1);
    });
}

#[test]
fn a_stream_that_cannot_open_or_breaks_is_no_answer() {
    local(async {
        let client = Rc::new(RemoteDaemonClient::new(RemoteClientOptions {
            connect: Rc::new(|| Err(OrreryError::plain("the tunnel is not open"))),
            token: String::new(),
            timeout_ms: None,
        }));
        assert_eq!(
            unreachable(call(&client, "hello", CallOptions::default()).await),
            "the tunnel is not open"
        );

        let daemon = Daemon::default();
        let client = Rc::new(daemon.client());
        let answer = call(&client, "hello", CallOptions::default());
        settle().await;
        daemon.request(0).await;
        drop(daemon.take(0));
        unreachable(answer.await);
        // The next call opens a stream of its own.
        let answer = call(&client, "hello", CallOptions::default());
        settle().await;
        assert_eq!(daemon.opened(), 2);
        daemon.request(1).await;
        daemon.result(1, json!(1)).await;
        assert_eq!(answer.await.unwrap(), json!(1));
    });
}

#[test]
fn a_call_that_ends_early_closes_its_connection() {
    local_paused(async {
        let daemon = Daemon::default();
        let client = Rc::new(daemon.client());
        assert_eq!(
            unreachable(call(&client, "hello", CallOptions::default()).await),
            "timed out"
        );
        assert_eq!(
            daemon.take(0).read_to_string(&mut String::new()).await.unwrap() > 0,
            true
        );

        let aborted = AbortController::new();
        let options = CallOptions {
            signal: Some(aborted.signal()),
            timeout_ms: None,
        };
        let answer = call(&client, "hello", options);
        settle().await;
        assert_eq!(daemon.opened(), 2);
        aborted.abort_default();
        assert_eq!(unreachable(answer.await), "aborted");
        assert!(daemon.take(1).read_to_string(&mut String::new()).await.unwrap() > 0);

        let answer = call(&client, "hello", CallOptions::default());
        settle().await;
        client.close();
        unreachable(answer.await);
        assert!(daemon.take(2).read_to_string(&mut String::new()).await.unwrap() > 0);
    });
}

#[test]
fn has_four_requests_under_way_at_most() {
    local(async {
        let daemon = Daemon::default();
        let client = Rc::new(daemon.client());
        let answers: Vec<_> = (0..6).map(|_| call(&client, "hello", CallOptions::default())).collect();
        settle().await;
        assert_eq!(daemon.opened(), 4);
        daemon.request(2).await;
        daemon.result(2, json!("third")).await;
        assert_eq!(answers[2].peek().unwrap().unwrap(), json!("third"));
        // The fifth goes out on the connection that is free again.
        assert!(daemon.request(2).await.contains(r#""id":5"#));
        assert_eq!(daemon.opened(), 4);
    });
}

#[test]
fn refuses_an_answer_past_the_limit() {
    local(async {
        let daemon = Daemon::default();
        let client = Rc::new(daemon.client());
        let answer = call(&client, "artifacts.read", CallOptions::default());
        settle().await;
        daemon.request(0).await;
        let mut far = daemon.take(0);
        let text = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", ANSWER_LIMIT + 1);
        far.write_all(text.as_bytes()).await.unwrap();
        let chunk = vec![b' '; 32 * 1024];
        while far.write_all(&chunk).await.is_ok() {}
        assert_eq!(unreachable(answer.await), "answer too large");
    });
}

#[test]
fn one_connection_is_one_stream() {
    local(async {
        let daemon = Daemon::default();
        let connection = Rc::new(daemon.client().one_connection());
        let call = |method: &'static str| {
            let connection = connection.clone();
            orrery_base::Promise::spawn(async move { connection.call(method, json!({})).await })
        };
        let (first, second) = (call("hello"), call("runs.list"));
        settle().await;
        assert_eq!(daemon.opened(), 1);
        daemon.request(0).await;
        daemon.result(0, json!(1)).await;
        assert_eq!(first.await.unwrap(), json!(1));
        daemon.request(0).await;
        daemon.result(0, json!(2)).await;
        assert_eq!(second.await.unwrap(), json!(2));
        drop(daemon.take(0));
        settle().await;
        assert_eq!(
            unreachable(call("runs.list").await),
            "the verified connection to the remote daemon is gone"
        );
        assert_eq!(daemon.opened(), 1);
    });
}

#[test]
fn sends_no_credential_until_the_daemon_is_confirmed() {
    local(async {
        let daemon = Daemon::default();
        let client = Rc::new(daemon.client());
        let refused = {
            let client = client.clone();
            orrery_base::Promise::spawn(async move {
                client
                    .confirmed_connection(async |ask| {
                        let headers = [("orrery-link-nonce", "n".to_owned())];
                        let (status, body) = ask.ask("/link/proof", headers, CallOptions::default()).await?;
                        assert_eq!((status, body), (404, None));
                        Err(OrreryError::plain("not the enrolled workspace"))
                    })
                    .await
                    .map(|_| ())
            })
        };
        settle().await;
        let request = daemon.request(0).await;
        assert!(request.starts_with("POST /link/proof HTTP/1.1\r\n"));
        assert!(request.contains("orrery-link-nonce: n\r\n"));
        assert!(!request.to_lowercase().contains("authorization"));
        daemon.answer(0, "404 Not Found", "no").await;
        assert_eq!(refused.await.unwrap_err().message(), "not the enrolled workspace");
        // The connection went with the refusal.
        assert_eq!(daemon.take(0).read(&mut [0; 16]).await.unwrap(), 0);

        let confirmed = {
            let client = client.clone();
            orrery_base::Promise::spawn(async move {
                let connection = client
                    .confirmed_connection(async |ask| {
                        let (status, body) = ask
                            .ask("/link/proof", [("x", String::new())], CallOptions::default())
                            .await?;
                        assert_eq!((status, body), (200, Some(json!({ "proof": "p" }))));
                        Ok(())
                    })
                    .await?;
                connection.call("hello", json!({})).await
            })
        };
        settle().await;
        daemon.request(1).await;
        daemon.answer(1, "200 OK", r#"{"proof":"p"}"#).await;
        assert!(
            daemon
                .request(1)
                .await
                .contains("authorization: Bearer orca1.id.secret\r\n")
        );
        daemon.result(1, json!(1)).await;
        assert_eq!(confirmed.await.unwrap(), json!(1));
        assert_eq!(daemon.opened(), 2);
    });
}
