//! `packages/daemon/test/dashboard-lan-2015.test.ts`: the dashboard's local network listener on a
//! running daemon, over TLS.
//!
//! The rules see a private address of a synthetic machine (`192.168.1.20` on `eth0`), while its
//! platform opens the socket on loopback, so nothing depends on the machine's own network. So every
//! request here comes from 127.0.0.1, a peer the listener refuses. What it answers a neighbour is in
//! orrery-dashboard's `routes_test.rs` and `security_test.rs`, where a request names its own peer.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::audit::{AuditEvent, AuditTransport};
use orrery_auth::transport::DaemonSecurityError;
use orrery_base::{OrreryError, json};
use orrery_dashboard::dashboard::lan::{DashboardLanBind, DashboardLanOptions, DashboardLanPlatform, InterfaceAddress};
use orrery_dashboard::dashboard::lan_certificate::{LanCertificateSubject, LanTls, make_lan_certificate};
use orrery_dashboard::dashboard::options::DashboardListener::{self, Lan, Main};
use orrery_dashboard::dashboard::options::DashboardOptions;
use orrery_js::{date, json::stringify};
use orrery_model::features::only_features;
use orrery_server::{DaemonOptions, DashboardLan, start_daemon};
use orrery_sys::crypto::sha256_hex;
use pretty_assertions::assert_eq;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::version::{TLS12, TLS13};
use rustls::{ClientConfig, RootCertStore, SupportedProtocolVersion};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::ask::assert_policy;
use crate::dashboard::{SESSION, WORKSPACE, dashboard_on, flag_on};
use crate::harness::{Harness, harness_with, rpc};
use crate::support::{Answered, TokenAuth, fetch_over, loopback, request, run, sources};

const ADDRESS: &str = "192.168.1.20";
const NAME: &str = "orrery.lan";

/// A machine on 192.168.1.0/24 and a tailnet, that opens every listener on loopback instead.
#[derive(Default)]
struct Machine {
    listened: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl DashboardLanPlatform for Machine {
    fn network_interfaces(&self) -> Vec<InterfaceAddress> {
        let held = |name: &str, address: &str, netmask: &str| InterfaceAddress {
            name: name.to_owned(),
            address: address.to_owned(),
            netmask: netmask.to_owned(),
            cidr: None,
            internal: false,
            scope_id: None,
        };
        vec![
            held("eth0", ADDRESS, "255.255.255.0"),
            held("tailscale0", "100.101.102.103", "255.255.255.255"),
        ]
    }

    async fn listen(&self, host: &str, port: u16) -> std::io::Result<TcpListener> {
        self.listened.borrow_mut().push(host.to_owned());
        TcpListener::bind(("127.0.0.1", port)).await
    }
}

fn pair() -> LanTls {
    let subject = LanCertificateSubject {
        addresses: vec![ADDRESS.to_owned()],
        names: vec![NAME.to_owned()],
    };
    make_lan_certificate(&subject, date::now()).unwrap()
}

/// The dashboard on `listeners`, with the local network's settings.
fn dashboard(listeners: &[DashboardListener], machine: &Rc<Machine>, address: &str, tls: LanTls) -> DashboardOptions {
    DashboardOptions {
        lan: Some(DashboardLanOptions {
            bind: DashboardLanBind {
                address: address.to_owned(),
                port: 0,
                names: vec![NAME.to_owned()],
                allow: vec!["10.1.0.0/16".to_owned()],
                platform: Some(machine.clone()),
            },
            tls,
        }),
        ..dashboard_on(listeners)
    }
}

// ---------------------------------------------------------------- what refuses the start

#[test]
fn a_bad_listener_refuses_the_start_before_any_port_opens() {
    run(async {
        let _flag = flag_on();
        let machine = Rc::<Machine>::default();
        // The main listener's port is taken: a daemon that got as far as opening it would say so.
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let start = async |auth: DaemonAuthOptions, option: DashboardOptions| -> OrreryError {
            let started = start_daemon(DaemonOptions {
                port,
                dashboard: Some(option),
                ..DaemonOptions::new(sources(), auth)
            });
            started.await.err().expect("a refusal")
        };
        let token = || TokenAuth::new().options();
        let listed = |address: &str, tls| dashboard(&[Main, Lan], &machine, address, tls);

        let sound = start(token(), listed(ADDRESS, pair())).await;
        assert!(sound.message().contains("EADDRINUSE"), "{sound:?}");

        let mut refusals = Vec::new();
        // Every address, a public one, a tailnet one, and one this machine does not hold.
        for address in ["0.0.0.0", "::", "203.0.113.5", "100.101.102.103", "192.168.9.9"] {
            refusals.push(start(token(), listed(address, pair())).await);
        }
        let mismatched = LanTls {
            key: pair().key,
            ..pair()
        };
        refusals.push(start(token(), listed(ADDRESS, mismatched)).await);
        let alone = dashboard(&[Lan], &machine, ADDRESS, pair());
        refusals.push(start(loopback(), alone).await);
        for refusal in refusals {
            assert!(refusal.downcast_ref::<DaemonSecurityError>().is_some(), "{refusal:?}");
        }
        assert!(machine.listened.borrow().is_empty());
    });
}

#[test]
fn opens_no_listener_with_the_flag_off() {
    run(async {
        let _flag = only_features(&[]);
        let machine = Rc::<Machine>::default();
        let daemon = start_daemon(DaemonOptions {
            dashboard: Some(dashboard(&[Main, Lan], &machine, ADDRESS, pair())),
            ..DaemonOptions::new(sources(), TokenAuth::new().options())
        });
        assert_eq!(daemon.await.unwrap().dashboard_lan, None);
        assert!(machine.listened.borrow().is_empty());
    });
}

// ---------------------------------------------------------------- the listener, live

struct Live {
    h: Harness,
    machine: Rc<Machine>,
    /// The certificate it was given, PEM.
    cert: String,
    lan: DashboardLan,
    port: u16,
}

impl Live {
    async fn start() -> Self {
        let _flag = flag_on();
        let (machine, tls) = (Rc::<Machine>::default(), pair());
        let cert = tls.cert.clone();
        let h = harness_with(|_, options| {
            options.workspace_id = Some(WORKSPACE.to_owned());
            options.dashboard = Some(dashboard(&[Main, Lan], &machine, ADDRESS, tls));
        })
        .await;
        let lan = h.daemon.dashboard_lan.clone().unwrap();
        let (_, port) = lan.url.trim_end_matches("/dashboard/").rsplit_once(':').unwrap();
        Live {
            port: port.parse().unwrap(),
            h,
            machine,
            cert,
            lan,
        }
    }

    async fn tcp(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port)).await.unwrap()
    }

    /// A connection of a browser that asked for the address and trusts this certificate alone.
    async fn tls(&self, version: &'static SupportedProtocolVersion) -> TlsStream<TcpStream> {
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(self.cert.as_bytes()).unwrap())
            .unwrap();
        #[allow(deprecated, reason = "ring has no post-quantum key exchange")]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[version])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let asked = ServerName::try_from(ADDRESS).unwrap();
        let connecting = TlsConnector::from(Arc::new(config)).connect(asked, self.tcp().await);
        connecting.await.unwrap()
    }

    /// What a page on the listener sends, with `more`.
    async fn send(&self, method: Method, path: &str, more: &[(&str, &str)], body: &str) -> Answered {
        let host = format!("{ADDRESS}:{}", self.port);
        let origin = format!("https://{host}");
        let mut headers = vec![
            ("host", host.as_str()),
            ("origin", &origin),
            ("x-orrery-dashboard", "1"),
            ("content-type", "application/json"),
            ("sec-fetch-site", "same-origin"),
        ];
        headers.extend(more);
        fetch_over(self.tls(&TLS13).await, method, path, &headers, body).await
    }

    /// Whatever the listener writes to these bytes until it closes the connection.
    async fn answer_to(&self, sent: &[u8]) -> Vec<u8> {
        let mut stream = self.tcp().await;
        stream.write_all(sent).await.unwrap();
        let mut answered = Vec::new();
        let read = stream.read_to_end(&mut answered);
        // It may also end by a reset.
        let _ = tokio::time::timeout(Duration::from_secs(10), read)
            .await
            .expect("the connection to end");
        answered
    }
}

#[test]
fn binds_the_configured_address_and_reports_its_url_fingerprint_and_peers() {
    run(async {
        let live = Live::start().await;
        assert_eq!(*live.machine.listened.borrow(), [ADDRESS]);
        let der = CertificateDer::from_pem_slice(live.cert.as_bytes()).unwrap();
        let digest = sha256_hex(&der).to_uppercase();
        let pairs: Vec<&str> = (0..32).map(|at| &digest[2 * at..2 * at + 2]).collect();
        let reported = DashboardLan {
            url: format!("https://{NAME}:{}/dashboard/", live.port),
            fingerprint: pairs.join(":"),
            peers: vec!["192.168.1.0/24".to_owned(), "10.1.0.0/16".to_owned()],
        };
        assert_eq!(live.lan, reported);

        // It names itself in the owner's `dashboard.status` too (#2017).
        let status = live.h.result(&live.h.tokens.owner, "dashboard.status", json!({})).await;
        let listeners = status["listeners"].as_array().unwrap();
        let named = |name: &str| listeners.iter().find(|listener| listener["name"] == name).unwrap();
        let lan = json!({ "name": "lan", "url": reported.url, "fingerprint": reported.fingerprint });
        assert_eq!(*named("lan"), lan);
        assert_eq!(named("main").get("fingerprint"), None);

        live.h.close().await;
        assert!(TcpStream::connect(("127.0.0.1", live.port)).await.is_err());
    });
}

#[test]
fn ends_at_once_with_connections_open_that_have_not_finished_or_begun_a_tls_handshake() {
    run(async {
        let live = Live::start().await;
        let mut silent = live.tcp().await;
        let mut begun = live.tcp().await;
        begun.write_all(&client_hello([3, 3])[..6]).await.unwrap();
        // Let the daemon accept them.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let limit = std::time::Duration::from_secs(10);
        tokio::time::timeout(limit, live.h.close())
            .await
            .expect("the daemon is still up");
        for stream in [&mut silent, &mut begun] {
            let mut rest = Vec::new();
            let _ = tokio::time::timeout(limit, stream.read_to_end(&mut rest))
                .await
                .expect("still open");
            assert_eq!(rest, [0u8; 0]);
        }
    });
}

/// A `ClientHello` that offers `version` at most, as a client from before TLS 1.3 writes it.
fn client_hello(version: [u8; 2]) -> Vec<u8> {
    let mut hello = version.to_vec();
    hello.extend([7; 32]); // random
    hello.push(0); // no session
    hello.extend([0, 4, 0xc0, 0x09, 0xc0, 0x2b]); // ECDHE-ECDSA with AES-128, CBC and GCM
    hello.extend([1, 0]); // no compression
    let extensions = [
        [0, 10, 0, 4, 0, 2, 0, 23].as_slice(), // the group P-256
        &[0, 11, 0, 2, 1, 0],                  // uncompressed points
        &[0, 13, 0, 4, 0, 2, 4, 3],            // ECDSA with SHA-256
    ]
    .concat();
    hello.extend([0, extensions.len() as u8]);
    hello.extend(extensions);
    let length = hello.len() as u8;
    [&[22, 3, 1, 0, length + 4, 1, 0, 0, length], &hello[..]].concat()
}

#[test]
fn speaks_tls_1_2_or_later_with_the_configured_certificate_and_nothing_else() {
    run(async {
        let live = Live::start().await;
        let own = CertificateDer::from_pem_slice(live.cert.as_bytes()).unwrap();
        for version in [&TLS12, &TLS13] {
            let stream = live.tls(version).await;
            let session = stream.get_ref().1;
            assert_eq!(session.protocol_version(), Some(version.version));
            assert_eq!(session.peer_certificates().unwrap(), std::slice::from_ref(&own));
        }
        // The same hello is answered (22) at TLS 1.2, and at 1.1 gets the fatal `protocol_version` alert.
        let mut answered = [0];
        let mut stream = live.tcp().await;
        stream.write_all(&client_hello([3, 3])).await.unwrap();
        stream.read_exact(&mut answered).await.unwrap();
        assert_eq!(answered, [22]);
        let refused = live.answer_to(&client_hello([3, 2])).await;
        assert_eq!((refused[0], &refused[5..]), (21, &[2, 70][..]));

        let plain = format!("GET /dashboard/ HTTP/1.1\r\nhost: {ADDRESS}:{}\r\n\r\n", live.port);
        let answered = live.answer_to(plain.as_bytes()).await;
        assert!(!String::from_utf8_lossy(&answered).contains("HTTP"), "{answered:?}");
    });
}

#[test]
fn answers_404_to_everything_outside_the_dashboard_and_opens_no_socket() {
    run(async {
        let live = Live::start().await;
        let viewer = &live.h.tokens.viewer;
        let bearer = format!("Bearer {viewer}");
        let credential = ("authorization", bearer.as_str());
        let listing = stringify(&request(1, "runs.list", json!({})));
        for (method, path) in [
            (Method::POST, "/rpc"),
            (Method::POST, "/link/proof"),
            (Method::GET, "/health"),
            (Method::GET, "/socket"),
            (Method::GET, "/"),
        ] {
            let answer = live.send(method, path, &[credential], &listing).await;
            assert_eq!(answer.status, 404, "{path}");
            assert_eq!(answer.json()["error"]["message"], "not found", "{path}");
        }
        let upgrade = [
            credential,
            ("connection", "Upgrade"),
            ("upgrade", "websocket"),
            ("sec-websocket-version", "13"),
            ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ];
        assert_eq!(live.send(Method::GET, "/socket", &upgrade, "").await.status, 404);
        // The main listener is unchanged: it still answers `/rpc` with a bearer credential.
        let main = rpc(&live.h.daemon, Some(viewer), "runs.list", json!({})).await;
        assert_eq!((main.status.as_u16(), &main.json()["ok"]), (200, &json!(true)));
    });
}

#[test]
fn refuses_and_audits_a_peer_outside_its_ranges() {
    run(async {
        let live = Live::start().await;
        live.h.audit.records.take();
        let credential = stringify(&json!({ "credential": live.h.tokens.viewer }));
        for answer in [
            live.send(Method::POST, SESSION, &[], &credential).await,
            live.send(Method::GET, "/dashboard/", &[], "").await,
        ] {
            assert_policy(&answer, 403, "a peer on loopback");
            assert_eq!(answer.json()["error"]["code"], "AUTH_FORBIDDEN");
            // The certificate is the daemon's own: a browser held to https by it could not go back.
            assert!(!answer.headers.contains_key("strict-transport-security"));
        }
        let records = live.h.audit.records.borrow();
        assert_eq!(records.len(), 2);
        for record in records.iter() {
            assert_eq!(
                (record.event, record.transport),
                (AuditEvent::AuthnDenied, AuditTransport::Dashboard)
            );
            assert_eq!(record.reason.as_deref(), Some("lan-peer-not-allowed"));
            assert_eq!(record.remote.as_deref(), Some("127.0.0.1"));
        }
    });
}
