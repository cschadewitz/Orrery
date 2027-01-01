//! The headers on every response under `/dashboard/` (#2008, the design's "Response headers"):
//! the strict Content-Security-Policy and the headers that keep the page out of other origins.
//! The server sets them on a dashboard path before the listener's gate runs, so a refusal, a
//! 404 and a 503 carry them as a page does; a route may only add to them or narrow
//! `Cache-Control` for what it serves.
//!
//! The policy allows script, style, fonts and fetches from the page's own origin only, no inline
//! script or style, no `eval`, no framing, no `<base>`, and forms only back to itself. The web
//! bundle's build (packages/dashboard/scripts/embed.js) refuses output this policy would block.

use std::sync::LazyLock;

use http::header::{HeaderMap, HeaderName, HeaderValue};

/// The dashboard's Content-Security-Policy.
pub const DASHBOARD_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
    img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// The page's policy while it can show the files of a run (#2547): audio and video from its own
/// origin too. Pictures it could always load from there. What a file itself is sent with is
/// `FILE_CSP` (`file_route.rs`).
pub static DASHBOARD_CSP_WITH_FILES: LazyLock<String> = LazyLock::new(|| format!("{DASHBOARD_CSP}; media-src 'self'"));

/// Every response under `/dashboard/` carries these. `Cache-Control: no-store` is the default: a
/// route that serves an immutable, content-hashed file replaces it for that response. No
/// `Access-Control-Allow-*` header is ever among them.
pub const DASHBOARD_HEADERS: [(&str, &str); 7] = [
    ("content-security-policy", DASHBOARD_CSP),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
    ("x-frame-options", "DENY"),
    ("cache-control", "no-store"),
];

/// Put `DASHBOARD_HEADERS` on a response, ahead of whatever answers it.
pub fn set_dashboard_headers(headers: &mut HeaderMap) {
    for (name, value) in DASHBOARD_HEADERS {
        headers.insert(HeaderName::from_static(name), HeaderValue::from_static(value));
    }
}
