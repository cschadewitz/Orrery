//! From packages/daemon/test/runtime-activity.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{OrreryError, Result, Subscription};
use orrery_control::runtime_activity::{ActivitySnapshot, PreparedFence, RuntimeActivity};
use orrery_protocol::RuntimeActivityReason as Reason;
use pretty_assertions::assert_eq;

fn idle() -> Result<ActivitySnapshot> {
    Ok(ActivitySnapshot {
        available: true,
        active: Vec::new(),
    })
}

fn bound() -> RuntimeActivity {
    let activity = RuntimeActivity::new();
    activity.bind(idle, || false).unwrap();
    activity
}

fn busy(reason: Reason) -> PreparedFence {
    PreparedFence {
        held: false,
        active: vec![reason],
    }
}

fn held() -> PreparedFence {
    PreparedFence {
        held: true,
        active: Vec::new(),
    }
}

fn refusal<T>(answer: Result<T>) -> String {
    answer.err().expect("a refusal").message().to_owned()
}

#[test]
fn owns_producer_lifetimes_and_refuses_new_entries_until_its_owner_resumes() {
    let activity = bound();
    let work = activity.enter(Reason::Dispatch, false).unwrap();
    assert_eq!(activity.prepare("owner", None).unwrap(), busy(Reason::Dispatch));
    drop(work);
    assert_eq!(activity.prepare("owner", None).unwrap(), held());
    assert!(refusal(activity.enter(Reason::Callback, false)).contains("closed"));
    assert!(refusal(activity.resume("foreign")).contains("owner changed"));
    assert!(refusal(activity.prepare("foreign", None)).contains("Another updater"));
    activity.resume("owner").unwrap();
    drop(activity.enter(Reason::Callback, false).unwrap());
}

#[test]
fn sees_work_that_starts_while_the_sources_are_read() {
    let activity = RuntimeActivity::new();
    let work: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let entered = Cell::new(false);
    let (own, started) = (activity.clone(), work.clone());
    let sources = move || {
        if !entered.replace(true) {
            *started.borrow_mut() = Some(own.enter(Reason::Renewal, false)?);
        }
        idle()
    };
    activity.bind(sources, || false).unwrap();
    assert_eq!(activity.prepare("owner", None).unwrap(), busy(Reason::Renewal));
    work.take();
    assert_eq!(activity.prepare("owner", None).unwrap(), held());
}

#[test]
fn refuses_missing_failing_or_closed_proof_without_opening_an_owned_fence() {
    assert!(!RuntimeActivity::new().prepare("owner", None).unwrap().held);
    let available = Rc::new(Cell::new(true));
    let activity = RuntimeActivity::new();
    let known = available.clone();
    let sources = move || {
        if known.get() {
            idle()
        } else {
            Err(OrreryError::plain("unknown"))
        }
    };
    activity.bind(sources, || false).unwrap();
    assert!(refusal(activity.bind(idle, || false)).contains("already bound"));
    assert!(activity.prepare("owner", None).unwrap().held);
    available.set(false);
    assert!(refusal(activity.resume("owner")).contains("unavailable"));
    assert!(refusal(activity.enter(Reason::Dispatch, false)).contains("closed"));
    available.set(true);
    activity.close();
    assert!(refusal(activity.resume("owner")).contains("unavailable"));
}

#[test]
fn closes_new_admissions_while_existing_work_drains_then_seals_all_entry() {
    let activity = bound();
    let work = activity.enter(Reason::Execution, false).unwrap();
    assert!(activity.begin_drain("owner").unwrap());
    assert!(refusal(activity.enter(Reason::Dispatch, true)).contains("closed"));
    for reason in [
        Reason::Callback,
        Reason::Renewal,
        Reason::Dispatch,
        Reason::Continuation,
        Reason::Recovery,
    ] {
        drop(activity.enter(reason, false).unwrap());
    }
    assert!(!activity.prepare("owner", None).unwrap().held);
    drop(work);
    assert!(activity.prepare("owner", None).unwrap().held);
    assert!(refusal(activity.enter(Reason::Callback, false)).contains("closed"));
    activity.resume("owner").unwrap();
    drop(activity.enter(Reason::Dispatch, true).unwrap());
}

#[test]
fn rejects_an_old_observation_even_when_the_work_since_has_finished() {
    let activity = bound();
    activity.begin_drain("owner").unwrap();
    let observed = activity.revision();
    drop(activity.enter(Reason::Continuation, false).unwrap());
    assert_eq!(
        activity.prepare("owner", Some(observed)).unwrap(),
        busy(Reason::Unavailable)
    );
    assert!(activity.prepare("owner", Some(activity.revision())).unwrap().held);
}
