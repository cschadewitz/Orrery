//! What each listener of a running daemon answers under `/dashboard/`, and what it leaves alone.
//!
//! From the running-daemon parts of dashboard-seam-2003.test.ts and dashboard-static-2008.test.ts, and
//! a slow body on a real socket from dashboard-security-2016.test.ts. The seam's TypeScript stands an
//! empty route table in; here the real routes answer. What they answer, and what their gate refuses,
//! carries the dashboard's policy headers: the daemon's ordinary 404 has none.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use http::Method;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::audit::AuditTransport;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::DaemonSecurityError;
use orrery_base::{Result, json};
use orrery_dashboard::dashboard::options::DashboardListener::{self, Main, TailnetIngress};
use orrery_dashboard::dashboard::options::{AssetSource, DashboardAsset, DashboardOptions, GivenSessionLimits};
use orrery_model::features::only_features;
use orrery_server::{DaemonHandle, DaemonOptions, TailnetIngressOptions, start_daemon};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::ask::{Ask, BOTH, INGRESS_ORIGIN, LINUX, assert_policy, cookie_of, private_dir};
use crate::dashboard::{Bundle, RPC, SESSION, dashboard_on, flag_on};
use crate::support::{Answered, TokenAuth, get, loopback, run, sources};

const SCRIPT: &str = "/dashboard/assets/app.3f9c2d1a.js";

/// The daemon's web bundle, or an empty one, and every path it was asked for.
#[derive(Default)]
struct Assets {
    empty: bool,
    asked: RefCell<Vec<String>>,
}

impl AssetSource for Assets {
    fn get(&self, path: &str) -> Option<DashboardAsset> {
        self.asked.borrow_mut().push(path.to_owned());
        Bundle.get(path).filter(|_| !self.empty)
    }
}

/// How a daemon is started.
#[derive(Default)]
struct Setup {
    flag_off: bool,
    /// The listeners the dashboard option lists; `None` for no option.
    listed: Option<&'static [DashboardListener]>,
    sessions: GivenSessionLimits,
    no_bundle: bool,
    host: Option<&'static str>,
    /// This machine is the reverse proxy in front of the main listener.
    proxied: bool,
    ingress: bool,
    app_capability: Option<&'static str>,
}

struct Served {
    daemon: DaemonHandle,
    auth: TokenAuth,
    assets: Rc<Assets>,
    _dir: TempDir,
}

impl Setup {
    fn listing(listed: &'static [DashboardListener]) -> Self {
        Setup {
            listed: Some(listed),
            ..Setup::default()
        }
    }

    async fn start(self) -> Result<Served> {
        let _flag = only_features(if self.flag_off { &[] } else { &["daemon-dashboard"] });
        let dir = private_dir();
        let assets = Rc::new(Assets {
            empty: self.no_bundle,
            ..Assets::default()
        });
        let auth = TokenAuth::new();
        let mut policy = auth.options();
        if let DaemonAuthOptions::Token(token) = &mut policy
            && self.proxied
        {
            token.trusted_proxies = vec!["127.0.0.1".to_owned()];
        }
        let daemon = start_daemon(DaemonOptions {
            host: self.host.map(str::to_owned),
            dashboard: self.listed.map(|listed| DashboardOptions {
                assets: assets.clone(),
                sessions: self.sessions,
                ingress_origin: Some(INGRESS_ORIGIN.to_owned()),
                ..dashboard_on(listed)
            }),
            tailnet_ingress: self.ingress.then(|| TailnetIngressOptions {
                socket_path: dir.path().join("ingress.sock").to_str().unwrap().to_owned(),
                app_capability: self.app_capability.map(str::to_owned),
            }),
            ..DaemonOptions::new(sources(), policy)
        });
        Ok(Served {
            daemon: daemon.await?,
            auth,
            assets,
            _dir: dir,
        })
    }

    /// Why the daemon refuses to start.
    async fn refusal(self) -> String {
        let Err(error) = self.start().await else {
            panic!("the daemon started")
        };
        assert!(error.downcast_ref::<DaemonSecurityError>().is_some(), "{error:?}");
        error.message().to_owned()
    }
}

/// The answer of an unknown path, which has nothing of the dashboard's.
#[track_caller]
fn assert_ordinary_404(answer: &Answered, what: &str) {
    let error = json!({ "code": "PROTOCOL_METHOD", "message": "not found" });
    let unknown = json!({ "kind": "response", "id": 0, "ok": false, "error": error });
    assert_eq!((answer.status.as_u16(), answer.json()), (404, unknown), "{what}");
    assert_eq!(answer.headers["content-type"], "application/json", "{what}");
    assert!(!answer.headers.contains_key("content-security-policy"), "{what}");
}

impl Served {
    async fn send(&self, ask: Ask) -> Answered {
        ask.send(&self.daemon).await
    }

    fn asked(&self) -> Vec<String> {
        self.assets.asked.take()
    }

    /// `listener` treats the dashboard's paths as any unknown one, even in a request that a gate in
    /// front of the dashboard would refuse.
    async fn assert_untouched(&self, listener: DashboardListener) {
        let mut asked = vec![
            Ask::new(listener, Method::POST, SESSION),
            Ask::get(listener, "/dashboard/").with("host", "dashboard.example"),
            Ask::get(listener, "/dashboard/").with("tailscale-funnel-request", "?1"),
        ];
        for path in [
            "/no-such-path",
            "/dashboard/",
            "/dashboard",
            "/dashboard/index.html",
            SESSION,
            "/dashboard/?token=x",
        ] {
            asked.push(Ask::get(listener, path));
        }
        for ask in asked {
            let what = format!("{listener} {} {} {:?}", ask.method, ask.path, ask.headers);
            assert_ordinary_404(&self.send(ask).await, &what);
        }
        assert_eq!(self.asked(), [""; 0]);
        assert!(self.auth.audit.records.borrow().is_empty());
    }

    /// `listener` carries the dashboard: each path is its route's to answer.
    async fn assert_mounted(&self, listener: DashboardListener) {
        for (method, path, status) in [
            (Method::GET, "/dashboard/", 200),
            (Method::GET, "/dashboard/?tab=runs", 200),
            (Method::GET, "/dashboard/index.html", 200),
            (Method::GET, "/dashboard", 308),
            (Method::GET, SCRIPT, 200),
            // The session routes hold a request to their own guard.
            (Method::GET, SESSION, 403),
            (Method::POST, SESSION, 403),
            // No route takes it: the ordinary 404, with the dashboard's headers.
            (Method::GET, "/dashboard/api/nothing-here", 404),
        ] {
            let what = format!("{listener} {method} {path}");
            let answer = self.send(Ask::new(listener, method, path)).await;
            assert_policy(&answer, status, &what);
        }
        // A path that only starts with the same letters is not the dashboard's.
        let other = self.send(Ask::get(listener, "/dashboards")).await;
        assert_ordinary_404(&other, "/dashboards");
    }

    /// Asked with GET and with POST, `ask` is refused by the listener's gate for `reason`.
    async fn assert_refused(&self, ask: impl Fn(Method) -> Ask, refusal: (u16, &str), reason: &str) {
        for method in [Method::GET, Method::POST] {
            let answer = self.send(ask(method)).await;
            assert_policy(&answer, refusal.0, reason);
            assert_eq!(answer.json()["error"]["code"], refusal.1, "{reason}");
            let records = self.auth.audit.records.borrow();
            let last = records.last().unwrap();
            let audited = (last.transport, last.reason.as_deref());
            assert_eq!(audited, (AuditTransport::Dashboard, Some(reason)));
        }
        assert_eq!(self.asked(), [""; 0], "{reason}");
    }

    /// Who a request without a session is audited as coming from.
    async fn assert_remote(&self, listener: DashboardListener, remote: &str) {
        let answer = self.send(Ask::page(&self.daemon, listener, Method::GET, SESSION)).await;
        assert_eq!(answer.json()["error"]["code"], "AUTH_REQUIRED");
        let told = (Some("dashboard-no-session".to_owned()), Some(remote.to_owned()));
        assert_eq!(self.auth.last(), told);
    }
}

const FORBIDDEN: (u16, &str) = (403, "AUTH_FORBIDDEN");
const INVALID: (u16, &str) = (401, "AUTH_INVALID");

// ---------------------------------------------------------------- where nothing is mounted

#[test]
fn mounts_nothing_without_the_flag_the_option_and_a_listed_listener() {
    run(async {
        for (flag_off, listed) in [(true, Some(BOTH)), (true, None), (false, None), (false, Some(&[][..]))] {
            let setup = Setup {
                flag_off,
                listed,
                ingress: LINUX,
                ..Setup::default()
            };
            let served = setup.start().await.unwrap();
            assert_eq!(served.daemon.host, "127.0.0.1");
            served.assert_untouched(Main).await;
            if LINUX {
                served.assert_untouched(TailnetIngress).await;
            }
        }
    });
}

#[test]
fn a_malformed_option_refuses_the_start_only_with_the_flag_on() {
    run(async {
        let malformed = |flag_off| Setup {
            flag_off,
            sessions: GivenSessionLimits {
                max_sessions: Some(0),
                ..GivenSessionLimits::default()
            },
            ..Setup::listing(&[Main])
        };
        malformed(true).start().await.unwrap();
        let error = malformed(false).start().await.err().unwrap();
        assert!(error.message().contains("maxSessions"), "{}", error.message());
    });
}

#[test]
fn refuses_to_start_with_main_listed_behind_a_proxy_or_bound_off_loopback() {
    run(async {
        for host in [None, Some("0.0.0.0")] {
            for listed in [&[Main][..], BOTH] {
                let setup = Setup {
                    host,
                    proxied: true,
                    ..Setup::listing(listed)
                };
                let refusal = setup.refusal().await;
                let says = "the dashboard cannot be served on the main listener: ";
                assert!(refusal.starts_with(says), "{refusal}");
            }
        }
    });
}

#[test]
fn a_proxied_main_that_is_not_listed_or_with_the_flag_off_answers_as_it_always_did() {
    run(async {
        let mut setups = vec![Setup::listing(&[])];
        setups.push(Setup {
            flag_off: true,
            ..Setup::listing(&[Main])
        });
        if LINUX {
            setups.push(Setup {
                host: Some("0.0.0.0"),
                ..Setup::listing(&[])
            });
        }
        for setup in setups {
            let host = setup.host.unwrap_or("127.0.0.1");
            let proxied = Setup { proxied: true, ..setup };
            let served = proxied.start().await.unwrap();
            assert_eq!(served.daemon.host, host);
            served.assert_untouched(Main).await;
        }
    });
}

#[test]
fn a_daemon_without_token_authentication_refuses_a_listed_listener() {
    run(async {
        let _flag = flag_on();
        let start = |listed| {
            start_daemon(DaemonOptions {
                dashboard: Some(dashboard_on(listed)),
                ..DaemonOptions::new(sources(), loopback())
            })
        };
        let error = start(&[Main]).await.err().unwrap();
        assert!(error.downcast_ref::<DaemonSecurityError>().is_some(), "{error:?}");
        assert_eq!(
            error.message(),
            "the dashboard signs browsers in with a credential, so it needs token authentication"
        );
        let unlisted = start(&[]).await.unwrap();
        assert_ordinary_404(&get(&unlisted, "/dashboard/").await, "none listed");
    });
}

// ---------------------------------------------------------------- the main listener

#[test]
fn main_carries_the_routes_once_it_is_listed() {
    run(async {
        let served = Setup::listing(&[Main]).start().await.unwrap();
        served.assert_mounted(Main).await;
        served.assert_remote(Main, "127.0.0.1").await;
        // The gate decides no caller for a dashboard path, and `Origin` is not its to judge: the
        // route refuses this for its method.
        served.auth.audit.records.take();
        let posted = Ask::new(Main, Method::POST, "/dashboard/").with("origin", "https://elsewhere.example");
        assert_policy(&served.send(posted).await, 405, "POST from elsewhere");
        assert!(served.auth.audit.records.borrow().is_empty());
    });
}

#[test]
fn a_request_the_main_listeners_gate_refuses_reaches_no_route() {
    run(async {
        let served = Setup::listing(&[Main]).start().await.unwrap();
        // DNS rebinding, then what only a relay that nobody declared sends.
        for (name, value, reason) in [
            ("host", "dashboard.example", "host-not-loopback"),
            ("x-forwarded-for", "203.0.113.9", "forwarded-by-undeclared-proxy"),
            ("x-forwarded-proto", "https", "forwarded-by-undeclared-proxy"),
            ("forwarded", "for=203.0.113.9", "forwarded-by-undeclared-proxy"),
            ("via", "1.1 proxy", "forwarded-by-undeclared-proxy"),
            ("x-real-ip", "203.0.113.9", "forwarded-by-undeclared-proxy"),
            ("tailscale-funnel-request", "?1", "forwarded-by-undeclared-proxy"),
        ] {
            let ask = |method| Ask::new(Main, method, "/dashboard/").with(name, value);
            served.assert_refused(ask, FORBIDDEN, reason).await;
        }
        for path in ["/dashboard/?token=x", "/dashboard/api/session?access_token=x"] {
            let ask = |method| Ask::new(Main, method, path);
            served.assert_refused(ask, INVALID, "credential-in-url").await;
        }
    });
}

/// A daemon with nothing to push has no socket: a request to upgrade is a request like any other.
#[test]
fn a_request_to_upgrade_gets_the_page_where_the_daemon_has_no_socket() {
    run(async {
        let served = Setup::listing(&[Main]).start().await.unwrap();
        assert_policy(&served.send(Ask::upgrade("/dashboard/")).await, 200, "an upgrade");
    });
}

#[test]
fn leaves_health_and_rpc_as_they_were() {
    run(async {
        let served = Setup::listing(&[Main]).start().await.unwrap();
        let health = get(&served.daemon, "/health").await;
        assert_eq!((health.status.as_u16(), health.json()), (200, json!({ "ok": true })));
        let rpc = || Ask::new(Main, Method::POST, "/rpc").body("{}");
        assert_eq!(served.send(rpc()).await.status, 401);
        // `/rpc` keeps its own rule for forwarding headers: ignored from a peer that is no proxy.
        let forwarded = rpc().with("x-forwarded-for", "203.0.113.9");
        assert_eq!(served.send(forwarded).await.status, 401);
        assert_eq!(served.auth.last().0.as_deref(), Some("missing"));
    });
}

#[test]
fn answers_404_to_traversal_and_encoded_paths_and_never_asks_the_bundle_for_them() {
    run(async {
        let served = Setup::listing(&[Main]).start().await.unwrap();
        for path in [
            "/dashboard/../package.json",
            "/dashboard/assets/../../../../etc/passwd",
            "/dashboard/%2e%2e/%2e%2e/etc/passwd",
            "/dashboard/assets/..%2f..%2findex.html",
            "/dashboard/%2Fetc%2Fpasswd",
            "/dashboard/assets/app.3f9c2d1a.js%00.html",
            "/dashboard/%69ndex.html",
            "/dashboard/assets\\..\\..\\package.json",
            "/dashboard//etc/passwd",
        ] {
            assert_policy(&served.send(Ask::get(Main, path)).await, 404, path);
            // Only the shell is looked up, to tell a missing bundle from a missing file.
            assert_eq!(served.asked(), ["index.html"], "{path}");
        }
    });
}

#[test]
fn without_a_web_bundle_answers_503_and_the_rest_still_works() {
    run(async {
        let setup = Setup {
            no_bundle: true,
            ..Setup::listing(&[Main])
        };
        let served = setup.start().await.unwrap();
        for path in ["/dashboard/", "/dashboard/runs", SCRIPT] {
            let answer = served.send(Ask::get(Main, path)).await;
            assert_policy(&answer, 503, path);
            let text = std::str::from_utf8(&answer.body).unwrap();
            assert!(text.contains("web bundle is not part of this build"), "{text}");
        }
        assert_eq!(get(&served.daemon, "/health").await.status, 200);
    });
}

#[test]
fn answers_408_and_closes_a_request_whose_body_is_slower_than_the_deadline() {
    const DEADLINE: Duration = Duration::from_millis(150);
    run(async {
        let setup = Setup {
            sessions: GivenSessionLimits {
                body_deadline_ms: Some(DEADLINE.as_millis() as i64),
                ..GivenSessionLimits::default()
            },
            ..Setup::listing(&[Main])
        };
        let served = setup.start().await.unwrap();
        let token = served.auth.token("watcher", PresetName::Viewer).await;
        let signed_in = served.send(Ask::sign_in(&served.daemon, Main, &token)).await;
        let cookie = cookie_of(&signed_in);
        for path in [SESSION, RPC] {
            let began = Instant::now();
            // The body it announced never ends.
            let slow = Ask::page(&served.daemon, Main, Method::POST, path)
                .with("cookie", &cookie)
                .with("content-length", "200")
                .body("{\"credential\":\"");
            let answered = slow.until_closed(&served.daemon).await;
            assert!(answered.starts_with("HTTP/1.1 408 "), "{path}: {answered}");
            assert!(answered.contains("\r\nconnection: close\r\n"), "{path}: {answered}");
            assert!(answered.contains("body too slow"), "{path}: {answered}");
            assert!(began.elapsed() >= DEADLINE, "{path}");
        }
    });
}

// ---------------------------------------------------------------- the tailnet ingress

#[cfg(target_os = "linux")]
mod ingress {
    use orrery_js::json::stringify;
    use pretty_assertions::assert_eq;

    use super::*;

    fn on_ingress(listed: &'static [DashboardListener]) -> Setup {
        Setup {
            ingress: true,
            ..Setup::listing(listed)
        }
    }

    #[test]
    fn carries_the_routes_only_where_the_option_lists_it() {
        run(async {
            let served = on_ingress(&[TailnetIngress]).start().await.unwrap();
            served.assert_untouched(Main).await;
            served.assert_mounted(TailnetIngress).await;

            let served = on_ingress(&[Main]).start().await.unwrap();
            served.assert_untouched(TailnetIngress).await;
            served.assert_mounted(Main).await;

            // On its own beside a `main` that could not carry it: behind a proxy, and bound off loopback.
            for host in [None, Some("0.0.0.0")] {
                let proxied = Setup {
                    host,
                    proxied: true,
                    ..on_ingress(&[TailnetIngress])
                };
                let served = proxied.start().await.unwrap();
                served.assert_untouched(Main).await;
                served.assert_mounted(TailnetIngress).await;
            }
        });
    }

    #[test]
    fn beside_main_each_listener_answers_only_its_own_origin() {
        run(async {
            let served = on_ingress(BOTH).start().await.unwrap();
            served.assert_mounted(Main).await;
            served.assert_mounted(TailnetIngress).await;
            for (listener, own, other) in [
                (Main, served.daemon.url.as_str(), INGRESS_ORIGIN),
                (TailnetIngress, INGRESS_ORIGIN, served.daemon.url.as_str()),
            ] {
                let from = |origin| served.send(Ask::get(listener, SCRIPT).with("origin", origin));
                assert_eq!(from(own).await.status, 200, "{listener}");
                assert_policy(&from(other).await, 403, "the other listener's origin");
                assert_policy(&from("https://localhost").await, 403, "localhost");
            }
        });
    }

    #[test]
    fn a_request_the_ingress_gate_refuses_reaches_no_route() {
        const CAPABILITY: &str = "example.com/cap/orrery";
        run(async {
            let setup = Setup {
                app_capability: Some(CAPABILITY),
                ..on_ingress(&[TailnetIngress])
            };
            let served = setup.start().await.unwrap();
            let grants = stringify(&json!({ CAPABILITY: [] }));
            let granted =
                |method, path: &str| Ask::new(TailnetIngress, method, path).with("tailscale-app-capabilities", &grants);
            let not_https = |method| granted(method, "/dashboard/").without("x-forwarded-proto");
            served.assert_refused(not_https, FORBIDDEN, "ingress-not-https").await;
            let http = |method| granted(method, "/dashboard/").with("x-forwarded-proto", "http");
            served.assert_refused(http, FORBIDDEN, "ingress-not-https").await;
            let funnel = |method| granted(method, "/dashboard/").with("tailscale-funnel-request", "?1");
            served.assert_refused(funnel, FORBIDDEN, "ingress-funnel").await;
            let ungranted = |method| Ask::new(TailnetIngress, method, "/dashboard/index.html");
            served
                .assert_refused(ungranted, FORBIDDEN, "ingress-app-capability")
                .await;
            let named = |method| granted(method, "/dashboard/?token=x");
            served.assert_refused(named, INVALID, "credential-in-url").await;

            let admitted = served.send(granted(Method::GET, "/dashboard/")).await;
            assert_policy(&admitted, 200, "what serve sends");
        });
    }

    #[test]
    fn a_request_is_audited_as_the_tailnet_client_that_sent_it() {
        run(async {
            let served = on_ingress(&[TailnetIngress]).start().await.unwrap();
            served.assert_remote(TailnetIngress, "100.64.0.7").await;
        });
    }
}
