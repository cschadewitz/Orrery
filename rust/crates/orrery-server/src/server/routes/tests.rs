//! `packages/daemon/test/link-proof-2011.test.ts`: who may ask for a proof. And of
//! `packages/daemon/test/dashboard-lan-2015.test.ts`, whom the dashboard's local network listener
//! answers. In here because each connection must report the peer the test names, and the limiter's
//! clock must stand still.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditEvent, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::link_proof::{LINK_PROOF_ANSWERS_PER_MINUTE, LinkProver, link_proof_nonce};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::session_tokens::SessionToolsets;
use orrery_auth::transport::{LoopbackAuthOptions, TokenAuthOptions};
use orrery_auth::{AuthorizerOptions, DaemonAuthOptions};
use orrery_base::Json;
use orrery_dashboard::dashboard::lan::{DashboardLanBind, DashboardLanOptions, DashboardLanPlatform, InterfaceAddress};
use orrery_dashboard::dashboard::lan_certificate::{LanCertificateSubject, LanTls, make_lan_certificate};
use orrery_dashboard::dashboard::options::{AssetSource, DashboardAsset, DashboardOptions, GivenSessionLimits};
use orrery_model::features::only_features;
use orrery_protocol::generated::remotes::{LINK_PROOF_CREDENTIAL_HEADER, LINK_PROOF_NONCE_HEADER};
use pretty_assertions::assert_eq;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;

use super::*;
use crate::http::{Acceptor, HttpServer, listen_tcp};
use crate::methods::MethodSources;
use crate::server::NoResources;
use crate::server::dashboard::{GuardedDispatch, dashboard_of, methods_of, mounted};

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

// ---------------------------------------------------------------- the local network listener

const LAN_ADDRESS: &str = "192.168.1.20";
/// A peer on the bound interface's own subnet.
const NEIGHBOUR: &str = "192.168.1.33";
const SHELL: &str = "<!doctype html><title>Orrery dashboard</title>";

/// A machine on 192.168.1.0/24, that opens the listener on loopback instead.
struct Machine;

#[async_trait(?Send)]
impl DashboardLanPlatform for Machine {
    fn network_interfaces(&self) -> Vec<InterfaceAddress> {
        vec![InterfaceAddress {
            name: "eth0".to_owned(),
            address: LAN_ADDRESS.to_owned(),
            netmask: "255.255.255.0".to_owned(),
            cidr: None,
            internal: false,
            scope_id: None,
        }]
    }

    async fn listen(&self, _host: &str, port: u16) -> std::io::Result<TcpListener> {
        TcpListener::bind(("127.0.0.1", port)).await
    }
}

/// A web bundle of one page.
struct Page;

impl AssetSource for Page {
    fn get(&self, path: &str) -> Option<DashboardAsset> {
        (path == "index.html").then(|| DashboardAsset {
            bytes: SHELL.into(),
            content_type: "text/html; charset=utf-8".into(),
            hash: "y".into(),
        })
    }
}

/// The dashboard's local network listener as `start_daemon` puts it together, over TLS.
struct LocalNetwork {
    server: HttpServer,
    port: u16,
    /// The address every request comes from until it is changed.
    peer: Rc<RefCell<&'static str>>,
    audit: Rc<MemoryAuditSink>,
    viewer: String,
    tls: Arc<ClientConfig>,
}

impl LocalNetwork {
    async fn start() -> Self {
        let _flag = only_features(&["daemon-dashboard"]);
        let subject = LanCertificateSubject {
            addresses: vec![LAN_ADDRESS.to_owned()],
            names: vec![],
        };
        let pair = make_lan_certificate(&subject, orrery_js::date::now()).unwrap();
        let tls = trusting(&pair);
        let option = DashboardOptions {
            assets: Rc::new(Page),
            listeners: vec![Listener::Lan],
            sessions: GivenSessionLimits::default(),
            ingress_origin: None,
            lan: Some(DashboardLanOptions {
                bind: DashboardLanBind {
                    address: LAN_ADDRESS.to_owned(),
                    port: 0,
                    names: vec![],
                    allow: vec!["10.1.0.0/16".to_owned()],
                    platform: Some(Rc::new(Machine)),
                },
                tls: pair,
            }),
        };

        let audit = Rc::new(MemoryAuditSink::default());
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let watcher = IssueOptions {
            principal: "watcher".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        let viewer = credentials.issue(watcher).await.unwrap().token;
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials, OwnershipStore::in_memory(), Rc::new(NoResources))
        });
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory())
        });
        let mut sources = MethodSources::new("0", vec![]);
        sources.identity = Some(create_daemon_identity("11111111-1111-4111-8111-111111111111"));
        let mount = mounted(Some(&option), &auth, "127.0.0.1", false).unwrap();
        let dashboard = dashboard_of(mount, None, &auth, &authorizer, &sources, 5000);
        let dashboard = dashboard.unwrap().unwrap();
        let methods = Rc::new(authorizer.guard(&methods_of(&dashboard, &sources)));
        let dispatch = GuardedDispatch {
            methods: methods.clone(),
            ctx: MethodContext::default(),
            authorizer: authorizer.clone(),
        };
        dashboard.serve(methods.clone(), Rc::new(dispatch));
        let gate = TransportGate::with(auth, "127.0.0.1", authorizer.clone(), None, dashboard.lan_profile());
        let lan = dashboard.lan().unwrap();
        let listener = lan.platform.listen(&lan.bind_host, 0).await.unwrap();
        let acceptor = Acceptor::Tls(listener, lan.tls.server_config().unwrap());
        let port = acceptor.port().unwrap();
        dashboard.lan_listening(port);

        let routes = Rc::new(Routes {
            methods,
            ctx: MethodContext::default(),
            authorizer,
            session_tools: None,
            link_proof: None,
            dashboard: Some(dashboard),
        });
        let handler = routes.handler(Rc::new(gate.unwrap()), Listener::Lan, None);
        let peer = Rc::new(RefCell::new(NEIGHBOUR));
        let reported = peer.clone();
        let from_peer: HttpHandler = Rc::new(move |mut request| {
            request.head.remote_address = Some((*reported.borrow()).to_owned());
            handler(request)
        });
        LocalNetwork {
            server: HttpServer::serve(acceptor, from_peer),
            port,
            peer,
            audit,
            viewer,
            tls,
        }
    }

    /// What a page of the listener's own origin is answered: the status and everything after it.
    async fn ask(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        let host = format!("{LAN_ADDRESS}:{}", self.port);
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: {host}\r\norigin: https://{host}\r\nx-orrery-dashboard: 1\r\n\
             content-type: application/json\r\nsec-fetch-site: same-origin\r\nconnection: close\r\n\
             content-length: {}\r\n\r\n{body}",
            body.len()
        );
        let stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        // The certificate must name the address the browser asked for, not the loopback socket.
        let asked = ServerName::try_from(LAN_ADDRESS).unwrap();
        let mut stream = TlsConnector::from(self.tls.clone())
            .connect(asked, stream)
            .await
            .unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answered = String::new();
        stream.read_to_string(&mut answered).await.unwrap();
        let (line, rest) = answered.split_once("\r\n").unwrap();
        (line.split(' ').nth(1).unwrap().parse().unwrap(), rest.to_owned())
    }

    async fn page(&self) -> (u16, String) {
        self.ask("GET", "/dashboard/", "").await
    }

    async fn sign_in(&self) -> (u16, String) {
        let credential = orrery_js::json::stringify(&json!({ "credential": self.viewer }));
        self.ask("POST", "/dashboard/api/session", &credential).await
    }
}

/// A browser that trusts this certificate alone.
fn trusting(pair: &LanTls) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    let own = CertificateDer::from_pem_slice(pair.cert.as_bytes()).unwrap();
    roots.add(own).unwrap();
    #[allow(deprecated, reason = "ring has no post-quantum key exchange")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions();
    Arc::new(config.unwrap().with_root_certificates(roots).with_no_client_auth())
}

#[test]
fn the_local_network_listener_serves_a_peer_in_its_ranges() {
    run(async {
        let lan = LocalNetwork::start().await;
        // The interface's own subnet, the same peer as an IPv6 socket names it, and the range the owner named.
        for (peer, remote) in [
            (NEIGHBOUR, NEIGHBOUR),
            ("::ffff:192.168.1.77", "192.168.1.77"),
            ("10.1.2.3", "10.1.2.3"),
        ] {
            *lan.peer.borrow_mut() = peer;
            let (status, page) = lan.page().await;
            assert_eq!(status, 200, "{peer}: {page}");
            assert!(page.ends_with(SHELL), "{peer}: {page}");
            let (status, session) = lan.sign_in().await;
            assert_eq!(status, 200, "{peer}: {session}");
            assert!(session.contains("__Host-orrery-dash="), "{peer}: {session}");
            let records = lan.audit.records.take();
            let [opened] = records.as_slice() else {
                panic!("{peer}: {records:?}")
            };
            assert_eq!(opened.event, AuditEvent::SessionOpened);
            assert_eq!(opened.remote.as_deref(), Some(remote));
        }
        lan.server.close().await;
    });
}

#[test]
fn the_local_network_listener_refuses_and_audits_a_peer_outside_its_ranges() {
    run(async {
        let lan = LocalNetwork::start().await;
        for outside in ["192.168.2.5", "203.0.113.9", "127.0.0.1", "100.101.102.1"] {
            *lan.peer.borrow_mut() = outside;
            for (status, refusal) in [lan.sign_in().await, lan.page().await] {
                assert_eq!(status, 403, "{outside}: {refusal}");
                assert!(refusal.contains("AUTH_FORBIDDEN"), "{outside}: {refusal}");
                assert!(!refusal.contains("set-cookie"), "{outside}: {refusal}");
            }
            let records = lan.audit.records.take();
            assert_eq!(records.len(), 2, "{outside}");
            for refused in records {
                assert_eq!(refused.event, AuditEvent::AuthnDenied);
                assert_eq!(refused.reason.as_deref(), Some("lan-peer-not-allowed"));
                assert_eq!(refused.remote.as_deref(), Some(outside));
            }
        }
        // The same listener serves a neighbour after them.
        *lan.peer.borrow_mut() = NEIGHBOUR;
        assert_eq!(lan.sign_in().await.0, 200);
        lan.server.close().await;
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
