//! The session table and the sign-in limiter: the unit cases of
//! packages/daemon/test/dashboard-sessions-2006, dashboard-session-management-2017 and
//! dashboard-lifecycle-2006.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Clock, FakeClock, iso_from_ms};
use orrery_js::{buffer, regexp};
use pretty_assertions::assert_eq;

use super::options::DashboardListener::{Main, TailnetIngress};
use super::options::{DASHBOARD_SESSION_LIMITS, DashboardSessionLimits};
use super::sessions::*;

const WHO: SessionPrincipal<'static> = SessionPrincipal {
    id: "viewer",
    credential_id: "AAAAAAAAAAAA",
    expires_at: None,
};

type Ended = Rc<RefCell<Vec<String>>>;

/// A table whose clock starts at 0, and what it says about the sessions it ends.
fn table(
    max_sessions: i64,
    name: impl Fn(&DashboardSession) -> String + 'static,
) -> (DashboardSessions, FakeClock, Ended) {
    let clock = FakeClock::at(0);
    let ended = Ended::default();
    let limits = DashboardSessionLimits {
        idle_ms: 1_000,
        absolute_ms: 5_000,
        max_sessions,
        ..DASHBOARD_SESSION_LIMITS
    };
    let told = ended.clone();
    let on_end = Rc::new(move |session: &Rc<DashboardSession>, why: SessionEnd| {
        told.borrow_mut().push(format!("{}{}", name(session), why.as_str()));
    });
    (
        DashboardSessions::new(limits, Rc::new(clock.clone()), on_end),
        clock,
        ended,
    )
}

fn reason(result: Result<Rc<DashboardSession>, NoSession>) -> SessionMiss {
    result.unwrap_err().reason
}

#[test]
fn issues_a_new_256_bit_id_at_every_sign_in_and_binds_it_to_the_listener() {
    let (sessions, clock, _) = table(2, |_| String::new());
    let (a, session) = sessions.open(WHO, Main, None);
    let (b, _) = sessions.open(WHO, Main, None);
    assert!(regexp!(r"^[A-Za-z0-9_-]{43}$").test(&a));
    assert_ne!(a, b);
    // The session itself never holds the cookie value.
    assert!(!format!("{session:?}").contains(&a));
    assert!(sessions.resolve(&a, Main).is_ok());
    assert_eq!(reason(sessions.resolve(&a, TailnetIngress)), SessionMiss::Listener);
    clock.set(1);
    let digest = buffer::to_base64url(&orrery_sys::crypto::sha256(&a));
    assert_eq!(reason(sessions.resolve(&digest, Main)), SessionMiss::Unknown);
    assert_eq!(reason(sessions.resolve("not-a-cookie", Main)), SessionMiss::Malformed);
}

#[test]
fn ends_a_session_when_idle_at_its_absolute_end_and_never_past_the_credentials_expiry() {
    let (sessions, clock, ended) = table(2, |_| String::new());
    let (idle, _) = sessions.open(WHO, Main, None);
    for at in [999, 1_998] {
        clock.set(at);
        assert!(sessions.resolve(&idle, Main).is_ok());
    }
    clock.set(2_998);
    assert_eq!(reason(sessions.resolve(&idle, Main)), SessionMiss::Idle);

    clock.set(0);
    let (absolute, _) = sessions.open(WHO, Main, None);
    for at in (900..5_000).step_by(900) {
        clock.set(at);
        assert!(sessions.resolve(&absolute, Main).is_ok());
    }
    clock.set(5_000);
    let lapsed = sessions.resolve(&absolute, Main).unwrap_err();
    assert_eq!(lapsed.reason, SessionMiss::Expired);
    assert_eq!(lapsed.session.unwrap().credential_id, "AAAAAAAAAAAA");

    clock.set(0);
    fn until(at: &str) -> SessionPrincipal<'_> {
        SessionPrincipal {
            expires_at: Some(at),
            ..WHO
        }
    }
    let at = iso_from_ms(500);
    let (capped, session) = sessions.open(until(&at), Main, None);
    assert_eq!(session.expires_at, 500);
    clock.set(500);
    assert_eq!(reason(sessions.resolve(&capped, Main)), SessionMiss::Expired);
    assert_eq!(*ended.borrow(), ["idle", "expired", "expired"]);
    // An expiry that names no time ends the session at once.
    assert_eq!(sessions.open(until("never"), Main, None).1.expires_at, 500);
}

#[test]
fn holds_at_most_max_sessions_and_ends_the_one_used_least_recently_to_make_room() {
    let (sessions, clock, ended) = table(2, |session| format!("{} ", session.principal));
    let named = |id| SessionPrincipal { id, ..WHO };
    let (first, _) = sessions.open(named("first"), Main, None);
    clock.set(1);
    let (second, _) = sessions.open(named("second"), Main, None);
    clock.set(2);
    sessions.resolve(&first, Main).unwrap();
    sessions.open(named("third"), Main, None);
    assert_eq!(sessions.size(), 2);
    assert_eq!(*ended.borrow(), ["second evicted"]);
    assert!(sessions.resolve(&second, Main).is_err());
    assert!(sessions.resolve(&first, Main).is_ok());
}

#[test]
fn draws_a_public_id_apart_from_the_cookie_lists_without_touching_and_revokes_by_it() {
    let (sessions, clock, ended) = table(3, |session| format!("{} ", session.id));
    let (a, first) = sessions.open(WHO, Main, Some("127.0.0.9"));
    let (b, second) = sessions.open(WHO, Main, None);
    assert!(regexp!(r"^ds_[A-Za-z0-9_-]{16}$").test(&first.id));
    assert_ne!(first.id, second.id);
    assert!(!first.id.contains(&a[..16]));
    assert_eq!(first.remote.as_deref(), Some("127.0.0.9"));
    assert_eq!(second.remote, None);
    clock.set(500);
    assert!(sessions.resolve(&b, Main).is_ok());
    // The most recently used first; listing is no use of a session.
    let listed = sessions.list();
    assert!(Rc::ptr_eq(&listed[0], &second) && Rc::ptr_eq(&listed[1], &first));
    assert_eq!(sessions.list()[1].last_used_at.get(), 0);
    assert!(Rc::ptr_eq(&sessions.revoke(&first.id).unwrap(), &first));
    assert!(sessions.revoke(&first.id).is_none());
    assert_eq!(reason(sessions.resolve(&a, Main)), SessionMiss::Unknown);
    // An end it was asked for is the caller's to audit.
    assert!(ended.borrow().is_empty());
    // Idle sessions leave the list, told as idle.
    clock.set(1_600);
    assert!(sessions.list().is_empty());
    assert_eq!(*ended.borrow(), [format!("{} idle", second.id)]);
}

/// What an open event stream asks (#2007): it does not count as a use.
#[test]
fn says_whether_a_session_is_alive_without_touching_it() {
    let (sessions, clock, ended) = table(3, |_| String::new());
    let (value, session) = sessions.open(WHO, Main, None);
    clock.set(999);
    assert!(sessions.alive(&session));
    clock.set(1_000);
    assert!(!sessions.alive(&session));
    assert_eq!(*ended.borrow(), ["idle"]);
    assert!(!sessions.alive(&session));
    assert_eq!(ended.borrow().len(), 1);
    let (_, closed) = sessions.open(WHO, Main, None);
    assert!(sessions.close(Some(&value)).is_none());
    assert!(sessions.revoke(&closed.id).is_some());
    assert!(!sessions.alive(&closed));
}

#[test]
fn refuses_the_sixth_failure_a_minute_from_one_address_and_the_31st_from_the_daemon() {
    let clock = FakeClock::at(0);
    let limiter = SignInLimiter::new(SIGN_IN_LIMITS, Rc::new(clock.clone()));
    for _ in 0..5 {
        assert_eq!(limiter.retry_after("10.0.0.1"), None);
        limiter.failed("10.0.0.1");
        clock.advance(1_000);
    }
    assert_eq!(clock.now(), 5_000);
    assert_eq!(limiter.retry_after("10.0.0.1"), Some(55));
    assert_eq!(limiter.retry_after("10.0.0.2"), None);
    clock.set(60_001);
    assert_eq!(limiter.retry_after("10.0.0.1"), None);
    for i in 0..30 {
        limiter.failed(&format!("10.1.0.{i}"));
    }
    assert_eq!(limiter.retry_after("10.9.9.9"), Some(60));
}

#[test]
fn gives_a_slot_back_on_success_and_counts_a_failure_exactly_once() {
    let limits = SignInLimits {
        per_address: 2,
        per_daemon: 3,
        window_ms: 60_000,
    };
    let limiter = SignInLimiter::new(limits, Rc::new(FakeClock::at(0)));
    let a = limiter.reserve("10.0.0.1").ok().unwrap();
    let b = limiter.reserve("10.0.0.1").ok().unwrap();
    assert_eq!(limiter.reserve("10.0.0.1").err(), Some(1));
    // The daemon-wide limit counts slots in flight too.
    let c = limiter.reserve("10.0.0.2").ok().unwrap();
    assert_eq!(limiter.reserve("10.0.0.3").err(), Some(1));
    a.succeeded();
    a.failed();
    c.succeeded();
    assert!(limiter.reserve("10.0.0.3").is_ok());
    b.failed();
    b.failed();
    // One failure recorded, one slot (0.0.3's) still held: one more from 10.0.0.1 fits.
    assert!(limiter.reserve("10.0.0.1").is_ok());
}
