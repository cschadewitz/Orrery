//! packages/daemon/test/dashboard-sessions-2006.test.ts, the parts over a daemon, and
//! packages/daemon/test/dashboard-lifecycle-2006.test.ts: signing in and out, the browser's rpc route,
//! and a request whose authority lapses while it is worked on.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

use orrery_auth::audit::{AuditEvent, AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::IssueOptions;
use orrery_auth::guard::AuthorizerOptions;
use orrery_auth::operations::OPERATIONS;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_base::{Clock, Promise, Resolver, json};
use orrery_protocol::envelope::{Message, ResponseMessageOk};
use orrery_protocol::parse_message;
use orrery_testkit::{TempWorkspace, local_paused, settle, until};
use pretty_assertions::assert_eq;

use super::super::methods::{DASHBOARD_METHODS, is_dashboard_method};
use super::super::options::{DASHBOARD_LISTENERS, DASHBOARD_SESSION_LIMITS};
use super::super::sessions::{SIGN_IN_LIMITS, SignInLimits};
use super::super::site_testing::*;
use super::super::testing::{Bundle, PausedClock, Reply};
use super::*;

const INVALID: &str =
    r#"{"kind":"response","id":0,"ok":false,"error":{"code":"AUTH_INVALID","message":"invalid credentials"}}"#;

fn refused(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

/// The name of a session cookie on `listener`.
fn cookie_name(listener: DashboardListener) -> &'static str {
    match listener {
        Main => "orrery-dash",
        _ => "__Host-orrery-dash",
    }
}

fn value_of(cookie: &str) -> &str {
    cookie.split_once('=').unwrap().1
}

#[test]
fn serves_the_page_shell_and_its_files_with_the_strict_headers_and_no_session_is_needed() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        for listener in DASHBOARD_LISTENERS {
            let get = async |path: &str| site.send(Ask::new(listener, "GET", path)).await;
            let shell = get("/dashboard/").await;
            assert_eq!((shell.status, shell.body.as_str()), (200, SHELL));
            assert_eq!(shell.header("content-type"), Some("text/html; charset=utf-8"));
            assert_eq!(shell.header("cache-control"), Some("no-store"));
            assert_eq!(shell.header("cross-origin-opener-policy"), Some("same-origin"));
            let file = get(&format!("/dashboard/{ASSET}")).await;
            assert_eq!((file.status, file.body.as_str()), (200, "console.log(1)\n"));
            assert_eq!(
                file.header("cache-control"),
                Some("public, max-age=31536000, immutable")
            );
            assert_eq!(get("/dashboard/assets/missing.js").await.status, 404);
            assert_eq!(get("/dashboard/../x").await.status, 404);
            assert_eq!(site.send(Ask::new(listener, "POST", "/dashboard/")).await.status, 405);
        }
    });
}

#[test]
fn signs_a_viewer_in_with_the_listeners_cookie_and_no_token_in_the_reply_or_the_audit_log() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let viewer = site.issue("viewer", PresetName::Viewer).await;
        let id = viewer.credential.id.clone();
        for listener in DASHBOARD_LISTENERS {
            site.audit.records.take();
            let reply = site.send(sign_in(listener, &viewer.token)).await;
            assert_eq!(reply.status, 200, "{}", reply.body);
            assert_eq!(reply.header("cache-control"), Some("no-store"));
            let who = reply.json();
            assert_eq!(who["principal"], "viewer");
            assert_eq!(who["credentialId"], json!(id));
            assert_eq!(who["mode"], "read-only");
            assert_eq!(who["listener"], json!(listener));

            let cookies = reply.cookies();
            assert_eq!(cookies.len(), 1);
            let parts: Vec<&str> = cookies[0].split("; ").collect();
            let (name, value) = parts[0].split_once('=').unwrap();
            assert_eq!((name, value.len()), (cookie_name(listener), 43));
            let age = format!("Max-Age={}", 7 * 24 * 60 * 60);
            let secure = (listener != Main).then_some("Secure");
            let attributes = ["HttpOnly", "SameSite=Strict", "Path=/", &age];
            let wanted: Vec<&str> = secure.into_iter().chain(attributes).collect();
            assert_eq!(parts[1..], wanted);

            let records = site.records();
            let written = js::stringify(&js::to_value(&records));
            let secret = viewer.token.split('.').nth(2).unwrap();
            for hidden in [secret, value] {
                assert!(!reply.body.contains(hidden) && !written.contains(hidden));
            }
            assert_eq!(records.len(), 1);
            let opened = js::to_value(&records[0]);
            assert_eq!(opened["event"], "session.opened");
            assert_eq!(opened["transport"], "dashboard");
            let actor = json!({ "principal": "viewer", "kind": "credential", "credential": id });
            assert_eq!(opened["actor"], actor);
            assert_eq!(opened["target"]["listener"], json!(listener));
            // The session's public id (#2017), never its cookie.
            let session = opened["target"]["session"].as_str().unwrap();
            assert!(session.starts_with("ds_") && session.len() == 19, "{session}");
            let remote = match listener {
                Main => "127.0.0.1",
                TailnetIngress => TAILNET_PEER,
                Lan => NEIGHBOUR,
            };
            assert_eq!(opened["remote"], remote);

            let cookie = reply.cookie().unwrap();
            let known = site.send(who_is(listener, &cookie)).await;
            assert_eq!(known.json(), who);
            // Signing out ends it, audited, and clears the cookie.
            let out = site.send(sign_out(listener, &cookie)).await;
            assert_eq!((out.status, out.body.as_str()), (204, ""));
            assert!(out.cookies()[0].ends_with("Max-Age=0"), "{:?}", out.cookies());
            let last = site.last();
            assert_eq!(last.event, AuditEvent::SessionClosed);
            assert_eq!(last.reason.as_deref(), Some("signed-out"));
            let gone = site.send(who_is(listener, &cookie)).await;
            assert_eq!(gone.refusal(), refused(401, "AUTH_INVALID"));
        }
    });
}

#[test]
fn gives_every_invalid_credential_one_answer_and_the_sixth_failure_a_minute_429() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let viewer = site.issue("viewer", PresetName::Viewer).await.token;
        for listener in [Lan, TailnetIngress] {
            let from = |ask: Ask, n: u8| match listener {
                TailnetIngress => ask.with("x-forwarded-for", format!("100.64.1.{n}")),
                _ => ask.peer(&format!("192.168.1.{n}")),
            };
            let last = if viewer.ends_with('A') { "B" } else { "A" };
            let changed = format!("{}{last}", &viewer[..viewer.len() - 1]);
            let unknown = format!("orca1.AAAAAAAAAAAA.{}", "B".repeat(43));
            for credential in [unknown.as_str(), &changed, "not a token", ""] {
                let reply = site.send(from(sign_in(listener, credential), 31)).await;
                assert_eq!((reply.status, reply.body.as_str()), (401, INVALID));
                assert!(reply.cookies().is_empty());
            }
            let cut = site.send(from(sign_in(listener, "").body("{"), 31)).await;
            assert_eq!((cut.status, cut.body.as_str()), (401, INVALID));
            // Five failures so far from this address: the sixth attempt is refused before it is read,
            // even with a good credential.
            let limited = site.send(from(sign_in(listener, &viewer), 31)).await;
            assert_eq!((limited.status, limited.body.as_str()), (429, INVALID));
            let wait: i64 = limited.header("retry-after").unwrap().parse().unwrap();
            assert!(wait > 0);
            assert!(limited.cookies().is_empty());
            assert_eq!(site.last().reason.as_deref(), Some("dashboard-sign-in-rate-limited"));
            assert_eq!(site.send(from(sign_in(listener, &viewer), 32)).await.status, 200);
        }
    });
}

#[test]
fn a_body_that_starts_with_a_byte_order_mark_is_no_json() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let viewer = site.issue("viewer", PresetName::Viewer).await.token;
        let body = js::stringify(&json!({ "credential": viewer }));
        let marked = site.send(sign_in(Lan, "").body(&format!("\u{feff}{body}"))).await;
        assert_eq!((marked.status, marked.body.as_str()), (401, INVALID));
        assert_eq!(site.send(sign_in(Lan, "").body(&body)).await.status, 200);
    });
}

#[test]
fn never_turns_a_cookie_value_it_did_not_issue_into_a_session() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let owner = site.issue("owner", PresetName::Owner).await.token;
        for listener in DASHBOARD_LISTENERS {
            let name = cookie_name(listener);
            let never = "A".repeat(43);
            for value in [never.as_str(), "x", &owner, ""] {
                let reply = site.send(who_is(listener, &format!("{name}={value}"))).await;
                assert_eq!(reply.refusal(), refused(401, "AUTH_INVALID"), "{value}");
            }
            let none = site.send(who_is(listener, "")).await;
            assert_eq!(none.refusal(), refused(401, "AUTH_REQUIRED"));
            // A cookie from another listener is no session here.
            for other in DASHBOARD_LISTENERS.into_iter().filter(|other| *other != listener) {
                let there = site.sign_in(other, &owner).await;
                let moved = format!("{name}={}", value_of(&there));
                assert_eq!(site.send(who_is(listener, &moved)).await.status, 401);
            }
        }
    });
}

#[test]
fn refuses_a_credential_in_the_url_on_every_dashboard_route() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let viewer = site.issue("viewer", PresetName::Viewer).await.token;
        let keys = [
            "token",
            "access_token",
            "auth",
            "authorization",
            "bearer",
            "credential",
            "key",
            "TOKEN",
        ];
        for listener in DASHBOARD_LISTENERS {
            for key in keys {
                for path in ["/dashboard/", "/dashboard/index.html", SESSION, RPC] {
                    for method in ["GET", "POST", "DELETE"] {
                        let asked = Ask::new(listener, method, format!("{path}?{key}={viewer}"));
                        let reply = site.send(asked).await;
                        assert_eq!(reply.refusal(), refused(401, "AUTH_INVALID"), "{method} {path}?{key}");
                        assert_eq!(reply.header("connection"), Some("close"));
                        assert!(reply.header("content-security-policy").is_some());
                    }
                }
            }
        }
    });
}

/// How a cross-site request differs from the page's own.
type Change = fn(Ask) -> Ask;

#[test]
fn refuses_a_cross_site_request_and_the_session_survives_it() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let viewer = site.issue("viewer", PresetName::Viewer).await.token;
        let cases: [(&str, Change, &str); 9] = [
            (
                "foreign Origin",
                |ask| ask.with("origin", "https://evil.example"),
                "dashboard-origin",
            ),
            ("null Origin", |ask| ask.with("origin", "null"), "dashboard-origin"),
            ("missing Origin", |ask| ask.without("origin"), "dashboard-origin"),
            (
                "no custom header",
                |ask| ask.without("x-orrery-dashboard"),
                "dashboard-header",
            ),
            (
                "wrong custom header",
                |ask| ask.with("x-orrery-dashboard", "yes"),
                "dashboard-header",
            ),
            (
                "cross-site",
                |ask| ask.with("sec-fetch-site", "cross-site"),
                "dashboard-fetch-site",
            ),
            (
                "same-site",
                |ask| ask.with("sec-fetch-site", "same-site"),
                "dashboard-fetch-site",
            ),
            (
                "form content type",
                |ask| ask.with("content-type", "application/x-www-form-urlencoded"),
                "dashboard-content-type",
            ),
            (
                "text content type",
                |ask| ask.with("content-type", "text/plain"),
                "dashboard-content-type",
            ),
        ];
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &viewer).await;
            for (name, change, reason) in cases {
                let writes = [
                    sign_in(listener, &viewer).cookie(&cookie),
                    sign_out(listener, &cookie),
                    rpc(listener, &cookie, "hello"),
                ];
                for write in writes {
                    site.audit.records.take();
                    let what = format!("{listener} {name} {} {}", write.method, write.path);
                    let reply = site.send(change(write)).await;
                    assert_eq!(reply.refusal(), refused(403, "AUTH_FORBIDDEN"), "{what}");
                    assert!(reply.cookies().is_empty());
                    let records = site.records();
                    assert_eq!(records.len(), 1);
                    assert_eq!(records[0].event, AuditEvent::AuthnDenied);
                    assert_eq!(records[0].reason.as_deref(), Some(reason), "{what}");
                }
            }
            // Data GETs: no Origin is fine (a browser sends none on a same-origin GET); a foreign one, a
            // missing custom header or a cross-site fetch is not.
            let read = || who_is(listener, &cookie);
            assert_eq!(site.send(read()).await.status, 200);
            for crossed in [
                read().with("origin", "https://evil.example"),
                read().without("x-orrery-dashboard"),
                read().with("sec-fetch-site", "cross-site"),
            ] {
                assert_eq!(site.send(crossed).await.status, 403);
            }
            assert_eq!(site.send(read().without("origin")).await.status, 200);
            // The session survived every refusal: it was not signed out by a forged DELETE.
            assert_eq!(site.send(read()).await.status, 200);
        }
    });
}

#[test]
fn gives_a_disallowed_host_and_a_funnel_request_403_on_every_listener() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        for listener in DASHBOARD_LISTENERS {
            let hosts: [Change; 3] = match listener {
                TailnetIngress => [
                    |ask| ask.with("x-forwarded-host", "other.example.ts.net"),
                    |ask| ask.with("x-forwarded-host", "daemon.example.ts.net:8443"),
                    |ask| ask.without("x-forwarded-host"),
                ],
                _ => [
                    |ask| ask.with("host", "dashboard.example"),
                    |ask| ask.with("host", "evil.example:80"),
                    |ask| ask.without("host"),
                ],
            };
            for (at, renamed) in hosts.into_iter().enumerate() {
                for path in ["/dashboard/", SESSION] {
                    let reply = site.send(renamed(Ask::new(listener, "GET", path))).await;
                    assert_eq!(reply.status, 403, "{listener} host {at} {path}");
                }
            }
            for path in ["/dashboard/", SESSION, RPC] {
                for method in ["GET", "POST"] {
                    let funnelled = Ask::new(listener, method, path).with("tailscale-funnel-request", "?1");
                    assert_eq!(site.send(funnelled).await.status, 403, "{listener} {method} {path}");
                }
            }
        }
    });
}

#[test]
fn refuses_every_operation_outside_the_browsers_list_to_an_owner_session_and_runs_none() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let owner = site.issue("owner", PresetName::Owner).await.token;
        let outside: Vec<&str> = OPERATIONS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| !is_dashboard_method(name))
            .collect();
        assert!(outside.len() > 50);
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &owner).await;
            site.audit.records.take();
            for method in &outside {
                let params = json!({ "runId": "run-a", "workflowId": "gated" });
                let reply = site.send(rpc_with(listener, &cookie, method, params)).await;
                let error = json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" });
                let wanted = json!({ "kind": "response", "id": 9, "ok": false, "error": error });
                assert_eq!((reply.status, reply.json()), (200, wanted), "{listener} {method}");
            }
            let records = site.records();
            assert_eq!(records.len(), outside.len());
            for (record, method) in records.iter().zip(&outside) {
                assert_eq!(record.event, AuditEvent::AuthzDenied);
                assert_eq!(record.transport, AuditTransport::Dashboard);
                assert_eq!(record.operation.as_deref(), Some(*method));
                assert_eq!(record.actor.as_ref().unwrap().principal, "owner");
                assert_eq!(record.reason.as_deref(), Some("not-a-dashboard-method"));
            }
        }
        assert!(site.dispatched.borrow().is_empty());
    });
}

#[test]
fn answers_the_contracts_own_reads_for_a_session_as_its_principal() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let viewer = site.issue("viewer", PresetName::Viewer).await.token;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &viewer).await;
            for method in DASHBOARD_METHODS {
                // Only a hub answers the fleet, only a daemon with `remote-files` on the files of a run, and
                // this one holds no run.
                if ["dashboard.fleet", "dashboard.files", "dashboard.run"].contains(method) {
                    continue;
                }
                let reply = site.send(rpc(listener, &cookie, method)).await;
                let answer = reply.json();
                assert_eq!((reply.status, &answer["ok"]), (200, &json!(true)), "{answer}");
                let packet = &answer["result"];
                assert_eq!(packet["kind"], method.strip_prefix("dashboard.").unwrap());
                assert_eq!(packet["context"]["principalId"], "viewer");
            }
        }
    });
}

#[test]
fn holds_every_read_of_a_session_to_one_limit() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let reader = site.issue("limited-reader", PresetName::Viewer).await.token;
        let cookie = site.sign_in(Main, &reader).await;
        let reads = [
            ("dashboard.runs", json!({ "limit": 1 })),
            ("dashboard.attention", json!({})),
            ("dashboard.agents", json!({})),
        ];
        // One full bucket, spent by them together: the clock stands still, so nothing is earned back.
        for turn in 0..DASHBOARD_READS_PER_MINUTE as usize {
            let (method, params) = &reads[turn % reads.len()];
            let reply = site.send(rpc_with(Main, &cookie, method, params.clone())).await;
            assert_eq!(reply.json()["ok"], json!(true), "{method}, read {}", turn + 1);
        }
        for (method, params) in &reads {
            let reply = site.send(rpc_with(Main, &cookie, method, params.clone())).await;
            assert_eq!(reply.refusal(), refused(200, "RATE_LIMITED"), "{method}");
        }
    });
}

/// `JSON.parse` takes no byte order mark, and the body keeps it.
#[test]
fn refuses_a_body_that_starts_with_a_byte_order_mark() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let viewer = site.issue("viewer", PresetName::Viewer).await;
        let body = js::stringify(&json!({ "credential": viewer.token }));
        for (mark, status) in [("\u{feff}", 401), ("", 200)] {
            let asked = Ask::new(Main, "POST", SESSION).body(&format!("{mark}{body}"));
            assert_eq!(site.send(asked).await.status, status);
        }
    });
}

#[test]
fn ends_the_session_when_its_credential_is_revoked() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let issued = site.issue("revoked-soon", PresetName::Viewer).await;
        let mut cookies = Vec::new();
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &issued.token).await;
            assert_eq!(site.send(who_is(listener, &cookie)).await.status, 200);
            cookies.push((listener, cookie));
        }
        assert!(site.credentials.revoke(&issued.credential.id).await.unwrap());
        for (listener, cookie) in cookies {
            let before = site.count(AuditEvent::SessionClosed, Some("credential-revoked"));
            let reply = site.send(who_is(listener, &cookie)).await;
            assert_eq!(reply.refusal(), refused(401, "AUTH_INVALID"));
            assert!(reply.cookies()[0].ends_with("Max-Age=0"));
            let next = site.send(rpc(listener, &cookie, "dashboard.session")).await;
            assert_eq!(next.refusal(), refused(401, "AUTH_INVALID"));
            let after = site.count(AuditEvent::SessionClosed, Some("credential-revoked"));
            assert_eq!(after, before + 1);
        }
    });
}

// ---------------------------------------------------------------- a session follows its credential

#[test]
fn a_session_and_its_cookie_live_no_longer_than_the_credential() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let brief = IssueOptions {
            principal: "brief".to_owned(),
            preset: Some(PresetName::Viewer),
            ttl_ms: Some(60_000),
            ..IssueOptions::default()
        };
        let token = site.issue_with(brief).await.token;
        let reply = site.send(sign_in(Main, &token)).await;
        assert!(reply.cookies()[0].ends_with("Max-Age=60"), "{:?}", reply.cookies());
        let cookie = reply.cookie().unwrap();
        assert_eq!(site.send(who_is(Main, &cookie)).await.status, 200);
        tokio::time::sleep(Duration::from_millis(61_000)).await;
        let ended = site.send(who_is(Main, &cookie)).await;
        assert_eq!(ended.refusal(), refused(401, "AUTH_INVALID"));
    });
}

/// Take `permission` out of the only credential in `file`.
fn narrow(workspace: &TempWorkspace, permission: &str) {
    let mut stored = js::parse(&workspace.read("credentials.json")).unwrap();
    let held = stored["credentials"][0]["permissions"].as_array_mut().unwrap();
    held.retain(|one| one != permission);
    // Written beside it and renamed: a reader never sees half of it.
    workspace.write("credentials.next", &js::stringify(&stored));
    std::fs::rename(workspace.join("credentials.next"), workspace.join("credentials.json")).unwrap();
}

fn filed(workspace: &TempWorkspace) -> SiteOptions {
    SiteOptions {
        file: Some(workspace.join("credentials.json")),
        ..SiteOptions::default()
    }
}

#[test]
fn takes_a_narrowed_grant_on_the_next_request() {
    local_paused(async {
        let workspace = TempWorkspace::new();
        let site = Site::new(filed(&workspace));
        let token = site.issue("narrowed", PresetName::Viewer).await.token;
        let cookie = site.sign_in(Main, &token).await;
        let permissions = async || {
            let who = site.send(who_is(Main, &cookie)).await.json();
            js::from_value::<BTreeSet<String>>(who["permissions"].clone()).unwrap()
        };
        let wide = permissions().await;
        assert!(wide.contains("runs.read"));
        narrow(&workspace, "runs.read");
        let mut narrowed = permissions().await;
        assert!(narrowed.insert("runs.read".to_owned()));
        assert_eq!(narrowed, wide);
    });
}

// ---------------------------------------------------------------- the routes alone

/// A dispatch that parks each call until the test releases it, over a runtime with nothing else.
struct Parked {
    runtime: Rc<DashboardRuntime>,
    mount: Rc<DashboardMount>,
    credentials: Rc<CredentialStore>,
    audit: Rc<MemoryAuditSink>,
    calls: Rc<Calls>,
}

#[derive(Default)]
struct Calls {
    waiting: RefCell<Vec<Resolver<()>>>,
    entered: Cell<usize>,
}

impl Calls {
    fn release(&self) {
        for call in self.waiting.take() {
            call.resolve(());
        }
    }
}

const PENDING_DATA: &str = "synthetic-pending-data";

impl DashboardDispatch for Calls {
    /// Test-only and harmless: a read that answers fixed data once the test releases it. It runs the
    /// route's clamp as the real dispatch does, and touches nothing of the daemon.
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
            clamp(&request.method).unwrap();
            let (released, release) = Promise::with_resolver();
            self.waiting.borrow_mut().push(release);
            self.entered.set(self.entered.get() + 1);
            released.await;
            let answer = ResponseMessage::Ok(ResponseMessageOk {
                id: request.id,
                result: json!({ "data": PENDING_DATA }),
            });
            Box::new(move || answer) as DispatchedAnswer
        })
    }
}

impl Parked {
    fn new(file: Option<std::path::PathBuf>, limits: SignInLimits) -> Self {
        let clock: Rc<dyn Clock> = Rc::new(PausedClock::at(START));
        let credentials = Rc::new(CredentialStore::with(file, clock.clone()).unwrap());
        let audit = Rc::<MemoryAuditSink>::default();
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(Rc::new(NoRuns), OwnershipStore::in_memory())
        });
        let calls = Rc::<Calls>::default();
        let runtime = Rc::new(DashboardRuntime {
            sessions: DashboardSessions::new(DASHBOARD_SESSION_LIMITS, clock.clone(), Rc::new(|_, _| {})),
            sign_ins: SignInLimiter::new(limits, clock),
            credentials: credentials.clone(),
            authorizer,
            sign_in_requests: None,
            streams: None,
            files: None,
            dispatch: calls.clone(),
        });
        let mount = Rc::new(DashboardMount {
            assets: Bundle::of(&[]),
            listeners: vec![Main],
            sessions: DASHBOARD_SESSION_LIMITS,
            ingress_origin: None,
            lan: None,
        });
        Parked {
            runtime,
            mount,
            credentials,
            audit,
            calls,
        }
    }

    async fn issue(&self, principal: &str) -> orrery_auth::credentials::Issued {
        let options = IssueOptions {
            principal: principal.to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap()
    }

    /// Send `ask`, which the listener's gate let through, and say how it ended once it has.
    fn send(&self, ask: Ask) -> Promise<Reply> {
        let (meta, head, body) = ask.admitted();
        let request = DashboardRequest {
            mount: self.mount.clone(),
            runtime: self.runtime.clone(),
            listener: Main,
            meta,
            head,
            body,
        };
        Promise::spawn(async move { Reply::read(route_dashboard(request).await.expect("a route")).await })
    }

    async fn sign_in(&self, token: &str) -> String {
        let reply = self.send(sign_in(Main, token)).await;
        assert_eq!(reply.status, 200);
        reply.cookie().unwrap()
    }

    /// Start a read that parks inside the fake method.
    async fn pending_read(&self, cookie: &str) -> Promise<Reply> {
        let before = self.calls.entered.get();
        let reply = self.send(rpc(Main, cookie, "dashboard.overview"));
        until(|| self.calls.entered.get() == before + 1).await;
        reply
    }
}

struct NoRuns;

#[async_trait::async_trait(?Send)]
impl orrery_auth::resources::ResourceResolver for NoRuns {
    async fn run(&self, _run_id: &str) -> Result<Option<orrery_auth::resources::RunFacts>> {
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

#[test]
fn a_pending_read_is_answered_when_nothing_changed_and_withheld_after_sign_out() {
    local_paused(async {
        let daemon = Parked::new(None, SIGN_IN_LIMITS);
        let token = daemon.issue("steady").await.token;
        let cookie = daemon.sign_in(&token).await;
        let reply = daemon.pending_read(&cookie).await;
        daemon.calls.release();
        let answered = reply.await;
        assert_eq!(answered.status, 200);
        assert!(answered.body.contains(PENDING_DATA));

        let reply = daemon.pending_read(&cookie).await;
        assert_eq!(daemon.send(sign_out(Main, &cookie)).await.status, 204);
        daemon.calls.release();
        let withheld = reply.await;
        assert_eq!(withheld.refusal(), refused(401, "AUTH_INVALID"));
        assert!(!withheld.body.contains(PENDING_DATA));
    });
}

#[test]
fn a_pending_read_is_withheld_after_the_credential_is_revoked_and_the_session_ends() {
    local_paused(async {
        let daemon = Parked::new(None, SIGN_IN_LIMITS);
        let issued = daemon.issue("revoked").await;
        let cookie = daemon.sign_in(&issued.token).await;
        let reply = daemon.pending_read(&cookie).await;
        daemon.credentials.revoke(&issued.credential.id).await.unwrap();
        daemon.calls.release();
        let withheld = reply.await;
        assert_eq!(withheld.refusal(), refused(401, "AUTH_INVALID"));
        assert!(withheld.cookies()[0].ends_with("Max-Age=0"));
        assert!(!withheld.body.contains(PENDING_DATA));
        let records = daemon.audit.records.borrow();
        let closed = |record: &&orrery_auth::audit::AuditRecord| record.event == AuditEvent::SessionClosed;
        let reasons: Vec<_> = records
            .iter()
            .filter(closed)
            .map(|record| record.reason.as_deref())
            .collect();
        assert_eq!(reasons, [Some("credential-revoked")]);
    });
}

#[test]
fn a_pending_read_is_withheld_after_the_grant_narrows_and_the_session_lives_on() {
    local_paused(async {
        let workspace = TempWorkspace::new();
        let daemon = Parked::new(Some(workspace.join("credentials.json")), SIGN_IN_LIMITS);
        let token = daemon.issue("narrowed").await.token;
        let cookie = daemon.sign_in(&token).await;
        let reply = daemon.pending_read(&cookie).await;
        narrow(&workspace, "runs.read");
        daemon.calls.release();
        let withheld = reply.await;
        assert_eq!(withheld.refusal(), refused(403, "AUTH_FORBIDDEN"));
        assert!(!withheld.body.contains(PENDING_DATA));
        let last = daemon.audit.records.borrow().last().cloned().unwrap();
        assert_eq!(last.reason.as_deref(), Some("dashboard-grant-changed-during-read"));
        // A read dispatched under the narrower grant is answered.
        let next = daemon.pending_read(&cookie).await;
        daemon.calls.release();
        assert_eq!(next.await.status, 200);
    });
}

#[test]
fn lets_no_more_sign_ins_past_the_limiter_than_it_has_slots_whatever_arrives_together() {
    local_paused(async {
        let limits = SignInLimits {
            per_address: 2,
            per_daemon: 3,
            window_ms: 60_000,
        };
        let daemon = Parked::new(None, limits);
        let never = format!("orca1.AAAAAAAAAAAA.{}", "A".repeat(43));
        let credential = js::stringify(&json!({ "credential": never }));
        // Every request has passed, or been refused by, the limiter before any body is sent.
        let (writers, replies): (Vec<_>, Vec<_>) = (0..6)
            .map(|_| {
                let (writer, body) = held_body();
                (writer, daemon.send(sign_in(Main, &never).streamed(body)))
            })
            .unzip();
        settle().await;
        let settled = replies.iter().filter(|reply| reply.is_settled()).count();
        assert_eq!(settled, 4);
        for writer in writers {
            writer.write(&credential);
        }
        let mut statuses = Vec::new();
        for reply in replies {
            statuses.push(reply.await.status);
        }
        statuses.sort_unstable();
        assert_eq!(statuses, [401, 401, 429, 429, 429, 429]);
        // Both failures were recorded once settled: the next attempt waits out the window.
        let after = daemon.send(sign_in(Main, &never)).await;
        assert_eq!(after.status, 429);
        assert!(after.header("retry-after").unwrap().parse::<i64>().unwrap() > 1);
        // Two attempts read a credential, and the refused ones none.
        let records = daemon.audit.records.borrow();
        let of = |reason: &str| {
            records
                .iter()
                .filter(|record| record.reason.as_deref() == Some(reason))
                .count()
        };
        assert_eq!((of("unknown"), of("dashboard-sign-in-rate-limited")), (2, 5));
    });
}

#[test]
fn a_slot_a_success_gives_back_is_anothers() {
    local_paused(async {
        let limits = SignInLimits {
            per_address: 1,
            per_daemon: 1,
            window_ms: 60_000,
        };
        let daemon = Parked::new(None, limits);
        let token = daemon.issue("steady").await.token;
        for _ in 0..3 {
            daemon.sign_in(&token).await;
        }
        assert_eq!(daemon.runtime.sessions.size(), 3);
    });
}

// ---------------------------------------------------------------- the body's deadline, from dashboard-security-2016

/// The address `Parked` asks from.
const HERE: &str = "127.0.0.1";

#[test]
fn holds_a_trickling_sign_ins_slot_only_until_the_deadline_then_answers_408_and_counts_a_failure() {
    local_paused(async {
        let limits = SignInLimits {
            per_address: 1,
            ..SIGN_IN_LIMITS
        };
        let daemon = Parked::new(None, limits);
        let deadline = Duration::from_millis(DASHBOARD_SESSION_LIMITS.body_deadline_ms as u64);
        let (writer, body) = held_body();
        writer.write("{\"credential\":\"");
        let slow = daemon.send(sign_in(Main, "").streamed(body));
        settle().await;
        // The slow attempt holds the address's one slot: another sign-in waits, its body unread.
        assert_eq!(daemon.runtime.sign_ins.retry_after(HERE), Some(1));
        tokio::time::sleep(deadline - Duration::from_millis(1)).await;
        assert!(!slow.is_settled());
        let late = slow.await;
        assert_eq!((late.status, late.header("connection")), (408, Some("close")));
        // Settled as a failure: the address has used its one failure of the window.
        let wait = daemon.runtime.sign_ins.retry_after(HERE).unwrap();
        assert!((2..=60).contains(&wait), "{wait}");
        assert!(!writer.write("x"));
    });
}

#[test]
fn answers_408_to_an_rpc_body_slower_than_the_deadline_with_nothing_dispatched() {
    local_paused(async {
        let daemon = Parked::new(None, SIGN_IN_LIMITS);
        let token = daemon.issue("deadline").await.token;
        let cookie = daemon.sign_in(&token).await;
        assert_eq!(daemon.runtime.sign_ins.retry_after(HERE), None);
        let (writer, body) = held_body();
        writer.write("{\"kind\":\"request\",\"id\":1,");
        let slow = daemon.send(rpc(Main, &cookie, "dashboard.session").streamed(body));
        assert_eq!(slow.await.status, 408);
        assert_eq!(daemon.calls.entered.get(), 0);
        // A whole body on time is dispatched as before.
        let quick = daemon.pending_read(&cookie).await;
        daemon.calls.release();
        assert_eq!(quick.await.status, 200);
    });
}
