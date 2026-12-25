//! packages/daemon/test/dashboard-seam-2003.test.ts, "dashboardMount"; the mount cases of
//! dashboard-sessions-2006, dashboard-session-management-2017 and dashboard-lan-2015.

use std::rc::Rc;

use pretty_assertions::assert_eq;

use super::lan::DashboardLanOptions;
use super::options::*;
use super::testing::{Bundle, ON, loopback, security_refusal, with_env};
use DashboardListener::{Lan, Main, TailnetIngress};

const INGRESS_ORIGIN: &str = "https://daemon.example.ts.net";
const OFF: &[(&str, &str)] = &[];

fn option(listeners: &[DashboardListener]) -> DashboardOptions {
    DashboardOptions {
        assets: Bundle::of(&[]),
        listeners: listeners.to_vec(),
        sessions: GivenSessionLimits::default(),
        ingress_origin: Some(INGRESS_ORIGIN.to_owned()),
        lan: None,
    }
}

fn main_at(host: &str, trusted_proxies: &[&str]) -> DashboardBindings {
    DashboardBindings {
        main: MainBinding {
            host: host.to_owned(),
            trusted_proxies: trusted_proxies.iter().map(|&proxy| proxy.to_owned()).collect(),
        },
        tailnet_ingress: true,
    }
}

fn with_ingress() -> DashboardBindings {
    main_at("127.0.0.1", &[])
}

fn mount(option: &DashboardOptions, bindings: &DashboardBindings) -> orrery_base::Result<DashboardMount> {
    with_env(ON, |on| dashboard_mount(Some(option), bindings, on)).map(|mount| mount.expect("mounted"))
}

fn listed(listeners: &[DashboardListener], bindings: &DashboardBindings) -> Vec<DashboardListener> {
    mount(&option(listeners), bindings).unwrap().listeners
}

#[test]
fn mounts_nothing_with_the_flag_off_or_with_no_option() {
    let both = option(&[Main, TailnetIngress]);
    for (env, option) in [(OFF, Some(&both)), (ON, None), (OFF, None)] {
        assert!(with_env(env, |context| dashboard_mount(
            option,
            &with_ingress(),
            context
        )
        .unwrap()
        .is_none()));
    }
}

#[test]
fn does_not_read_the_option_with_the_flag_off_so_a_malformed_or_refused_one_changes_nothing() {
    let malformed = DashboardOptions {
        sessions: GivenSessionLimits {
            idle_ms: Some(-1),
            ..Default::default()
        },
        ..option(&[Main, TailnetIngress])
    };
    let exposed = main_at("0.0.0.0", &["10.0.0.5"]);
    for (option, bindings) in [(&malformed, loopback()), (&option(&[Main]), exposed)] {
        assert!(with_env(OFF, |off| dashboard_mount(Some(option), &bindings, off)
            .unwrap()
            .is_none()));
    }
}

#[test]
fn carries_the_dashboard_on_no_listener_when_the_option_lists_none() {
    let unlisted = DashboardOptions {
        ingress_origin: None,
        ..option(&[])
    };
    let mounted = mount(&unlisted, &with_ingress()).unwrap();
    assert!(mounted.listeners.is_empty());
    // The rest of the option is still resolved, so a caller reads one shape.
    assert!(Rc::ptr_eq(&mounted.assets, &unlisted.assets));
    assert_eq!(mounted.sessions, DASHBOARD_SESSION_LIMITS);
    assert_eq!(
        DASHBOARD_SESSION_LIMITS,
        DashboardSessionLimits {
            idle_ms: 43_200_000,
            absolute_ms: 604_800_000,
            max_sessions: 32,
            max_streams_per_session: 4,
            body_deadline_ms: 10_000,
        }
    );
}

#[test]
fn mounts_only_on_the_listeners_the_option_lists_and_only_on_ones_that_are_open() {
    assert_eq!(listed(&[Main], &with_ingress()), [Main]);
    assert_eq!(listed(&[TailnetIngress], &with_ingress()), [TailnetIngress]);
    assert_eq!(listed(&[TailnetIngress, Main], &with_ingress()), [Main, TailnetIngress]);
    assert!(listed(&[TailnetIngress], &loopback()).is_empty());
    assert_eq!(listed(&[Main, TailnetIngress], &loopback()), [Main]);
    for host in ["127.0.0.1", "::1", "localhost"] {
        assert_eq!(listed(&[Main], &main_at(host, &[])), [Main]);
    }
    assert_eq!(DashboardListener::parse("public"), None);
    for listener in DASHBOARD_LISTENERS {
        assert_eq!(DashboardListener::parse(listener.as_str()), Some(listener));
    }
    // The local network listener (#2015) is listed by name and needs its own settings too.
    let refusal = security_refusal(mount(&option(&[Lan]), &loopback()));
    assert!(refusal.contains("local network listener opens only when"), "{refusal}");
}

#[test]
fn refuses_main_when_it_cannot_be_shown_to_be_loopback_only_whatever_its_name_says() {
    let exposed = [
        main_at("0.0.0.0", &["10.0.0.5"]), // bound off loopback, behind a proxy
        main_at("192.168.1.10", &["10.0.0.5"]),
        main_at("::", &["10.0.0.5"]),
        main_at("127.0.0.1", &["127.0.0.1"]), // bound to loopback, but a reverse proxy is in front of it
        main_at("0.0.0.0", &[]), // never a deployment `validate_deployment` allows; refused here on its own
        main_at("", &[]),
    ];
    for bindings in exposed {
        for listeners in [&[Main][..], &[Main, TailnetIngress]] {
            let refusal = security_refusal(mount(&option(listeners), &bindings));
            assert!(refusal.contains("cannot be shown to be loopback-only"), "{refusal}");
        }
        // Not listed, `main` is not asked about: the ingress alone is still the caller's to choose.
        assert_eq!(listed(&[TailnetIngress], &bindings), [TailnetIngress]);
        assert!(listed(&[], &bindings).is_empty());
    }
}

#[test]
fn takes_session_limits_one_by_one_and_refuses_one_that_is_not_positive() {
    let with = |sessions| {
        let option = DashboardOptions {
            sessions,
            ..option(&[Main])
        };
        mount(&option, &loopback()).map(|mount| mount.sessions)
    };
    let given = GivenSessionLimits {
        idle_ms: Some(60_000),
        max_sessions: Some(2),
        ..Default::default()
    };
    assert_eq!(
        with(given).unwrap(),
        DashboardSessionLimits {
            idle_ms: 60_000,
            max_sessions: 2,
            ..DASHBOARD_SESSION_LIMITS
        }
    );
    let most = |max_sessions| {
        with(GivenSessionLimits {
            max_sessions: Some(max_sessions),
            ..Default::default()
        })
    };
    for bad in [0, -1, i64::MAX] {
        let error = most(bad).unwrap_err();
        assert_eq!(
            error.message(),
            "dashboard session limit maxSessions must be a positive whole number"
        );
        assert_eq!(error.code().to_string(), "CONFIG_INVALID");
    }
    // A session limit above what one list carries (#2017).
    assert_eq!(
        most(1025).unwrap_err().message(),
        "dashboard session limit maxSessions must not exceed 1024"
    );
    assert_eq!(most(1024).unwrap().max_sessions, 1024);
    let crossed = with(GivenSessionLimits {
        idle_ms: Some(2_000),
        absolute_ms: Some(1_000),
        ..Default::default()
    });
    assert_eq!(
        crossed.unwrap_err().message(),
        "dashboard session limit idleMs must not exceed absoluteMs"
    );
}

#[test]
fn needs_the_tailnet_https_origin_to_carry_the_dashboard_on_the_ingress_and_nothing_else() {
    let with = |origin: Option<&str>, listener| {
        let option = DashboardOptions {
            ingress_origin: origin.map(str::to_owned),
            ..option(&[listener])
        };
        mount(&option, &with_ingress())
    };
    for origin in [
        None,
        Some("http://daemon.example.ts.net"),
        Some("https://daemon.example.ts.net/x"),
        Some("https://daemon.example.ts.net/"),
        Some("https://user@daemon.example.ts.net"),
        Some("https://daemon.example.ts.net:443"),
        Some("nope"),
    ] {
        let refusal = security_refusal(with(origin, TailnetIngress));
        assert!(refusal.contains("ingressOrigin"), "{refusal}");
    }
    let mounted = with(Some(INGRESS_ORIGIN), TailnetIngress).unwrap();
    assert_eq!(mounted.ingress_origin.as_deref(), Some(INGRESS_ORIGIN));
    // `main` alone needs no ingress origin.
    assert_eq!(with(None, Main).unwrap().ingress_origin, None);
}

#[test]
fn opens_no_local_network_listener_unless_the_flag_the_listing_and_the_settings_all_say_so() {
    let with = |listeners: &[DashboardListener], lan: Option<DashboardLanOptions>| DashboardOptions {
        lan,
        ..option(listeners)
    };
    let settings = || Some(super::lan_test::lan_option());
    let off = with_env(OFF, |off| {
        dashboard_mount(Some(&with(&[Lan], settings())), &loopback(), off)
    });
    assert!(off.unwrap().is_none());
    assert_eq!(mount(&with(&[Lan], settings()), &loopback()).unwrap().listeners, [Lan]);
    // Both or neither: listed without settings, or settings without the listing, refuse the start.
    security_refusal(mount(&with(&[Lan], None), &loopback()));
    security_refusal(mount(&with(&[Main], settings()), &loopback()));
}
