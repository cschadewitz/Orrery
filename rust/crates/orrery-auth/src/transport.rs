//! Authentication at the transport: who is on the other end of this HTTP request or socket
//! upgrade, decided before any body is read, any method is looked up or any notification is
//! sent.
//!
//! Two modes, both explicit - a daemon given neither does not start (`start_daemon`):
//!
//! - `token`: every `/rpc` request and every `/socket` upgrade carries a bearer credential
//!   (credentials.rs). In an `Authorization: Bearer` header, or - because a browser-style
//!   WebSocket client cannot set headers - as a `orrery.bearer.<token>` subprotocol beside
//!   `orrery.v1`. The daemon selects `orrery.v1` and never echoes the bearer protocol back.
//! - `loopback-unauthenticated`: the pre-authentication daemon, kept for supervisors that have
//!   not migrated. Refused unless the daemon is bound to loopback, and every request is still
//!   held to the loopback, Host and Origin rules below. It speaks for `local_principal()`.
//!
//! Whatever the mode:
//!
//! - **Credentials never travel in a URL.** A query string naming one is refused as
//!   `AUTH_INVALID`, and a URL is never logged.
//! - **Browsers are not local clients.** A request carrying an `Origin` not in `allowed_origins`
//!   is refused, and on a loopback bind the `Host` must be a loopback name - which is what
//!   stops a web page from reaching the daemon by DNS rebinding.
//! - **Remote means a TLS-terminating proxy.** A non-loopback bind is refused at startup unless
//!   `trusted_proxies` names the proxy in front of it; once it does, a request from any other
//!   peer is refused (no direct-backend bypass) and a proxied request must say it arrived over
//!   https. Forwarded headers are believed only from a trusted proxy and are only ever used for
//!   the audit log's client address and that https check - never for identity.
//! - **Tailnet ingress is a separate listener** (#1644, orrery-server's tailnet_ingress). A gate
//!   built with an ingress profile serves only the Unix socket that `tailscale serve` proxies to. It
//!   requires token mode, `X-Forwarded-Proto: https`, refuses Funnel requests, can require an
//!   app capability that serve forwards, and never applies the loopback `Host` rule (serve sends
//!   `Host: localhost` to a Unix backend). The bearer credential remains the only identity.
//! - **The proxy socket is the same listener** (#1863), opened for a TLS-terminating sidecar
//!   when the daemon runs in a container (a Tailscale or Caddy container sharing the socket's
//!   directory). The same rules apply, without the app capability gate: a proxy other than
//!   `tailscale serve` does not strip a client's copy of that header.
//! - **The dashboard's local network listener is a separate listener too** (#2015,
//!   orrery-dashboard's lan). A gate built with a LAN profile admits only to `admit_transport`, for
//!   the dashboard's routes: `admit` (`/rpc`, `/socket`) and `admit_loopback_peer` refuse everything
//!   on it. The peer's own socket address must be in the listener's ranges, the `Host` must be one
//!   the listener answers to, and any header a relay adds (`X-Forwarded-*`, `Forwarded`, `Via`,
//!   `X-Real-IP`, `CF-Connecting-IP`, `True-Client-IP`, `Tailscale-*`) refuses the request, so a
//!   port-forward or a proxy in front of it fails closed.
//! - **A route that identifies its caller itself still passes the listener's rules.** The
//!   dashboard's routes (#2003) take a session cookie, not a bearer credential, so they cannot
//!   use `admit`. `admit_transport` holds them to everything above that is not the credential, and
//!   refuses a request that an undeclared proxy forwarded. The workspace proof (#2011,
//!   link_proof.rs) passes it too, after `admit_loopback_peer`: that request carries no credential
//!   by design, and its answer decides no caller.

use std::collections::HashSet;
use std::fmt;
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{Json, OrreryError, Result, Subscription};
use url::Url;

use crate::audit::{AuditSink, AuditTransport};
use crate::credentials::{CredentialCheck, CredentialStore};
use crate::errors::{AuthFailureCode, auth_error};
use crate::guard::{Authorizer, RequestMeta};
use crate::ownership::OwnershipStore;
use crate::principal::{Principal, local_principal};
use crate::resources::ResourceResolver;
use orrery_protocol::ProtocolError;

/// The subprotocol a socket client offers, and the daemon selects.
pub const SOCKET_PROTOCOL: &str = "orrery.v1";
/// The prefix of the subprotocol that carries a bearer token on a socket upgrade.
pub const SOCKET_BEARER_PREFIX: &str = "orrery.bearer.";
/// The two as clients from before the rename to Orrery offer them: selected and read until the next protocol major.
/// A client that offers both names for one token is reading either kind of daemon, not two tokens.
pub const LEGACY_SOCKET_PROTOCOL: &str = "orca.v1"; // rename-keep: pre-rename subprotocol
pub const LEGACY_SOCKET_BEARER_PREFIX: &str = "orca.bearer."; // rename-keep: pre-rename subprotocol

/// The headers of one request, and the socket it came on, as Node's `IncomingMessage` gives them.
#[derive(Clone, Debug, Default)]
pub struct IncomingRequest {
    pub method: String,
    /// The request target, `/rpc?x=1`.
    pub url: String,
    headers: IndexMap<String, String>,
    /// `socket.remoteAddress`; none on a Unix socket.
    pub remote_address: Option<String>,
}

/// Headers of which Node keeps only the first.
const SINGLE_HEADERS: &[&str] = &[
    "age",
    "authorization",
    "content-length",
    "content-type",
    "etag",
    "expires",
    "from",
    "host",
    "if-modified-since",
    "if-unmodified-since",
    "last-modified",
    "location",
    "max-forwards",
    "proxy-authorization",
    "referer",
    "retry-after",
    "server",
    "user-agent",
];

impl IncomingRequest {
    /// `headers` in the order they arrived, repeats included: they are joined as Node joins them.
    pub fn new<N: AsRef<str>, V: Into<String>>(
        method: impl Into<String>,
        url: impl Into<String>,
        headers: impl IntoIterator<Item = (N, V)>,
        remote_address: Option<String>,
    ) -> Self {
        let mut joined = IndexMap::<String, String>::new();
        for (name, value) in headers {
            let name = name.as_ref().to_ascii_lowercase();
            let value = value.into();
            match joined.get_mut(&name) {
                None => {
                    joined.insert(name, value);
                }
                Some(_) if SINGLE_HEADERS.contains(&name.as_str()) => {}
                Some(held) => {
                    held.push_str(if name == "cookie" { "; " } else { ", " });
                    held.push_str(&value);
                }
            }
        }
        IncomingRequest {
            method: method.into(),
            url: url.into(),
            headers: joined,
            remote_address,
        }
    }

    /// A header by its lower-case name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    pub fn header_names(&self) -> impl Iterator<Item = &str> {
        self.headers.keys().map(String::as_str)
    }

    /// The request target up to its query.
    pub fn path(&self) -> &str {
        self.url.split('?').next().unwrap_or_default()
    }
}

/// The engine feed, for attributing a started run at `run.created`. It gives each event of every run.
pub trait AdmissionSource {
    fn subscribe(&self, listener: Box<dyn Fn(&Json)>) -> Subscription;
}

#[derive(Clone)]
pub struct TokenAuthOptions {
    /// Browser origins allowed to call the daemon. Empty (the default): no browser may.
    pub allowed_origins: Vec<String>,
    pub audit: Option<Rc<dyn AuditSink>>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub resolver: Rc<dyn ResourceResolver>,
    /// Where `runs.start` hears `run.created`; defaults to the daemon's engine feed.
    pub admissions: Option<Rc<dyn AdmissionSource>>,
    /// Peer addresses of TLS-terminating reverse proxies. Required for a non-loopback bind.
    pub trusted_proxies: Vec<String>,
    /// How often an idle socket re-checks its credential. Default 5000 ms.
    pub revalidate_ms: Option<u64>,
}

impl TokenAuthOptions {
    pub fn new(
        credentials: Rc<CredentialStore>,
        ownership: OwnershipStore,
        resolver: Rc<dyn ResourceResolver>,
    ) -> Self {
        TokenAuthOptions {
            allowed_origins: Vec::new(),
            audit: None,
            credentials,
            ownership,
            resolver,
            admissions: None,
            trusted_proxies: Vec::new(),
            revalidate_ms: None,
        }
    }
}

#[derive(Clone, Default)]
pub struct LoopbackAuthOptions {
    /// Browser origins allowed to call the daemon. Empty (the default): no browser may.
    pub allowed_origins: Vec<String>,
    pub audit: Option<Rc<dyn AuditSink>>,
}

#[derive(Clone)]
pub enum DaemonAuthOptions {
    Token(TokenAuthOptions),
    LoopbackUnauthenticated(LoopbackAuthOptions),
}

impl DaemonAuthOptions {
    pub fn allowed_origins(&self) -> &[String] {
        match self {
            DaemonAuthOptions::Token(auth) => &auth.allowed_origins,
            DaemonAuthOptions::LoopbackUnauthenticated(auth) => &auth.allowed_origins,
        }
    }

    pub fn audit(&self) -> Option<&Rc<dyn AuditSink>> {
        match self {
            DaemonAuthOptions::Token(auth) => auth.audit.as_ref(),
            DaemonAuthOptions::LoopbackUnauthenticated(auth) => auth.audit.as_ref(),
        }
    }

    pub fn token(&self) -> Option<&TokenAuthOptions> {
        match self {
            DaemonAuthOptions::Token(auth) => Some(auth),
            DaemonAuthOptions::LoopbackUnauthenticated(_) => None,
        }
    }
}

/// The extra rules of the tailnet ingress listener (#1644), and of the proxy socket that
/// generalizes it (#1863). Absent: the ordinary TCP listener.
#[derive(Clone, Debug, Default)]
pub struct TailnetIngressProfile {
    /// What the listener is called in a refusal: "tailnet ingress" (the default) or "proxy socket".
    pub label: Option<String>,
    /// When set, a request must carry this capability in `Tailscale-App-Capabilities`, which
    /// `tailscale serve --accept-app-caps <name>` writes from the tailnet policy and strips from
    /// client input. An extra gate on which tailnet devices may try; never an identity.
    pub app_capability: Option<String>,
}

impl TailnetIngressProfile {
    pub fn label(&self) -> &str {
        self.label.as_deref().unwrap_or("tailnet ingress")
    }
}

/// The rules of the dashboard's local network listener (#2015). Absent: not that listener.
pub trait LanListenerProfile {
    /// Whether the socket's peer address is in the listener's ranges.
    fn peer_allowed(&self, address: Option<&str>) -> bool;
    /// Whether the listener answers to this `Host` value, given lower-case, with its port.
    fn answers_to(&self, host: &str) -> bool;
}

/// `DaemonSecurityError`: a deployment refused before anything is opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonSecurityError(pub String);

impl fmt::Display for DaemonSecurityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DaemonSecurityError {}

pub fn security_error(message: impl Into<String>) -> OrreryError {
    OrreryError::foreign(DaemonSecurityError(message.into()))
}

fn without_mapped_prefix(address: &str) -> &str {
    match address.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("::ffff:") => address.get(7..).unwrap_or_default(),
        _ => address,
    }
}

/// `/^d+\.d+\.d+\.d+$/`, each number `length` digits at most.
fn dotted(text: &str, length: usize) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    let number = |part: &&str| (1..=length).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
    parts.len() == 4 && parts.iter().all(number)
}

pub fn is_loopback_address(address: Option<&str>) -> bool {
    let Some(address) = address else { return false };
    let address = address.strip_prefix('[').unwrap_or(address);
    let address = without_mapped_prefix(address.strip_suffix(']').unwrap_or(address));
    address == "::1" || address == "localhost" || (address.starts_with("127.") && dotted(address, 3))
}

fn normalize_peer(address: Option<&str>) -> Option<String> {
    let address = address?;
    let plain = without_mapped_prefix(address);
    Some(if dotted(plain, usize::MAX) { plain } else { address }.to_owned())
}

/// Node's `net.isIP(text) !== 0`.
fn is_ip(text: &str) -> bool {
    if text.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    let (address, zone) = text
        .split_once('%')
        .map_or((text, None), |(address, zone)| (address, Some(zone)));
    let named = |zone: &str| {
        !zone.is_empty()
            && zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':'))
    };
    address.parse::<std::net::Ipv6Addr>().is_ok() && zone.is_none_or(named)
}

/// Refuse a deployment that would be unsafe before the port is ever opened. Called by
/// `start_daemon`; public so a supervisor can check a configuration without starting one.
pub fn validate_deployment<'a>(auth: Option<&'a DaemonAuthOptions>, host: &str) -> Result<&'a DaemonAuthOptions> {
    let Some(auth) = auth else {
        return Err(security_error(
            "no authentication policy: start the daemon with token authentication, or with the explicit loopback-unauthenticated compatibility mode on a loopback address",
        ));
    };
    for origin in auth.allowed_origins() {
        let parsed = Url::parse(origin).ok().map(|url| url.origin().ascii_serialization());
        if parsed.as_ref() != Some(origin) {
            return Err(security_error(format!("allowed origin '{origin}' is not an origin")));
        }
    }
    let loopback = is_loopback_address(Some(host));
    let auth_token = match auth {
        DaemonAuthOptions::LoopbackUnauthenticated(_) if loopback => return Ok(auth),
        DaemonAuthOptions::LoopbackUnauthenticated(_) => {
            return Err(security_error(format!(
                "the unauthenticated compatibility mode is loopback-only, and '{host}' is not a loopback address"
            )));
        }
        DaemonAuthOptions::Token(token) => token,
    };
    for proxy in &auth_token.trusted_proxies {
        if !is_ip(proxy) {
            return Err(security_error(format!("trusted proxy '{proxy}' is not an IP address")));
        }
    }
    if !loopback && auth_token.trusted_proxies.is_empty() {
        return Err(security_error(format!(
            "'{host}' is not a loopback address: a remote daemon must sit behind a TLS-terminating proxy named in trustedProxies"
        )));
    }
    Ok(auth)
}

/// Refuse an ingress listener the policy cannot carry, before its socket is opened.
pub fn validate_ingress(auth: &DaemonAuthOptions, profile: &TailnetIngressProfile) -> Result<()> {
    if auth.token().is_none() {
        return Err(security_error(format!(
            "the {} listener needs token authentication",
            profile.label()
        )));
    }
    // Tailscale's app capability names are `<domain>/<path>`; the domain is the owner's.
    let named = orrery_js::regexp!(
        r"^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+\/[A-Za-z0-9._~/-]+$"
    );
    match &profile.app_capability {
        Some(capability) if !named.test(capability) => Err(security_error(format!(
            "app capability '{capability}' is not a '<domain>/<name>' capability name"
        ))),
        _ => Ok(()),
    }
}

/// A request that may go on: who it speaks for.
#[derive(Clone, Debug)]
pub struct Admitted {
    pub principal: Principal,
    pub credential_id: Option<String>,
    pub meta: RequestMeta,
}

/// A request refused at the transport, already audited.
#[derive(Clone, Debug)]
pub struct Refused {
    pub status: u16,
    pub code: AuthFailureCode,
    pub meta: Box<RequestMeta>,
}

impl Refused {
    pub fn error(&self) -> ProtocolError {
        auth_error(self.code)
    }
}

/// Why a rule refused, before it is audited.
struct Refusal {
    status: u16,
    code: AuthFailureCode,
    reason: &'static str,
    credential_id: Option<String>,
}

type Rule<T = ()> = std::result::Result<T, Refusal>;

fn forbid<T>(reason: &'static str) -> Rule<T> {
    Err(Refusal {
        status: 403,
        code: AuthFailureCode::Forbidden,
        reason,
        credential_id: None,
    })
}

const URL_CREDENTIAL_KEYS: &[&str] = &[
    "token",
    "access_token",
    "auth",
    "authorization",
    "bearer",
    "credential",
    "key",
];

/// Whether any relay or client-address header is on the request (`forwarded`, `via`,
/// `x-forwarded-*`, `x-real-ip`, `tailscale-*` and the CDN ones): for a route that is for this
/// machine's own processes only, such as `/session-rpc` (#1855), which nothing should relay to.
pub fn carries_relay_headers(request: &IncomingRequest) -> bool {
    relayed(request, true)
}

/// Whether the request carries a header a proxy adds to what it relays, `tailscale serve` and Funnel
/// included. A client can send them too, so they are only ever a reason to refuse. With `wide`, also
/// the client-address headers CDNs and other relays add. The local network listener refuses all of
/// them: nothing should relay a request to it.
fn relayed(request: &IncomingRequest, wide: bool) -> bool {
    request.header_names().any(|name| {
        matches!(name, "forwarded" | "via" | "x-real-ip")
            || name.starts_with("x-forwarded-")
            || name.starts_with("tailscale-")
            || (wide && matches!(name, "cf-connecting-ip" | "true-client-ip" | "x-client-ip"))
    })
}

/// The last value of a header each proxy on the way adds one to.
fn last_value<'a>(request: &'a IncomingRequest, name: &str) -> &'a str {
    orrery_js::string::trim(
        request
            .header(name)
            .unwrap_or_default()
            .rsplit(',')
            .next()
            .unwrap_or_default(),
    )
}

pub struct TransportGate {
    auth: DaemonAuthOptions,
    authorizer: Rc<Authorizer>,
    ingress: Option<TailnetIngressProfile>,
    lan: Option<Rc<dyn LanListenerProfile>>,
    trusted: HashSet<String>,
    origins: HashSet<String>,
    loopback_bind: bool,
}

impl TransportGate {
    /// The gate of the ordinary TCP listener.
    pub fn new(auth: DaemonAuthOptions, host: &str, authorizer: Rc<Authorizer>) -> Result<Self> {
        Self::with(auth, host, authorizer, None, None)
    }

    /// The gate of the tailnet ingress or proxy socket, or of the dashboard's local network listener.
    pub fn with(
        auth: DaemonAuthOptions,
        host: &str,
        authorizer: Rc<Authorizer>,
        ingress: Option<TailnetIngressProfile>,
        lan: Option<Rc<dyn LanListenerProfile>>,
    ) -> Result<Self> {
        validate_deployment(Some(&auth), host)?;
        if let Some(ingress) = &ingress {
            validate_ingress(&auth, ingress)?;
        }
        if ingress.is_some() && lan.is_some() {
            return Err(security_error(
                "a listener is the tailnet ingress or the local network one, not both",
            ));
        }
        if lan.is_some() && auth.token().is_none() {
            return Err(security_error(
                "the dashboard's local network listener needs token authentication",
            ));
        }
        Ok(TransportGate {
            trusted: auth
                .token()
                .map(|token| token.trusted_proxies.iter().cloned().collect())
                .unwrap_or_default(),
            origins: auth.allowed_origins().iter().cloned().collect(),
            loopback_bind: is_loopback_address(Some(host)),
            auth,
            authorizer,
            ingress,
            lan,
        })
    }

    pub fn revalidate_ms(&self) -> u64 {
        self.auth.token().and_then(|token| token.revalidate_ms).unwrap_or(5000)
    }

    /// Decide who this request is, or why it is refused. Reads headers only - never the body.
    pub fn admit(
        &self,
        request: &IncomingRequest,
        transport: AuditTransport,
    ) -> std::result::Result<Admitted, Refused> {
        let mut meta = RequestMeta::of(transport);
        let admitted = if self.lan.is_some() {
            // The local network listener carries the dashboard's routes only: no bearer route at all.
            meta.remote = normalize_peer(request.remote_address.as_deref());
            forbid("lan-dashboard-only")
        } else {
            self.admit_listener(request, &mut meta)
                .and_then(|_| self.admit_caller(request, transport))
        };
        match admitted {
            Ok(principal) => Ok(Admitted {
                credential_id: principal.credential_id.clone(),
                principal,
                meta,
            }),
            Err(refusal) => Err(self.refuse(refusal, meta)),
        }
    }

    /// The listener's rules without the caller's credential, for a route that identifies its
    /// caller itself (the dashboard's session cookie, #2003). Everything `admit` holds a request
    /// to before it reads a credential: the trusted-proxy, peer and loopback `Host` rules on the
    /// TCP listener, the https, Funnel and app capability rules on the tailnet ingress, and no
    /// credential in the URL. Two differences from `admit`:
    ///
    /// - On the TCP listener a request that carries forwarding headers is refused unless a trusted
    ///   proxy sent it. A proxy the policy does not name is relaying it, so the listener cannot be
    ///   shown to be loopback-only for this request. `/rpc` and `/socket` keep their rule as it is.
    /// - `allowed_origins` is not consulted. It admits other origins to `/rpc`; a cookie route is
    ///   same-origin only and owes its own stricter `Origin` check.
    ///
    /// It decides no principal. A route that passes this has still to identify its caller.
    pub fn admit_transport(
        &self,
        request: &IncomingRequest,
        transport: AuditTransport,
    ) -> std::result::Result<RequestMeta, Refused> {
        let mut meta = RequestMeta::of(transport);
        let rules = self.admit_listener(request, &mut meta).and_then(|via_proxy| {
            if self.ingress.is_none() && !via_proxy && relayed(request, false) {
                return forbid("forwarded-by-undeclared-proxy");
            }
            // The dashboard rides the TCP listener only while it is loopback-only with no proxy (#2003),
            // so its socket peer is this machine. Held to that here too (#2016): a peer address that is
            // not loopback means the listener is not what the mount was told, and the request is refused
            // rather than trusted to the bind alone.
            if transport == AuditTransport::Dashboard
                && self.ingress.is_none()
                && self.lan.is_none()
                && !is_loopback_address(meta.remote.as_deref())
            {
                return forbid("dashboard-peer-not-loopback");
            }
            refuse_url_credential(request)
        });
        match rules {
            Ok(()) => Ok(meta),
            Err(refusal) => Err(self.refuse(refusal, meta)),
        }
    }

    /// Whether `address` (a socket peer) is a proxy this listener trusts (`trusted_proxies`): a
    /// request from it started somewhere else, whatever the peer address says. `/session-rpc` (#1855)
    /// refuses such a peer outright, so a loopback address named here is refused for a direct local
    /// shim too: the socket cannot tell the two apart, and the check fails closed.
    pub fn is_trusted_proxy(&self, address: Option<&str>) -> bool {
        normalize_peer(address).is_some_and(|peer| self.trusted.contains(&peer))
    }

    /// The workspace proof's own peer rule (#2011, link_proof.rs), checked before anything else
    /// about that request: the socket's peer must itself be a loopback address, whatever address
    /// the listener is bound to, and must not be a trusted proxy, which relays requests that did not
    /// start on this machine. A hub reaches a member's proof through ssh to its loopback port, so
    /// nothing it needs is refused. Refused here, a request has read no credential store.
    pub fn admit_loopback_peer(
        &self,
        request: &IncomingRequest,
        transport: AuditTransport,
    ) -> std::result::Result<RequestMeta, Refused> {
        let peer = normalize_peer(request.remote_address.as_deref());
        let trusted = peer.as_ref().is_some_and(|peer| self.trusted.contains(peer));
        let loopback = is_loopback_address(peer.as_deref());
        let meta = RequestMeta {
            remote: peer,
            ..RequestMeta::of(transport)
        };
        let rule = if self.ingress.is_some() || self.lan.is_some() || !loopback {
            forbid("link-proof-peer-not-loopback")
        } else if trusted {
            forbid("link-proof-peer-is-proxy")
        } else {
            Ok(())
        };
        match rule {
            Ok(()) => Ok(meta),
            Err(refusal) => Err(self.refuse(refusal, meta)),
        }
    }

    /// A refusal is audited where it is made, against the `meta` the rules filled in as they went.
    fn refuse(&self, refusal: Refusal, meta: RequestMeta) -> Refused {
        let Refusal {
            status,
            code,
            reason,
            credential_id,
        } = refusal;
        self.authorizer
            .deny_authentication(&meta, code.as_str(), reason, credential_id.as_deref());
        Refused {
            status,
            code,
            meta: Box::new(meta),
        }
    }

    /// The rules of the listener a request arrived on: who may reach it at all, and how. Answers
    /// whether a trusted proxy sent it.
    fn admit_listener(&self, request: &IncomingRequest, meta: &mut RequestMeta) -> Rule<bool> {
        if let Some(profile) = &self.ingress {
            return refuse_ingress(request, meta, profile).map(|()| false);
        }
        if let Some(profile) = &self.lan {
            return refuse_lan(request, meta, &**profile).map(|()| false);
        }
        let peer = normalize_peer(request.remote_address.as_deref());
        let via_proxy = peer.as_ref().is_some_and(|peer| self.trusted.contains(peer));
        meta.remote.clone_from(&peer);

        if !self.trusted.is_empty() && !via_proxy {
            return forbid("direct-backend-bypass");
        }
        if via_proxy {
            if last_value(request, "x-forwarded-proto").to_lowercase() != "https" {
                return forbid("proxy-not-https");
            }
            let forwarded_for = last_value(request, "x-forwarded-for");
            if is_ip(forwarded_for) {
                meta.remote = Some(forwarded_for.to_owned());
            }
        } else if self.auth.token().is_none() && !is_loopback_address(peer.as_deref()) {
            return forbid("peer-not-loopback");
        }

        if self.loopback_bind && !via_proxy {
            let Ok(url) = Url::parse(&format!("http://{}", request.header("host").unwrap_or_default())) else {
                return forbid("host-unparseable");
            };
            if !is_loopback_address(url.host_str()) {
                return forbid("host-not-loopback");
            }
        }
        Ok(via_proxy)
    }

    /// The rules every listener shares: Origin, no credential in the URL, and the credential.
    fn admit_caller(&self, request: &IncomingRequest, transport: AuditTransport) -> Rule<Principal> {
        if request
            .header("origin")
            .is_some_and(|origin| !self.origins.contains(origin))
        {
            return forbid("origin-not-allowed");
        }
        refuse_url_credential(request)?;

        let DaemonAuthOptions::Token(auth) = &self.auth else {
            return Ok(local_principal());
        };

        let invalid = |reason, credential_id| Refusal {
            status: 401,
            code: AuthFailureCode::Invalid,
            reason,
            credential_id,
        };
        let presented = match credential_of(request, transport) {
            Presented::Malformed => return Err(invalid("malformed", None)),
            Presented::Nothing => {
                return Err(Refusal {
                    status: 401,
                    code: AuthFailureCode::Required,
                    reason: "missing",
                    credential_id: None,
                });
            }
            Presented::Token(token) => token,
        };
        auth.credentials
            .authenticate(&presented)
            .map_err(|refused| invalid(refused.reason.as_str(), refused.credential_id))
    }

    /// Re-check a connection's credential; the loopback mode has none to lapse.
    pub fn current(&self, credential_id: Option<&str>) -> CredentialCheck {
        match (&self.auth, credential_id) {
            (DaemonAuthOptions::Token(auth), Some(id)) => auth.credentials.current(id),
            _ => Ok(local_principal()),
        }
    }
}

/// The tailnet ingress listener: a Unix socket only `tailscale serve` is configured to reach
/// (the socket and its directory are the daemon user's, mode 0600 / 0700). Serve overwrites
/// `X-Forwarded-*`, strips client-supplied `Tailscale-*` headers and sends `Host: localhost`,
/// so the trusted-proxy and loopback `Host` rules do not apply here; these do.
fn refuse_ingress(request: &IncomingRequest, meta: &mut RequestMeta, profile: &TailnetIngressProfile) -> Rule {
    let forwarded_for = last_value(request, "x-forwarded-for");
    if is_ip(forwarded_for) {
        meta.remote = Some(forwarded_for.to_owned());
    }
    if request.header("tailscale-funnel-request").is_some() {
        return forbid("ingress-funnel");
    }
    if last_value(request, "x-forwarded-proto").to_lowercase() != "https" {
        return forbid("ingress-not-https");
    }
    match &profile.app_capability {
        Some(capability) if !grants_capability(request.header("tailscale-app-capabilities"), capability) => {
            forbid("ingress-app-capability")
        }
        _ => Ok(()),
    }
}

/// The local network listener (#2015): the peer is the socket's own address and nothing a header
/// says, it must be in the listener's ranges, nothing may have relayed the request, and `Host`
/// must be a name the listener answers to (DNS rebinding).
fn refuse_lan(request: &IncomingRequest, meta: &mut RequestMeta, profile: &dyn LanListenerProfile) -> Rule {
    meta.remote = normalize_peer(request.remote_address.as_deref());
    if !profile.peer_allowed(meta.remote.as_deref()) {
        return forbid("lan-peer-not-allowed");
    }
    if relayed(request, true) {
        return forbid("lan-relayed");
    }
    let host = orrery_js::string::trim(request.header("host").unwrap_or_default()).to_lowercase();
    if !profile.answers_to(&host) {
        return forbid("lan-host");
    }
    Ok(())
}

/// Credentials never travel in a URL, whoever the caller turns out to be.
fn refuse_url_credential(request: &IncomingRequest) -> Rule {
    let named = |url: &Url| {
        url.query_pairs()
            .any(|(key, _)| URL_CREDENTIAL_KEYS.contains(&&*key.to_lowercase()))
    };
    let url = Url::parse("http://daemon").and_then(|base| base.join(&request.url));
    // Every path a route answers parses; a target that does not is no route's.
    if url.as_ref().map_or(true, named) {
        return Err(Refusal {
            status: 401,
            code: AuthFailureCode::Invalid,
            reason: "credential-in-url",
            credential_id: None,
        });
    }
    Ok(())
}

enum Presented {
    Nothing,
    Malformed,
    Token(String),
}

fn credential_of(request: &IncomingRequest, transport: AuditTransport) -> Presented {
    let mut found = Vec::new();
    if let Some(authorization) = request.header("authorization") {
        let token = orrery_js::string::trim(authorization).strip_prefix("Bearer ");
        let whole = |token: &&str| !token.is_empty() && !token.contains(|c| c == ',' || orrery_js::string::is_space(c));
        match token.filter(whole) {
            Some(token) => found.push(token),
            None => return Presented::Malformed,
        }
    }
    if transport == AuditTransport::Socket {
        let offered = request.header("sec-websocket-protocol").unwrap_or_default().split(',');
        let offered: IndexSet<&str> = offered
            .map(orrery_js::string::trim)
            .filter_map(|p| {
                p.strip_prefix(SOCKET_BEARER_PREFIX)
                    .or_else(|| p.strip_prefix(LEGACY_SOCKET_BEARER_PREFIX))
            })
            .collect();
        found.extend(offered);
    }
    match found.as_slice() {
        [] => Presented::Nothing,
        [token] => Presented::Token((*token).to_owned()),
        _ => Presented::Malformed,
    }
}

/// Whether serve's `Tailscale-App-Capabilities` value grants `capability`. Serve writes a JSON
/// object of the accepted capabilities the peer holds (RFC 2047-encoded only when it is not
/// ASCII, which a capability name and its JSON grants never need). Anything else is refused.
fn grants_capability(value: Option<&str>, capability: &str) -> bool {
    let Some(value) = value.filter(|value| !value.starts_with("=?")) else {
        return false;
    };
    matches!(orrery_js::json::parse(value), Ok(Json::Object(held)) if held.contains_key(capability))
}
