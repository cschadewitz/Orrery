//! packages/daemon/src/dashboard/static.ts
//!
//! The dashboard's static files (#2008): the web bundle's shell and its content-hashed assets,
//! taken only from the mount's `AssetSource` (the program passes the bundle embedded in it),
//! never from the file system.
//!
//! What a path under `/dashboard/` answers:
//! - `/dashboard` redirects to `/dashboard/`.
//! - `/dashboard/`, `/dashboard/index.html` and any navigation path (segments with no `.` in the
//!   last one, such as `/dashboard/runs/abc`) answer the shell, `Cache-Control: no-store`.
//! - `/dashboard/assets/<file>` answers that file when the bundle holds it, `Cache-Control: public,
//!   max-age=31536000, immutable`; its name carries its content hash, so it never changes.
//! - Any other path that names a file the bundle holds answers it with `no-cache`; anything else,
//!   404.
//! - A path with a percent sign, a backslash, an empty, `.` or `..` segment, or any character
//!   outside `A-Z a-z 0-9 . _ - /` answers 404 before the source is asked: there is no decoding
//!   and no normalising to get wrong.
//! - With no bundle at all (a source build that did not build `packages/dashboard`), every path
//!   answers 503 saying so; the rest of the daemon is unaffected.
//! - `/dashboard/api/` is not this route's: the session and data routes own it (#2006).
//!
//! The route's own guard (routes.rs rule 2): the files hold no data and need no session, so there
//! is no cookie to check, but a browser may fetch them only for this page. It refuses, with 403,
//! a request whose `Origin` is not the listener's own and a subresource request that
//! `Sec-Fetch-Site` marks as coming from another site; a top-level navigation from another site
//! may still open the shell. Only `GET` and `HEAD` are answered; any other method gets 405.
//!
//! The listener's own origin is the one the session routes use (#2006, `listener_origin` in
//! `gate.rs`), never the backend `Host` alone:
//! - On `main`, which `dashboard_mount` lets carry the dashboard only while it is loopback-only
//!   (the transport gate holds `Host` to a loopback name there), it is `http://` and that `Host`.
//! - On the `tailnet-ingress` listener, `tailscale serve` sends the Unix socket backend
//!   `Host: localhost`, so `Host` says nothing about the browser. The origin there is the
//!   configured `ingress_origin`, the tailnet HTTPS name the CLI read from Tailscale's
//!   `CertDomains`, and first the name serve forwards as `X-Forwarded-Host` must be that same name
//!   (`listener_host`), or the request gets 403 before the bundle is asked for anything. The
//!   transport gate has already refused Funnel requests and anything not forwarded as https.

use super::gate::{listener_host, listener_origin};
use super::headers::{DASHBOARD_CSP_WITH_FILES, set_dashboard_headers};
use super::http::{HttpResponse, response, set_header, whole};
use super::options::{DashboardAsset, DashboardListener, DashboardMount};
use orrery_auth::transport::IncomingRequest;

const PREFIX: &str = "/dashboard/";
const API: &str = "/dashboard/api";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Where a path under `/dashboard/` (no query) leads, before the asset source is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StaticTarget {
    Redirect,
    Shell,
    File { file: String, immutable: bool },
    NotFound,
}

/// Whether `path` is the session and data routes' (#2006) rather than this route's.
pub fn is_api_path(path: &str) -> bool {
    path.strip_prefix(API)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `/^[A-Za-z0-9._/-]*$/`
fn safe_path(rest: &str) -> bool {
    rest.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'/' | b'-'))
}

/// Classify `path` by its text alone. Anything unusual is `NotFound`.
pub fn static_target(path: &str) -> StaticTarget {
    if path == "/dashboard" {
        return StaticTarget::Redirect;
    }
    let Some(rest) = path.strip_prefix(PREFIX).filter(|rest| safe_path(rest)) else {
        return StaticTarget::NotFound;
    };
    if matches!(rest, "" | "index.html") {
        return StaticTarget::Shell;
    }
    // One trailing slash is a navigation path's; an empty segment anywhere else is not a path.
    let (trimmed, trailing) = match rest.strip_suffix('/') {
        Some(trimmed) => (trimmed, true),
        None => (rest, false),
    };
    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments.iter().any(|segment| matches!(*segment, "" | "." | "..")) {
        return StaticTarget::NotFound;
    }
    if segments.first() == Some(&"assets") {
        if segments.len() < 2 || trailing {
            return StaticTarget::NotFound;
        }
        return StaticTarget::File {
            file: rest.to_owned(),
            immutable: true,
        };
    }
    if segments.last().is_some_and(|last| last.contains('.')) {
        if trailing {
            return StaticTarget::NotFound;
        }
        return StaticTarget::File {
            file: rest.to_owned(),
            immutable: false,
        };
    }
    StaticTarget::Shell
}

/// One request for a static file: what the route reads of it.
#[derive(Clone, Copy)]
pub struct StaticRequest<'a> {
    pub mount: &'a DashboardMount,
    pub listener: DashboardListener,
    pub request: &'a IncomingRequest,
    /// The request path without its query string.
    pub path: &'a str,
    /// The page can show the files of a run (#2547).
    pub files: bool,
}

impl StaticRequest<'_> {
    /// This listener's own origin, as a browser on the page would send it: on `main` (loopback-only
    /// whenever it carries the dashboard) `http://` and its `Host`; on the tailnet ingress the
    /// configured `ingress_origin`, never the backend `Host`; on the local network listener (#2015)
    /// `https://` and its `Host`, which its transport gate held to the bound address or a configured
    /// name (`listener_origin` in `gate.rs`, the session routes' own rule).
    fn own_origin(&self) -> Option<String> {
        listener_origin(self.request, self.listener, self.mount.ingress_origin.as_deref())
    }

    fn body(&self, bytes: impl Into<bytes::Bytes>) -> super::http::HttpBody {
        if self.request.method == "HEAD" {
            whole(bytes::Bytes::new())
        } else {
            whole(bytes)
        }
    }

    fn plain(&self, status: u16, text: &str) -> HttpResponse {
        let text = format!("{text}\n");
        let length = text.len();
        let mut answer = response(status, self.body(text));
        let headers = answer.headers_mut();
        set_dashboard_headers(headers);
        set_header(headers, "content-type", "text/plain; charset=utf-8");
        set_header(headers, "content-length", &length.to_string());
        answer
    }
}

/// The static route's guard: methods, `Origin` and `Sec-Fetch-Site`. `None` lets the request
/// through; otherwise the refusal to answer it with.
pub fn guard_static(request: StaticRequest<'_>) -> Option<HttpResponse> {
    let head = request.request;
    // On the tailnet ingress, the name the browser asked for must be the configured tailnet HTTPS
    // name before anything else is looked at (`listener_host`; nothing to check on `main`).
    if listener_host(head, request.listener, request.mount.ingress_origin.as_deref()).is_some() {
        return Some(request.plain(403, "Forbidden."));
    }
    if !matches!(head.method.as_str(), "GET" | "HEAD") {
        let mut answer = request.plain(405, "Method not allowed.");
        set_header(answer.headers_mut(), "allow", "GET, HEAD");
        return Some(answer);
    }
    if let Some(origin) = head.header("origin")
        && Some(origin) != request.own_origin().as_deref()
    {
        return Some(request.plain(403, "Forbidden."));
    }
    if head
        .header("sec-fetch-site")
        .is_some_and(|site| !matches!(site, "same-origin" | "none"))
    {
        // Another site may link to the page, but may not load its files or frame it.
        let navigation =
            head.header("sec-fetch-mode") == Some("navigate") && head.header("sec-fetch-dest") == Some("document");
        if !navigation || matches!(static_target(request.path), StaticTarget::File { .. }) {
            return Some(request.plain(403, "Forbidden."));
        }
    }
    None
}

/// Answer a request the gate admitted and `guard_static` let through.
pub fn serve_static(request: StaticRequest<'_>) -> HttpResponse {
    let target = static_target(request.path);
    if target == StaticTarget::Redirect {
        let mut answer = request.plain(308, "See /dashboard/.");
        set_header(answer.headers_mut(), "location", PREFIX);
        return answer;
    }
    let Some(shell) = request.mount.assets.get("index.html") else {
        return request.plain(
            503,
            "The dashboard's web bundle is not part of this build. Build it with `pnpm run build`, which embeds packages/dashboard.",
        );
    };
    let plays_files = request.files && target == StaticTarget::Shell;
    let (asset, cache, etag) = match target {
        StaticTarget::Redirect | StaticTarget::NotFound => return request.plain(404, "Not found."),
        StaticTarget::Shell => (shell, "no-store", false),
        StaticTarget::File { file, immutable } => {
            let Some(asset) = request.mount.assets.get(&file) else {
                return request.plain(404, "Not found.");
            };
            (asset, if immutable { IMMUTABLE } else { "no-cache" }, true)
        }
    };
    let DashboardAsset {
        bytes,
        content_type,
        hash,
    } = asset;
    let length = bytes.len();
    let mut answer = response(200, request.body(bytes));
    let headers = answer.headers_mut();
    set_dashboard_headers(headers);
    set_header(headers, "content-type", &content_type);
    set_header(headers, "content-length", &length.to_string());
    set_header(headers, "cache-control", cache);
    if etag {
        set_header(headers, "etag", &format!("\"{hash}\""));
    }
    if plays_files {
        set_header(headers, "content-security-policy", &DASHBOARD_CSP_WITH_FILES);
    }
    answer
}
