//! packages/daemon/test/dashboard-lan-2015.test.ts, "the bind address, its interface and the peer
//! ranges". Synthetic addresses and names only.

use std::cell::RefCell;
use std::net::Ipv4Addr;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_js::{buffer, date};
use pretty_assertions::assert_eq;
use tokio::net::TcpListener;
use x509_parser::pem::parse_x509_pem;
use x509_parser::x509::X509Version;

use super::lan::*;
use super::lan_certificate::der::{bits, common_name, explicit, integer, octets, oid, seq, time, tlv};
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
    // Only these two spellings are told so, however they are wrapped. Another is refused for what it is.
    for every in ["::", "[::]", "::%eth0", "::ffff:0.0.0.0"] {
        assert_eq!(refusal(every), format!("'{every}' is every address, not one"));
    }
    for spelled in ["0:0:0:0:0:0:0:0", "::0", "0::", "::0.0.0.0", "::ffff:0:0"] {
        let outside = refusal(spelled);
        assert!(outside.contains("is not in a private range"), "{outside}");
        security_refusal(at(spelled));
    }
    for none in ["0", "0.0", "00.0.0.0", "010.0.0.1", "10.0.0.1 ", "fd00::1::2"] {
        assert_eq!(refusal(none), format!("'{none}' is not an IP address"));
    }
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
    let with = |cert: &str, key: &str| security_refusal(start_with(cert, key));
    assert!(with(&own.cert, &pair().key).contains("do not match"));
    assert!(with("nope", &own.key).contains("not a PEM certificate"));
    assert!(with(&own.cert, "nope").contains("not a PEM private key"));
}

/// An owner's certificate and key as the start takes them, before a port opens.
fn start_with(cert: &str, key: &str) -> orrery_base::Result<DashboardLanMount> {
    let tls = LanTls {
        cert: cert.to_owned(),
        key: key.to_owned(),
    };
    resolve_lan(&DashboardLanOptions { tls, ..lan_option() })
}

fn pem(label: &str, der: &[u8]) -> String {
    let text = buffer::to_base64(der);
    format!("-----BEGIN {label}-----\n{text}\n-----END {label}-----\n")
}

/// A certificate of X.509 version 1 for a DER SubjectPublicKeyInfo. What stands for its signature is
/// none: a listener does not check its own.
fn certificate_for(public_key: &[u8]) -> String {
    let signed_with = seq(&[oid(1, 2, &[840, 10045, 4, 3, 2])]);
    let name = common_name(NAME);
    let validity = seq(&[time("2026-01-01T00:00:00.000Z"), time("2036-01-01T00:00:00.000Z")]);
    let body = seq(&[
        integer(&[1]),
        signed_with.clone(),
        name.clone(),
        validity,
        name,
        public_key.to_vec(),
    ]);
    pem("CERTIFICATE", &seq(&[body, signed_with, bits(&[0; 64])]))
}

#[test]
fn refuses_a_key_of_a_kind_it_cannot_serve_with_before_a_port_opens() {
    let rsa = seq(&[oid(1, 2, &[840, 113549, 1, 1, 1]), tlv(0x05, &[])]);
    let p521 = || oid(1, 3, &[132, 0, 35]);
    let p521_public = seq(&[oid(1, 2, &[840, 10045, 2, 1]), p521()]);
    let x25519 = seq(&[oid(1, 3, &[101, 110])]);
    let pkcs8 = |algorithm: &[u8]| {
        let key = seq(&[integer(&[0]), algorithm.to_vec(), octets(&[7; 66])]);
        pem("PRIVATE KEY", &key)
    };
    let own = pair();
    for (algorithm, key) in [
        (&p521_public, pkcs8(&p521_public)),
        (
            &p521_public,
            pem(
                "EC PRIVATE KEY",
                &seq(&[integer(&[1]), octets(&[7; 66]), explicit(0, &p521())]),
            ),
        ),
        (&x25519, pkcs8(&x25519)),
        (&rsa, pkcs8(&rsa)),
        (&rsa, pem("RSA PRIVATE KEY", &seq(&[integer(&[0]), integer(&[7; 128])]))),
    ] {
        let certificate = certificate_for(&seq(&[algorithm.clone(), bits(&[4; 133])]));
        let refusal = security_refusal(start_with(&certificate, &key));
        assert!(refusal.contains("cannot serve with this key"), "{key}{refusal}");
        // It is a private key all the same, so beside another key's certificate it is the wrong one.
        let refusal = security_refusal(start_with(&own.cert, &key));
        assert!(refusal.contains("do not match each other"), "{key}{refusal}");
    }
    let refusal = security_refusal(start_with(&own.cert, &pem("PRIVATE KEY", &[0, 0, 0])));
    assert!(refusal.contains("not a PEM private key"), "{refusal}");
}

#[test]
fn takes_a_chain_only_when_every_certificate_in_it_is_one() {
    let (own, issuer) = (pair(), pair().cert);
    assert!(start_with(&format!("{}{issuer}", own.cert), &own.key).is_ok());
    for broken in [
        pem("CERTIFICATE", &[0, 0, 0]),
        issuer.replace("MI", "!!"),
        issuer.replace("-----END CERTIFICATE-----", ""),
    ] {
        let refusal = security_refusal(start_with(&format!("{}{broken}", own.cert), &own.key));
        assert!(refusal.contains("not a PEM certificate"), "{refusal}");
    }
}

/// What `openssl x509 -req -signkey` makes.
#[test]
fn serves_a_certificate_of_the_first_version() {
    let own = pair();
    let (_, read) = parse_x509_pem(own.cert.as_bytes()).unwrap();
    let certificate = certificate_for(read.parse_x509().unwrap().public_key().raw);
    let (_, read) = parse_x509_pem(certificate.as_bytes()).unwrap();
    assert_eq!(read.parse_x509().unwrap().version(), X509Version::V1);
    assert!(start_with(&certificate, &own.key).is_ok());
}

#[test]
fn takes_an_owners_pair_of_another_kind() {
    for algorithm in [&rcgen::PKCS_ED25519, &rcgen::PKCS_ECDSA_P384_SHA384] {
        let key = rcgen::KeyPair::generate_for(algorithm).unwrap();
        let cert = rcgen::CertificateParams::new(vec![NAME.to_owned()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        assert!(start_with(&cert.pem(), &key.serialize_pem()).is_ok());
    }
}

/// One address of an interface that is up, as the system reports it.
fn reported(name: &str, index: Option<u32>, address: Ipv4Addr) -> if_addrs::Interface {
    if_addrs::Interface {
        name: name.to_owned(),
        addr: if_addrs::IfAddr::V4(if_addrs::Ifv4Addr {
            ip: address,
            netmask: Ipv4Addr::new(255, 255, 255, 0),
            prefixlen: 24,
            broadcast: None,
        }),
        index,
        oper_status: if_addrs::IfOperStatus::Up,
        is_p2p: false,
        mac_addr: None,
        #[cfg(windows)]
        adapter_name: String::new(),
    }
}

/// `internal` says what the interface is, not which addresses it has.
#[test]
fn calls_an_address_internal_when_its_interface_is_a_loopback_one() {
    let private = Ipv4Addr::new(192, 168, 1, 20);
    for (interfaces, internal) in [
        // An address given to the loopback interface, under whatever label.
        ([("lo", Some(1)), ("lo", Some(1))], true),
        ([("lo", Some(1)), ("lo:1", Some(1))], true),
        ([("lo", Some(1)), ("eth0", Some(2))], false),
        // A second loopback interface, which holds no loopback address.
        ([("lo0", Some(1)), ("lo1", Some(7))], true),
        // An ordinary interface that was given a loopback address as well.
        ([("eth0", Some(2)), ("eth0", Some(2))], false),
        // One that has gone since.
        ([("lo", Some(1)), ("eth0", None)], true),
    ] {
        let [loopback, other] = interfaces;
        let held = [
            reported(loopback.0, loopback.1, Ipv4Addr::LOCALHOST),
            reported(other.0, other.1, private),
        ];
        let held = node_interfaces(&held, &[1, 7]);
        let found = held.iter().find(|held| held.address == ADDRESS).unwrap();
        assert_eq!(found.internal, internal, "{interfaces:?}");
        let bound = resolve_lan_binding(&bind(ADDRESS, machine(held)));
        assert_eq!(bound.is_err(), internal, "{interfaces:?}");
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
