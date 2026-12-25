//! packages/daemon/test/dashboard-security-2016.test.ts: every route of every listener against what a
//! hostile page, a hostile peer and a hostile body can send. The body's deadline is in
//! `routes_test.rs`; `/rpc`, `/socket` and the raw sockets are in orrery-server's tests.
//! Each test ends with `Site::sweep`, which holds for every answer it got.

use std::cell::Cell;
use std::time::Duration;

use orrery_auth::audit::AuditEvent;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::operations::{AuditKind, OPERATIONS};
use orrery_auth::principal::PresetName;
use orrery_base::json;
use orrery_js::json as js;
use orrery_protocol::dashboard::parse_dashboard_packet;
use orrery_protocol::{
    DASHBOARD_EVENTS_PATH, DASHBOARD_SIGNIN_LIMITS, DASHBOARD_SIGNIN_PATH, DASHBOARD_SIGNIN_WAIT_PATH,
};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{TempWorkspace, local_paused, settle};
use pretty_assertions::assert_eq;
use tokio::time::{Instant, sleep};

use super::gate::{LOOPBACK_COOKIE, LOOPBACK_PENDING_COOKIE, SECURE_COOKIE, SECURE_PENDING_COOKIE, cookie_value};
use super::lan_test::ADDRESS;
use super::methods::{DASHBOARD_METHODS, is_dashboard_method};
use super::options::{DASHBOARD_LISTENERS, DASHBOARD_SESSION_LIMITS, DashboardListener, GivenSessionLimits};
use super::sessions::DashboardSessions;
use super::site_testing::*;
use super::testing::{Reply, request};

/// The published fixtures of `tools/auth-negative-test/probe.js` (#392): a credential id and a secret in
/// Orrery's shape that no daemon issues.
const FIXTURE_ID: &str = "negfix392zzz";
const FIXTURE_SECRET: &str = "negative_fixture_392_not_a_credential______";
const DEADLINE_MS: u64 = 400;

fn forged_token() -> String {
    format!("orca1.{FIXTURE_ID}.{FIXTURE_SECRET}")
}

/// The dashboard's routes, each as a page would call it.
const API: [(&str, &str); 7] = [
    ("POST", SESSION),
    ("GET", SESSION),
    ("DELETE", SESSION),
    ("POST", RPC),
    ("GET", DASHBOARD_EVENTS_PATH),
    // Approve-in-app sign-in (#2018): asking the owner, and waiting for the answer.
    ("POST", DASHBOARD_SIGNIN_PATH),
    ("POST", DASHBOARD_SIGNIN_WAIT_PATH),
];
const PAGES: [(&str, &str); 2] = [("GET", "/dashboard/"), ("GET", "/dashboard/assets/app.0123abcd.js")];

fn routes() -> impl Iterator<Item = (&'static str, &'static str)> {
    API.into_iter().chain(PAGES)
}

fn origin(listener: DashboardListener) -> String {
    match listener {
        Main => MAIN_ORIGIN.to_owned(),
        TailnetIngress => INGRESS_ORIGIN.to_owned(),
        Lan => format!("https://{}", lan_host()),
    }
}
fn session_name(listener: DashboardListener) -> &'static str {
    match listener {
        Main => LOOPBACK_COOKIE,
        _ => SECURE_COOKIE,
    }
}
fn pending_name(listener: DashboardListener) -> &'static str {
    match listener {
        Main => LOOPBACK_PENDING_COOKIE,
        _ => SECURE_PENDING_COOKIE,
    }
}
fn value_of(cookie: &str) -> &str {
    cookie.split_once('=').unwrap().1
}
/// `value` with its last letter another one.
fn altered(value: &str) -> String {
    let last = if value.ends_with('A') { "B" } else { "A" };
    format!("{}{last}", &value[..value.len() - 1])
}

/// A site and the two credentials most requests use.
struct Attacked {
    site: std::rc::Rc<Site>,
    owner: String,
    viewer: String,
}

impl std::ops::Deref for Attacked {
    type Target = Site;
    fn deref(&self) -> &Site {
        &self.site
    }
}

impl Attacked {
    async fn new() -> Self {
        Self::with(GivenSessionLimits::default()).await
    }
    async fn with(sessions: GivenSessionLimits) -> Self {
        let site = Site::new(SiteOptions {
            sessions: GivenSessionLimits {
                body_deadline_ms: Some(DEADLINE_MS as i64),
                ..sessions
            },
            revalidate_ms: 50,
            ..SiteOptions::default()
        });
        let owner = site.issue("suite-owner", PresetName::Owner).await.token;
        let viewer = site.issue("suite-viewer", PresetName::Viewer).await.token;
        Attacked { site, owner, viewer }
    }
    /// One of the routes, as a page calls it.
    fn call(&self, listener: DashboardListener, (method, path): (&'static str, &'static str)) -> Ask {
        let asked = Ask::new(listener, method, path);
        match (method, path) {
            ("POST", SESSION) => sign_in(listener, &self.viewer),
            ("POST", RPC) => asked.body(&rpc_body("dashboard.session", json!({}))),
            ("POST", _) => asked.body("{}"),
            _ => asked,
        }
    }
    fn opened(&self) -> usize {
        self.count(AuditEvent::SessionOpened, None)
    }
    async fn reads(&self, listener: DashboardListener, cookie: &str) -> bool {
        let reply = self.send(rpc(listener, cookie, "dashboard.session")).await;
        reply.status == 200 && reply.json()["ok"] == json!(true)
    }
}

/// `reply` is a refusal that sets no cookie but an emptied one.
#[track_caller]
fn refused(reply: &Reply, status: u16, code: &str, what: &str) {
    assert_eq!(reply.refusal(), (status, code.to_owned()), "{what}");
    assert_eq!(reply.json()["ok"], json!(false), "{what}");
    let cleared = |set: &&str| set.contains("=;") || set.contains("Max-Age=0");
    assert!(reply.cookies().iter().all(cleared), "{what}: a session set");
}

#[test]
fn lets_a_same_origin_page_in_on_every_listener_so_each_refusal_below_is_the_one_it_names() {
    let probe = include_str!("../../../../../tools/auth-negative-test/probe.js");
    assert!(probe.contains(&format!("export const FIXTURE_ID = \"{FIXTURE_ID}\";")));
    assert!(probe.contains(&format!("export const FIXTURE_SECRET = \"{FIXTURE_SECRET}\";")));
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let shell = site.send(Ask::new(listener, "GET", "/dashboard/")).await;
            assert_eq!((shell.status, shell.body.as_str()), (200, SHELL));
            let cookie = site.sign_in(listener, &site.viewer).await;
            assert!(site.reads(listener, &cookie).await);
            site.stream(listener, &cookie).await.close();
        }
        site.sweep();
    });
}

// ---------------------------------------------------------------- sessions

#[test]
fn refuses_every_data_route_with_no_cookie() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            for route in [("GET", SESSION), ("POST", RPC), ("GET", DASHBOARD_EVENTS_PATH)] {
                let reply = site.send(site.call(listener, route)).await;
                refused(&reply, 401, "AUTH_REQUIRED", &format!("{listener} {route:?}"));
            }
        }
        site.sweep();
    });
}

#[test]
fn never_turns_a_forged_malformed_or_doubled_cookie_into_a_session() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let name = session_name(listener);
            let cookie = site.sign_in(listener, &site.viewer).await;
            let real = value_of(&cookie);
            let forged = [
                "k2Vd7Rm4Xq9Tz1Lsk2Vd7Rm4Xq9Tz1Lsk2Vd7Rm4Xq9".to_owned(),
                FIXTURE_SECRET.to_owned(),
                altered(real),
                sha256_hex(real),
                format!("{real}x"),
                String::new(),
                "%00".to_owned(),
                "a".repeat(8000),
                format!("\"{real}\""),
                format!(" {}", real.to_uppercase()),
            ];
            for value in forged {
                for route in [("GET", SESSION), ("POST", RPC), ("GET", DASHBOARD_EVENTS_PATH)] {
                    let asked = site.call(listener, route).cookie(&format!("{name}={value}"));
                    let reply = site.send(asked).await;
                    assert_eq!(reply.status, 401, "{listener} {route:?} {value:.20}");
                }
            }
            // Two cookies of the session's name (a sibling host planted one): the request carries none.
            let doubled = format!("{name}={real}; {name}={FIXTURE_SECRET}");
            let reply = site.send(who_is(listener, &doubled)).await;
            refused(&reply, 401, "AUTH_REQUIRED", "doubled");
            // The real value under the other listener kind's name is not this listener's cookie.
            let other = if name == LOOPBACK_COOKIE {
                SECURE_COOKIE
            } else {
                LOOPBACK_COOKIE
            };
            let reply = site.send(who_is(listener, &format!("{other}={real}"))).await;
            refused(&reply, 401, "AUTH_REQUIRED", "name");
        }
        site.sweep();
    });
}

#[test]
fn refuses_a_cookie_made_on_another_listener_on_every_one() {
    local_paused(async {
        let site = Attacked::new().await;
        let mut made = Vec::new();
        for listener in DASHBOARD_LISTENERS {
            made.push((listener, site.sign_in(listener, &site.viewer).await));
        }
        for listener in DASHBOARD_LISTENERS {
            for (_, cookie) in made.iter().filter(|(from, _)| *from != listener) {
                let before = site.denials("dashboard-session-listener");
                let moved = format!("{}={}", session_name(listener), value_of(cookie));
                let reply = site.send(rpc(listener, &moved, "dashboard.session")).await;
                refused(&reply, 401, "AUTH_INVALID", "moved");
                assert_eq!(site.denials("dashboard-session-listener"), before + 1);
            }
        }
        // Refused elsewhere, each session still holds where it was made.
        for (listener, cookie) in &made {
            assert!(site.reads(*listener, cookie).await);
        }
        site.sweep();
    });
}

#[test]
fn ends_a_session_at_its_credentials_expiry() {
    local_paused(async {
        let site = Attacked::new().await;
        let soon = IssueOptions {
            principal: "expires-soon".to_owned(),
            preset: Some(PresetName::Viewer),
            ttl_ms: Some(1_500),
            ..IssueOptions::default()
        };
        let token = site.issue_with(soon).await.token;
        let mut cookies = Vec::new();
        for listener in DASHBOARD_LISTENERS {
            cookies.push((listener, site.sign_in(listener, &token).await));
        }
        sleep(Duration::from_millis(1_600)).await;
        for (listener, cookie) in &cookies {
            for asked in [rpc(*listener, cookie, "dashboard.session"), who_is(*listener, cookie)] {
                refused(&site.send(asked).await, 401, "AUTH_INVALID", "after expiry");
            }
        }
        site.sweep();
    });
}

#[test]
fn ends_a_session_and_its_open_stream_when_its_credential_is_revoked_mid_stream() {
    local_paused(async {
        let site = Attacked::new().await;
        let issued = site.issue("revoked-mid-stream", PresetName::Viewer).await;
        let mut open = Vec::new();
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &issued.token).await;
            let events = site.stream(listener, &cookie).await;
            open.push((listener, cookie, events));
        }
        site.credentials.revoke(&issued.credential.id).await.unwrap();
        // The next look at the credential ends each, with nothing said.
        sleep(Duration::from_millis(60)).await;
        for (listener, cookie, events) in open {
            assert!(events.ended(), "{listener}");
            assert_eq!(events.events(), Vec::<js::Value>::new());
            let reply = site.send(rpc(listener, &cookie, "dashboard.session")).await;
            refused(&reply, 401, "AUTH_INVALID", "revoked");
            // A revoked credential signs in nowhere.
            let again = site.send(sign_in(listener, &issued.token)).await;
            refused(&again, 401, "AUTH_INVALID", "sign-in after revocation");
        }
        assert!(site.count(AuditEvent::SessionClosed, Some("credential-revoked")) >= 3);
        site.sweep();
    });
}

#[test]
fn ends_a_stream_with_one_session_event_when_the_credentials_scope_is_narrowed_mid_stream() {
    local_paused(async {
        let workspace = TempWorkspace::new();
        let site = Site::new(SiteOptions {
            file: Some(workspace.join("credentials.json")),
            revalidate_ms: 50,
            ..SiteOptions::default()
        });
        let token = site.issue("narrowed-mid-stream", PresetName::Viewer).await.token;
        let mut open = Vec::new();
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &token).await;
            let events = site.stream(listener, &cookie).await;
            open.push((listener, cookie, events));
        }
        let mut stored = js::parse(&workspace.read("credentials.json")).unwrap();
        stored["credentials"][0]["scope"] = json!({ "workflows": ["gated"], "runs": "owned" });
        workspace.write("credentials.json", &js::stringify(&stored));
        sleep(Duration::from_millis(60)).await;
        for (listener, cookie, events) in open {
            assert!(events.ended(), "{listener}");
            let said = json!({ "collection": "session", "reason": "grant-changed" });
            assert_eq!(events.events(), [said]);
            // The session lives on under the narrower scope: it sees nothing outside it.
            let who = site.send(rpc(listener, &cookie, "dashboard.session")).await;
            assert_eq!(who.json()["ok"], json!(true));
            assert!(who.body.contains("\"runs\":\"owned\""), "{}", who.body);
        }
        site.sweep();
    });
}

// ---------------------------------------------------------------- cross-site requests

#[test]
fn refuses_a_foreign_null_or_other_listeners_origin_on_every_api_route() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            let mut foreign: Vec<String> = [
                "https://evil.example",
                "null",
                "http://127.0.0.1.evil.example",
                "https://daemon.example.ts.net.evil.example",
            ]
            .map(ToOwned::to_owned)
            .to_vec();
            let others = DASHBOARD_LISTENERS.into_iter().filter(|other| *other != listener);
            foreign.extend(others.map(origin));
            // The same host over the other scheme is another origin too.
            let own = origin(listener);
            foreign.push(match own.strip_prefix("https:") {
                Some(rest) => format!("http:{rest}"),
                None => own.replacen("http:", "https:", 1),
            });
            let before = site.opened();
            for route in API {
                for origin in &foreign {
                    let asked = site.call(listener, route).cookie(&cookie).with("origin", origin);
                    let what = format!("{listener} {route:?} Origin {origin}");
                    refused(&site.send(asked).await, 403, "AUTH_FORBIDDEN", &what);
                }
            }
            assert_eq!(site.opened(), before);
        }
        site.sweep();
    });
}

#[test]
fn refuses_a_write_with_no_origin_whatever_the_referer_says() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            let own = format!("{}/dashboard/", origin(listener));
            for route in API.into_iter().filter(|(method, _)| *method != "GET") {
                for referer in [None, Some(own.as_str()), Some("https://evil.example/")] {
                    let mut asked = site.call(listener, route).cookie(&cookie).without("origin");
                    if let Some(referer) = referer {
                        asked = asked.with("referer", referer);
                    }
                    let what = format!("{listener} {route:?} referer {referer:?}");
                    refused(&site.send(asked).await, 403, "AUTH_FORBIDDEN", &what);
                }
            }
            // A foreign Referer beside the page's own Origin changes nothing: Referer is never read.
            let beside = rpc(listener, &cookie, "dashboard.session").with("referer", "https://evil.example/");
            assert_eq!(site.send(beside).await.json()["ok"], json!(true));
        }
        site.sweep();
    });
}

#[test]
fn refuses_cross_site_fetch_metadata_a_missing_or_wrong_custom_header_and_a_forms_content_type() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            let before = site.opened();
            for route in API {
                let call = || site.call(listener, route).cookie(&cookie);
                let mut hostile = Vec::new();
                for from in ["cross-site", "same-site", "none"] {
                    hostile.push((from, call().with("sec-fetch-site", from)));
                }
                hostile.push(("no header", call().without("x-orrery-dashboard")));
                for value in ["0", "true", "1, 1"] {
                    hostile.push((value, call().with("x-orrery-dashboard", value)));
                }
                if route.0 != "GET" {
                    hostile.push(("no type", call().without("content-type")));
                    for kind in [
                        "application/x-www-form-urlencoded",
                        "multipart/form-data; boundary=x",
                        "text/plain",
                        "text/plain; charset=application/json",
                    ] {
                        hostile.push((kind, call().with("content-type", kind)));
                    }
                }
                for (how, asked) in hostile {
                    let what = format!("{listener} {route:?} {how}");
                    refused(&site.send(asked).await, 403, "AUTH_FORBIDDEN", &what);
                }
            }
            assert_eq!(site.opened(), before);
        }
        site.sweep();
    });
}

#[test]
fn answers_no_preflight() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            for (_, path) in routes() {
                let asked = Ask::new(listener, "OPTIONS", path)
                    .with("origin", "https://evil.example")
                    .with("access-control-request-method", "POST");
                assert_ne!(site.send(asked).await.status, 200, "{listener} {path}");
            }
        }
        // No answer anywhere carries an `access-control-` header.
        site.sweep();
    });
}

// ---------------------------------------------------------------- rebinding, relays, Funnel and peers

/// Every route of `listener`, asked as `change` leaves it, is refused, and opens no session.
async fn refuses_all(
    site: &Attacked,
    listener: DashboardListener,
    cookie: &str,
    how: &str,
    change: impl Fn(Ask) -> Ask,
) {
    let before = site.opened();
    for route in routes() {
        let reply = site.send(change(site.call(listener, route).cookie(cookie))).await;
        refused(&reply, 403, "AUTH_FORBIDDEN", &format!("{listener} {route:?} {how}"));
    }
    assert_eq!(site.opened(), before, "{listener} {how}");
}

#[test]
fn refuses_a_host_the_listener_does_not_answer_to_on_every_route() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            // A rebound page sends its own name as both Host and Origin, so the Origin check agrees with it.
            let (name, scheme) = match listener {
                Main => ("host", "http"),
                TailnetIngress => ("x-forwarded-host", "https"),
                Lan => ("host", "https"),
            };
            let hosts: Vec<String> = match listener {
                Main => vec![
                    "evil.example".into(),
                    "127.0.0.1.evil.example".into(),
                    "evil.example:6722".into(),
                    "0x7f000001.evil.example".into(),
                ],
                TailnetIngress => vec![
                    "evil.example".into(),
                    "daemon.example.ts.net.evil.example".into(),
                    "localhost".into(),
                ],
                Lan => vec![
                    format!("evil.example:{LAN_PORT}"),
                    "evil.example".into(),
                    ADDRESS.into(),
                    format!("192.168.1.21:{LAN_PORT}"),
                    format!("localhost:{LAN_PORT}"),
                ],
            };
            let before = site.opened();
            for route in routes() {
                let call = || site.call(listener, route).cookie(&cookie);
                // A request with no name at all is refused too.
                let mut asked = vec![("no name", call().without(name))];
                for host in &hosts {
                    let named = call().with(name, host);
                    asked.push((host, named.with("origin", format!("{scheme}://{host}"))));
                    asked.push((host, call().with(name, host)));
                }
                for (how, ask) in asked {
                    let reply = site.send(ask).await;
                    assert_eq!(reply.status, 403, "{listener} {route:?} {how}");
                    assert!(!reply.body.contains("<title>"));
                }
            }
            assert_eq!(site.opened(), before);
        }
        site.sweep();
    });
}

#[test]
fn refuses_forwarding_and_relay_headers_from_a_peer_nobody_declared_and_funnel_everywhere() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            let relays: &[(&str, &str)] = match listener {
                Main => &[
                    ("x-forwarded-for", "203.0.113.9"),
                    ("forwarded", "for=203.0.113.9"),
                    ("x-real-ip", "203.0.113.9"),
                    ("via", "1.1 relay"),
                    ("x-forwarded-proto", "https"),
                    ("tailscale-funnel-request", "?1"),
                    ("tailscale-user-login", "someone@example.com"),
                ],
                TailnetIngress => &[("tailscale-funnel-request", "?1"), ("x-forwarded-proto", "http")],
                Lan => &[
                    ("x-forwarded-for", NEIGHBOUR),
                    ("forwarded", "for=192.168.1.40"),
                    ("x-real-ip", "203.0.113.9"),
                    ("via", "1.1 relay"),
                    ("cf-connecting-ip", "203.0.113.9"),
                    ("true-client-ip", "203.0.113.9"),
                    ("x-client-ip", "203.0.113.9"),
                    ("tailscale-funnel-request", "?1"),
                ],
            };
            for (name, value) in relays {
                refuses_all(&site, listener, &cookie, name, |ask| ask.with(name, *value)).await;
            }
        }
        for reason in ["forwarded-by-undeclared-proxy", "lan-relayed", "ingress-funnel"] {
            assert!(site.denials(reason) > 0, "{reason}");
        }
        site.sweep();
    });
}

#[test]
fn refuses_a_peer_the_listener_is_not_for_on_every_route_before_any_credential_is_read() {
    let outside = [
        "203.0.113.9",
        "100.101.102.103",
        "10.9.9.9",
        "192.168.2.5",
        "::ffff:198.51.100.7",
        "2001:db8::5",
        "fd7a:115c:a1e0::9",
    ];
    local_paused(async {
        let site = Attacked::new().await;
        for (listener, reason) in [(Main, "dashboard-peer-not-loopback"), (Lan, "lan-peer-not-allowed")] {
            let cookie = site.sign_in(listener, &site.viewer).await;
            let before = site.records().len();
            for peer in outside {
                refuses_all(&site, listener, &cookie, peer, |ask| ask.peer(peer)).await;
            }
            // Each refusal is the peer's: no sign-in was tried, and no credential named one of them.
            let since = &site.records()[before..];
            assert_eq!(since.len(), outside.len() * routes().count());
            assert!(since.iter().all(|record| record.reason.as_deref() == Some(reason)));
        }
        // Loopback peers in any spelling still reach the loopback listener.
        for peer in ["127.0.0.1", "127.0.0.2", "::1", "::ffff:127.0.0.1"] {
            let shell = site.send(Ask::new(Main, "GET", "/dashboard/").peer(peer)).await;
            assert_eq!(shell.status, 200, "{peer}");
        }
        // The peer is the socket's, never a header's: a neighbour's name in a header is refused as relayed.
        let named = who_is(Lan, "").peer("203.0.113.9").with("x-forwarded-for", NEIGHBOUR);
        refused(&site.send(named).await, 403, "AUTH_FORBIDDEN", "header peer");
        site.sweep();
    });
}

#[test]
fn refuses_a_credential_in_the_query_on_every_route_of_every_listener_and_never_echoes_it() {
    let keys = [
        "token",
        "access_token",
        "auth",
        "authorization",
        "bearer",
        "credential",
        "key",
        "TOKEN",
        "Access_Token",
    ];
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            for route in routes() {
                for key in keys {
                    let mut asked = site.call(listener, route);
                    asked.path = format!("{}?{key}={}", route.1, site.owner);
                    let what = format!("{listener} {route:?} ?{key}");
                    refused(&site.send(asked).await, 401, "AUTH_INVALID", &what);
                }
            }
        }
        assert_eq!(site.denials("credential-in-url"), 3 * routes().count() * keys.len());
        site.sweep();
    });
}

// ---------------------------------------------------------------- bodies

#[test]
fn answers_413_to_a_sign_in_body_over_4_kib_and_an_rpc_body_over_64_kib_and_opens_no_session() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            let before = site.opened();
            let big = json!({ "credential": site.viewer, "pad": "x".repeat(4096) });
            let reply = site.send(sign_in(listener, "").body(&js::stringify(&big))).await;
            assert_eq!((reply.status, &reply.json()["ok"]), (413, &json!(false)));
            assert_eq!(reply.header("connection"), Some("close"));
            assert_eq!(site.opened(), before);
            let pad = json!({ "pad": "x".repeat(65_536) });
            let reply = site.send(rpc_with(listener, &cookie, "dashboard.session", pad)).await;
            assert_eq!((reply.status, &reply.json()["ok"]), (413, &json!(false)));
        }
        site.sweep();
    });
}

#[test]
fn takes_no_body_that_begins_with_a_byte_order_mark() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let credential = js::stringify(&json!({ "credential": site.viewer }));
            let reply = site
                .send(sign_in(listener, "").body(&format!("\u{feff}{credential}")))
                .await;
            assert_eq!(reply.status, 401);
            let cookie = site.sign_in(listener, &site.viewer).await;
            let read = rpc(listener, &cookie, "dashboard.session");
            let marked = format!("\u{feff}{}", rpc_body("dashboard.session", json!({})));
            let reply = site.send(read.body(&marked)).await;
            assert_eq!(
                (reply.status, &reply.json()["error"]["code"]),
                (200, &json!("PROTOCOL_MESSAGE"))
            );
        }
        site.sweep();
    });
}

#[test]
fn answers_408_and_closes_a_sign_in_or_rpc_whose_body_is_slower_than_the_deadline() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            for asked in [sign_in(listener, ""), rpc(listener, &cookie, "dashboard.session")] {
                let began = Instant::now();
                // A trickle that never finishes the body it announced.
                let (writer, body) = held_body();
                writer.write("{\"credential\":\"");
                let what = format!("{listener} {}", asked.path);
                let reply = site.send(asked.with("content-length", "200").streamed(body)).await;
                assert_eq!((reply.status, &reply.json()["ok"]), (408, &json!(false)), "{what}");
                assert_eq!(reply.header("connection"), Some("close"), "{what}");
                let waited = began.elapsed().as_millis();
                assert!((400..450).contains(&waited), "{what}: {waited}");
                // Nobody reads the rest.
                assert!(!writer.write("x"));
            }
        }
        site.sweep();
    });
}

// ---------------------------------------------------------------- approve-in-app sign-in (#2018)

/// One waiting request, as the browser that asked holds it.
struct Asked {
    code: String,
    cookie: String,
}

impl Asked {
    fn value(&self) -> &str {
        value_of(&self.cookie)
    }
}

impl Attacked {
    /// Each request asks from an address of its own, so the per-address limit on asking is not what refuses.
    async fn ask(&self, listener: DashboardListener, asker: &Cell<u8>) -> Asked {
        asker.set(asker.get() + 1);
        let n = asker.get();
        let asked = Ask::new(listener, "POST", DASHBOARD_SIGNIN_PATH).body("{}");
        let asked = match listener {
            Main => asked.peer(&format!("127.0.1.{n}")),
            TailnetIngress => asked.with("x-forwarded-for", format!("100.64.1.{n}")),
            Lan => asked.peer(&format!("192.168.1.{}", 100 + n)),
        };
        let reply = self.send(asked).await;
        assert_eq!(reply.status, 200, "{listener} signin: {}", reply.body);
        let cookie = reply.cookie().unwrap();
        assert!(cookie.starts_with(&format!("{}=", pending_name(listener))), "{cookie}");
        let code = reply.json()["code"].as_str().unwrap().to_owned();
        Asked { code, cookie }
    }
    async fn wait(&self, listener: DashboardListener, cookie: &str) -> Reply {
        let asked = Ask::new(listener, "POST", DASHBOARD_SIGNIN_WAIT_PATH).body("{}");
        self.send(asked.cookie(cookie)).await
    }
    #[track_caller]
    fn assert_waiting(reply: &Reply) {
        assert_eq!((reply.status, &reply.json()["state"]), (200, &json!("waiting")));
    }
    async fn waiting_codes(&self) -> Vec<String> {
        let pending = self
            .rpc(&self.owner, "dashboard.signin.pending", json!({}))
            .await
            .unwrap();
        let requests = pending["requests"].as_array().unwrap();
        requests
            .iter()
            .map(|one| one["code"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn refuses_a_cross_site_or_rebound_request_to_ask_or_to_wait_and_starts_or_answers_nothing() {
    local_paused(async {
        let site = Attacked::new().await;
        let asker = Cell::new(0);
        let mut held = Vec::new();
        for listener in DASHBOARD_LISTENERS {
            held.push((listener, site.ask(listener, &asker).await));
        }
        let before = site.waiting_codes().await;
        for (listener, asked) in &held {
            let listener = *listener;
            for path in [DASHBOARD_SIGNIN_PATH, DASHBOARD_SIGNIN_WAIT_PATH] {
                // The wait carries the browser's own pre-session cookie: a cross-site page whose request the
                // browser attached it to still learns nothing.
                let base = || Ask::new(listener, "POST", path).body("{}").cookie(&asked.cookie);
                let rebound = format!("evil.example:{LAN_PORT}");
                let named = if listener == TailnetIngress {
                    "x-forwarded-host"
                } else {
                    "host"
                };
                let mut hostile = vec![
                    base().with("origin", "https://evil.example"),
                    base().with("origin", "null"),
                    base().without("origin"),
                    base()
                        .without("origin")
                        .with("referer", format!("{}/dashboard/", origin(listener))),
                    base().with("sec-fetch-site", "cross-site"),
                    base().without("x-orrery-dashboard"),
                    base().with("content-type", "text/plain"),
                    base().with("content-type", "application/x-www-form-urlencoded"),
                    base()
                        .with(named, rebound.clone())
                        .with("origin", format!("https://{rebound}")),
                ];
                for other in DASHBOARD_LISTENERS.into_iter().filter(|other| *other != listener) {
                    hostile.push(base().with("origin", origin(other)));
                }
                for (at, ask) in hostile.into_iter().enumerate() {
                    let reply = site.send(ask).await;
                    // The one refusal every forbidden request gets: no state, no code, no cookie.
                    let error = json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" });
                    let wanted = json!({ "kind": "response", "id": 0, "ok": false, "error": error });
                    assert_eq!((reply.status, reply.json()), (403, wanted), "{listener} {path} {at}");
                    assert!(reply.cookies().is_empty());
                }
            }
            Attacked::assert_waiting(&site.wait(listener, &asked.cookie).await);
        }
        // Nothing was asked by any of that, and nothing waiting was touched.
        assert_eq!(site.waiting_codes().await, before);
        site.sweep();
    });
}

#[test]
fn takes_a_pre_session_cookie_for_no_session() {
    local_paused(async {
        let site = Attacked::new().await;
        let asker = Cell::new(0);
        for listener in DASHBOARD_LISTENERS {
            let asked = site.ask(listener, &asker).await;
            // As the browser holds it, and renamed as this listener's session cookie.
            let as_session = format!("{}={}", session_name(listener), asked.value());
            for method in DASHBOARD_METHODS {
                let reply = site.send(rpc(listener, &asked.cookie, method)).await;
                refused(&reply, 401, "AUTH_REQUIRED", method);
                let reply = site.send(rpc(listener, &as_session, method)).await;
                refused(&reply, 401, "AUTH_INVALID", method);
            }
            for cookie in [&asked.cookie, &as_session] {
                for path in [SESSION, DASHBOARD_EVENTS_PATH] {
                    let reply = site.send(Ask::new(listener, "GET", path).cookie(cookie)).await;
                    assert_eq!(reply.status, 401, "{listener} {path}");
                }
            }
            Attacked::assert_waiting(&site.wait(listener, &asked.cookie).await);
        }
        assert_eq!(site.opened(), 0);
        site.sweep();
    });
}

#[test]
fn answers_a_wait_with_a_forged_doubled_or_renamed_cookie_as_it_answers_none() {
    local_paused(async {
        let site = Attacked::new().await;
        let asker = Cell::new(0);
        for listener in DASHBOARD_LISTENERS {
            let asked = site.ask(listener, &asker).await;
            let name = pending_name(listener);
            let other = if name == LOOPBACK_PENDING_COOKIE {
                SECURE_PENDING_COOKIE
            } else {
                LOOPBACK_PENDING_COOKIE
            };
            let session = site.sign_in(listener, &site.viewer).await;
            let none = site.wait(listener, "").await;
            refused(&none, 401, "AUTH_INVALID", "no cookie");
            let drawn = "k2Vd7Rm4Xq9Tz1Lsk2Vd7Rm4Xq9Tz1Lsk2Vd7Rm4Xq9";
            let real = asked.value();
            let forged = [
                format!("{name}={drawn}"),
                format!("{name}={FIXTURE_SECRET}"),
                format!("{name}={}", altered(real)),
                format!("{name}={}", sha256_hex(real)),
                format!("{name}={real}x"),
                format!("{name}="),
                format!("{name}={real}; {name}={drawn}"),
                format!("{other}={real}"),
                format!("{}={real}", session_name(listener)),
                // A real session's value is no pre-session cookie either.
                format!("{name}={}", value_of(&session)),
                session.clone(),
            ];
            for cookie in &forged {
                let reply = site.wait(listener, cookie).await;
                refused(&reply, 401, "AUTH_INVALID", cookie);
                assert_eq!(reply.body, none.body);
            }
            // None of it touched the request the real cookie names.
            Attacked::assert_waiting(&site.wait(listener, &asked.cookie).await);
        }
        assert!(site.denials("dashboard-signin-malformed") > 0);
        assert!(site.denials("dashboard-signin-unknown") > 0);
        site.sweep();
    });
}

#[test]
fn honours_a_pre_session_cookie_only_on_the_listener_that_issued_it_before_and_after_approval() {
    local_paused(async {
        let site = Attacked::new().await;
        let asker = Cell::new(0);
        let elsewhere = async |from: DashboardListener, asked: &Asked| {
            for to in DASHBOARD_LISTENERS.into_iter().filter(|to| *to != from) {
                let (before, sessions) = (site.denials("dashboard-signin-listener"), site.opened());
                let moved = format!("{}={}", pending_name(to), asked.value());
                refused(&site.wait(to, &moved).await, 401, "AUTH_INVALID", "elsewhere");
                assert_eq!(site.denials("dashboard-signin-listener"), before + 1);
                assert_eq!(site.opened(), sessions);
            }
        };
        for from in DASHBOARD_LISTENERS {
            let asked = site.ask(from, &asker).await;
            elsewhere(from, &asked).await;
            Attacked::assert_waiting(&site.wait(from, &asked.cookie).await);
            let code = json!({ "code": asked.code });
            site.rpc(&site.owner, "dashboard.signin.approve", code).await.unwrap();
            elsewhere(from, &asked).await;
            // The listener that issued it still claims it, once.
            let claimed = site.wait(from, &asked.cookie).await;
            assert_eq!(claimed.status, 200, "{}", claimed.body);
            let answer = claimed.json();
            assert_eq!(answer["state"], "approved");
            assert_eq!(answer["session"]["listener"], json!(from));
            let named = format!("{}=", session_name(from));
            let cookies = claimed.cookies();
            let session = cookies.iter().find(|set| set.starts_with(&named)).unwrap();
            assert!(site.reads(from, session.split(';').next().unwrap()).await);
            let twice = site.wait(from, &asked.cookie).await;
            refused(&twice, 401, "AUTH_INVALID", "claimed twice");
        }
        site.sweep();
    });
}

// ---------------------------------------------------------------- the read-only clamp

#[test]
fn refuses_every_write_and_every_other_operation_to_a_session_of_any_preset() {
    let outside: Vec<&str> = OPERATIONS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !is_dashboard_method(name))
        .collect();
    let writes = OPERATIONS
        .iter()
        .filter(|(_, spec)| matches!(spec.audit, Some(AuditKind::Mutation | AuditKind::Decision)));
    let writes: Vec<&str> = writes.map(|(name, _)| *name).collect();
    assert!(writes.len() > 20);
    assert!(writes.iter().all(|name| outside.contains(name)));
    let presets = [
        PresetName::Owner,
        PresetName::Operator,
        PresetName::Viewer,
        PresetName::Client,
        PresetName::Dashboard,
    ];
    for listener in DASHBOARD_LISTENERS {
        let outside = outside.clone();
        local_paused(async move {
            let site = Attacked::new().await;
            for preset in presets {
                let token = site.issue(&format!("clamped-{preset}"), preset).await.token;
                let cookie = site.sign_in(listener, &token).await;
                let before = site.records().len();
                for method in &outside {
                    let params = json!({ "runId": "run-a", "workflowId": "gated" });
                    let reply = site.send(rpc_with(listener, &cookie, method, params)).await;
                    assert_eq!(reply.refusal(), (200, "AUTH_FORBIDDEN".to_owned()), "{preset} {method}");
                }
                let since = &site.records()[before..];
                assert_eq!(since.len(), outside.len());
                let clamped = |record: &orrery_auth::audit::AuditRecord| {
                    record.event == AuditEvent::AuthzDenied
                        && record.reason.as_deref() == Some("not-a-dashboard-method")
                };
                assert!(since.iter().all(clamped));
                // The same session still reads, so each refusal was the clamp's and not a dead session.
                assert!(site.reads(listener, &cookie).await, "{preset}");
            }
            assert!(
                site.dispatched
                    .borrow()
                    .iter()
                    .all(|method| method == "dashboard.session")
            );
            site.sweep();
        });
    }
}

#[test]
fn refuses_a_write_hidden_in_a_batch_a_duplicated_key_or_a_notification_envelope() {
    local_paused(async {
        let site = Attacked::new().await;
        let bodies = [
            r#"[{"kind":"request","id":1,"method":"runs.start","params":{"workflowId":"gated"}}]"#,
            r#"{"kind":"request","id":1,"method":"dashboard.session","method":"runs.start","params":{"workflowId":"gated"}}"#,
            r#"{"kind":"notification","method":"runs.start","params":{"workflowId":"gated"}}"#,
            r#"{"kind":"request","id":1,"method":"runs.start ","params":{"workflowId":"gated"}}"#,
            r#"{"kind":"request","id":1,"method":"Dashboard.Session","params":{}}"#,
        ];
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.owner).await;
            for body in bodies {
                let reply = site.send(rpc(listener, &cookie, "").body(body)).await;
                assert_eq!(reply.json()["ok"], json!(false), "{listener} {body}");
            }
        }
        assert!(site.dispatched.borrow().is_empty());
        site.sweep();
    });
}

// ---------------------------------------------------------------- floods

#[test]
fn holds_a_session_to_four_event_streams_on_every_listener() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            let mut held = Vec::new();
            for _ in 0..4 {
                held.push(site.stream(listener, &cookie).await);
            }
            let events = || Ask::new(listener, "GET", DASHBOARD_EVENTS_PATH).cookie(&cookie);
            let fifth = site.send(events()).await;
            assert_eq!(fifth.refusal(), (429, "WATCH_LIMITED".to_owned()));
            // One the browser closed is room for another.
            held.remove(0).close();
            settle().await;
            held.push(site.stream(listener, &cookie).await);
        }
        site.sweep();
    });
}

#[test]
fn holds_the_daemon_to_its_session_cap_ending_the_one_used_least_recently() {
    local_paused(async {
        let site = Attacked::with(GivenSessionLimits {
            max_sessions: Some(3),
            ..GivenSessionLimits::default()
        })
        .await;
        let mut cookies = Vec::new();
        for _ in 0..4 {
            cookies.push(site.sign_in(Main, &site.viewer).await);
            sleep(Duration::from_millis(5)).await;
        }
        let reply = site.send(rpc(Main, &cookies[0], "dashboard.session")).await;
        refused(&reply, 401, "AUTH_INVALID", "evicted");
        for cookie in &cookies[1..] {
            assert!(site.reads(Main, cookie).await);
        }
        assert_eq!(site.count(AuditEvent::SessionClosed, Some("evicted")), 1);
        site.sweep();
    });
}

#[test]
fn lets_one_address_fail_five_times_a_minute_and_the_daemon_thirty_even_when_attempts_arrive_together() {
    local_paused(async {
        let site = Attacked::new().await;
        let forged = forged_token();
        let from = |n: u8, token: &str| sign_in(Lan, token).peer(&format!("192.168.1.{n}"));
        let flood = futures_util::future::join_all((0..12).map(|_| site.send(from(50, &forged)))).await;
        let of = |status: u16| flood.iter().filter(|reply| reply.status == status).count();
        assert_eq!((of(401), of(429)), (5, 7));
        for reply in &flood {
            assert_eq!(reply.code().as_deref(), Some("AUTH_INVALID"));
            if reply.status == 429 {
                assert!(reply.header("retry-after").unwrap().parse::<i64>().unwrap() > 0);
            }
        }
        // A good credential from the same address waits too, unread; another address is unaffected.
        assert_eq!(site.send(from(50, &site.viewer)).await.status, 429);
        assert_eq!(site.send(from(51, &site.viewer)).await.status, 200);

        // Five failures came from 192.168.1.50; 25 more from five other neighbours.
        for n in 60..65 {
            for _ in 0..5 {
                assert_eq!(site.send(from(n, &forged)).await.status, 401);
            }
        }
        assert_eq!(site.send(from(99, &site.viewer)).await.status, 429);
        assert_eq!(site.send(sign_in(Main, &site.viewer)).await.status, 429);
        assert!(site.denials("dashboard-sign-in-rate-limited") > 7);
        site.sweep();
    });
}

#[test]
fn answers_a_request_to_ask_without_reading_its_body() {
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            // A body that trickles and never ends holds nothing: the answer comes at once, not at the deadline.
            let (writer, body) = held_body();
            writer.write("{\"pad\":\"");
            let began = Instant::now();
            let asked = Ask::new(listener, "POST", DASHBOARD_SIGNIN_PATH).with("content-length", "4096");
            let reply = site.send(asked.streamed(body)).await;
            assert_eq!(reply.status, 200, "{}", reply.body);
            assert!(began.elapsed() < Duration::from_millis(DEADLINE_MS));
        }
        assert_eq!(site.waiting_codes().await.len(), 3);
        const { assert!(DASHBOARD_SIGNIN_LIMITS.max_waiting > 3) };
        site.sweep();
    });
}

// ---------------------------------------------------------------- odd paths

#[test]
fn answers_404_to_every_unusual_path_and_never_a_file_it_was_not_asked_for() {
    let paths = [
        "/dashboard/../health",
        "/dashboard/../rpc",
        "/dashboard/./index.html",
        "/dashboard/assets/../index.html",
        "/dashboard//index.html",
        "/dashboard/%2e%2e/health",
        "/dashboard/%2E%2E%2Fhealth",
        "/dashboard/assets/..%2f..%2fpackage.json",
        "/dashboard/assets/%2e%2e%5cindex.html",
        "/dashboard/\\..\\package.json",
        "/dashboard/assets/app.0123abcd.js%00.html",
        "/dashboard/assets/.env",
        "/dashboard/assets/..",
        "/dashboard/.",
        "/dashboard/..",
        "/dashboard/api/../session",
        "/dashboard/api/./rpc",
        "/dashboard/api/rpc/",
        "/dashboard/api/session/..",
        "/dashboard/%61ssets/app.0123abcd.js",
        "/dashboard/assets/app.0123abcd.js/",
    ];
    local_paused(async {
        let site = Attacked::new().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &site.viewer).await;
            for path in paths {
                let get = site.send(Ask::new(listener, "GET", path).cookie(&cookie)).await;
                assert_eq!(get.status, 404, "{listener} {path}");
                let post = Ask::new(listener, "POST", path).cookie(&cookie);
                let post = site.send(post.body(&rpc_body("dashboard.session", json!({})))).await;
                // 405 is the static route refusing a method it never answers, for a path it holds as its own.
                assert!([404, 405].contains(&post.status), "{listener} {path}: {}", post.status);
                for reply in [get, post] {
                    assert!(!reply.body.contains("<title>") && !reply.body.contains("\"ok\":true"));
                }
            }
        }
        site.sweep();
    });
}

// ---------------------------------------------------------------- fuzzing

/// The small seeded generator of the TypeScript test, so a failure names its case and replays.
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
    fn below(&mut self, max: usize) -> usize {
        (self.next() * max as f64) as usize
    }
    fn text(&mut self, max: usize) -> String {
        let letters: Vec<char> = format!("=; ,\t\"'\\%Aa0_-~é\0\u{202e}{LOOPBACK_COOKIE}{SECURE_COOKIE}")
            .chars()
            .collect();
        (0..self.below(max))
            .map(|_| letters[self.below(letters.len())])
            .collect()
    }
    fn any(&mut self, depth: usize) -> js::Value {
        const KEYS: [&str; 8] = [
            "kind",
            "schema",
            "data",
            "major",
            "context",
            "collection",
            "reason",
            "__proto__",
        ];
        match self.below(if depth > 3 { 5 } else { 8 }) {
            0 => json!(null),
            1 => json!(self.next() < 0.5),
            2 => json!((self.next() * 1e6) as i64 - 500_000),
            3 => json!(self.text(30)),
            4 => json!(self.next() * 1e20),
            5 => (0..self.below(4)).map(|_| self.any(depth + 1)).collect(),
            _ => {
                let entries = (0..self.below(5)).map(|_| (KEYS[self.below(8)].to_owned(), self.any(depth + 1)));
                js::Value::Object(entries.collect())
            }
        }
    }
}

#[test]
fn never_takes_a_cookie_value_it_did_not_see_exactly_once() {
    let mut rng = Rng(2016);
    let clock: std::rc::Rc<dyn orrery_base::Clock> = std::rc::Rc::new(orrery_base::FakeClock::at(0));
    let sessions = DashboardSessions::new(DASHBOARD_SESSION_LIMITS, clock, std::rc::Rc::new(|_, _| {}));
    let mut taken = 0;
    for _ in 0..5_000 {
        let header = rng.text(200);
        // The names alone are drawn too seldom from single letters, so half the headers hold one.
        let header = match rng.below(4) {
            0 => format!("{LOOPBACK_COOKIE}={header}"),
            1 => format!("{header}; {SECURE_COOKIE} = {header}"),
            _ => header,
        };
        let request = request("GET", SESSION, &[("cookie", &header)]);
        for listener in DASHBOARD_LISTENERS {
            let Some(value) = cookie_value(&request, listener) else {
                continue;
            };
            let name = session_name(listener);
            let named = header.split(';').filter(|part| {
                let key = part.split_once('=').map_or("", |(key, _)| key);
                orrery_js::string::trim(key) == name
            });
            assert_eq!(named.count(), 1, "{header:?}");
            assert!(sessions.resolve(&value, listener).is_err());
            taken += 1;
        }
    }
    assert!(taken > 100, "{taken}");
}

#[test]
fn decodes_random_and_mangled_packets_and_accepts_nothing_that_is_not_one() {
    let mut rng = Rng(392);
    for _ in 0..3_000 {
        let value = rng.any(0);
        if let Ok(packet) = parse_dashboard_packet(&value, None) {
            assert!(parse_dashboard_packet(&packet, None).is_ok(), "{value}");
        }
    }
    // Deep and wide values are refused.
    let deep = (0..10_000).fold(json!("x"), |deep, _| js::Value::Array(vec![deep]));
    assert!(parse_dashboard_packet(&deep, None).is_err());
    let wide = json!({ "kind": "overview", "pad": "x".repeat(400_000) });
    assert!(parse_dashboard_packet(&wide, None).is_err());
}
