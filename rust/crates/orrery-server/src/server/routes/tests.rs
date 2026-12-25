//! `packages/daemon/test/link-proof-2011.test.ts`: who may ask for a proof. In here because each
//! connection must report the peer the test names, and the limiter's clock must stand still.

use std::cell::Cell;
use std::rc::Rc;

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::link_proof::{LINK_PROOF_ANSWERS_PER_MINUTE, LinkProver, link_proof_nonce};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::session_tokens::SessionToolsets;
use orrery_auth::transport::{LoopbackAuthOptions, TokenAuthOptions};
use orrery_auth::{AuthorizerOptions, DaemonAuthOptions};
use orrery_base::Json;
use orrery_protocol::generated::remotes::{LINK_PROOF_CREDENTIAL_HEADER, LINK_PROOF_NONCE_HEADER};
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::http::{Acceptor, HttpServer, listen_tcp};
use crate::server::NoResources;

/// A peer address that is not loopback: TEST-NET-1, reserved for documentation (RFC 5737).
const OUTWARD: &str = "192.0.2.10";

/// Proves nothing, and counts how often the credential store would have been read.
#[derive(Default)]
struct Asked(Cell<i64>);

impl LinkProver for Asked {
    fn link_proof(&self, _credential_id: &str, _nonce: &str, _workspace_id: &str) -> String {
        self.0.set(self.0.get() + 1);
        "p".repeat(43)
    }
}

struct Fixture {
    server: Rc<HttpServer>,
    port: u16,
    store: Rc<Asked>,
    audit: Rc<MemoryAuditSink>,
}

struct Reply {
    status: u16,
    head: String,
    body: Json,
}

/// A listener with the rules of one bound to `host`, which may trust a `proxy`. `peer` is what every
/// connection reports.
async fn start(host: &str, proxy: Option<&str>, peer: &'static str) -> Fixture {
    let audit = Rc::new(MemoryAuditSink::default());
    let auth = DaemonAuthOptions::Token(TokenAuthOptions {
        audit: Some(audit.clone()),
        trusted_proxies: proxy.into_iter().map(str::to_owned).collect(),
        ..TokenAuthOptions::new(
            Rc::new(CredentialStore::in_memory().unwrap()),
            OwnershipStore::in_memory(),
            Rc::new(NoResources),
        )
    });
    let authorizer = Authorizer::new(AuthorizerOptions {
        audit: Some(audit.clone()),
        ..AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory())
    });
    let gate = Rc::new(TransportGate::new(auth, host, authorizer.clone()).unwrap());
    let store = Rc::<Asked>::default();
    let routes = Rc::new(Routes {
        methods: Rc::default(),
        ctx: MethodContext::default(),
        authorizer,
        session_tools: None,
        link_proof: Some(LinkProofRoute {
            prover: store.clone(),
            workspace_id: "11111111-1111-4111-8111-111111111111".to_owned(),
            limit: ReadLimiter::with(Rc::new(|| 0.0), LINK_PROOF_ANSWERS_PER_MINUTE, 60_000),
        }),
        dashboard: None,
    });
    let handler = routes.handler(gate, Listener::Main, None);
    let acceptor = Acceptor::Tcp(listen_tcp("127.0.0.1", 0).await.unwrap());
    let port = acceptor.port().unwrap();
    let from_peer: HttpHandler = Rc::new(move |mut request| {
        request.head.remote_address = Some(peer.to_owned());
        handler(request)
    });
    Fixture {
        server: Rc::new(HttpServer::serve(acceptor, from_peer)),
        port,
        store,
        audit,
    }
}

impl Fixture {
    async fn ask(&self, headers: &[(&str, &str)]) -> Reply {
        let mut request = format!(
            "POST /link/proof HTTP/1.1\r\nhost: 127.0.0.1:{}\r\nconnection: close\r\n",
            self.port
        );
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("content-length: 0\r\n\r\n");
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answered = String::new();
        stream.read_to_string(&mut answered).await.unwrap();
        let (head, body) = answered.split_once("\r\n\r\n").unwrap();
        Reply {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head: head.to_ascii_lowercase(),
            body: orrery_js::json::parse(body).unwrap(),
        }
    }

    async fn ask_well_formed(&self, more: &[(&str, &str)]) -> Reply {
        let nonce = link_proof_nonce().unwrap();
        let mut headers = vec![
            (LINK_PROOF_CREDENTIAL_HEADER, "AAAAAAAAAAAA"),
            (LINK_PROOF_NONCE_HEADER, &nonce),
        ];
        headers.extend(more);
        self.ask(&headers).await
    }

    fn reasons(&self) -> Vec<String> {
        let records = self.audit.records.borrow();
        records.iter().map(|record| record.reason.clone().unwrap()).collect()
    }
}

fn assert_forbidden(reply: &Reply) {
    assert_eq!(reply.status, 403);
    assert_eq!(reply.body["ok"], json!(false));
    assert_eq!(reply.body["id"], json!(0));
    assert_eq!(reply.body["error"]["code"], json!("AUTH_FORBIDDEN"));
}

fn run(test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, test);
}

#[test]
fn refuses_a_peer_that_is_not_loopback_on_a_listener_bound_beyond_it_before_the_store_is_read() {
    run(async {
        let daemon = start("0.0.0.0", Some("203.0.113.7"), OUTWARD).await;
        let reply = daemon.ask_well_formed(&[]).await;
        assert_forbidden(&reply);
        assert!(reply.head.contains("\r\nconnection: close"));
        assert_eq!(daemon.store.0.get(), 0);
        assert_eq!(daemon.reasons(), ["link-proof-peer-not-loopback"]);
        assert_eq!(daemon.audit.records.borrow()[0].remote.as_deref(), Some(OUTWARD));
        daemon.server.close().await;
    });
}

#[test]
fn refuses_a_loopback_peer_that_is_a_trusted_proxy_it_relays_requests_from_elsewhere() {
    run(async {
        let daemon = start("0.0.0.0", Some("127.0.0.1"), "127.0.0.1").await;
        let relayed = [("x-forwarded-proto", "https"), ("x-forwarded-for", "198.51.100.4")];
        assert_forbidden(&daemon.ask_well_formed(&relayed).await);
        assert_eq!(daemon.store.0.get(), 0);
        assert_eq!(daemon.reasons(), ["link-proof-peer-is-proxy"]);
        daemon.server.close().await;
    });
}

#[test]
fn refuses_past_the_bound_with_429_and_reads_no_store_for_a_refused_request() {
    run(async {
        let daemon = start("127.0.0.1", None, "127.0.0.1").await;
        for _ in 0..LINK_PROOF_ANSWERS_PER_MINUTE {
            assert_eq!(daemon.ask_well_formed(&[]).await.status, 200);
        }
        let refused = daemon.ask_well_formed(&[]).await;
        assert_eq!(refused.status, 429);
        assert_eq!(refused.body["ok"], json!(false));
        assert_eq!(refused.body["error"]["code"], json!("RATE_LIMITED"));
        assert_eq!(refused.body["error"]["details"]["retryable"], json!(true));
        assert!(refused.head.contains("\r\nretry-after: 1"));
        assert!(refused.head.contains("\r\nconnection: close"));
        // Every answered request read the store once; the refused one did not.
        assert_eq!(daemon.store.0.get(), LINK_PROOF_ANSWERS_PER_MINUTE);
        // Malformed requests count against the bound too, and are refused before their headers are parsed.
        assert_eq!(daemon.ask(&[]).await.status, 429);
        assert_eq!(daemon.store.0.get(), LINK_PROOF_ANSWERS_PER_MINUTE);
        assert_eq!(daemon.reasons(), ["link-proof-rate-limited", "link-proof-rate-limited"]);
        daemon.server.close().await;
    });
}

/// The caller of `/session-rpc` has shown no token before its body is read.
#[test]
fn answers_408_to_a_caller_whose_body_does_not_come() {
    orrery_testkit::local_paused(async {
        let auth = DaemonAuthOptions::LoopbackUnauthenticated(LoopbackAuthOptions::default());
        let resolver = AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory());
        let authorizer = Authorizer::new(resolver);
        let gate = Rc::new(TransportGate::new(auth, "127.0.0.1", authorizer.clone()).unwrap());
        let routes = Rc::new(Routes {
            methods: Rc::default(),
            ctx: MethodContext::default(),
            authorizer,
            session_tools: Some(SessionRpcOptions {
                tokens: Rc::default(),
                toolsets: SessionToolsets::default(),
                audit: None,
            }),
            link_proof: None,
            dashboard: None,
        });
        let handler = routes.handler(gate, Listener::Main, None);
        for path in ["/rpc", SESSION_RPC_PATH] {
            let mut caller = crate::http::tests::connect(handler.clone());
            let head = format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n\r\n{{");
            caller.write_all(head.as_bytes()).await.unwrap();
            let started = tokio::time::Instant::now();
            let mut answered = String::new();
            caller.read_to_string(&mut answered).await.unwrap();
            assert_eq!(started.elapsed().as_secs(), 300, "{path}");
            assert!(answered.starts_with("HTTP/1.1 408 Request Timeout\r\nconnection: close\r\n"));
            assert!(answered.ends_with("\r\n\r\n"));
        }
    });
}
