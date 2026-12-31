use super::*;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, CustomExtension, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use std::time::Duration;

/// 1 June 2026, in seconds.
const NOW: u64 = 1_780_272_000;

/// What `openssl req -x509` writes for a server, changed by `change`: it signs itself and is an authority.
fn alone(change: impl FnOnce(&mut CertificateParams)) -> CertificateDer<'static> {
    let mut params = CertificateParams::new(["127.0.0.1".to_owned(), "server.test".to_owned()]).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    change(&mut params);
    params.self_signed(&KeyPair::generate().unwrap()).unwrap().der().clone()
}

fn accepts(trusted: Vec<CertificateDer<'static>>, shown: &CertificateDer<'_>, name: &str, at: u64) -> bool {
    let trusted = Trusted::only(trusted);
    #[allow(deprecated, reason = "the workspace is on ring; its successor needs a C toolchain")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let servers = Servers::new(&trusted, provider).unwrap();
    let name = ServerName::try_from(name).unwrap();
    let at = UnixTime::since_unix_epoch(Duration::from_secs(at));
    servers.verify_server_cert(shown, &[], &name, &[], at).is_ok()
}

/// Whether `change`d it is taken for `server.test`, once it is named as trusted.
fn taken(change: impl FnOnce(&mut CertificateParams)) -> bool {
    let certificate = alone(change);
    accepts(vec![certificate.clone()], &certificate, "server.test", NOW)
}

#[test]
fn a_server_that_signs_itself_is_trusted_once_it_is_named() {
    let (certificate, other) = (alone(|_| {}), alone(|_| {}));
    let named = || vec![other.clone(), certificate.clone()];
    for name in ["server.test", "127.0.0.1"] {
        assert!(accepts(named(), &certificate, name, NOW), "{name}");
    }
    for name in ["other.test", "127.0.0.2", "a.server.test"] {
        assert!(!accepts(named(), &certificate, name, NOW), "{name}");
    }
    // Another of the same name is not the one that was named.
    assert!(!accepts(vec![other], &certificate, "server.test", NOW));
}

#[test]
fn nobody_is_trusted_where_no_authority_is() {
    let certificate = alone(|_| {});
    assert!(!accepts(vec![], &certificate, "server.test", NOW));
}

#[test]
fn it_is_trusted_for_as_long_as_it_says() {
    let certificate = alone(|params| {
        params.not_before = rcgen::date_time_ymd(2026, 5, 1);
        params.not_after = rcgen::date_time_ymd(2026, 7, 1);
    });
    const DAYS: u64 = 86_400;
    for (at, valid) in [(NOW, true), (NOW - 40 * DAYS, false), (NOW + 40 * DAYS, false)] {
        assert_eq!(
            accepts(vec![certificate.clone()], &certificate, "server.test", at),
            valid
        );
    }
}

/// Each as Node 24 decides it.
#[test]
fn it_is_trusted_for_the_use_it_says() {
    use ExtendedKeyUsagePurpose::{Any, ClientAuth, ServerAuth};
    use KeyUsagePurpose::{CrlSign, DigitalSignature, KeyCertSign};
    for (purposes, valid) in [
        (vec![ServerAuth], true),
        (vec![ClientAuth, ServerAuth], true),
        (vec![ClientAuth], false),
        (vec![Any], false),
    ] {
        assert_eq!(
            taken(|params| params.extended_key_usages = purposes.clone()),
            valid,
            "{purposes:?}"
        );
    }
    for (keys, valid) in [
        (vec![DigitalSignature, KeyCertSign], true),
        (vec![KeyCertSign, CrlSign], false),
    ] {
        assert_eq!(taken(|params| params.key_usages = keys.clone()), valid, "{keys:?}");
    }
    let unknown = |critical| {
        let mut extension = CustomExtension::from_oid_content(&[1, 2, 3, 4], b"\x0c\x02hi".to_vec());
        extension.set_criticality(critical);
        extension
    };
    assert!(taken(|params| params.custom_extensions.push(unknown(false))));
    assert!(!taken(|params| params.custom_extensions.push(unknown(true))));
}

#[test]
fn it_may_give_its_name_the_old_way() {
    let common = |name: &str, alternatives: &[&str]| {
        let mut called = DistinguishedName::new();
        called.push(DnType::CommonName, name);
        let alternatives: Vec<_> = alternatives.iter().map(|&name| name.to_owned()).collect();
        taken(|params| {
            params.subject_alt_names = CertificateParams::new(alternatives).unwrap().subject_alt_names;
            params.distinguished_name = called;
        })
    };
    assert!(common("Server.Test", &[]));
    assert!(common("server.test", &["10.0.0.1"]));
    assert!(!common("other.test", &[]));
    // One that names its servers properly is held to that.
    assert!(!common("server.test", &["other.test"]));
}

/// Each as `tls.checkServerIdentity` of Node 24 answers it.
#[test]
fn its_name_may_have_one_star_in_the_first_part() {
    const HOSTS: [&str; 9] = [
        "server.test",
        "a.example.test",
        "ab.example.test",
        "axb.example.test",
        "b.example.test",
        "example.test",
        "a.b.example.test",
        "xn--a.example.test",
        "a.test",
    ];
    for (name, hosts) in [
        (
            "*.example.test",
            &[
                "a.example.test",
                "ab.example.test",
                "axb.example.test",
                "b.example.test",
                "xn--a.example.test",
            ][..],
        ),
        (
            "a*.Example.test",
            &["a.example.test", "ab.example.test", "axb.example.test"],
        ),
        (
            "*b.example.test",
            &["ab.example.test", "axb.example.test", "b.example.test"],
        ),
        ("a*b.example.test", &["ab.example.test", "axb.example.test"]),
        ("*.b.example.test", &["a.b.example.test"]),
        ("a.example.test.", &["a.example.test"]),
        ("*.test", &[]),
        ("*", &[]),
        ("a.*.test", &[]),
        ("*.*.example.test", &[]),
        ("**.example.test", &[]),
        ("*..example.test", &[]),
        ("xn--*.example.test", &[]),
        (".example.test", &[]),
        (" *.example.test", &[]),
        ("*.\u{e4}xample.test", &[]),
    ] {
        let covered: Vec<_> = HOSTS.into_iter().filter(|host| covers(name, host)).collect();
        assert_eq!(covered, hosts, "{name:?}");
    }
}

#[test]
fn a_star_in_the_common_name_is_for_one_part_and_for_the_named_certificate_alone() {
    let common = |alternatives: &[&str]| {
        let alternatives: Vec<_> = alternatives.iter().map(|&name| name.to_owned()).collect();
        alone(|params| {
            params.subject_alt_names = CertificateParams::new(alternatives).unwrap().subject_alt_names;
            params.distinguished_name = DistinguishedName::new();
            params.distinguished_name.push(DnType::CommonName, "*.example.test");
        })
    };
    let certificate = common(&[]);
    let named = || vec![certificate.clone()];
    assert!(accepts(named(), &certificate, "a.example.test", NOW));
    for name in ["example.test", "a.b.example.test", "a.other.test", "127.0.0.1"] {
        assert!(!accepts(named(), &certificate, name, NOW), "{name}");
    }
    // The same name in a certificate that nobody named.
    assert!(!accepts(named(), &common(&[]), "a.example.test", NOW));
    let elsewhere = common(&["server.test"]);
    assert!(!accepts(vec![elsewhere.clone()], &elsewhere, "a.example.test", NOW));
}

#[test]
fn it_must_have_signed_itself() {
    let authority = CertifiedIssuer::self_signed(CertificateParams::default(), KeyPair::generate().unwrap()).unwrap();
    let mut params = CertificateParams::new(["server.test".to_owned()]).unwrap();
    params.distinguished_name.push(DnType::CommonName, "server.test");
    let signed = params.signed_by(&KeyPair::generate().unwrap(), &authority).unwrap();
    // Node wants the one who signed it.
    assert!(!accepts(vec![signed.der().clone()], signed.der(), "server.test", NOW));
}

/// Not as Node, on purpose: rust/DIFFERENCES.md.
#[test]
fn what_an_authority_signed_names_its_server_among_the_alternatives() {
    let authority = CertifiedIssuer::self_signed(
        {
            let mut params = CertificateParams::default();
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            params
        },
        KeyPair::generate().unwrap(),
    )
    .unwrap();
    for (alternatives, valid) in [(vec!["server.test".to_owned()], true), (vec![], false)] {
        let mut params = CertificateParams::new(alternatives).unwrap();
        params.distinguished_name.push(DnType::CommonName, "server.test");
        let signed = params.signed_by(&KeyPair::generate().unwrap(), &authority).unwrap();
        let trusted = vec![authority.as_ref().der().clone()];
        assert_eq!(accepts(trusted, signed.der(), "server.test", NOW), valid);
    }
}
