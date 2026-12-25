//! The daemon dashboard's option seam (#2003, docs/adr/0015-daemon-dashboard.md): what a caller
//! gives `start_daemon` to have a daemon serve its dashboard, and the one place that decides
//! whether anything is mounted.
//!
//! Nothing is mounted unless the experimental `daemon-dashboard` flag is on, the caller passed the
//! option, and the option lists a listener by name. No listener is a default. A listener the
//! option lists is checked here, where the mount is resolved, against what the daemon actually
//! opens: its name proves nothing about who can reach it, so `dashboard_mount` reads the bind
//! address and the proxy policy and refuses the start when a listed listener cannot be shown to
//! be loopback-only or the tailnet ingress.
//!
//! Static files reach the daemon through `AssetSource`, so the daemon takes them from its caller
//! and depends on no UI package. The routes themselves (sessions, the read facade, static files)
//! are not here; see `routes.rs`.

use std::borrow::Cow;
use std::rc::Rc;

use bytes::Bytes;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_core::features::{FeatureContext, feature_enabled_in};
use orrery_js::number::MAX_SAFE_INTEGER;
use serde::{Deserialize, Serialize};
use url::Url;

use super::lan::{DashboardLanMount, DashboardLanOptions, resolve_lan};
use crate::wire::dashboard::DASHBOARD_MAX_SESSIONS;
use crate::wire::transport::{daemon_security_error, is_loopback_address};

/// The experimental flag everything about the dashboard is behind (packages/core/src/features.ts).
pub const DASHBOARD_FLAG: &str = "daemon-dashboard";

/// One static file of the dashboard's web bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashboardAsset {
    pub bytes: Bytes,
    /// The `Content-Type` to serve it with, such as `text/html; charset=utf-8`.
    pub content_type: Cow<'static, str>,
    /// SHA-256 of `bytes` in lower-case hex, computed when the bundle was built.
    pub hash: Cow<'static, str>,
}

/// Where the dashboard's static files come from. The caller supplies it (the program passes the
/// embedded web bundle), so the daemon never reads them from disk and never imports a UI package.
pub trait AssetSource {
    /// The file at `path`, relative to the dashboard's root with no leading slash (`index.html`,
    /// `assets/app.3f9c2d1a.js`), or `None` when the bundle holds none. Synchronous: the bundle
    /// is held in memory.
    fn get(&self, path: &str) -> Option<DashboardAsset>;
}

/// A listener that can carry the dashboard's routes, once the option lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DashboardListener {
    /// The daemon's TCP listener (`host` and `port`), and only while it is loopback-only: bound to
    /// a loopback address with no reverse proxy named in `trusted_proxies`. The name does not say
    /// that, so `dashboard_mount` checks it and refuses the start otherwise.
    Main,
    /// The Unix socket behind `tailscale serve` (`tailnet_ingress`, #1644).
    TailnetIngress,
    /// The local network listener (#2015, `lan.rs`), the dashboard's own TLS listener on one
    /// private address of this machine. It exists only when the option lists it and gives `lan`,
    /// and it carries the dashboard's routes and nothing else.
    Lan,
}

impl DashboardListener {
    pub fn as_str(self) -> &'static str {
        match self {
            DashboardListener::Main => "main",
            DashboardListener::TailnetIngress => "tailnet-ingress",
            DashboardListener::Lan => "lan",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        DASHBOARD_LISTENERS
            .into_iter()
            .find(|listener| listener.as_str() == name)
    }
}

/// Every listener that can carry the dashboard, in a fixed order. None of them is a default.
pub const DASHBOARD_LISTENERS: [DashboardListener; 3] = [
    DashboardListener::Main,
    DashboardListener::TailnetIngress,
    DashboardListener::Lan,
];

/// What the daemon opens, as `dashboard_mount` needs it: the facts that decide who can reach each
/// listener, not the listeners' names.
#[derive(Clone, Debug, Default)]
pub struct DashboardBindings {
    /// The main TCP listener: the address it binds and the reverse proxies its policy trusts.
    pub main: MainBinding,
    /// Whether this daemon opens the tailnet ingress socket.
    pub tailnet_ingress: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MainBinding {
    pub host: String,
    pub trusted_proxies: Vec<String>,
}

/// Limits on browser sessions. Sessions are held in memory, so a restart ends them all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DashboardSessionLimits {
    /// A session unused for this long ends.
    pub idle_ms: i64,
    /// A session ends this long after sign-in however it is used.
    pub absolute_ms: i64,
    /// How many sessions one daemon holds at once.
    pub max_sessions: i64,
    /// How many event streams one session may hold open.
    pub max_streams_per_session: i64,
    /// How long a sign-in or rpc request may take to send its whole body, from when its route
    /// starts reading it (#2016). A slower body gets 408 and its connection closed, so a request
    /// that trickles its body (slowloris) cannot hold a sign-in slot, or a socket, past it.
    pub body_deadline_ms: i64,
}

/// The limits a daemon uses when the caller names none: 12 hours idle, 7 days in all, 10 seconds
/// for a body.
pub const DASHBOARD_SESSION_LIMITS: DashboardSessionLimits = DashboardSessionLimits {
    idle_ms: 12 * 60 * 60 * 1000,
    absolute_ms: 7 * 24 * 60 * 60 * 1000,
    max_sessions: 32,
    max_streams_per_session: 4,
    body_deadline_ms: 10_000,
};

/// `Partial<DashboardSessionLimits>`: a limit left out takes its value from
/// `DASHBOARD_SESSION_LIMITS`.
#[derive(Clone, Copy, Debug, Default)]
pub struct GivenSessionLimits {
    pub idle_ms: Option<i64>,
    pub absolute_ms: Option<i64>,
    pub max_sessions: Option<i64>,
    pub max_streams_per_session: Option<i64>,
    pub body_deadline_ms: Option<i64>,
}

/// `DaemonOptions.dashboard`: serve the dashboard under `/dashboard/`.
#[derive(Clone)]
pub struct DashboardOptions {
    /// The web bundle's files.
    pub assets: Rc<dyn AssetSource>,
    /// Which listeners carry the dashboard's routes. Empty: none, so nothing is served anywhere.
    /// Each listener is an explicit choice of the caller's.
    ///
    /// `main` is refused (the daemon does not start) unless it is loopback-only; see
    /// `DashboardListener`. `tailnet-ingress` listed on a daemon that opens no ingress socket
    /// carries nothing.
    pub listeners: Vec<DashboardListener>,
    /// Session limits.
    pub sessions: GivenSessionLimits,
    /// The tailnet ingress's own origin, `https://<machine>.<tailnet>.ts.net` (with `:<port>` when
    /// serve listens on another port): the tailnet HTTPS name the CLI reads from Tailscale's
    /// `CertDomains` before it prints the serve command (#2006). A browser's `Origin` and serve's
    /// `X-Forwarded-Host` must match it. Required, as an https origin, when `tailnet-ingress` is
    /// listed and open: without it the daemon does not start.
    pub ingress_origin: Option<String>,
    /// The local network listener (#2015): its address, port, names, peer ranges and certificate.
    /// Required when `listeners` lists `lan`, and refused when it does not: the listener opens only
    /// when both say so. The address, ranges, names and certificate are checked before any port
    /// opens (`resolve_lan`); anything they refuse refuses the start.
    pub lan: Option<DashboardLanOptions>,
}

/// A dashboard that is mounted: the option, resolved against the listeners the daemon opens.
pub struct DashboardMount {
    pub assets: Rc<dyn AssetSource>,
    /// The open listeners that carry the routes: listed by the caller and checked. May be empty.
    pub listeners: Vec<DashboardListener>,
    pub sessions: DashboardSessionLimits,
    /// The tailnet ingress's https origin; set whenever `tailnet-ingress` is in `listeners`.
    pub ingress_origin: Option<String>,
    /// The local network listener, checked; set whenever `lan` is in `listeners`.
    pub lan: Option<DashboardLanMount>,
}

impl DashboardMount {
    /// Whether `listener` carries the routes.
    pub fn carries(&self, listener: DashboardListener) -> bool {
        self.listeners.contains(&listener)
    }
}

/// `ingress_origin` checked: an https origin and nothing more (no path, no credentials).
fn https_origin(given: Option<&str>) -> Result<String> {
    given
        .filter(|given| {
            Url::parse(given)
                .is_ok_and(|parsed| parsed.scheme() == "https" && parsed.origin().ascii_serialization() == *given)
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            daemon_security_error(
                "the dashboard on the tailnet ingress needs ingressOrigin: its https origin, the tailnet HTTPS name",
            )
        })
}

fn session_limits(given: GivenSessionLimits) -> Result<DashboardSessionLimits> {
    let limit = |key: &str, given: Option<i64>, default: i64| match given {
        None => Ok(default),
        Some(value) if value > 0 && value <= MAX_SAFE_INTEGER => Ok(value),
        Some(_) => Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("dashboard session limit {key} must be a positive whole number"),
        )),
    };
    let default = DASHBOARD_SESSION_LIMITS;
    let limits = DashboardSessionLimits {
        idle_ms: limit("idleMs", given.idle_ms, default.idle_ms)?,
        absolute_ms: limit("absoluteMs", given.absolute_ms, default.absolute_ms)?,
        max_sessions: limit("maxSessions", given.max_sessions, default.max_sessions)?,
        max_streams_per_session: limit(
            "maxStreamsPerSession",
            given.max_streams_per_session,
            default.max_streams_per_session,
        )?,
        body_deadline_ms: limit("bodyDeadlineMs", given.body_deadline_ms, default.body_deadline_ms)?,
    };
    // The owner lists every session in one answer (#2017), which holds at most this many.
    if limits.max_sessions > DASHBOARD_MAX_SESSIONS {
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("dashboard session limit maxSessions must not exceed {DASHBOARD_MAX_SESSIONS}"),
        ));
    }
    if limits.idle_ms > limits.absolute_ms {
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            "dashboard session limit idleMs must not exceed absoluteMs",
        ));
    }
    Ok(limits)
}

/// Why the main listener may not carry the dashboard, or `None` when it is loopback-only.
/// Fails closed: both facts must hold, and neither is inferred from the other.
fn main_not_loopback_only(main: &MainBinding) -> Option<String> {
    if !is_loopback_address(Some(&main.host)) {
        return Some(format!(
            "it is bound to '{}', which is not a loopback address",
            main.host
        ));
    }
    if !main.trusted_proxies.is_empty() {
        return Some("a reverse proxy is in front of it (trustedProxies)".to_owned());
    }
    None
}

/// The dashboard this daemon mounts, or `None` when it mounts none: the `daemon-dashboard` flag is
/// off, or the caller passed no option. With the flag off the option is not read at all, so a
/// daemon behaves exactly as one that was never given it.
///
/// `bindings` says what this daemon opens. The no-public-listener rule is enforced here, before
/// any listener opens: a listener carries the dashboard only when the option lists it and it is
/// the tailnet ingress or a main listener that is loopback-only. Listing `main` on a daemon bound
/// off loopback, or behind a reverse proxy, is a `DaemonSecurityError`, so the daemon does not
/// start. The local network listener is a separate, explicit opt-in: listed as `lan` and given
/// its settings in `option.lan`, both, or neither (#2015).
pub fn dashboard_mount(
    option: Option<&DashboardOptions>,
    bindings: &DashboardBindings,
    context: &FeatureContext<'_>,
) -> Result<Option<DashboardMount>> {
    let Some(option) = option else { return Ok(None) };
    if !feature_enabled_in(DASHBOARD_FLAG, context) {
        return Ok(None);
    }
    let wanted = |listener| option.listeners.contains(&listener);
    let mut listeners = Vec::new();
    if wanted(DashboardListener::Main) {
        if let Some(exposed) = main_not_loopback_only(&bindings.main) {
            return Err(daemon_security_error(format!(
                "the dashboard cannot be served on the main listener: {exposed}, so it cannot be shown to be loopback-only"
            )));
        }
        listeners.push(DashboardListener::Main);
    }
    let mut ingress_origin = None;
    if wanted(DashboardListener::TailnetIngress) && bindings.tailnet_ingress {
        ingress_origin = Some(https_origin(option.ingress_origin.as_deref())?);
        listeners.push(DashboardListener::TailnetIngress);
    }
    if wanted(DashboardListener::Lan) != option.lan.is_some() {
        return Err(daemon_security_error(
            "the dashboard's local network listener opens only when the listeners name 'lan' and its settings are given, both",
        ));
    }
    let lan = option.lan.as_ref().map(resolve_lan).transpose()?;
    if lan.is_some() {
        listeners.push(DashboardListener::Lan);
    }
    Ok(Some(DashboardMount {
        assets: option.assets.clone(),
        listeners,
        sessions: session_limits(option.sessions)?,
        ingress_origin,
        lan,
    }))
}
