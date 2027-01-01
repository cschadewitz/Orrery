//! packages/daemon/test/dashboard-static-2008.test.ts, at the route: what the listener's gate
//! refuses before it, and where the files are not served at all, are the server's cases.

use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::headers::{DASHBOARD_CSP, DASHBOARD_HEADERS};
use super::options::{DASHBOARD_SESSION_LIMITS, DashboardListener, DashboardMount};
use super::static_files::*;
use super::testing::{Bundle, Reply, request};
use DashboardListener::{Lan, Main, TailnetIngress};

const SHELL: &str = r#"<!doctype html><script type="module" src="/dashboard/assets/index-AbCdEf12.js"></script>"#;
const SCRIPT: &str = "document.title = 'x';";
const ASSET: &str = "/dashboard/assets/index-AbCdEf12.js";
const FILES: &[(&str, &str, &str)] = &[
    ("index.html", SHELL, "text/html; charset=utf-8"),
    ("assets/index-AbCdEf12.js", SCRIPT, "text/javascript; charset=utf-8"),
    (
        "robots.txt",
        "User-agent: *\nDisallow: /\n",
        "text/plain; charset=utf-8",
    ),
];
const HOST: (&str, &str) = ("host", "127.0.0.1:6722");
const INGRESS_ORIGIN: &str = "https://orrery.tailnet-example.ts.net";
const INGRESS_HOST: &str = "orrery.tailnet-example.ts.net";
/// What `tailscale serve` relays to the Unix socket backend.
const PROXIED: [(&str, &str); 4] = [
    ("host", "localhost"),
    ("x-forwarded-proto", "https"),
    ("x-forwarded-host", INGRESS_HOST),
    ("x-forwarded-for", "100.64.0.7"),
];

struct Page {
    bundle: std::rc::Rc<Bundle>,
    mount: DashboardMount,
}

impl Page {
    fn of(files: &[(&'static str, &'static str, &'static str)]) -> Self {
        let bundle = Bundle::of(files);
        let mount = DashboardMount {
            assets: bundle.clone(),
            listeners: vec![Main, TailnetIngress, Lan],
            sessions: DASHBOARD_SESSION_LIMITS,
            ingress_origin: Some(INGRESS_ORIGIN.to_owned()),
            lan: None,
        };
        Page { bundle, mount }
    }

    async fn send(&self, listener: DashboardListener, method: &str, url: &str, headers: &[(&str, &str)]) -> Reply {
        let head = request(method, url, headers);
        let path = head.path().to_owned();
        let request = StaticRequest {
            mount: &self.mount,
            listener,
            request: &head,
            path: &path,
            files: false,
        };
        let reply = Reply::read(guard_static(request).unwrap_or_else(|| serve_static(request))).await;
        for (name, value) in DASHBOARD_HEADERS {
            if name != "cache-control" {
                assert_eq!(reply.header(name), Some(value), "{url}: {name}");
            }
        }
        assert!(reply.header("cache-control").is_some());
        assert!(
            !reply
                .headers
                .keys()
                .any(|name| name.as_str().starts_with("access-control-"))
        );
        reply
    }

    async fn get(&self, url: &str, headers: &[(&str, &str)]) -> Reply {
        self.send(Main, "GET", url, &[&[HOST], headers].concat()).await
    }

    fn asked(&self) -> Vec<String> {
        self.bundle.asked.take()
    }
}

#[test]
fn classifies_a_path_by_its_text_alone() {
    let file = |file: &str, immutable| StaticTarget::File {
        file: file.to_owned(),
        immutable,
    };
    for (path, target) in [
        ("/dashboard", StaticTarget::Redirect),
        ("/dashboard/", StaticTarget::Shell),
        ("/dashboard/index.html", StaticTarget::Shell),
        ("/dashboard/runs", StaticTarget::Shell),
        ("/dashboard/runs/", StaticTarget::Shell),
        ("/dashboard/runs/run_01ABC", StaticTarget::Shell),
        (ASSET, file("assets/index-AbCdEf12.js", true)),
        ("/dashboard/robots.txt", file("robots.txt", false)),
    ] {
        assert_eq!(static_target(path), target, "{path}");
    }
    for path in [
        "/dashboard/../etc/passwd",
        "/dashboard/assets/../index.html",
        "/dashboard/./index.html",
        "/dashboard//index.html",
        "/dashboard//",
        "/dashboard/assets//x.js",
        "/dashboard/%2e%2e/etc/passwd",
        "/dashboard/assets/%2e%2e%2findex.html",
        "/dashboard/assets/index-AbCdEf12.js%00",
        "/dashboard/%69ndex.html",
        "/dashboard/..%2f..%2fetc%2fpasswd",
        "/dashboard/assets\\..\\index.html",
        "/dashboard/assets/",
        "/dashboard/assets",
        "/dashboard/robots.txt/",
        "/dashboard/a b",
        "/dashboard/ünïcode",
        "/dashboardx",
    ] {
        assert_eq!(static_target(path), StaticTarget::NotFound, "{path}");
    }
}

#[test]
fn leaves_the_api_to_the_data_routes() {
    for path in ["/dashboard/api", "/dashboard/api/", "/dashboard/api/session"] {
        assert!(is_api_path(path), "{path}");
    }
    for path in ["/dashboard/", "/dashboard/apix", "/dashboard/runs/api"] {
        assert!(!is_api_path(path), "{path}");
    }
}

#[test]
fn answers_the_shell_with_no_store_on_every_navigation_path() {
    local(async {
        let page = Page::of(FILES);
        for path in [
            "/dashboard/",
            "/dashboard/index.html",
            "/dashboard/runs/run_01ABC",
            "/dashboard/?tab=runs",
        ] {
            let reply = page.get(path, &[]).await;
            assert_eq!((reply.status, reply.body.as_str()), (200, SHELL), "{path}");
            assert_eq!(reply.header("content-type"), Some("text/html; charset=utf-8"));
            assert_eq!(reply.header("cache-control"), Some("no-store"));
            assert_eq!(reply.header("content-security-policy"), Some(DASHBOARD_CSP));
            assert_eq!(reply.header("etag"), None);
        }
    });
}

#[test]
fn answers_a_hashed_asset_as_immutable_with_its_hash_as_the_etag() {
    local(async {
        let page = Page::of(FILES);
        let reply = page.get(ASSET, &[]).await;
        assert_eq!((reply.status, reply.body.as_str()), (200, SCRIPT));
        assert_eq!(reply.header("content-type"), Some("text/javascript; charset=utf-8"));
        assert_eq!(
            reply.header("cache-control"),
            Some("public, max-age=31536000, immutable")
        );
        let hash = orrery_sys::crypto::sha256_hex(SCRIPT);
        assert_eq!(reply.header("etag"), Some(format!("\"{hash}\"").as_str()));
        let other = page.get("/dashboard/robots.txt", &[]).await;
        assert_eq!((other.status, other.header("cache-control")), (200, Some("no-cache")));
    });
}

#[test]
fn answers_head_without_a_body_and_redirects_to_the_directory() {
    local(async {
        let page = Page::of(FILES);
        let head = page.send(Main, "HEAD", "/dashboard/", &[HOST]).await;
        let length = SHELL.len().to_string();
        assert_eq!((head.status, head.body.as_str()), (200, ""));
        assert_eq!(head.header("content-length"), Some(length.as_str()));
        let redirect = page.get("/dashboard", &[]).await;
        assert_eq!(
            (redirect.status, redirect.header("location")),
            (308, Some("/dashboard/"))
        );
    });
}

#[test]
fn answers_404_for_what_the_bundle_does_not_hold_and_asks_it_for_no_odd_path() {
    local(async {
        let page = Page::of(FILES);
        for path in ["/dashboard/assets/missing-00000000.js", "/dashboard/favicon.ico"] {
            let reply = page.get(path, &[]).await;
            assert_eq!((reply.status, reply.header("cache-control")), (404, Some("no-store")));
        }
        for path in [
            "/dashboard/../package.json",
            "/dashboard/assets/../../../../etc/passwd",
            "/dashboard/%2e%2e/%2e%2e/etc/passwd",
            "/dashboard/assets/..%2f..%2findex.html",
            "/dashboard/%2Fetc%2Fpasswd",
            "/dashboard/assets/index-AbCdEf12.js%00.html",
            "/dashboard/%69ndex.html",
            "/dashboard/assets\\..\\..\\package.json",
            "/dashboard//etc/passwd",
        ] {
            page.asked();
            assert_eq!(page.get(path, &[]).await.status, 404, "{path}");
            // Only the shell is looked up (to tell a missing bundle from a missing file); never
            // the path.
            assert_eq!(page.asked(), ["index.html"], "{path}");
        }
    });
}

#[test]
fn answers_503_on_every_path_when_the_build_carries_no_web_bundle() {
    local(async {
        let page = Page::of(&[]);
        for path in ["/dashboard/", "/dashboard/runs", ASSET] {
            let reply = page.get(path, &[]).await;
            assert_eq!(reply.status, 503, "{path}");
            assert!(reply.body.contains("web bundle is not part of this build"));
        }
    });
}

#[test]
fn answers_only_get_and_head() {
    local(async {
        let page = Page::of(FILES);
        for method in ["POST", "PUT", "DELETE", "OPTIONS"] {
            let reply = page.send(Main, method, "/dashboard/", &[HOST]).await;
            assert_eq!(
                (reply.status, reply.header("allow")),
                (405, Some("GET, HEAD")),
                "{method}"
            );
        }
    });
}

#[test]
fn refuses_an_origin_that_is_not_the_listeners_own_and_allows_its_own() {
    local(async {
        let page = Page::of(FILES);
        for origin in [
            "https://elsewhere.example",
            "null",
            "https://127.0.0.1:6722",
            INGRESS_ORIGIN,
            "https://localhost",
            "http://localhost:6723",
        ] {
            for path in ["/dashboard/", ASSET] {
                assert_eq!(page.get(path, &[("origin", origin)]).await.status, 403, "{origin}");
            }
        }
        assert!(page.asked().is_empty());
        let own = page.get(ASSET, &[("origin", "http://127.0.0.1:6722")]).await;
        assert_eq!(own.status, 200);
        let lan = [("host", "Orrery.lan:6723"), ("origin", "https://orrery.lan:6723")];
        assert_eq!(page.send(Lan, "GET", ASSET, &lan).await.status, 200);
    });
}

#[test]
fn refuses_a_subresource_another_site_asks_for_but_lets_another_site_link_to_the_page() {
    local(async {
        let page = Page::of(FILES);
        let from = async |site, mode, dest, path| {
            let headers = [
                ("sec-fetch-site", site),
                ("sec-fetch-mode", mode),
                ("sec-fetch-dest", dest),
            ];
            page.get(path, &headers).await.status
        };
        assert_eq!(from("same-origin", "cors", "script", ASSET).await, 200);
        assert_eq!(from("none", "navigate", "document", "/dashboard/").await, 200);
        assert_eq!(from("cross-site", "navigate", "document", "/dashboard/").await, 200);
        for site in ["cross-site", "same-site"] {
            assert_eq!(from(site, "no-cors", "script", ASSET).await, 403);
            assert_eq!(from(site, "navigate", "document", ASSET).await, 403);
            assert_eq!(from(site, "navigate", "iframe", "/dashboard/").await, 403);
            assert_eq!(from(site, "cors", "empty", "/dashboard/").await, 403);
        }
    });
}

#[test]
fn on_the_ingress_serves_the_page_on_the_configured_origin_only() {
    local(async {
        let page = Page::of(FILES);
        let get = async |path, headers: &[(&str, &str)]| page.send(TailnetIngress, "GET", path, headers).await;
        let navigate = [
            ("sec-fetch-site", "none"),
            ("sec-fetch-mode", "navigate"),
            ("sec-fetch-dest", "document"),
        ];
        let shell = get("/dashboard/", &[&PROXIED[..], &navigate].concat()).await;
        assert_eq!((shell.status, shell.body.as_str()), (200, SHELL));
        let own = [("origin", INGRESS_ORIGIN), ("sec-fetch-site", "same-origin")];
        let script = get(ASSET, &[&PROXIED[..], &own].concat()).await;
        assert_eq!((script.status, script.body.as_str()), (200, SCRIPT));
        // The forwarded name is compared without regard to case, as `Host` is.
        let upper = [
            ("host", "localhost"),
            ("x-forwarded-host", "ORRERY.Tailnet-Example.ts.net"),
        ];
        assert_eq!(get("/dashboard/", &upper).await.status, 200);
        page.asked();
        for origin in [
            "https://localhost",
            "http://localhost",
            "http://orrery.tailnet-example.ts.net",
            "https://orrery.tailnet-example.ts.net:8443",
            "https://other.tailnet-example.ts.net",
            "https://elsewhere.example",
            "null",
        ] {
            for path in ["/dashboard/", ASSET] {
                let headers = [&PROXIED[..], &[("origin", origin)]].concat();
                assert_eq!(get(path, &headers).await.status, 403, "{origin}");
            }
        }
        // A forwarded name that is not the configured one is refused whatever the Origin.
        for host in [
            None,
            Some("localhost"),
            Some("other.tailnet-example.ts.net"),
            Some("orrery.tailnet-example.ts.net.evil.example"),
        ] {
            let mut headers = vec![("host", "localhost")];
            headers.extend(host.map(|host| ("x-forwarded-host", host)));
            assert_eq!(get(ASSET, &headers).await.status, 403, "{host:?}");
            headers.push(("origin", INGRESS_ORIGIN));
            assert_eq!(get(ASSET, &headers).await.status, 403, "{host:?}");
        }
        assert!(page.asked().is_empty());
    });
}
