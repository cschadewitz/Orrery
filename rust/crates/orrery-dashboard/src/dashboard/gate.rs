//! The dashboard's own gate (#2006): the checks a dashboard route adds to its listener's
//! `TransportGate`, which has already run (`admit_transport`) by the time any of these do.
//!
//! In order, for every route:
//!
//! 1. **The listener's rules** were the transport gate's: on `main` the loopback `Host`, no
//!    forwarding headers from an undeclared proxy (so `Tailscale-Funnel-Request` too), no
//!    credential in the URL; on the tailnet ingress https, no Funnel, the app capability, no
//!    credential in the URL; on the local network listener (#2015) a peer in its ranges, nothing
//!    relayed, a `Host` it answers to, no credential in the URL. `listener_host` adds the
//!    ingress's `Host` rule, which the transport gate cannot apply because `tailscale serve` sends
//!    `Host: localhost` to a Unix socket backend: the name the browser asked for arrives as
//!    `X-Forwarded-Host`, and it must be the tailnet HTTPS name the dashboard was configured with.
//! 2. **Cross-site protection** (`cross_site`) on every request that is not a static file: an
//!    `Origin` equal to the listener's own origin (required on every non-GET, checked when sent on
//!    a GET, since a browser sends none on a same-origin GET), `Sec-Fetch-Site: same-origin` when
//!    the browser sends it, the custom header `X-Orrery-Dashboard: 1`, and a JSON content type on
//!    every non-GET. A cross-site form can set none of the last two, and a cross-site `fetch` that
//!    sets them is preflighted, which the dashboard never answers with CORS headers.
//! 3. **The session** (routes.rs): the cookie, the session it names, and the credential re-read.
//!
//! No response from the dashboard ever carries an `Access-Control-*` header. The policy headers
//! themselves (CSP and the rest) are `DASHBOARD_HEADERS` in `headers.rs` (#2008).

use orrery_base::json;
use orrery_js::{json as js, string};
use serde::Serialize;
use url::Url;

use super::headers::set_dashboard_headers;
use super::http::{HttpResponse, response, set_header, whole};
use super::options::DashboardListener;
use orrery_auth::errors::{AuthFailureCode, auth_error};
use orrery_auth::transport::IncomingRequest;

/// The custom header every dashboard API request carries, and its one value.
pub const DASHBOARD_HEADER: &str = "x-orrery-dashboard";

/// The session cookie on an https listener: host-only, Secure, never sent cross-site.
pub const SECURE_COOKIE: &str = "__Host-orrery-dash";
/// The session cookie on the plain-HTTP loopback listener: the same, without the `__Host-` prefix
/// and `Secure`, because not every browser stores a Secure cookie from `http://localhost`.
pub const LOOPBACK_COOKIE: &str = "orrery-dash";

/// The pre-session cookie of approve-in-app sign-in (#2018), named apart from the session cookie
/// so neither is ever taken for the other: it names a waiting request, never a session.
pub const SECURE_PENDING_COOKIE: &str = "__Host-orrery-dash-pending";
pub const LOOPBACK_PENDING_COOKIE: &str = "orrery-dash-pending";

/// Whether the listener is served over https, so its cookie can be `Secure` and `__Host-`.
pub fn secure_listener(listener: DashboardListener) -> bool {
    listener != DashboardListener::Main
}

pub fn cookie_name(listener: DashboardListener) -> &'static str {
    if secure_listener(listener) {
        SECURE_COOKIE
    } else {
        LOOPBACK_COOKIE
    }
}

fn set_cookie(listener: DashboardListener, name: &str, value: &str, max_age_seconds: f64) -> String {
    let secure = if secure_listener(listener) { "; Secure" } else { "" };
    let max_age = max_age_seconds.floor().max(0.0) as i64;
    format!("{name}={value}{secure}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}")
}

/// The `Set-Cookie` value for a session on `listener`, living `max_age_seconds`.
pub fn session_cookie(listener: DashboardListener, value: &str, max_age_seconds: f64) -> String {
    set_cookie(listener, cookie_name(listener), value, max_age_seconds)
}

/// The `Set-Cookie` value that clears the session cookie on `listener`.
pub fn cleared_cookie(listener: DashboardListener) -> String {
    session_cookie(listener, "", 0.0)
}

pub fn pending_cookie_name(listener: DashboardListener) -> &'static str {
    if secure_listener(listener) {
        SECURE_PENDING_COOKIE
    } else {
        LOOPBACK_PENDING_COOKIE
    }
}

/// The `Set-Cookie` value for a waiting sign-in request on `listener` (#2018), with the session
/// cookie's attributes.
pub fn pending_cookie(listener: DashboardListener, value: &str, max_age_seconds: f64) -> String {
    set_cookie(listener, pending_cookie_name(listener), value, max_age_seconds)
}

/// The `Set-Cookie` value that clears the pre-session cookie on `listener`.
pub fn cleared_pending_cookie(listener: DashboardListener) -> String {
    pending_cookie(listener, "", 0.0)
}

/// The pre-session cookie's value on `listener`, read under the same rule as the session cookie's.
pub fn pending_cookie_value(request: &IncomingRequest, listener: DashboardListener) -> Option<String> {
    named_cookie(request, pending_cookie_name(listener))
}

/// The session cookie's value on `listener`, or `None`. Only this listener's own cookie name is
/// read. Two cookies of that name (one planted by a sibling host) make the request carry none.
pub fn cookie_value(request: &IncomingRequest, listener: DashboardListener) -> Option<String> {
    named_cookie(request, cookie_name(listener))
}

/// The one cookie called `name`; none when there are two.
fn named_cookie(request: &IncomingRequest, name: &str) -> Option<String> {
    let raw = request.header("cookie")?;
    let mut found = raw
        .split(';')
        .filter_map(|part| part.split_once('='))
        .filter(|(key, _)| string::trim(key) == name)
        .map(|(_, value)| string::trim(value).to_owned());
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// A header holding a host name, as it is compared.
fn host_header(request: &IncomingRequest, name: &str) -> Option<String> {
    request.header(name).map(|value| string::trim(value).to_lowercase())
}

/// The listener's own origin, as a browser on it would send `Origin`.
pub fn listener_origin(
    request: &IncomingRequest,
    listener: DashboardListener,
    ingress_origin: Option<&str>,
) -> Option<String> {
    let host = || host_header(request, "host").filter(|host| !host.is_empty());
    match listener {
        DashboardListener::TailnetIngress => ingress_origin.map(str::to_owned),
        // The local network listener (#2015) is https, and its transport gate has already held
        // `Host` to the bound address or a configured name, with the listener's port.
        DashboardListener::Lan => host().map(|host| format!("https://{host}")),
        // `main` carries the dashboard only on a loopback bind with no proxy, and the transport
        // gate has already held `Host` to a loopback name: the origin is that name over plain HTTP.
        DashboardListener::Main => host().map(|host| format!("http://{host}")),
    }
}

/// A refusal one of these checks made: the reason is for the audit log only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateRefusal {
    /// 401 or 403.
    pub status: u16,
    pub code: AuthFailureCode,
    pub reason: &'static str,
}

pub(super) fn forbid(reason: &'static str) -> GateRefusal {
    GateRefusal {
        status: 403,
        code: AuthFailureCode::Forbidden,
        reason,
    }
}

/// `new URL(origin).host`
fn host_of(origin: &str) -> Option<String> {
    let parsed = Url::parse(origin).ok()?;
    let host = parsed.host_str()?;
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// The listener's `Host` rule that the transport gate leaves to the dashboard: on the tailnet
/// ingress the name the browser used (`X-Forwarded-Host`, which `tailscale serve` writes) must be
/// the configured tailnet HTTPS name. On `main` and on the local network listener (#2015) the
/// transport gate already applied it.
pub fn listener_host(
    request: &IncomingRequest,
    listener: DashboardListener,
    ingress_origin: Option<&str>,
) -> Option<GateRefusal> {
    if listener != DashboardListener::TailnetIngress {
        return None;
    }
    let Some(own) = ingress_origin.and_then(host_of) else {
        return Some(forbid("dashboard-no-ingress-origin"));
    };
    if host_header(request, "x-forwarded-host") != Some(own) {
        return Some(forbid("dashboard-host"));
    }
    None
}

/// Cross-site protection for a data request (rule 2 in the file comment).
pub fn cross_site(
    request: &IncomingRequest,
    listener: DashboardListener,
    ingress_origin: Option<&str>,
) -> Option<GateRefusal> {
    let read = matches!(request.method.as_str(), "GET" | "HEAD");
    let own = listener_origin(request, listener, ingress_origin);
    let refused = match request.header("origin") {
        None => !read,
        Some(origin) => Some(origin) != own.as_deref(),
    };
    if refused {
        return Some(forbid("dashboard-origin"));
    }
    if request
        .header("sec-fetch-site")
        .is_some_and(|site| site != "same-origin")
    {
        return Some(forbid("dashboard-fetch-site"));
    }
    if request.header(DASHBOARD_HEADER) != Some("1") {
        return Some(forbid("dashboard-header"));
    }
    if !read {
        let content_type = request.header("content-type").unwrap_or_default();
        let essence = content_type.split(';').next().unwrap_or_default();
        if string::trim(essence).to_lowercase() != "application/json" {
            return Some(forbid("dashboard-content-type"));
        }
    }
    None
}

/// Answer a dashboard data request with JSON and `DASHBOARD_HEADERS` (`headers.rs`, the same
/// policy headers every response under `/dashboard/` carries, `Cache-Control: no-store`).
pub fn dashboard_json(status: u16, body: &(impl Serialize + ?Sized)) -> HttpResponse {
    let mut answer = response(status, whole(js::stringify(body)));
    set_dashboard_headers(answer.headers_mut());
    set_header(answer.headers_mut(), "content-type", "application/json");
    answer
}

/// Answer a refusal: the protocol's error envelope, the same one `/rpc` sends.
pub fn refusal(status: u16, code: AuthFailureCode) -> HttpResponse {
    dashboard_json(
        status,
        &json!({ "kind": "response", "id": 0, "ok": false, "error": auth_error(code) }),
    )
}
