//! What the daemon does on a connection beside answering well-formed requests: refused bodies, callers
//! that go away, and connections that come while it closes. The parts that need stopped time are tested
//! in http/tests.rs and ws.rs.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::session_tokens::{
    SessionSubject, SessionTokenClaims, SessionTokenRequest, SessionTokenStore, SessionToolset, SessionToolsets,
};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{
    Authorizer, AuthorizerOptions, DaemonAuthOptions, MethodContext, MethodTable, SubscriptionSource, TransportGate,
};
use orrery_base::{AbortSignal, OrreryError, Promise, Resolver, Result, Subscription, json};
use orrery_js::json::stringify;
use orrery_model::OrreryEvent;
use orrery_protocol::DaemonCapability;
use orrery_protocol::generated::peers::PEERS_TOOL_CALL_METHOD;
use orrery_protocol::generated::session_tools::{SessionToolCallParams, SessionToolCallResult, SessionToolDefinition};
use orrery_protocol::session_tools::SessionToolsetName;
use orrery_server::http::{Acceptor, HttpServer, listen_tcp};
use orrery_server::socket::{SocketEndpoint, SocketOptions};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, SessionRpcOptions, start_daemon};
use orrery_testkit::settle;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use crate::security_harness::issue_only;
use crate::support::{Client, Feed, hello, loopback, request, run, sources};

async fn with_socket() -> DaemonHandle {
    let mut sources = sources();
    sources.source = Some(Feed::new());
    start_daemon(DaemonOptions::new(sources, loopback())).await.unwrap()
}

async fn connect(daemon: &DaemonHandle) -> TcpStream {
    TcpStream::connect((daemon.host.as_str(), daemon.port)).await.unwrap()
}

/// A request to the daemon, with its own `Host`.
fn asking(daemon: &DaemonHandle, line: &str, headers: &str, body: &str) -> String {
    let host = format!("Host: {}:{}\r\n", daemon.host, daemon.port);
    let length = format!("Content-Length: {}\r\n", body.len());
    format!("{line} HTTP/1.1\r\n{host}{length}{headers}\r\n{body}")
}

/// All that comes back until the daemon ends the connection.
async fn rest(mut stream: TcpStream) -> String {
    let mut got = Vec::new();
    let ended = timeout(Duration::from_secs(5), stream.read_to_end(&mut got)).await;
    ended.expect("the connection is still open").unwrap();
    String::from_utf8(got).unwrap()
}

// ---------------------------------------------------------------- a body that is refused

/// The caller sends its whole body before it reads: had the daemon closed with some of it unread, the
/// connection would have been reset and the answer lost. Unless the caller itself is refused, the
/// connection stays, and the next request on it is answered.
#[test]
fn answers_a_caller_whose_body_it_does_not_take() {
    run(async {
        let daemon = with_socket().await;
        let body = "x".repeat(5_000_000);
        let elsewhere = asking(&daemon, "POST /rpc", "", &body).replace("Host: ", "Host: elsewhere.");
        for (request, status, code, stays) in [
            (elsewhere, "403 Forbidden", "AUTH_FORBIDDEN", false),
            (
                asking(&daemon, "POST /rpc", "", &body),
                "413 Payload Too Large",
                "body too large",
                true,
            ),
            (
                asking(&daemon, "POST /nowhere", "", &body),
                "404 Not Found",
                "PROTOCOL_METHOD",
                true,
            ),
        ] {
            let mut stream = connect(&daemon).await;
            stream.write_all(request.as_bytes()).await.unwrap();
            if stays {
                let next = asking(&daemon, "GET /health", "Connection: close\r\n", "");
                stream.write_all(next.as_bytes()).await.unwrap();
            }
            let answer = rest(stream).await;
            assert!(answer.starts_with(&format!("HTTP/1.1 {status}\r\n")), "{answer}");
            let (first, next) = answer.split_once("}HTTP/1.1 ").unwrap_or((&answer, ""));
            let connection = if stays { "keep-alive" } else { "close" };
            assert!(first.contains(&format!("\r\nconnection: {connection}\r\n")), "{answer}");
            assert!(first.contains(code), "{answer}");
            assert_eq!(next.ends_with(r#"{"ok":true}"#), stays, "{answer}");
        }
        daemon.close().await.unwrap();
    });
}

#[test]
fn answers_400_to_a_body_that_is_cut_short_or_is_not_one() {
    run(async {
        let daemon = with_socket().await;
        let whole = asking(&daemon, "POST /rpc", "", "{}");
        let cut = whole.replace("Content-Length: 2", "Content-Length: 3");
        let chunks = whole.replace("Content-Length: 2", "Transfer-Encoding: chunked");
        for request in [cut, chunks] {
            let mut stream = connect(&daemon).await;
            stream.write_all(request.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            let answer = rest(stream).await;
            assert!(
                answer.starts_with("HTTP/1.1 400 Bad Request\r\nconnection: close\r\n"),
                "{answer}"
            );
            assert!(answer.ends_with("\r\n\r\n"), "{answer}");
        }
        daemon.close().await.unwrap();
    });
}

// ---------------------------------------------------------------- the request as it was sent

#[test]
fn does_not_take_a_target_with_a_fragment_for_the_path_before_it() {
    run(async {
        let daemon = with_socket().await;
        for (line, status) in [
            ("GET /health", "200"),
            ("GET /health?x#y", "200"),
            ("GET /health#x", "404"),
            ("POST /rpc#x", "404"),
        ] {
            let mut stream = connect(&daemon).await;
            let request = asking(&daemon, line, "Connection: close\r\n", "");
            stream.write_all(request.as_bytes()).await.unwrap();
            let answer = rest(stream).await;
            assert!(answer.starts_with(&format!("HTTP/1.1 {status} ")), "{line}: {answer}");
        }
        daemon.close().await.unwrap();
    });
}

/// What a client says to become a WebSocket.
const UPGRADE: &str = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
                       Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";

/// Until the connection is a WebSocket, Node writes these answers itself, or its `ws` package does.
#[test]
fn answers_an_upgrade_as_node_does() {
    run(async {
        let daemon = with_socket().await;
        let asked = asking(&daemon, "GET /socket", UPGRADE, "");
        let hostless = asked.replace("Host: ", "X-Host: ");
        for (request, status) in [
            (asked.clone(), "101 Switching Protocols"),
            // A proxy may speak HTTP/1.0 to the daemon, and still carry WebSockets.
            (asked.replace("HTTP/1.1", "HTTP/1.0"), "101 Switching Protocols"),
            // Node's own answer to a request without a host is 400. An upgrade gets the daemon's.
            (hostless.clone(), "403 Forbidden"),
            (hostless.replace("HTTP/1.1", "HTTP/1.0"), "403 Forbidden"),
            (asked.replace("GET /", "POST /"), "405 Method Not Allowed"),
            // No upgrade, so nothing but a request.
            (hostless.replace("Upgrade: websocket\r\n", ""), "400 Bad Request"),
        ] {
            let mut stream = connect(&daemon).await;
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut got = Vec::new();
            while !got.windows(4).any(|end| end == b"\r\n\r\n") {
                let read = timeout(Duration::from_secs(5), stream.read_buf(&mut got)).await;
                assert!(read.expect("no answer").unwrap() > 0, "{request}");
            }
            let got = String::from_utf8(got).unwrap();
            assert!(got.starts_with(&format!("HTTP/1.1 {status}\r\n")), "{request}{got}");
            assert_eq!(got.contains("\r\ndate: "), status.starts_with("400"), "{request}{got}");
        }
        daemon.close().await.unwrap();
    });
}

/// Without a socket there is nobody to take an upgrade: it is a request like any other.
#[test]
fn takes_an_upgrade_for_a_request_where_there_is_no_socket() {
    run(async {
        let daemon = start_daemon(DaemonOptions::new(sources(), loopback())).await.unwrap();
        let asked = asking(&daemon, "GET /health", &format!("{UPGRADE}Expect: x\r\n"), "");
        for (request, status) in [
            (asked.replace("Expect: x\r\n", ""), "200 OK"),
            (asked.replace("Host: ", "X-Host: "), "400 Bad Request"),
            (asked, "417 Expectation Failed"),
        ] {
            let mut stream = connect(&daemon).await;
            stream.write_all(request.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            let answer = rest(stream).await;
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {status}\r\n")),
                "{request}{answer}"
            );
        }
        daemon.close().await.unwrap();
    });
}

/// One message in the same write as the handshake: it waits until the connection is a WebSocket.
#[test]
fn keeps_what_a_client_sends_before_its_upgrade_is_answered() {
    run(async {
        let daemon = with_socket().await;
        let mut stream = connect(&daemon).await;
        let mut sent = asking(&daemon, "GET /socket", UPGRADE, "").into_bytes();
        // A text message, masked with zeros.
        sent.extend([0x81, 0x80 | 4, 0, 0, 0, 0]);
        sent.extend(b"nope");
        stream.write_all(&sent).await.unwrap();
        let mut got = Vec::new();
        while !String::from_utf8_lossy(&got).contains("not a protocol message") {
            let read = timeout(Duration::from_secs(5), stream.read_buf(&mut got)).await;
            assert!(read.expect("the message has no answer").unwrap() > 0, "{got:?}");
        }
        assert!(got.starts_with(b"HTTP/1.1 101 Switching Protocols\r\n"));
        daemon.close().await.unwrap();
    });
}

// ---------------------------------------------------------------- a caller that goes away

/// `printf … | nc -N`.
#[test]
fn answers_a_caller_that_ends_its_side_after_its_request() {
    run(async {
        let daemon = with_socket().await;
        let asked = asking(&daemon, "POST /rpc", "", &stringify(&hello(1)));
        for (request, answered) in [
            (asked, r#""id":1,"ok":true"#),
            (asking(&daemon, "GET /health", "", ""), r#"{"ok":true}"#),
        ] {
            let mut stream = connect(&daemon).await;
            stream.write_all(request.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            let answer = rest(stream).await;
            assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
            assert!(answer.contains(answered), "{answer}");
        }
        daemon.close().await.unwrap();
    });
}

/// A toolset whose call says when it has begun, and ends when its signal aborts.
struct UntilAborted {
    begun: Resolver<AbortSignal>,
    ended: Resolver<()>,
}

#[async_trait(?Send)]
impl SessionToolset for UntilAborted {
    async fn list(&self, _: &SessionTokenClaims, _: &AbortSignal) -> Result<Vec<SessionToolDefinition>> {
        Ok(Vec::new())
    }

    async fn call(
        &self,
        _: &SessionTokenClaims,
        _: SessionToolCallParams,
        signal: &AbortSignal,
        live: Rc<dyn Fn() -> bool>,
    ) -> Result<SessionToolCallResult> {
        assert!(live());
        self.begun.resolve(signal.clone());
        signal.wait().await;
        assert!(!live());
        self.ended.resolve(());
        Err(OrreryError::plain("aborted"))
    }
}

#[test]
fn aborts_a_session_tool_call_when_its_caller_goes_away() {
    run(async {
        for only_its_side in [false, true] {
            let tokens = Rc::new(SessionTokenStore::default());
            let (begun, begin) = Promise::with_resolver();
            let (ended, end) = Promise::with_resolver();
            let toolset = UntilAborted {
                begun: begin,
                ended: end,
            };
            let daemon = start_daemon(DaemonOptions {
                session_tools: Some(SessionRpcOptions {
                    tokens: tokens.clone(),
                    toolsets: SessionToolsets::from([(
                        SessionToolsetName::Peers,
                        Rc::new(toolset) as Rc<dyn SessionToolset>,
                    )]),
                    audit: None,
                }),
                ..DaemonOptions::new(sources(), loopback())
            });
            let daemon = daemon.await.unwrap();
            let subject = SessionSubject {
                kind: "peer-participant".to_owned(),
                id: "ppt_0000000000000000000000000A".to_owned(),
                generation: 1,
                attributes: None,
            };
            let issued = tokens.issue(SessionTokenRequest {
                toolset: SessionToolsetName::Peers,
                subject,
                pending: false,
            });
            let bearer = format!("Authorization: Bearer {}\r\n", issued.unwrap().secret);
            let params = json!({ "tool": "inbox_read", "callId": "c", "arguments": {} });
            let body = stringify(&request(1, PEERS_TOOL_CALL_METHOD, params));
            let mut stream = connect(&daemon).await;
            let call = asking(&daemon, "POST /session-rpc", &bearer, &body);
            stream.write_all(call.as_bytes()).await.unwrap();
            let signal = begun.await;
            settle().await;
            assert!(!signal.aborted());
            let stream = if only_its_side {
                stream.shutdown().await.unwrap();
                Some(stream)
            } else {
                drop(stream);
                None
            };
            let ended = timeout(Duration::from_secs(5), ended).await;
            ended.expect("the call was not told");
            if let Some(stream) = stream {
                assert!(rest(stream).await.contains(r#""ok":false"#));
            }
            daemon.close().await.unwrap();
        }
    });
}

// ---------------------------------------------------------------- closing

/// Each round asks for a WebSocket one turn further before the daemon closes, so that some requests are
/// let in while it does.
#[test]
fn leaves_no_socket_open_that_came_while_it_closed() {
    run(async {
        for turns in 0..60 {
            let daemon = with_socket().await;
            // Closing waits for this one, and the others come meanwhile.
            let _held = Client::open(&daemon).await;
            let url = daemon.socket_url.clone().unwrap();
            let opening = tokio::task::spawn_local(async move {
                let address = url.strip_prefix("ws://").unwrap().split('/').next().unwrap();
                let stream = TcpStream::connect(address).await.ok()?;
                let opened = tokio_tungstenite::client_async(url.as_str(), stream).await;
                opened.ok().map(|(socket, _)| socket)
            });
            for _ in 0..turns {
                tokio::task::yield_now().await;
            }
            daemon.close().await.unwrap();
            if let Some(mut socket) = opening.await.unwrap() {
                use futures_util::StreamExt as _;
                let ended = timeout(Duration::from_secs(1), async {
                    while let Some(Ok(_)) = socket.next().await {}
                });
                ended
                    .await
                    .unwrap_or_else(|_| panic!("a socket outlived the daemon, after {turns} turns"));
            }
        }
    });
}

/// Holds the look at the run that authorizes a subscription.
struct Held {
    entered: Cell<Option<Resolver<()>>>,
    release: Promise<()>,
}

#[async_trait(?Send)]
impl ResourceResolver for Held {
    async fn run(&self, _: &str) -> Result<Option<RunFacts>> {
        if let Some(entered) = self.entered.take() {
            entered.resolve(());
        }
        self.release.clone().await;
        Ok(Some(RunFacts {
            workflow_id: "gated".to_owned(),
            parent_run_id: None,
            dry_run: false,
            started_by: None,
            audience_run_id: None,
        }))
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        false
    }
}

/// Counts how often it was listened to.
#[derive(Default)]
struct Source(Cell<usize>);

#[async_trait(?Send)]
impl SubscriptionSource for Source {
    fn subscribe(&self, _: Rc<dyn Fn(&OrreryEvent)>, _: Option<&str>) -> Subscription {
        self.0.set(self.0.get() + 1);
        Subscription::new(|| {})
    }

    async fn events_range(&self, _: &str, _: Option<i64>, _: Option<i64>) -> Result<Vec<OrreryEvent>> {
        Ok(Vec::new())
    }
}

#[test]
fn attaches_nothing_to_a_connection_that_the_endpoint_has_closed_and_takes_no_other() {
    run(async {
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let token = issue_only(&credentials, "reader", &[Permission::RunsRead], RunScope::Owned)
            .await
            .token;
        let ownership = OwnershipStore::in_memory();
        ownership.record("run-1", "reader").unwrap();
        let (entered, enter) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        let resolver = Rc::new(Held {
            entered: Cell::new(Some(enter)),
            release: released,
        });
        let authorizer = Authorizer::new(AuthorizerOptions::new(resolver.clone(), ownership.clone()));
        let auth = DaemonAuthOptions::Token(TokenAuthOptions::new(credentials, ownership, resolver));
        let source = Rc::<Source>::default();
        let capabilities = vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe];
        let endpoint = SocketEndpoint::new(SocketOptions {
            methods: Rc::new(MethodTable::new()),
            ctx: MethodContext::default(),
            source: source.clone(),
            gate: Rc::new(TransportGate::new(auth, "127.0.0.1", authorizer.clone()).unwrap()),
            authorizer,
            models: Rc::new(MethodSources::new("0.0.0-test", capabilities)),
            dashboard_watches: None,
            dashboard_sign_ins: None,
            batch_ms: None,
            mobile_interval_ms: None,
        });
        let acceptor = Acceptor::Tcp(listen_tcp("127.0.0.1", 0).await.unwrap());
        let address = format!("127.0.0.1:{}", acceptor.port().unwrap());
        let upgrades = endpoint.clone();
        let server = HttpServer::serve(
            acceptor,
            Rc::new(move |request| {
                let reply = upgrades.upgrade(request);
                Box::pin(async move { reply })
            }),
        );
        let bearer = format!("Bearer {token}");
        let headers = [("authorization", bearer.as_str())];
        let mut client = Client::connect(&format!("ws://{address}/socket"), &headers).await;
        let subscribe = request(1, "subscribe", json!({ "runId": "run-1", "since": 0 }));
        client.send(Message::text(stringify(&subscribe))).await;
        entered.await;

        endpoint.close().await;
        release.resolve(());
        settle().await;
        assert_eq!(source.0.get(), 0);
        assert_eq!(client.closed().await, None);

        // The server is still there, and the endpoint takes no more connections.
        let mut late = TcpStream::connect(&address).await.unwrap();
        let handshake = format!(
            "GET /socket HTTP/1.1\r\nHost: {address}\r\nAuthorization: {bearer}\r\nConnection: Upgrade\r\n\
             Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        late.write_all(handshake.as_bytes()).await.unwrap();
        assert_eq!(rest(late).await, "");
        server.close().await;
    });
}
