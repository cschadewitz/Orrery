//! packages/daemon/test/dashboard-lan-2015.test.ts, "the local network listener, live": what a listener
//! with an address, a name and a named range answers a neighbour. What it answers on every route is in
//! `routes_test.rs` and `security_test.rs`, whose daemon was given an address alone; the socket and TLS
//! are in orrery-server's `dashboard/lan.rs`.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::MethodTable;
use orrery_auth::audit::{AuditEvent, AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::guard::{Authorizer, AuthorizerOptions, RequestMeta};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{PresetName, Principal};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::{DaemonAuthOptions, TokenAuthOptions, TransportGate};
use orrery_base::{LocalBoxFuture, Result, json};
use orrery_protocol::envelope::{Message, ResponseMessage, ResponseMessageNotOk, ResponseMessageOk};
use orrery_protocol::{parse_message, wire_error};
use orrery_testkit::local_paused;
use pretty_assertions::assert_eq;

use super::daemon::{DashboardDaemon, DashboardDaemonOptions, mount_dashboard};
use super::lan_test::{ADDRESS, NAME, lan_option};
use super::options::{DashboardOptions, GivenSessionLimits};
use super::routes::{Clamp, DashboardDispatch, DispatchedAnswer};
use super::site_testing::*;
use super::testing::{Bundle, PausedClock, Reply, loopback};

struct NoRuns;

#[async_trait(?Send)]
impl ResourceResolver for NoRuns {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        false
    }
}

/// Answers each read the browser's list lets through with its name.
struct Named;

impl DashboardDispatch for Named {
    fn dispatch<'a>(
        &'a self,
        body: String,
        _principal: Principal,
        _meta: RequestMeta,
        clamp: Clamp<'a>,
    ) -> LocalBoxFuture<'a, DispatchedAnswer> {
        Box::pin(async move {
            let Some(Message::Request(request)) = parse_message(&body) else {
                panic!("not a request: {body}");
            };
            let id = request.id;
            let answer = match clamp(&request.method) {
                Ok(()) => ResponseMessage::Ok(ResponseMessageOk {
                    id,
                    result: json!(request.method),
                }),
                Err(error) => ResponseMessage::NotOk(ResponseMessageNotOk {
                    id,
                    error: wire_error(&error),
                }),
            };
            Box::new(move || answer) as DispatchedAnswer
        })
    }
}

/// A daemon whose dashboard is on the local network listener alone, at an address and a name, for its own
/// subnet and one more range.
struct Lone {
    dashboard: DashboardDaemon,
    gate: TransportGate,
    audit: Rc<MemoryAuditSink>,
    viewer: String,
}

impl Lone {
    async fn new() -> Self {
        let _flag = orrery_core::features::only_features(&["daemon-dashboard"]);
        let clock = Rc::new(PausedClock::at(START));
        let credentials = Rc::new(CredentialStore::with(None, clock.clone()).unwrap());
        let audit = Rc::<MemoryAuditSink>::default();
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            clock: clock.clone(),
            ..AuthorizerOptions::new(Rc::new(NoRuns), OwnershipStore::in_memory())
        });
        let mut lan = lan_option();
        lan.bind.allow = vec!["10.1.0.0/16".to_owned()];
        let given = DashboardOptions {
            assets: Bundle::of(&[("index.html", SHELL, "text/html; charset=utf-8")]),
            listeners: vec![Lan],
            sessions: GivenSessionLimits::default(),
            ingress_origin: None,
            lan: Some(lan),
        };
        let dashboard = DashboardDaemon::new(DashboardDaemonOptions {
            mount: mount_dashboard(Some(&given), &loopback(), true).unwrap(),
            identity: None,
            credentials: credentials.clone(),
            authorizer: authorizer.clone(),
            hub: None,
            writes: true,
            draining: Rc::new(|| Ok(false)),
            source: None,
            agents: None,
            live_inputs: None,
            run_media: None,
            revalidate_ms: 5000,
            clock,
        })
        .unwrap();
        dashboard.serve(Rc::new(MethodTable::new()), Rc::new(Named));
        dashboard.lan_listening(LAN_PORT);
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), Rc::new(NoRuns))
        });
        let gate = TransportGate::with(auth, "127.0.0.1", authorizer, None, dashboard.lan_profile()).unwrap();
        let options = IssueOptions {
            principal: "watcher".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        Lone {
            dashboard,
            gate,
            audit,
            viewer: credentials.issue(options).await.unwrap().token,
        }
    }

    async fn send(&self, ask: Ask) -> Reply {
        let (_, head, body) = ask.admitted();
        let answer = self.dashboard.answer(&self.gate, Lan, head, body).await;
        Reply::read(answer.expect("a route")).await
    }

    /// A sign-in and the page, each as `change` leaves it, are refused for `reason`, and audited as
    /// `peer`'s.
    async fn assert_refused(&self, reason: &str, peer: &str, change: impl Fn(Ask) -> Ask) {
        self.audit.records.take();
        for ask in [sign_in(Lan, &self.viewer), Ask::new(Lan, "GET", "/dashboard/")] {
            let reply = self.send(change(ask)).await;
            assert_eq!((reply.status, reply.cookies()), (403, vec![]), "{reason}");
        }
        let records = self.audit.records.borrow();
        assert_eq!(records.len(), 2, "{reason}");
        for record in records.iter() {
            assert_eq!(
                (record.event, record.transport),
                (AuditEvent::AuthnDenied, AuditTransport::Dashboard)
            );
            assert_eq!(record.reason.as_deref(), Some(reason));
            assert_eq!(record.remote.as_deref(), Some(peer), "{reason}");
        }
    }
}

/// `ask` as a page of `host` sends it.
fn from(host: &str, ask: Ask) -> Ask {
    ask.with("host", host).with("origin", format!("https://{host}"))
}

#[test]
fn signs_in_with_a_host_only_cookie_and_reads_through_it_as_the_configured_name_too() {
    local_paused(async {
        let daemon = Lone::new().await;
        let forbidden = json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" });
        for host in [format!("{ADDRESS}:{LAN_PORT}"), format!("{NAME}:{LAN_PORT}")] {
            let send = |ask| daemon.send(from(&host, ask));
            let reply = send(sign_in(Lan, &daemon.viewer)).await;
            assert_eq!(reply.status, 200, "{host}: {}", reply.body);
            let who = reply.json();
            assert_eq!(
                (&who["principal"], &who["listener"]),
                (&json!("watcher"), &json!("lan"))
            );
            assert_eq!(who["mode"], "read-only");
            let set = reply.cookies()[0];
            assert!(set.starts_with("__Host-orrery-dash="), "{set}");
            assert!(set.contains("; Secure; HttpOnly; SameSite=Strict; Path=/"), "{set}");
            assert!(!set.to_lowercase().contains("domain="), "{set}");

            let cookie = reply.cookie().unwrap();
            assert_eq!(send(who_is(Lan, &cookie)).await.json(), who);
            let read = send(rpc(Lan, &cookie, "dashboard.session")).await;
            assert_eq!((read.status, &read.json()["ok"]), (200, &json!(true)), "{host}");
            // Read-only: nothing but the dashboard's reads, whatever the credential holds.
            let other = send(rpc(Lan, &cookie, "runs.list")).await;
            assert_eq!((other.status, &other.json()["error"]), (200, &forbidden), "{host}");
            assert_eq!(send(sign_out(Lan, &cookie)).await.status, 204);
            assert_eq!(send(who_is(Lan, &cookie)).await.status, 401);
        }
    });
}

#[test]
fn refuses_the_origin_of_another_name_it_answers_to_than_the_one_asked() {
    local_paused(async {
        let daemon = Lone::new().await;
        let (address, name) = (format!("{ADDRESS}:{LAN_PORT}"), format!("{NAME}:{LAN_PORT}"));
        for (host, other) in [(&address, &name), (&name, &address)] {
            let origin = format!("https://{other}");
            for ask in [sign_in(Lan, &daemon.viewer), Ask::new(Lan, "GET", "/dashboard/")] {
                let refused = daemon.send(from(host, ask).with("origin", origin.as_str())).await;
                assert_eq!(
                    (refused.status, refused.cookies()),
                    (403, vec![]),
                    "{host} from {origin}"
                );
            }
        }
    });
}

#[test]
fn refuses_and_audits_a_host_it_does_not_answer_to() {
    local_paused(async {
        let daemon = Lone::new().await;
        for host in [
            format!("evil.example:{LAN_PORT}"),
            ADDRESS.to_owned(),
            format!("{ADDRESS}:1"),
            format!("localhost:{LAN_PORT}"),
            format!("127.0.0.1:{LAN_PORT}"),
        ] {
            daemon
                .assert_refused("lan-host", NEIGHBOUR, |ask| from(&host, ask))
                .await;
        }
    });
}

#[test]
fn refuses_and_audits_a_peer_outside_its_ranges_and_admits_one_of_a_named_range() {
    local_paused(async {
        let daemon = Lone::new().await;
        for peer in ["192.168.2.5", "203.0.113.9", "127.0.0.1", "100.101.102.1"] {
            daemon
                .assert_refused("lan-peer-not-allowed", peer, |ask| ask.peer(peer))
                .await;
        }
        let named = daemon.send(sign_in(Lan, &daemon.viewer).peer("10.1.2.3")).await;
        assert_eq!(named.status, 200);
    });
}

#[test]
fn refuses_and_audits_every_request_a_relay_forwarded() {
    local_paused(async {
        let daemon = Lone::new().await;
        for (name, value) in [
            ("x-forwarded-for", NEIGHBOUR),
            ("x-forwarded-host", "192.168.1.20:6724"),
            ("x-forwarded-proto", "https"),
            ("forwarded", "for=192.168.1.33"),
            ("x-real-ip", NEIGHBOUR),
            ("cf-connecting-ip", "203.0.113.9"),
            ("true-client-ip", "203.0.113.9"),
            ("via", "1.1 proxy"),
            ("tailscale-funnel-request", "?1"),
        ] {
            daemon
                .assert_refused("lan-relayed", NEIGHBOUR, |ask| ask.with(name, value))
                .await;
        }
    });
}
