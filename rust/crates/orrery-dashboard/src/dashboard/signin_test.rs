//! The table of approve-in-app sign-in: the unit cases of
//! packages/daemon/test/dashboard-signin-2018 and dashboard-signin-changed-2018. A listener that
//! throws has no counterpart: one here cannot fail.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{Clock, FakeClock, iso_from_ms};
use orrery_js::regexp;
use orrery_testkit::{local, local_paused};
use pretty_assertions::assert_eq;

use super::options::DashboardListener::{Main, TailnetIngress};
use super::signin::*;

const LIMITS: SignInRequestLimits = SignInRequestLimits {
    ttl_ms: 1_000,
    max_waiting: 3,
    max_wrong_answers: 3,
};

type Told = Rc<RefCell<Vec<String>>>;

fn table(clock: Rc<dyn Clock>) -> (Rc<DashboardSignIns>, Told) {
    let ended = Told::default();
    let told = ended.clone();
    let on_end = Rc::new(move |request: &Rc<SignInRequest>, why: SignInEnd| {
        told.borrow_mut().push(format!("{} {}", request.code, why.as_str()));
    });
    (DashboardSignIns::new(LIMITS, clock, on_end), ended)
}

fn at_zero() -> (Rc<DashboardSignIns>, Told, FakeClock) {
    let clock = FakeClock::at(0);
    let (table, ended) = table(Rc::new(clock.clone()));
    (table, ended, clock)
}

fn why(ended: &Told) -> Vec<String> {
    let ended = ended.borrow();
    ended.iter().map(|line| line[9..].to_owned()).collect()
}

#[test]
fn draws_codes_from_the_alphabet_compares_every_code_and_counts_wrong_answers_against_each() {
    local(async {
        let (table, ended, _) = at_zero();
        let a = table.start(Main, Some("127.0.0.9"), None).unwrap();
        let b = table.start(Main, None, None).unwrap();
        assert!(regexp!(r"^[23456789ABCDEFGHJKMNPQRSTUVWXYZ]{8}$").test(&a.request.code));
        assert_ne!(a.request.code, b.request.code);
        assert_eq!(a.request.remote.as_deref(), Some("127.0.0.9"));
        assert!(table.answer("not a code", true).is_none());
        assert_eq!((a.request.wrong(), b.request.wrong()), (1, 1));
        let typed = format!("{} {}", b.request.code[..4].to_lowercase(), &b.request.code[4..]);
        assert!(Rc::ptr_eq(&table.answer(&typed, true).unwrap(), &b.request));
        assert_eq!(b.request.state(), SignInState::Approving);
        // Approving is not waiting: a second approval of the same code finds nothing.
        assert!(table.answer(&b.request.code, true).is_none());
        assert!(table.approved(&b.request, "AAAAAAAAAAAA"));
        assert_eq!(b.request.credential_id().as_deref(), Some("AAAAAAAAAAAA"));
        assert!(table.claim(&a.value, Main).is_none());
        assert!(table.claim(&b.value, TailnetIngress).is_none());
        assert!(Rc::ptr_eq(&table.claim(&b.value, Main).unwrap(), &b.request));
        assert!(table.claim(&b.value, Main).is_none());
        assert!(table.answer("2222-2222", false).is_none());
        assert_eq!(*ended.borrow(), [format!("{} voided", a.request.code)]);
    });
}

#[test]
fn holds_at_most_max_waiting_and_refuses_an_approval_that_outlived_its_request() {
    local(async {
        let (table, ended, clock) = at_zero();
        let first = table.start(Main, None, None).unwrap();
        table.start(Main, None, None).unwrap();
        let third = table.start(Main, None, None).unwrap();
        assert_eq!(table.start(Main, None, None).err(), Some(SignInTableFull));
        let approving = table.answer(&third.request.code, true).unwrap();
        clock.set(1_000);
        assert!(!table.approved(&approving, "AAAAAAAAAAAA"));
        assert_eq!(table.lookup(Some(&first.value), Main).err(), Some(SignInMiss::Unknown));
        assert_eq!(why(&ended), ["expired", "expired", "expired"]);
        assert_eq!(table.size(), 0);
        let unknown = "x".repeat(43);
        assert_eq!(table.lookup(Some(&unknown), Main).err(), Some(SignInMiss::Unknown));
        assert_eq!(table.lookup(Some("short"), Main).err(), Some(SignInMiss::Malformed));
        assert_eq!(table.lookup(None, Main).err(), Some(SignInMiss::Malformed));
    });
}

#[test]
fn tells_its_listeners_when_the_waiting_list_moved_and_not_otherwise() {
    local(async {
        let (table, _, clock) = at_zero();
        let heard = Told::default();
        let told = heard.clone();
        let listening = table.on_change(move |change| told.borrow_mut().push(change.at.clone()));
        let count = || heard.take().len();

        let a = table.start(Main, Some("192.0.2.10"), None).unwrap();
        assert_eq!(heard.take(), ["1970-01-01T00:00:00.000Z"]);

        // Asking again from the same browser replaces its request: one change for the swap.
        let again = table.start(Main, Some("192.0.2.10"), Some(&a.value)).unwrap();
        assert_eq!(count(), 1);

        // A wrong code that voids nothing changes nothing `pending` shows.
        assert!(table.answer("2222-2222", true).is_none());
        assert_eq!(count(), 0);

        // Approving takes it off the waiting list; a failed issue puts it back.
        let approving = table.answer(&again.request.code, true).unwrap();
        assert_eq!(count(), 1);
        assert!(table.waiting().is_empty());
        table.failed(&approving);
        assert_eq!(count(), 1);
        table.failed(&approving);
        assert_eq!(count(), 0);

        // Approved, then claimed: the claim moves nothing that was waiting.
        table.answer(&again.request.code, true);
        assert!(table.approved(&approving, "AAAAAAAAAAAA"));
        count();
        assert!(Rc::ptr_eq(&table.claim(&again.value, Main).unwrap(), &approving));
        assert_eq!(count(), 0);

        let b = table.start(Main, None, None).unwrap();
        count();
        assert!(Rc::ptr_eq(&table.answer(&b.request.code, false).unwrap(), &b.request));
        assert_eq!(count(), 1);

        // The third wrong answer voids the one waiting: that is a change.
        table.start(Main, None, None).unwrap();
        count();
        table.answer("2222-2222", true);
        table.answer("2222-2222", true);
        assert_eq!(count(), 0);
        table.answer("2222-2222", true);
        assert_eq!(count(), 1);

        // An ended request found by its cookie is a change too.
        let d = table.start(Main, None, None).unwrap();
        count();
        clock.set(1_000);
        assert_eq!(table.lookup(Some(&d.value), Main).err(), Some(SignInMiss::Expired));
        assert_eq!(count(), 1);

        listening.end();
        assert!(table.start(Main, None, None).is_ok());
        assert_eq!(count(), 0);
        table.close();
    });
}

/// `Date.now` under Vitest's fake timers: it moves with the paused runtime.
struct Paused(tokio::time::Instant);

impl Clock for Paused {
    fn now(&self) -> i64 {
        i64::try_from(self.0.elapsed().as_millis()).unwrap()
    }
}

#[test]
fn hears_an_expiry_when_it_happens_by_its_own_timer_and_stops_with_close() {
    local_paused(async {
        let pass = async |ms| tokio::time::sleep(Duration::from_millis(ms)).await;
        let (table, ended) = table(Rc::new(Paused(tokio::time::Instant::now())));
        let heard = Told::default();
        let told = heard.clone();
        table
            .on_change(move |change| told.borrow_mut().push(change.at.clone()))
            .detach();
        table.start(Main, None, None).unwrap();
        pass(400).await;
        table.start(Main, None, None).unwrap();
        heard.take();
        pass(599).await;
        assert!(heard.borrow().is_empty());
        pass(2).await;
        assert_eq!(why(&ended), ["expired"]);
        assert_eq!(heard.borrow().len(), 1);
        assert!(heard.borrow()[0] >= iso_from_ms(1_000));
        // The timer moved on to the second request's end.
        pass(400).await;
        assert_eq!(why(&ended), ["expired", "expired"]);
        assert_eq!(heard.borrow().len(), 2);

        table.start(Main, None, None).unwrap();
        table.close();
        heard.take();
        pass(5_000).await;
        assert!(heard.borrow().is_empty());
        assert_eq!(ended.borrow().len(), 2);
    });
}
