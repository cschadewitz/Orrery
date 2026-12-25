//! packages/daemon/test/dashboard-lan-2015.test.ts, "the bind address, its interface and the peer
//! ranges". Synthetic addresses and names only.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_js::date;
use pretty_assertions::assert_eq;
use tokio::net::TcpListener;

use super::lan::*;
use super::lan_certificate::{LanCertificateSubject, LanTls, make_lan_certificate};
use super::testing::security_refusal;

pub const ADDRESS: &str = "192.168.1.20";
pub const NAME: &str = "orrery.lan";
/// A peer on the bound interface's own subnet.
const NEIGHBOUR: &str = "192.168.1.33";

/// A platform reporting `interfaces`, that opens every listener on loopback instead.
pub struct Machine {
    interfaces: Vec<InterfaceAddress>,
    pub listened: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl DashboardLanPlatform for Machine {
    fn network_interfaces(&self) -> Vec<InterfaceAddress> {
        self.interfaces.clone()
    }

    async fn listen(&self, host: &str, port: u16) -> std::io::Result<TcpListener> {
        self.listened.borrow_mut().push(host.to_owned());
        TcpListener::bind(("127.0.0.1", port)).await
    }
}

fn machine(interfaces: Vec<InterfaceAddress>) -> Rc<Machine> {
    Rc::new(Machine {
        interfaces,
        listened: RefCell::default(),
    })
}

fn held(name: &str, address: &str, netmask: &str, prefix: Option<u8>, scope_id: Option<u32>) -> InterfaceAddress {
    InterfaceAddress {
        name: name.to_owned(),
        address: address.to_owned(),
        netmask: netmask.to_owned(),
        cidr: prefix.map(|prefix| format!("{address}/{prefix}")),
        internal: false,
        scope_id,
    }
}

fn loopback_of(name: &str) -> InterfaceAddress {
    InterfaceAddress {
        internal: true,
        ..held(name, "127.0.0.1", "255.0.0.0", Some(8), None)
    }
}

const V4_24: &str = "255.255.255.0";
const V6_64: &str = "ffff:ffff:ffff:ffff::";

pub fn linux() -> Rc<Machine> {
    machine(vec![
        loopback_of("lo"),
        held("eth0", ADDRESS, V4_24, Some(24), None),
        held("eth0", "fe80::a00:27ff:fe4e:66a1", V6_64, Some(64), Some(2)),
        held("eth0", "fd00:1::20", V6_64, Some(64), Some(0)),
        held("tailscale0", "100.101.102.103", "255.255.255.255", Some(32), None),
    ])
}

fn darwin() -> Rc<Machine> {
    machine(vec![
        loopback_of("lo0"),
        held("en0", "fe80::1c2b:3a4d:5e6f:7081", V6_64, Some(64), Some(14)),
        // Reported with no prefix; the netmask says the subnet.
        held("en0", ADDRESS, V4_24, None, None),
        held("utun3", "fe80::ce81:b1c:bd2c:69e", V6_64, None, Some(18)),
    ])
}

fn win32() -> Rc<Machine> {
    machine(vec![
        loopback_of("Loopback Pseudo-Interface 1"),
        held("Ethernet", "fe80::5d3c:9a1b:2e4f:7c60", V6_64, Some(64), Some(12)),
        held("Ethernet", ADDRESS, V4_24, Some(24), None),
        held("Wi-Fi", "10.20.30.40", "255.255.0.0", Some(16), None),
    ])
}

pub fn pair() -> LanTls {
    let subject = LanCertificateSubject {
        addresses: vec![ADDRESS.to_owned()],
        names: vec![NAME.to_owned()],
    };
    make_lan_certificate(&subject, date::now()).unwrap()
}

fn bind(address: &str, platform: Rc<Machine>) -> DashboardLanBind {
    DashboardLanBind {
        address: address.to_owned(),
        port: 6723,
        names: vec![],
        allow: vec![],
        platform: Some(platform),
    }
}

pub fn lan_option() -> DashboardLanOptions {
    DashboardLanOptions {
        bind: DashboardLanBind {
            port: 0,
            names: vec![NAME.to_owned()],
            ..bind(ADDRESS, linux())
        },
        tls: pair(),
    }
}

fn at(address: &str) -> orrery_base::Result<DashboardLanBinding> {
    resolve_lan_binding(&bind(address, linux()))
}

fn range(text: &str, prefix: u8) -> LanRange {
    LanRange {
        network: text.to_owned(),
        address: text.parse().unwrap(),
        prefix,
    }
}

#[test]
fn refuses_every_bind_that_is_not_one_private_address_of_this_machine() {
    for address in [
        "0.0.0.0",
        "::",
        "203.0.113.5",
        "2001:db8::1",
        "127.0.0.1",
        "::1",
        "100.101.102.103",
        "not-an-address",
        "",
    ] {
        security_refusal(at(address));
    }
    let refusal = |address| lan_address_refusal(address).unwrap();
    assert!(refusal("100.101.102.103").contains("tailnet"));
    assert!(refusal("fd7a:115c:a1e0::1").contains("tailnet"));
    assert!(refusal("0.0.0.0").contains("every address"));
    // Private, but no interface holds it.
    assert!(security_refusal(at("192.168.9.9")).contains("no interface of this machine holds it"));
    // Link-local IPv6 needs its zone, and the zone must be the interface's.
    assert!(security_refusal(at("fe80::a00:27ff:fe4e:66a1")).contains("zone"));
    security_refusal(at("fe80::a00:27ff:fe4e:66a1%wlan0"));
    for address in ["10.0.0.1", "172.16.0.1", "169.254.1.1", "fd00::1", "192.168.1.20"] {
        assert_eq!(lan_address_refusal(address), None, "{address}");
    }
}

#[test]
fn parses_the_flag_as_address_and_port() {
    let parsed = |text| parse_lan_bind(text).unwrap();
    assert_eq!(parsed("192.168.1.20:6723"), ("192.168.1.20".to_owned(), 6723));
    assert_eq!(parsed("[fd00::20]:6723"), ("fd00::20".to_owned(), 6723));
    assert_eq!(parsed("[fe80::1%en0]:443"), ("fe80::1%en0".to_owned(), 443));
    for bad in [
        "192.168.1.20",
        "192.168.1.20:0",
        "192.168.1.20:70000",
        "fd00::20:6723",
        ":6723",
    ] {
        let error = parse_lan_bind(bad).unwrap_err();
        assert!(error.message().starts_with("--dashboard-lan takes"), "{bad}");
    }
}

#[test]
fn takes_only_private_peer_ranges_no_wider_than_the_range_they_are_in() {
    assert_eq!(parse_lan_range("10.1.0.0/16").unwrap(), range("10.1.0.0", 16));
    assert_eq!(parse_lan_range(" fd00:1::/64 ").unwrap(), range("fd00:1::", 64));
    for bad in [
        "203.0.113.0/24",
        "0.0.0.0/0",
        "10.0.0.0/7",
        "10.0.0.0/33",
        "100.64.0.0/10",
        "192.168.1.0",
        "fc00::/6",
        "fd00::/129",
    ] {
        security_refusal(parse_lan_range(bad));
    }
    // A ULA range that holds the tailnet's IPv6 range, though it starts outside it.
    for over in ["fd00::/8", "fd7a::/16", "fd7a:115c::/32", "fc00::/7"] {
        assert!(
            security_refusal(parse_lan_range(over)).contains("shares addresses with the tailnet"),
            "{over}"
        );
    }
}

/// A machine whose one interface reports `address` with a prefix, or only a netmask.
fn one_interface(address: &str, netmask: &str, prefix: Option<u8>) -> Rc<Machine> {
    let address = address.split('%').next().unwrap();
    let scope = address.contains(':').then_some(2);
    machine(vec![held("eth0", address, netmask, prefix, scope)])
}

#[test]
fn refuses_an_interface_that_reports_too_wide_a_subnet_before_any_certificate_or_port() {
    const TAILNET: &str = "shares addresses with the tailnet";
    const OUTSIDE: &str = "not inside one private range";
    for (address, netmask, prefix, why) in [
        ("10.1.2.3", "", Some(0), TAILNET),
        ("172.16.5.5", "255.0.0.0", None, OUTSIDE),
        ("192.168.1.20", "", Some(8), OUTSIDE),
        ("169.254.3.4", "", Some(9), OUTSIDE),
        ("10.1.2.3", "", Some(1), TAILNET),
        ("fd00:1::20", "", Some(8), TAILNET),
        ("fd00:1::20", "::", None, TAILNET),
        ("fd00:1::20", "", Some(6), TAILNET),
        ("fe80::1%eth0", "", Some(9), OUTSIDE),
    ] {
        let mut option = bind(address, one_interface(address, netmask, prefix));
        let refusal = security_refusal(resolve_lan_binding(&option));
        assert!(refusal.contains(why), "{address}: {refusal}");
        assert!(refusal.contains("interface 'eth0'"), "{address}: {refusal}");
        // `allow` ranges cannot rescue it: the interface's own subnet is always among the peers.
        option.allow = vec!["10.9.0.0/16".to_owned()];
        security_refusal(resolve_lan_binding(&option));
    }
}

#[test]
fn takes_an_interface_subnet_wholly_inside_one_private_range() {
    for (address, netmask, prefix, peers) in [
        ("10.1.2.3", "", Some(8), "10.0.0.0/8"),
        ("172.20.1.2", "255.240.0.0", None, "172.16.0.0/12"),
        ("192.168.1.20", "255.255.0.0", None, "192.168.0.0/16"),
        ("fd00:1::20", "", Some(48), "fd00:1::/48"),
        ("fe80::1%eth0", "", Some(10), "fe80::/10"),
    ] {
        let option = bind(address, one_interface(address, netmask, prefix));
        assert_eq!(resolve_lan_binding(&option).unwrap().peers, [peers]);
    }
}

#[test]
fn names_each_peer_range_by_its_network_never_by_the_address_that_named_it() {
    assert_eq!(range_network(&range("169.254.77.2", 24)), "169.254.77.0");
    assert_eq!(range_network(&range("10.1.2.3", 32)), "10.1.2.3");
    assert_eq!(range_network(&range("10.1.2.3", 0)), "0.0.0.0");
    assert_eq!(range_network(&range("fd00:1:2:3::20", 48)), "fd00:1:2::");
    let mut option = bind(ADDRESS, linux());
    option.allow = vec!["10.1.2.3/16".to_owned()];
    assert_eq!(
        resolve_lan_binding(&option).unwrap().peers,
        ["192.168.1.0/24", "10.1.0.0/16"]
    );
}

#[test]
fn holds_ranges_to_one_rule_whichever_way_they_overlap_the_tailnet() {
    let refusal = |text, prefix| lan_range_refusal(&range(text, prefix));
    assert_eq!(
        refusal("fd7a:115c:a1e0:1::", 64).unwrap(),
        "'fd7a:115c:a1e0:1::/64' shares addresses with the tailnet's fd7a:115c:a1e0::/48; the tailnet reaches the dashboard through --tailnet-ingress"
    );
    assert_eq!(
        refusal("100.64.1.0", 24).unwrap(),
        "'100.64.1.0/24' shares addresses with the tailnet's 100.64.0.0/10; the tailnet reaches the dashboard through --tailnet-ingress"
    );
    assert_eq!(refusal("fd7b::", 16), None);
    assert_eq!(refusal("10.0.0.0", 8), None);
}

#[test]
fn reads_netmasks_of_either_family() {
    assert_eq!(prefix_of_netmask("255.255.255.0"), Some(24));
    assert_eq!(prefix_of_netmask("255.255.240.0"), Some(20));
    assert_eq!(prefix_of_netmask("ffff:ffff:ffff:ffff::"), Some(64));
    assert_eq!(prefix_of_netmask("255.0.255.0"), None);
    assert_eq!(prefix_of_netmask("nope"), None);
}

#[test]
fn binds_an_address_with_the_interfaces_subnet_as_its_peers_on_each_system() {
    for (system, address, peers) in [
        (linux(), ADDRESS, "192.168.1.0/24"),
        (linux(), "fe80::a00:27ff:fe4e:66a1%eth0", "fe80::/64"),
        (linux(), "fe80::a00:27ff:fe4e:66a1%2", "fe80::/64"),
        (linux(), "fd00:1::20", "fd00:1::/64"),
        (darwin(), ADDRESS, "192.168.1.0/24"),
        (darwin(), "fe80::1c2b:3a4d:5e6f:7081%en0", "fe80::/64"),
        (win32(), ADDRESS, "192.168.1.0/24"),
        (win32(), "fe80::5d3c:9a1b:2e4f:7c60%12", "fe80::/64"),
        (win32(), "10.20.30.40", "10.20.0.0/16"),
    ] {
        let lan = resolve_lan_binding(&bind(address, system)).unwrap();
        assert_eq!(lan.bind_host, address);
        assert_eq!(lan.peers, [peers]);
    }
}

#[test]
fn admits_peers_on_the_interfaces_subnet_and_the_named_ranges_and_nothing_else() {
    let mut option = bind(ADDRESS, linux());
    option.allow = vec!["10.1.0.0/16".to_owned()];
    let lan = resolve_lan_binding(&option).unwrap();
    // The hexadecimal spelling of a mapped address is the same address.
    for peer in [NEIGHBOUR, "::ffff:192.168.1.200", "::ffff:c0a8:121", "10.1.2.3"] {
        assert!(lan.peer_allowed(Some(peer)), "{peer}");
    }
    for peer in ["192.168.2.5", "127.0.0.1", "203.0.113.9", "100.101.102.1", "nope", ""] {
        assert!(!lan.peer_allowed(Some(peer)), "{peer}");
    }
    assert!(!lan.peer_allowed(None));
}

#[test]
fn refuses_names_that_are_not_host_names() {
    let named = |name: &str| {
        let mut option = bind(ADDRESS, linux());
        option.names = vec![name.to_owned(), name.to_owned()];
        resolve_lan_binding(&option).map(|lan| lan.names)
    };
    for name in [
        "localhost",
        "a b",
        "evil.example/x",
        "192.168.1.21",
        "-x.lan",
        "x.localhost",
        "",
    ] {
        security_refusal(named(name));
    }
    assert_eq!(named("Orrery.LAN.").unwrap(), [NAME]);
}

#[test]
fn answers_to_its_address_and_names_with_its_port_and_without_it_on_443() {
    let mut option = bind("fd00:1::20", linux());
    option.names = vec![NAME.to_owned()];
    let lan = resolve_lan_binding(&option).unwrap();
    assert_eq!(lan.url(), "https://orrery.lan:6723/dashboard/");
    for host in ["[fd00:1::20]:6723", "orrery.lan:6723"] {
        assert!(lan.answers_to(host), "{host}");
    }
    for host in ["[fd00:1::20]", "orrery.lan", "orrery.lan:443", "evil.example:6723"] {
        assert!(!lan.answers_to(host), "{host}");
    }
    lan.port.set(443);
    assert_eq!(lan.url(), "https://orrery.lan/dashboard/");
    assert!(lan.answers_to("orrery.lan") && lan.answers_to("orrery.lan:443"));
}

#[test]
fn refuses_a_certificate_and_key_that_do_not_match_or_are_not_pem() {
    let own = pair();
    let with = |cert: &str, key: &str| {
        let tls = LanTls {
            cert: cert.to_owned(),
            key: key.to_owned(),
        };
        security_refusal(resolve_lan(&DashboardLanOptions { tls, ..lan_option() }))
    };
    assert!(with(&own.cert, &pair().key).contains("do not match"));
    assert!(with("nope", &own.key).contains("not a PEM certificate"));
    assert!(with(&own.cert, "nope").contains("not a PEM private key"));
}

#[test]
fn takes_an_owners_pair_of_another_kind() {
    for algorithm in [&rcgen::PKCS_ED25519, &rcgen::PKCS_ECDSA_P384_SHA384] {
        let key = rcgen::KeyPair::generate_for(algorithm).unwrap();
        let cert = rcgen::CertificateParams::new(vec![NAME.to_owned()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let tls = LanTls {
            cert: cert.pem(),
            key: key.serialize_pem(),
        };
        assert!(resolve_lan(&DashboardLanOptions { tls, ..lan_option() }).is_ok());
    }
}

/// This machine's own interfaces read as something: loopback at least, which no rule takes.
#[test]
fn reads_this_machines_interfaces() {
    let interfaces = SystemLanPlatform.network_interfaces();
    assert!(
        interfaces
            .iter()
            .any(|held| held.internal && held.address == "127.0.0.1" && prefix_of_netmask(&held.netmask) == Some(8)),
        "{interfaces:?}"
    );
}
