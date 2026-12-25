//! The dashboard's local network listener (#2015, the design's "The local network listener"): a
//! listener of its own, opened only when the owner asks for it at start-up
//! (`orrery serve --dashboard --dashboard-lan <address>:<port>`), that terminates TLS itself and
//! serves the dashboard's routes and nothing else.
//!
//! Everything here is decided before any port opens, and every doubt refuses the start with a
//! `DaemonSecurityError`:
//!
//! - **One private address of this machine.** The bind address must be in `10.0.0.0/8`,
//!   `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `fc00::/7` or `fe80::/10`, and an
//!   interface of this machine must hold it. `0.0.0.0`, `::`, a public address, loopback and the
//!   tailnet's `100.64.0.0/10` (whose route is the ingress) are refused. A link-local IPv6
//!   address needs its zone (`%en0`, `%12`), which must name the interface that holds it.
//! - **Peers.** By default only the bound interface's own subnet, from its netmask. `allow`
//!   widens that with more private ranges, never with a public or tailnet one. The interface's
//!   subnet obeys the same rule (`lan_range_refusal`): when the OS reports one wider than a single
//!   private range, or one that shares addresses with the tailnet, the start is refused.
//! - **Host.** The bound address or a configured name, with the listener's port. The browser's
//!   `Origin` must then be `https://` and that same host.
//! - **TLS always**, 1.2 or later, with a certificate and key that match.
//!
//! Interfaces are read through `DashboardLanPlatform`, so the address and netmask parsing is
//! tested against what Linux, macOS and Windows report without a real interface of each kind.

use std::cell::Cell;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_js::{number, regexp, string};
use tokio::net::TcpListener;

use super::lan_certificate::LanTls;
use orrery_auth::transport::security_error;

/// One address an interface holds: an entry of Node's `os.networkInterfaces()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceAddress {
    /// The interface's name.
    pub name: String,
    pub address: String,
    pub netmask: String,
    /// The address and its prefix, where the system reported one.
    pub cidr: Option<String>,
    /// Its interface is the loopback one.
    pub internal: bool,
    /// The zone of an IPv6 address, as a number.
    pub scope_id: Option<u32>,
}

/// What the listener needs of the machine; `SystemLanPlatform` outside tests.
#[async_trait(?Send)]
pub trait DashboardLanPlatform {
    /// `os.networkInterfaces()`, or what a test says a machine reports.
    fn network_interfaces(&self) -> Vec<InterfaceAddress>;
    /// Listen on `host` (an address, with its zone for a link-local IPv6 one) and `port`.
    /// Only tests replace it, to listen on loopback while the rules above see a private address.
    async fn listen(&self, host: &str, port: u16) -> std::io::Result<TcpListener>;
}

/// The mask libuv gives an address: on Windows from the prefix that is on the link, not from the list of
/// prefixes of the whole adapter, where a wider network can come first.
fn v4_netmask(held: &if_addrs::Ifv4Addr) -> Ipv4Addr {
    if cfg!(windows) {
        Ipv4Addr::from_bits(u32::MAX.checked_shl(32 - u32::from(held.prefixlen)).unwrap_or(0))
    } else {
        held.netmask
    }
}

fn v6_netmask(held: &if_addrs::Ifv6Addr) -> Ipv6Addr {
    if cfg!(windows) {
        Ipv6Addr::from_bits(u128::MAX.checked_shl(128 - u32::from(held.prefixlen)).unwrap_or(0))
    } else {
        held.netmask
    }
}

/// `os.networkInterfaces()` of what the system reports. Node calls an address internal when its interface
/// is a loopback one, whatever the address: `loopback` has the indexes of those.
pub(super) fn node_interfaces(reported: &[if_addrs::Interface], loopback: &[u32]) -> Vec<InterfaceAddress> {
    reported
        .iter()
        // Node lists only interfaces that are up.
        .filter(|interface| interface.is_oper_up())
        .map(|interface| {
            let (address, netmask, scope_id) = match &interface.addr {
                if_addrs::IfAddr::V4(held) => (held.ip.to_string(), v4_netmask(held).to_string(), None),
                if_addrs::IfAddr::V6(held) => (
                    held.ip.to_string(),
                    v6_netmask(held).to_string(),
                    Some(if held.is_link_local() {
                        interface.index.unwrap_or(0)
                    } else {
                        0
                    }),
                ),
            };
            InterfaceAddress {
                name: interface.name.clone(),
                address,
                netmask,
                cidr: None,
                // One that the system does not number cannot be told from loopback, so it is refused.
                internal: interface.index.is_none_or(|index| loopback.contains(&index)),
                scope_id,
            }
        })
        .collect()
}

/// `NODE_LAN_PLATFORM`: this machine.
pub struct SystemLanPlatform;

#[async_trait(?Send)]
impl DashboardLanPlatform for SystemLanPlatform {
    fn network_interfaces(&self) -> Vec<InterfaceAddress> {
        let reported =
            if_addrs::get_if_addrs().and_then(|reported| Ok((orrery_sys::os::loopback_interfaces()?, reported)));
        let (loopback, reported) = reported.unwrap_or_default();
        node_interfaces(&reported, &loopback)
    }

    async fn listen(&self, host: &str, port: u16) -> std::io::Result<TcpListener> {
        let (address, zone) = host.split_once('%').map_or((host, None), |(a, z)| (a, Some(z)));
        let address: IpAddr = address
            .parse()
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
        let to = match (address, zone) {
            (IpAddr::V6(address), Some(zone)) => {
                let named = || {
                    self.network_interfaces()
                        .into_iter()
                        .find(|held| held.name == zone && held.address == address.to_string())
                        .and_then(|held| held.scope_id)
                };
                let scope = zone.parse().ok().or_else(named).unwrap_or(0);
                SocketAddr::V6(SocketAddrV6::new(address, port, 0, scope))
            }
            (address, _) => SocketAddr::new(address, port),
        };
        TcpListener::bind(to).await
    }
}

/// `DashboardOptions.lan`: the local network listener, as the owner asked for it at start-up.
#[derive(Clone)]
pub struct DashboardLanOptions {
    pub bind: DashboardLanBind,
    /// The certificate chain and private key, PEM. Their pair is checked before the start.
    pub tls: LanTls,
}

/// `Omit<DashboardLanOptions, "tls">`
#[derive(Clone)]
pub struct DashboardLanBind {
    /// The address to bind: an IPv4 address, or an IPv6 one (with `%zone` when link-local).
    pub address: String,
    /// The port; `0` lets the system choose (tests).
    pub port: u16,
    /// Names a browser may use for this listener (`orrery.lan`), besides the bound address.
    pub names: Vec<String>,
    /// More private ranges (CIDR) whose peers may connect, besides the interface's own subnet.
    pub allow: Vec<String>,
    /// The machine's interfaces and how to listen; left out, the real ones.
    pub platform: Option<Rc<dyn DashboardLanPlatform>>,
}

/// `DashboardLanMount` without its certificate: what `resolve_lan_binding` checks.
pub struct DashboardLanBinding {
    /// The bound address without its zone, as it appears in a URL host (IPv6 in brackets).
    pub address: String,
    /// What `listen` is given: the address with its zone, for a link-local IPv6 one.
    pub bind_host: String,
    pub family: Family,
    /// The port asked for; `0` until the daemon has listened, then the one bound.
    pub port: Cell<u16>,
    /// The configured names, lower-case.
    pub names: Vec<String>,
    /// The ranges a peer must be in, as CIDR text, for the docs and `dashboard status`.
    pub peers: Vec<String>,
    pub platform: Rc<dyn DashboardLanPlatform>,
    allowed: Vec<LanRange>,
}

/// The local network listener, resolved: what the daemon opens and the gate holds it to.
pub struct DashboardLanMount {
    pub binding: DashboardLanBinding,
    pub tls: LanTls,
    /// SHA-256 of the certificate the listener serves, `AB:CD:…`, as a browser shows it.
    pub fingerprint: String,
}

impl std::ops::Deref for DashboardLanMount {
    type Target = DashboardLanBinding;

    fn deref(&self) -> &DashboardLanBinding {
        &self.binding
    }
}

impl DashboardLanBinding {
    /// Whether a peer address may connect.
    pub fn peer_allowed(&self, peer: Option<&str>) -> bool {
        peer.and_then(|peer| ip_of(&plain_address(peer)))
            .is_some_and(|peer| checks(&self.allowed, peer))
    }

    /// Whether a browser may name `host` (lower-case) in `Host`: the address and each name, with
    /// the port (and without it as well when the port is 443, which a browser leaves out).
    pub fn answers_to(&self, host: &str) -> bool {
        self.hosts().any(|own| own == host)
    }

    fn hosts(&self) -> impl Iterator<Item = String> {
        let port = self.port.get();
        std::iter::once(&self.address)
            .chain(&self.names)
            .flat_map(move |name| [Some(format!("{name}:{port}")), (port == 443).then(|| name.clone())])
            .flatten()
    }

    /// The listener's URL for a browser: its first name, or its address.
    pub fn url(&self) -> String {
        let host = self.names.first().unwrap_or(&self.address);
        match self.port.get() {
            443 => format!("https://{host}/dashboard/"),
            port => format!("https://{host}:{port}/dashboard/"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Ipv4,
    Ipv6,
}

/// Addresses that share their first `prefix` bits with `network`, which need not be the first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanRange {
    /// As its owner wrote it, lower-case.
    pub network: String,
    pub address: IpAddr,
    pub prefix: u8,
}

impl LanRange {
    fn new(network: &str, address: IpAddr, prefix: u8) -> Self {
        LanRange {
            network: network.to_owned(),
            address,
            prefix,
        }
    }

    fn of(address: IpAddr, prefix: u8) -> Self {
        Self::new(&address.to_string(), address, prefix)
    }
}

impl std::fmt::Display for LanRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

/// The ranges a bind address, and any peer range, must be in.
pub fn lan_private_ranges() -> [LanRange; 6] {
    let v4 = |a, b, prefix| LanRange::of(Ipv4Addr::new(a, b, 0, 0).into(), prefix);
    [
        v4(10, 0, 8),
        v4(172, 16, 12),
        v4(192, 168, 16),
        v4(169, 254, 16),
        LanRange::of(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0).into(), 7),
        link_local_v6(),
    ]
}

fn link_local_v6() -> LanRange {
    LanRange::of(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0).into(), 10)
}

/// The tailnet's addresses: private, but their route is the ingress, never this listener.
fn tailnet_ranges() -> [LanRange; 2] {
    [
        LanRange::of(Ipv4Addr::new(100, 64, 0, 0).into(), 10),
        LanRange::of(Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0).into(), 48),
    ]
}

const PRIVATE_RANGES: &str = "10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, fc00::/7, fe80::/10";

/// Whether `text` is one DNS name: labels of letters, digits and inner hyphens, not all digits at
/// the end.
fn is_host_name(text: &str) -> bool {
    regexp!(r"^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)*[a-z](?:[a-z0-9-]{0,61}[a-z0-9])?$").test(text)
}

/// The 4 or 16 bytes of an IP address.
pub fn address_bytes(address: IpAddr) -> Vec<u8> {
    match address {
        IpAddr::V4(address) => address.octets().to_vec(),
        IpAddr::V6(address) => address.octets().to_vec(),
    }
}

/// Whether the first `prefix` bits of `a` and `b` are the same.
fn same_prefix(a: &[u8], b: &[u8], prefix: u8) -> bool {
    a.len() == b.len() && masked(a, prefix) == masked(b, prefix)
}

/// `bytes` with every bit past the first `prefix` cleared.
fn masked(bytes: &[u8], prefix: u8) -> Vec<u8> {
    let mut left = usize::from(prefix);
    bytes
        .iter()
        .map(|byte| {
            let keep = left.min(8);
            left -= keep;
            byte & (0xff00_u16 >> keep) as u8
        })
        .collect()
}

/// Whether `address` is in one of `ranges`, as Node's `BlockList` answers: an IPv4 address and its
/// `::ffff:` form are the same address.
fn checks(ranges: &[LanRange], address: IpAddr) -> bool {
    ranges.iter().any(|range| {
        let address = match (range.address, address) {
            (IpAddr::V4(_), IpAddr::V6(address)) => match address.to_ipv4_mapped() {
                Some(address) => IpAddr::V4(address),
                None => return false,
            },
            (IpAddr::V6(_), IpAddr::V4(address)) => IpAddr::V6(address.to_ipv6_mapped()),
            (_, address) => address,
        };
        same_prefix(&address_bytes(range.address), &address_bytes(address), range.prefix)
    })
}

/// `::ffff:a.b.c.d` as `a.b.c.d`, the zone dropped, brackets dropped.
pub fn plain_address(address: &str) -> String {
    let bare = regexp!(r"^\[|\]$", "g").replace(address, "");
    let bare = regexp!(r"%.*$").replace(&bare, "");
    let mapped = regexp!(r"^::ffff:(\d+\.\d+\.\d+\.\d+)$", "i").exec(&bare);
    match mapped.as_ref().and_then(|mapped| mapped.get(1)) {
        Some(mapped) => mapped.to_owned(),
        None => bare.to_lowercase(),
    }
}

/// The address `plain` is, or `None` when it is none.
fn ip_of(plain: &str) -> Option<IpAddr> {
    plain.parse().ok()
}

/// Why `address` may not be the local network listener's, or `None` when it is a private address
/// of the right kind. Says nothing about whether this machine holds it.
pub fn lan_address_refusal(address: &str) -> Option<String> {
    let plain = plain_address(address);
    let Some(ip) = ip_of(&plain) else {
        return Some(format!("'{address}' is not an IP address"));
    };
    if plain == "0.0.0.0" || plain == "::" {
        return Some(format!("'{address}' is every address, not one"));
    }
    if checks(&tailnet_ranges(), ip) {
        return Some(format!(
            "'{address}' is a tailnet address; the tailnet reaches the dashboard through --tailnet-ingress"
        ));
    }
    if !checks(&lan_private_ranges(), ip) {
        return Some(format!("'{address}' is not in a private range ({PRIVATE_RANGES})"));
    }
    None
}

/// The network a range names, host bits cleared: `169.254.77.2/24` reads `169.254.77.0`.
pub fn range_network(range: &LanRange) -> String {
    match range.address {
        IpAddr::V4(address) => {
            let bits = u32::MAX.checked_shl(32 - u32::from(range.prefix.min(32))).unwrap_or(0);
            Ipv4Addr::from_bits(address.to_bits() & bits).to_string()
        }
        IpAddr::V6(address) => {
            let bits = u128::MAX
                .checked_shl(128 - u32::from(range.prefix.min(128)))
                .unwrap_or(0);
            // The canonical text form (RFC 5952): what the URL parser writes for an IPv6 host.
            canonical_v6(Ipv6Addr::from_bits(address.to_bits() & bits))
        }
    }
}

/// RFC 5952 as the URL parser writes it, which never ends in a dotted IPv4 address.
fn canonical_v6(address: Ipv6Addr) -> String {
    url::Host::<String>::Ipv6(address)
        .to_string()
        .trim_matches(['[', ']'])
        .to_owned()
}

/// Whether `outer` holds every address of `inner` (same family).
fn holds(outer: &LanRange, inner: &LanRange) -> bool {
    outer.prefix <= inner.prefix
        && same_prefix(
            &address_bytes(outer.address),
            &address_bytes(inner.address),
            outer.prefix,
        )
}

/// Why `range` may not admit peers, or `None` when it lies wholly inside one private range and
/// shares no address with the tailnet. One rule for the `--dashboard-allow` ranges and the subnet
/// an interface reports, so a broad netmask (`/0`, a `/8` past `172.16.0.0/12`, a ULA `/8` over the
/// tailnet's `fd7a:115c:a1e0::/48`) widens nothing.
pub fn lan_range_refusal(range: &LanRange) -> Option<String> {
    let tailnet = tailnet_ranges();
    if tailnet
        .iter()
        .any(|tailnet| holds(tailnet, range) || holds(range, tailnet))
    {
        let same_family: Vec<String> = tailnet
            .iter()
            .filter(|tailnet| tailnet.address.is_ipv4() == range.address.is_ipv4())
            .map(LanRange::to_string)
            .collect();
        return Some(format!(
            "'{range}' shares addresses with the tailnet's {}; the tailnet reaches the dashboard through --tailnet-ingress",
            same_family.join(", ")
        ));
    }
    if !lan_private_ranges().iter().any(|private| holds(private, range)) {
        return Some(format!("'{range}' is not inside one private range ({PRIVATE_RANGES})"));
    }
    None
}

/// A CIDR's text checked: a private range that is no wider than the private range it is in.
pub fn parse_lan_range(text: &str) -> Result<LanRange> {
    let parts = regexp!(r"^([^/]+)\/(\d{1,3})$").exec(string::trim(text));
    let range = parts.and_then(|parts| {
        let network = plain_address(parts.get(1)?);
        let address = ip_of(&network)?;
        let prefix = parts.get(2)?.parse::<u8>().ok()?;
        let widest = if address.is_ipv4() { 32 } else { 128 };
        (prefix <= widest).then(|| LanRange::new(&network, address, prefix))
    });
    let Some(range) = range else {
        return Err(security_error(format!(
            "dashboard peer range '{text}' is not a CIDR range such as 192.168.1.0/24"
        )));
    };
    match lan_address_refusal(&range.network).or_else(|| lan_range_refusal(&range)) {
        Some(refusal) => Err(security_error(format!(
            "dashboard peer range '{text}' is refused: {refusal}"
        ))),
        None => Ok(range),
    }
}

/// Leading one bits of a netmask (`255.255.255.0`, `ffff:ffff:ffff:ffff::`), or `None`.
pub fn prefix_of_netmask(netmask: &str) -> Option<u8> {
    let bytes = address_bytes(ip_of(netmask)?);
    let mut bits = 0;
    let mut ended = false;
    for byte in bytes {
        for place in (0..8).rev() {
            let one = (byte >> place) & 1 == 1;
            if one && ended {
                return None;
            }
            if one {
                bits += 1;
            } else {
                ended = true;
            }
        }
    }
    Some(bits)
}

/// `<address>:<port>` or `[<ipv6>]:<port>`, as `--dashboard-lan` takes it.
pub fn parse_lan_bind(text: &str) -> Result<(String, u16)> {
    regexp!(r"^\[([^\]]+)\]:(\d{1,5})$")
        .exec(text)
        .or_else(|| regexp!(r"^([^:[\]]+):(\d{1,5})$").exec(text))
        .and_then(|parts| {
            let port = parts.get(2)?.parse::<u16>().ok().filter(|port| *port >= 1)?;
            Some((parts.get(1)?.to_owned(), port))
        })
        .ok_or_else(|| {
            OrreryError::new(
                ErrorCode::ConfigInvalid,
                format!(
                    "--dashboard-lan takes <address>:<port>, such as 192.168.1.20:6723 or [fd00::20]:6723, not '{text}'"
                ),
            )
        })
}

/// The interface of this machine that holds `address`, with its subnet.
fn holder(
    address: &str,
    zone: Option<&str>,
    family: Family,
    platform: &dyn DashboardLanPlatform,
) -> Option<(String, u8)> {
    platform.network_interfaces().into_iter().find_map(|held| {
        let same_family = matches!(
            (ip_of(&plain_address(&held.address))?, family),
            (IpAddr::V4(_), Family::Ipv4) | (IpAddr::V6(_), Family::Ipv6)
        );
        if held.internal || !same_family || plain_address(&held.address) != address {
            return None;
        }
        if let Some(zone) = zone {
            let scope = held.scope_id.map(|scope| scope.to_string());
            if zone != held.name && Some(zone) != scope.as_deref() {
                return None;
            }
        }
        // `Number(info.cidr.split("/")[1])`, when it is a whole number.
        let from_cidr = held
            .cidr
            .as_deref()
            .and_then(|cidr| cidr.split('/').nth(1))
            .map(number::from_string)
            .filter(|prefix| number::is_safe_integer(*prefix));
        let prefix = match from_cidr {
            // The system reports 0 to 128; anything else is a range no rule accepts.
            Some(prefix) => prefix.clamp(0.0, 128.0) as u8,
            None => prefix_of_netmask(&held.netmask)?,
        };
        Some((held.name, prefix))
    })
}

/// The local network listener `option` asks for, checked against this machine. A
/// `DaemonSecurityError` for every bind, range, name or certificate the rules above refuse, so
/// `dashboard_mount` refuses the start before a port opens.
pub fn resolve_lan(option: &DashboardLanOptions) -> Result<DashboardLanMount> {
    let binding = resolve_lan_binding(&option.bind)?;
    let fingerprint = option.tls.checked_fingerprint()?;
    Ok(DashboardLanMount {
        binding,
        tls: option.tls.clone(),
        fingerprint,
    })
}

/// Everything `resolve_lan` checks but the certificate: the address, its interface, the port, the
/// names and the peer ranges. The program asks this before it makes or reads a certificate, so a
/// bind that will be refused writes nothing.
pub fn resolve_lan_binding(option: &DashboardLanBind) -> Result<DashboardLanBinding> {
    let platform = option.platform.clone().unwrap_or_else(|| Rc::new(SystemLanPlatform));
    let raw = regexp!(r"^\[|\]$", "g").replace(&option.address, "");
    let zone = regexp!(r"%(.+)$").exec(&raw);
    let zone = zone.as_ref().and_then(|zone| zone.get(1));
    let address = plain_address(&raw);
    let ip = match (lan_address_refusal(&raw), ip_of(&address)) {
        (None, Some(ip)) => ip,
        (refusal, _) => {
            return Err(security_error(format!(
                "the dashboard's local network listener cannot bind it: {}",
                refusal.as_deref().unwrap_or("no address")
            )));
        }
    };
    let family = if ip.is_ipv4() { Family::Ipv4 } else { Family::Ipv6 };
    if family == Family::Ipv6 && checks(&[link_local_v6()], ip) && zone.is_none() {
        return Err(security_error(format!(
            "'{}' is a link-local IPv6 address: give its zone too, such as [{address}%en0]:<port>",
            option.address
        )));
    }
    let Some((interface, prefix)) = holder(&address, zone, family, &*platform) else {
        return Err(security_error(format!(
            "the dashboard's local network listener cannot bind '{}': no interface of this machine holds it",
            option.address
        )));
    };
    let mut names: Vec<String> = Vec::new();
    for given in &option.names {
        let name = string::trim(given).to_lowercase();
        let name = name.strip_suffix('.').unwrap_or(&name);
        if !is_host_name(name) || name == "localhost" || name.ends_with(".localhost") {
            return Err(security_error(format!(
                "dashboard name '{given}' is not a host name this listener can answer to"
            )));
        }
        if !names.iter().any(|held| held == name) {
            names.push(name.to_owned());
        }
    }
    // The interface's subnet is held to the same rule as an `allow` range: a netmask the OS reports
    // wider than one private range, or over the tailnet, refuses the start rather than admit it.
    let own = LanRange::new(&address, ip, prefix);
    if let Some(refusal) = lan_range_refusal(&own) {
        return Err(security_error(format!(
            "the dashboard's local network listener cannot take its peers from interface '{interface}': {refusal}. Give the interface a narrower netmask, or bind an address on another interface"
        )));
    }
    let mut allowed = vec![own];
    for range in &option.allow {
        allowed.push(parse_lan_range(range)?);
    }
    Ok(DashboardLanBinding {
        bind_host: match zone {
            None => address.clone(),
            Some(zone) => format!("{address}%{zone}"),
        },
        address: match family {
            Family::Ipv4 => address,
            Family::Ipv6 => format!("[{address}]"),
        },
        family,
        port: Cell::new(option.port),
        names,
        // As networks, not as the address that named them: the interface's own range is its subnet.
        peers: allowed
            .iter()
            .map(|range| format!("{}/{}", range_network(range), range.prefix))
            .collect(),
        platform,
        allowed,
    })
}
