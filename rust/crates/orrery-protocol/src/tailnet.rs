//! Port of `packages/protocol/src/tailnet.ts`, as far as the daemon reaches: finding the machine a
//! remote is bound to, and the Tailscale release that may front the ingress listener.
//!
//! Tailscale finds and vouches; Orrery reaches and authorizes. This module only *reads* the Tailscale
//! client the user already signed in to, by its fixed install path (never `PATH`). It never runs `up`,
//! `set`, `serve` or anything that changes the client or the tailnet, holds no auth key, and has no
//! coordination-server, admin-API or OAuth code. The transport stays the app-owned SSH tunnel and
//! every daemon call still needs an Orrery credential: tailnet membership is never authorization.
//!
//! A profile picked from the list is bound to the peer's stable node ID (#1226).
//! [`resolve_tailnet_binding`] finds the address from that ID at connect time, so a renamed or reused
//! MagicDNS name cannot redirect a saved profile, and a vanished node fails closed.
//!
//! All of it sits behind the `tailnet-hosts` flag: with it off, [`read_tailnet`] never starts the
//! Tailscale CLI. The list of machines people pick from (their names, owners, tags and advertised host
//! keys, #1227) is the app's and the command line's, and stays in TypeScript.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::rc::Rc;
use std::time::Duration;

use futures_util::future::LocalBoxFuture;
use orrery_base::{ExecFailure, ExecFile, ExecFileError};
use orrery_core::features::{FeatureContext, feature_choice, feature_enabled, feature_enabled_in};
use orrery_js::regexp::RegExpMatch;
use orrery_js::string::{locale_compare, trim};
use orrery_js::uri::Url;
use orrery_js::{json, regexp};
use orrery_sys::os::PLATFORM;
use serde_json::{Map, Value};

pub use crate::generated::tailnet::*;
use crate::remote_access::{ResolveHost, TAILSCALE_LOGIN_ORIGINS, TailnetBinding, TunnelRefusal, TunnelRefusalCode};

/// Whether the `tailnet-hosts` flag is on here.
pub fn tailnet_enabled() -> bool {
    feature_enabled(TAILNET_FLAG)
}

/// Whether reaching a daemon over the tailnet's HTTPS is on here. It was part of `tailnet-hosts` up to
/// 0.10, so an owner who opted in to that flag keeps it until they turn `tailnet-https` off. Only their
/// own opt-in counts, never whether `tailnet-hosts` is on: once that is stable it is on for everyone,
/// and this must not be.
pub fn tailnet_https_enabled(context: &FeatureContext<'_>) -> bool {
    feature_enabled_in(TAILNET_HTTPS_FLAG, context)
        || (feature_choice(TAILNET_HTTPS_FLAG, context) != Some(false)
            && feature_choice(TAILNET_FLAG, context) == Some(true))
}

/// Where the Tailscale CLI is installed on `platform`, as `process.platform` names it.
pub fn tailscale_cli(platform: &str) -> Option<&'static str> {
    match platform {
        "linux" => Some(TAILSCALE_CLI.linux),
        "win32" => Some(TAILSCALE_CLI.win32),
        _ => None,
    }
}

/// `status --json` on a large tailnet is tens of kilobytes; this bounds a hostile one.
const STATUS_MAX_BYTES: usize = 8 * 1024 * 1024;
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------------------

/// How one run of the CLI ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailscaleRun {
    /// It ran to its own exit, with this code, and printed this.
    Exited { code: i32, stdout: String },
    /// There is no such file.
    Missing,
    /// It never ran for another reason, or was stopped: past its time or its output cap, or by a
    /// signal. Its output is never read.
    Failed,
}

/// Runs the CLI with these arguments.
pub type TailscaleRunner = Rc<dyn Fn(&str, &[&str]) -> LocalBoxFuture<'static, TailscaleRun>>;

/// The product's runner: the fixed-path CLI with a timeout and an output cap.
fn exec_runner(file: &str, args: &[&str]) -> LocalBoxFuture<'static, TailscaleRun> {
    let run = ExecFile::new(file, args.iter().copied())
        .timeout(STATUS_TIMEOUT)
        .max_buffer(STATUS_MAX_BYTES)
        .windows_hide()
        .run();
    Box::pin(async move {
        let error = match run.await {
            Ok(output) => {
                return TailscaleRun::Exited {
                    code: 0,
                    stdout: output.stdout,
                };
            }
            Err(error) => error,
        };
        match error.downcast_ref::<ExecFileError>() {
            Some(ExecFileError {
                failure: ExecFailure::Exited(code),
                output,
                ..
            }) => TailscaleRun::Exited {
                code: *code,
                stdout: output.stdout.clone(),
            },
            Some(ExecFileError {
                failure: ExecFailure::Spawn("ENOENT"),
                ..
            }) => TailscaleRun::Missing,
            _ => TailscaleRun::Failed,
        }
    })
}

/// How to reach the Tailscale client. The default is the one installed here.
#[derive(Clone)]
pub struct TailscaleClient {
    /// The CLI's path; `None` where this platform has none.
    pub cli: Option<String>,
    pub exists: Rc<dyn Fn(&str) -> bool>,
    pub run: TailscaleRunner,
}

impl TailscaleClient {
    /// The client as `platform` installs it.
    pub fn on(platform: &str) -> Self {
        TailscaleClient {
            cli: tailscale_cli(platform).map(str::to_owned),
            exists: Rc::new(|path| orrery_sys::fs::sync::exists(path)),
            run: Rc::new(exec_runner),
        }
    }

    /// The CLI's path, when it is installed.
    fn installed(&self) -> Option<&str> {
        self.cli.as_deref().filter(|cli| (self.exists)(cli))
    }
}

impl Default for TailscaleClient {
    fn default() -> Self {
        TailscaleClient::on(PLATFORM)
    }
}

// ---------------------------------------------------------------------------------------
// Snapshot
// ---------------------------------------------------------------------------------------

/// One other machine on the tailnet: what reaching it needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailnetPeer {
    /// The stable node ID (`ID` in the status JSON): what a profile is bound to.
    pub node_id: String,
    /// The MagicDNS name without the trailing dot, e.g. `build-1.example.ts.net`.
    pub dns_name: String,
    pub online: bool,
    /// Tailscale addresses, IPv4 first.
    pub addresses: Vec<String>,
}

/// The other machines, by MagicDNS name. Hidden peers (`ShareeNode`) are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailnetSnapshot {
    pub peers: Vec<TailnetPeer>,
}

/// Why there is no snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailnetUnavailable {
    /// The `tailnet-hosts` flag is off: the CLI was not started.
    Off,
    /// No Tailscale CLI at the fixed install path, or no path for this platform.
    Absent,
    /// The client is installed but not connected: stopped or starting.
    Stopped,
    SignedOut,
    /// The CLI ran but its answer could not be read.
    Error,
}

fn object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value?.as_object()
}

fn text(value: Option<&Value>) -> Option<&str> {
    value?.as_str()
}

/// 4 or 6, as Node's `net.isIP`, or `None`.
fn ip_version(text: &str) -> Option<u8> {
    if text.parse::<Ipv4Addr>().is_ok() {
        return Some(4);
    }
    let address = regexp!(r"%[0-9a-zA-Z\-.:]+$").replace(text, "");
    address.parse::<Ipv6Addr>().is_ok().then_some(6)
}

fn addresses_of(value: Option<&Value>) -> Vec<String> {
    let all = value.and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let of = |version| {
        let texts = all.iter().filter_map(Value::as_str);
        texts
            .filter(move |ip| ip_version(ip) == Some(version))
            .map(str::to_owned)
    };
    of(4).chain(of(6)).collect()
}

fn stable_id(value: Option<&Value>) -> Option<&str> {
    text(value).filter(|id| regexp!(r"^[A-Za-z0-9_-]{1,64}$").test(id))
}

fn name_of(value: Option<&Value>) -> Option<String> {
    let value = text(value)?;
    let name = value.strip_suffix('.').unwrap_or(value);
    regexp!(r"^(?=.{1,253}$)[A-Za-z0-9](?:[A-Za-z0-9-]{0,62})?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,62})?)*$")
        .test(name)
        .then(|| name.to_ascii_lowercase())
}

fn peer_of(peer: &Value) -> Option<TailnetPeer> {
    let peer = peer.as_object()?;
    if peer.get("ShareeNode") == Some(&Value::Bool(true)) {
        return None;
    }
    Some(TailnetPeer {
        node_id: stable_id(peer.get("ID"))?.to_owned(),
        dns_name: name_of(peer.get("DNSName"))?,
        online: peer.get("Online") == Some(&Value::Bool(true)),
        addresses: addresses_of(peer.get("TailscaleIPs")),
    })
}

/// Read `tailscale status --json` output. Strict: the client must say it is running, and only peers
/// with a well-formed stable ID and MagicDNS name are listed; an address that is none is dropped.
/// Unknown fields are ignored, since the format is the client's.
pub fn parse_tailnet_status(status: &str) -> Result<TailnetSnapshot, TailnetUnavailable> {
    let status = json::parse(status).map_err(|_| TailnetUnavailable::Error)?;
    let status = status.as_object().ok_or(TailnetUnavailable::Error)?;
    match text(status.get("BackendState")) {
        Some("Running") => {}
        Some("NeedsLogin" | "NeedsMachineAuth") => return Err(TailnetUnavailable::SignedOut),
        Some("Stopped" | "Starting" | "NoState") => return Err(TailnetUnavailable::Stopped),
        _ => return Err(TailnetUnavailable::Error),
    }
    let mut peers: Vec<_> = object(status.get("Peer"))
        .into_iter()
        .flat_map(Map::values)
        .filter_map(peer_of)
        .collect();
    // Two entries claiming one stable ID or one name are not trustworthy as either: drop both.
    let (mut ids, mut names) = (HashMap::new(), HashMap::new());
    for peer in &peers {
        *ids.entry(peer.node_id.clone()).or_insert(0) += 1;
        *names.entry(peer.dns_name.clone()).or_insert(0) += 1;
    }
    let own = object(status.get("Self")).and_then(|own| stable_id(own.get("ID")));
    peers.retain(|peer| ids[&peer.node_id] == 1 && names[&peer.dns_name] == 1 && Some(peer.node_id.as_str()) != own);
    peers.sort_by(|a, b| locale_compare(&a.dns_name, &b.dns_name));
    Ok(TailnetSnapshot { peers })
}

/// The local tailnet, read once.
pub async fn read_tailnet(client: &TailscaleClient) -> Result<TailnetSnapshot, TailnetUnavailable> {
    if !tailnet_enabled() {
        return Err(TailnetUnavailable::Off);
    }
    let cli = client.installed().ok_or(TailnetUnavailable::Absent)?;
    match (client.run)(cli, &["status", "--json"]).await {
        TailscaleRun::Missing => Err(TailnetUnavailable::Absent),
        TailscaleRun::Failed => Err(TailnetUnavailable::Error),
        // `status --json` prints the state and exits 0 whatever it is, stopped and signed out included.
        // A non-zero exit means it could not reach its daemon (tailscaled not running): never a
        // snapshot, whatever it printed.
        TailscaleRun::Exited { code: 0, stdout } => parse_tailnet_status(&stdout),
        TailscaleRun::Exited { .. } => Err(TailnetUnavailable::Stopped),
    }
}

// ---------------------------------------------------------------------------------------
// Binding
// ---------------------------------------------------------------------------------------

/// The host to hand ssh for a bound profile now: the node's current Tailscale IPv4 address, or
/// `[IPv6]`. The address always comes from the stable node ID, never from the name: a name now held by
/// another node is a different machine, and a node that is no longer on the tailnet fails closed
/// (`tailnet-moved`, which needs the person) instead of falling back to the typed host.
pub fn resolve_tailnet_binding(
    snapshot: &TailnetSnapshot,
    binding: &TailnetBinding,
) -> Result<String, TunnelRefusalCode> {
    let peer = snapshot.peers.iter().find(|peer| peer.node_id == binding.node);
    let peer = peer.ok_or(TunnelRefusalCode::TailnetMoved)?;
    if !peer.online {
        return Err(TunnelRefusalCode::TailnetOffline);
    }
    let address = peer.addresses.first().ok_or(TunnelRefusalCode::TailnetUnavailable)?;
    Ok(match ip_version(address) {
        Some(6) => format!("[{address}]"),
        _ => address.clone(),
    })
}

/// Whose approval pages a tailnet connection passes on (#1228): Tailscale's coordination server, or,
/// for a self-hosted control plane such as Headscale, the one https origin named explicitly in
/// `ORRERY_TAILNET_LOGIN_ORIGIN`, which `named` is. Nothing is taken from a server's own banner.
pub fn tailnet_login_origins(named: Option<&str>) -> Vec<String> {
    let own_control_plane = || {
        let named = trim(named?);
        let url = Url::parse(named).ok()?;
        let origin = url.origin().ascii_serialization();
        let is_origin = url.scheme() == "https"
            && url.username().is_empty()
            && url.password().unwrap_or_default().is_empty()
            && origin == named.strip_suffix('/').unwrap_or(named);
        is_origin.then_some(origin)
    };
    match own_control_plane() {
        Some(origin) => vec![origin],
        None => TAILSCALE_LOGIN_ORIGINS
            .iter()
            .map(|&origin| origin.to_owned())
            .collect(),
    }
}

/// The tunnel's `resolve_host` for a profile bound to `binding`: reads the tailnet on every connect
/// and answers the node's current address, or refuses. A client that is off, absent or signed out is
/// `tailnet-unavailable`.
pub fn tailnet_host_resolver(binding: TailnetBinding, client: TailscaleClient) -> ResolveHost {
    let reading = Rc::new((binding, client));
    Rc::new(move || {
        let reading = reading.clone();
        Box::pin(async move {
            let (binding, client) = &*reading;
            let snapshot = read_tailnet(client).await;
            let snapshot = snapshot.map_err(|_| TunnelRefusal(TunnelRefusalCode::TailnetUnavailable))?;
            resolve_tailnet_binding(&snapshot, binding).map_err(TunnelRefusal)
        })
    })
}

// ---------------------------------------------------------------------------------------
// Tailnet ingress (#1645): which Tailscale releases may front the daemon's ingress listener
// ---------------------------------------------------------------------------------------

/// A Tailscale release: major, minor and patch.
pub type TailscaleRelease = [u32; 3];

/// The first Tailscale release vetted to front the tailnet ingress listener (#1644) with `tailscale
/// serve` to a Unix socket. 1.104.4 carries the fixes for TS-2026-005 (Unix-socket targets root-only),
/// TS-2026-016 (Unix-socket dial guard) and TS-2026-017 (app capabilities across mounts); see
/// docs/archive/research/tailnet-https-ingress.md. Only the 1.104 line has been checked against the
/// bulletins: a newer minor is unverified until this is raised in a reviewed change. It is a constant
/// on purpose, never a setting.
pub const VETTED_INGRESS_TAILSCALE: TailscaleRelease = [1, 104, 4];

/// What `tailscale version --daemon --json` says about the CLI and, separately, about the running
/// `tailscaled` (`daemonLong`, which is the one that terminates HTTPS for serve). Each only when it is
/// a stamped release build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TailscaleVersions {
    pub cli: Option<TailscaleRelease>,
    pub daemon: Option<TailscaleRelease>,
}

/// Read `tailscale version --daemon --json`. The CLI counts only when it is not a development build
/// (`isDev` absent or false, `short` equal to `majorMinorPatch`); the daemon only when `daemonLong` is
/// a stamped release version. Anything else is left out, never repaired.
pub fn parse_tailscale_versions(printed: &str) -> TailscaleVersions {
    let Ok(Value::Object(printed)) = json::parse(printed) else {
        return TailscaleVersions::default();
    };
    let release = |parts: Option<RegExpMatch>| {
        let parts = parts?;
        let part = |i| parts.get(i)?.parse().ok();
        Some([part(1)?, part(2)?, part(3)?])
    };
    let stamped = |release: &&str| {
        printed.get("isDev") != Some(&Value::Bool(true)) && text(printed.get("short")) == Some(*release)
    };
    let cli = text(printed.get("majorMinorPatch")).filter(stamped);
    // A stamped release build's long version: `major.minor.patch-t<commit>`, optionally followed by
    // `-g<commit>` for a supplemental repository. Development (`-dev…`), dirty or otherwise
    // unrecognized builds do not match and are unverifiable.
    let long = regexp!(r"^(\d{1,4})\.(\d{1,4})\.(\d{1,6})-t[0-9a-f]{7,40}(?:-g[0-9a-f]{7,40})?$");
    TailscaleVersions {
        cli: cli.and_then(|cli| release(regexp!(r"^(\d{1,4})\.(\d{1,4})\.(\d{1,6})$").exec(cli))),
        daemon: text(printed.get("daemonLong")).and_then(|daemon| release(long.exec(daemon))),
    }
}

/// Whether a release may front the ingress listener (see [`VETTED_INGRESS_TAILSCALE`]).
pub fn ingress_tailscale_vetted(release: TailscaleRelease) -> bool {
    release[..2] == VETTED_INGRESS_TAILSCALE[..2] && release >= VETTED_INGRESS_TAILSCALE
}

fn dotted(release: &[u32]) -> String {
    release.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

/// Check the host's Tailscale before the ingress listener is enabled, and answer its release. The
/// release that matters is the running `tailscaled`, which terminates HTTPS and proxies to the socket;
/// the CLI must be a release build of the same version. An absent client, a daemon that does not
/// answer, a development, unrecognized or mismatched build, or a release outside the vetted range all
/// refuse, with the reason to show.
pub async fn check_ingress_tailscale(client: &TailscaleClient) -> Result<String, String> {
    let vetted = format!(
        "{} or a later {}.x release",
        dotted(&VETTED_INGRESS_TAILSCALE),
        dotted(&VETTED_INGRESS_TAILSCALE[..2])
    );
    let not_vetted = |release: TailscaleRelease| {
        let release = dotted(&release);
        Err(format!(
            "Tailscale {release} is not vetted for the tailnet ingress; needs {vetted}"
        ))
    };
    let Some(cli) = client.installed() else {
        return Err("the Tailscale client is not installed at its standard path".to_owned());
    };
    let versions = match (client.run)(cli, &["version", "--daemon", "--json"]).await {
        TailscaleRun::Exited { code: 0, stdout } => parse_tailscale_versions(&stdout),
        _ => TailscaleVersions::default(),
    };
    match versions {
        // A release outside the range is said as that, also when its daemon's build stamp is one this
        // Orrery does not know (1.106 added a part to it).
        TailscaleVersions {
            cli: Some(cli),
            daemon: None,
        } if !ingress_tailscale_vetted(cli) => not_vetted(cli),
        TailscaleVersions { daemon: None, .. } => Err(format!(
            "could not verify the running Tailscale daemon's release (it must be running a release build); needs {vetted}"
        )),
        TailscaleVersions { cli: None, .. } => {
            Err(format!("could not verify the Tailscale CLI's release; needs {vetted}"))
        }
        TailscaleVersions {
            cli: Some(cli),
            daemon: Some(daemon),
        } if cli != daemon => Err(format!(
            "the Tailscale CLI ({}) and the running daemon ({}) differ; restart tailscaled after updating",
            dotted(&cli),
            dotted(&daemon)
        )),
        TailscaleVersions {
            daemon: Some(daemon), ..
        } if !ingress_tailscale_vetted(daemon) => not_vetted(daemon),
        TailscaleVersions {
            daemon: Some(daemon), ..
        } => Ok(dotted(&daemon)),
    }
}

/// The one root command that points `tailscale serve` at the ingress socket: HTTPS on 443, a single
/// mount (`/`, so no other mount's capabilities can apply), in the background so it survives restarts.
/// Orrery prints it; the owner (or a setup step that already runs as root) runs it. Orrery never edits
/// tailnet policy.
pub fn tailscale_serve_args(socket_path: &str, app_capability: Option<&str>) -> Vec<String> {
    let mut args = vec!["serve".to_owned(), "--bg".to_owned(), "--https=443".to_owned()];
    if let Some(capability) = app_capability.filter(|capability| !capability.is_empty()) {
        args.push(format!("--accept-app-caps={capability}"));
    }
    args.push(format!("unix:{socket_path}"));
    args
}
