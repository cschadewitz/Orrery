//! The queue on its own: packages/engine/test/session-slots.test.ts. What that file tests through
//! the orchestrator is in tests/session_slots.rs.

use std::cell::{Cell, RefCell};

use orrery_base::AbortController;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::*;

fn view(slots: &SessionSlots) -> Value {
    serde_json::to_value(slots.view()).unwrap()
}

fn in_use_of(slots: &SessionSlots) -> Value {
    view(slots)["inUse"].clone()
}

fn caps(daemon: Option<i64>, agent: Option<i64>, host: Option<i64>) -> SessionSlotCaps {
    SessionSlotCaps {
        daemon,
        agent,
        host,
        ..Default::default()
    }
}

fn request(agent: &str, host: &str, caps: SessionSlotCaps) -> SessionSlotRequest {
    SessionSlotRequest::new(agent, host, move || caps.clone())
}

fn to_remote(agent: &str, remote: &str, cap: i64) -> SessionSlotRequest {
    let caps = SessionSlotCaps {
        remote: Some(cap),
        ..Default::default()
    };
    SessionSlotRequest {
        remote_id: Some(remote.to_owned()),
        ..request(agent, "local", caps)
    }
}

type Reasons = Rc<RefCell<Vec<String>>>;

fn reasons() -> (Reasons, OnWait) {
    let reasons = Reasons::default();
    let on_wait: OnWait = Rc::new({
        let reasons = reasons.clone();
        move |reason| {
            reasons.borrow_mut().push(reason);
            Box::pin(async { Ok(()) })
        }
    });
    (reasons, on_wait)
}

/// Let everything that can go on now go on: `setTimeout(r, 0)`.
async fn settled() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

fn run(test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    runtime.block_on(tokio::task::LocalSet::new().run_until(test));
}

/// Whether the wait ended with a slot, and on which remote.
fn granted(waiting: &Promise<Result<SessionSlot>>) -> Option<Option<String>> {
    waiting
        .peek()
        .map(|slot| slot.unwrap().remote_id().map(ToOwned::to_owned))
}

#[test]
fn is_unlimited_when_no_cap_is_set_and_still_counts_what_is_open() {
    let slots = SessionSlots::default();
    let held: Vec<_> = (0..50)
        .map(|_| {
            slots
                .try_acquire(&request("a", "local", SessionSlotCaps::default()))
                .unwrap()
        })
        .collect();
    assert_eq!(
        view(&slots),
        json!({
            "limits": { "agents": {}, "hosts": {} },
            "inUse": { "total": 50, "agents": { "a": 50 }, "hosts": { "local": 50 }, "remotes": {} },
            "queued": 0,
            "teardownUnconfirmed": 0,
        })
    );
    for slot in held {
        slot.release();
    }
    assert_eq!(
        in_use_of(&slots),
        json!({ "total": 0, "agents": {}, "hosts": {}, "remotes": {} })
    );
}

#[test]
fn queues_at_a_full_cap_says_which_and_grants_on_release() {
    run(async {
        let slots = SessionSlots::default();
        let at_host = || request("a", "box-b", caps(None, None, Some(2)));
        let first = slots.try_acquire(&at_host()).unwrap();
        slots.try_acquire(&at_host()).unwrap();
        let (reasons, on_wait) = reasons();
        let third = slots.acquire(SessionSlotRequest {
            on_wait: Some(on_wait),
            ..at_host()
        });
        settled().await;
        assert!(!third.is_settled());
        assert_eq!(
            *reasons.borrow(),
            ["waiting for an agent slot: 2 of 2 in use on host box-b"]
        );
        assert_eq!(slots.view().queued, 1);
        first.release();
        first.release(); // idempotent: a second release must not free a second slot
        third.await.unwrap();
        assert_eq!((slots.view().in_use.total, slots.view().queued), (2, 0));
    });
}

#[test]
fn applies_every_cap_a_request_is_subject_to_and_names_the_one_that_is_full() {
    run(async {
        let slots = SessionSlots::default();
        let capped = caps(Some(3), Some(1), Some(2));
        let free = caps(Some(3), None, Some(2));
        assert!(slots.try_acquire(&request("a", "h1", capped.clone())).is_some());
        // Agent `a` is at its cap of 1, though the host and the daemon have room.
        assert!(slots.try_acquire(&request("a", "h1", capped)).is_none());
        assert!(slots.try_acquire(&request("b", "h1", free.clone())).is_some());
        // Host h1 is now full for `b` as well.
        assert!(slots.try_acquire(&request("b", "h1", free.clone())).is_none());
        assert!(slots.try_acquire(&request("b", "h2", free.clone())).is_some());
        // Three open: the daemon is full for anyone.
        let (reasons, on_wait) = reasons();
        let _waiting = slots.acquire(SessionSlotRequest {
            on_wait: Some(on_wait),
            ..request("c", "h3", free)
        });
        settled().await;
        assert_eq!(
            *reasons.borrow(),
            ["waiting for an agent slot: 3 of 3 in use on this daemon"]
        );
    });
}

#[test]
fn does_not_let_a_newcomer_overtake_a_queued_step_for_the_same_cap_but_lets_unrelated_caps_go() {
    run(async {
        let slots = SessionSlots::default();
        let one = |agent: &str, host: &str| request(agent, host, caps(None, None, Some(1)));
        let held = slots.try_acquire(&one("a", "h1")).unwrap();
        let queued = slots.acquire(one("a", "h1"));
        settled().await;
        // h1 is full and a step is queued for it, so a newcomer for h1 queues too...
        assert!(slots.try_acquire(&one("b", "h1")).is_none());
        // ...while a step bound for another host is not held up.
        assert!(slots.try_acquire(&one("b", "h2")).is_some());
        held.release();
        settled().await;
        assert!(granted(&queued).is_some());
    });
}

#[test]
fn orders_plan_steps_by_priority_and_everything_else_by_age_merged_by_age() {
    run(async {
        let slots = SessionSlots::default();
        let one = || request("x", "local", caps(Some(1), None, None));
        let held = slots.try_acquire(&one()).unwrap();
        let order = Rc::new(RefCell::new(Vec::new()));
        let wait = |name: &'static str, priority: Option<f64>| {
            let waiting = slots.acquire(SessionSlotRequest { priority, ..one() });
            let order = order.clone();
            orrery_base::spawn(async move {
                let slot = waiting.await.unwrap();
                order.borrow_mut().push(name);
                slot.release();
            });
        };
        wait("plan-low", Some(1.0)); // oldest
        wait("adhoc-1", None);
        wait("plan-high", Some(9.0));
        wait("adhoc-2", None);
        settled().await;
        held.release();
        settled().await;
        settled().await;
        // The oldest waiter is a plan step, so the plan side goes first and its *best* step goes;
        // the plan side's oldest is still older than adhoc-1, so it goes again; then age.
        assert_eq!(*order.borrow(), ["plan-high", "plan-low", "adhoc-1", "adhoc-2"]);
    });
}

#[test]
fn releases_a_waiter_on_abort_without_ever_holding_a_slot() {
    run(async {
        let slots = SessionSlots::default();
        let one = || request("a", "local", caps(Some(1), None, None));
        let held = slots.try_acquire(&one()).unwrap();
        let abort = AbortController::new();
        let waiting = slots.acquire(SessionSlotRequest {
            signal: Some(abort.signal()),
            ..one()
        });
        settled().await;
        assert_eq!(slots.view().queued, 1);
        abort.abort_default();
        assert!(waiting.await.unwrap_err().is(ErrorCode::Cancelled));
        assert_eq!((slots.view().in_use.total, slots.view().queued), (1, 0));
        // One that comes with an aborted signal never queues.
        let late = slots.acquire(SessionSlotRequest {
            signal: Some(abort.signal()),
            ..one()
        });
        assert!(late.peek().unwrap().unwrap_err().is(ErrorCode::Cancelled));
        held.release();
        assert_eq!(slots.view().in_use.total, 0);
    });
}

#[test]
fn ends_a_wait_at_its_deadline_naming_the_last_reason_and_lets_the_next_waiter_go() {
    run(async {
        let slots = SessionSlots::default();
        let _held = slots
            .try_acquire(&request("a", "h1", caps(None, None, Some(1))))
            .unwrap();
        let late = slots.acquire(SessionSlotRequest {
            deadline_ms: Some(100),
            ..request("a", "h1", caps(Some(9), None, Some(1)))
        });
        // Behind it only for the host.
        let behind = slots.acquire(request("b", "h1", caps(None, None, Some(1))));
        tokio::time::sleep(Duration::from_millis(99)).await;
        assert!(!late.is_settled());
        let error = late.await.unwrap_err();
        assert!(error.is(ErrorCode::StepTimeout));
        assert_eq!(
            error.message(),
            "no agent slot within 100ms (limits.agentSlotWaitMs): waiting for an agent slot: 1 of 1 in use on host h1"
        );
        assert_eq!(slots.view().queued, 1);
        assert!(!behind.is_settled());
    });
}

#[test]
fn counts_sessions_per_remote_daemon_against_that_remotes_cap_apart_from_other_remotes() {
    run(async {
        let slots = SessionSlots::default();
        let held = slots.try_acquire(&to_remote("r", "box-a", 2)).unwrap();
        assert!(slots.try_acquire(&to_remote("r", "box-a", 2)).is_some());
        assert!(slots.try_acquire(&to_remote("r", "box-a", 2)).is_none());
        // Another remote, and a session to no remote, are not held up by box-a's cap.
        assert!(slots.try_acquire(&to_remote("r", "box-b", 2)).is_some());
        let to_none = SessionSlotRequest {
            remote_id: None,
            ..to_remote("r", "", 2)
        };
        assert!(slots.try_acquire(&to_none).is_some());
        let (reasons, on_wait) = reasons();
        let waiting = slots.acquire(SessionSlotRequest {
            on_wait: Some(on_wait),
            ..to_remote("r", "box-a", 2)
        });
        settled().await;
        assert_eq!(
            *reasons.borrow(),
            ["waiting for an agent slot: 2 of 2 in use on remote box-a (its limits.maxAgentSessions)"]
        );
        held.release();
        settled().await;
        assert!(granted(&waiting).is_some());
    });
}

#[test]
fn re_reads_caps_so_a_cap_raised_while_steps_wait_lets_them_go_on_the_next_pump() {
    run(async {
        let slots = SessionSlots::default();
        let cap = Rc::new(Cell::new(1));
        let one = || {
            let cap = cap.clone();
            SessionSlotRequest::new("a", "local", move || caps(Some(cap.get()), None, None))
        };
        slots.try_acquire(&one()).unwrap();
        let waiting = slots.acquire(one());
        settled().await;
        assert!(!waiting.is_settled());
        cap.set(2);
        slots.pump();
        settled().await;
        assert!(granted(&waiting).is_some());
    });
}

#[test]
fn hands_the_slot_over_only_after_the_last_reason_has_landed() {
    run(async {
        let slots = SessionSlots::default();
        let one = |limit| request("a", "local", caps(Some(limit), None, None));
        let held = slots.try_acquire(&one(1)).unwrap();
        let (landed, landing) = Promise::<()>::with_resolver();
        let waiting = slots.acquire(SessionSlotRequest {
            on_wait: Some(Rc::new(move |_| {
                let landed = landed.clone();
                Box::pin(async move {
                    landed.await;
                    Err(OrreryError::plain("the caller could not record it"))
                })
            })),
            ..one(1)
        });
        settled().await;
        held.release();
        settled().await;
        // The slot is taken for it, so no newcomer gets it, and the waiter does not go on yet.
        assert_eq!((slots.view().in_use.total, slots.view().queued), (1, 0));
        assert!(!waiting.is_settled());
        landing.resolve(());
        waiting.await.unwrap();
    });
}

// ------------------------------------------------------------------ pools (#1237)

type MemberCaps = &'static [(&'static str, i64)];

fn pooled(remotes: &[&str], caps: MemberCaps) -> SessionSlotRequest {
    let cap_of = Rc::new(move |id: &str| caps.iter().find(|(own, _)| *own == id).map(|(_, cap)| *cap));
    let slot_caps = SessionSlotCaps {
        pool_member: Some(cap_of),
        ..Default::default()
    };
    SessionSlotRequest {
        pool: Some(SlotPool {
            id: "builders".to_owned(),
            remotes: remotes.iter().map(ToString::to_string).collect(),
            draining: None,
        }),
        ..request("w", "local", slot_caps)
    }
}

type Draining = Rc<RefCell<Vec<&'static str>>>;

fn draining(remotes: &[&str], caps: MemberCaps, draining: &Draining) -> SessionSlotRequest {
    let mut request = pooled(remotes, caps);
    let draining = draining.clone();
    if let Some(pool) = &mut request.pool {
        pool.draining = Some(Rc::new(move || {
            draining.borrow().iter().map(ToString::to_string).collect()
        }));
    }
    request
}

fn remote(slot: Option<SessionSlot>) -> Option<String> {
    slot.unwrap().remote_id().map(ToOwned::to_owned)
}

#[test]
fn grants_on_the_least_used_member_with_room_the_first_listed_on_a_tie_and_names_it() {
    let slots = SessionSlots::default();
    let step = || pooled(&["a", "b"], &[("a", 2), ("b", 2)]);
    for expected in ["a", "b", "a"] {
        assert_eq!(remote(slots.try_acquire(&step())).as_deref(), Some(expected));
    }
    // A member's slots count against that remote, as a session sent to it by profile would.
    assert!(slots.try_acquire(&to_remote("x", "a", 2)).is_none());
    assert_eq!(remote(slots.try_acquire(&step())).as_deref(), Some("b"));
    assert!(slots.try_acquire(&step()).is_none());
}

#[test]
fn waits_when_every_member_is_full_saying_so_and_takes_the_first_member_that_frees() {
    run(async {
        let slots = SessionSlots::default();
        let step = || pooled(&["a", "b"], &[("a", 1), ("b", 1)]);
        slots.try_acquire(&step()).unwrap();
        let on_b = slots.try_acquire(&step()).unwrap();
        let (reasons, on_wait) = reasons();
        let waiting = slots.acquire(SessionSlotRequest {
            on_wait: Some(on_wait),
            ..step()
        });
        settled().await;
        assert_eq!(
            *reasons.borrow(),
            [
                "waiting for an agent slot in pool builders: every member is in use or has an earlier step waiting \
              (a: 1 of 1; b: 1 of 1)"
            ]
        );
        on_b.release();
        assert_eq!(waiting.await.unwrap().remote_id(), Some("b"));
    });
}

#[test]
fn does_not_let_a_later_step_for_one_member_overtake_a_pool_step_waiting_on_it() {
    run(async {
        let slots = SessionSlots::default();
        let held = slots.try_acquire(&pooled(&["a"], &[("a", 1)])).unwrap();
        let pool = slots.acquire(pooled(&["a"], &[("a", 1)]));
        settled().await;
        assert!(slots.try_acquire(&to_remote("x", "a", 1)).is_none());
        let profile = slots.acquire(to_remote("x", "a", 1));
        // Another remote is not held up by the pool's wait.
        assert!(slots.try_acquire(&to_remote("x", "c", 1)).is_some());
        held.release();
        settled().await;
        assert!(pool.is_settled() && !profile.is_settled());
    });
}

#[test]
fn fails_a_pool_wait_as_impossible_only_when_every_member_is_full_of_this_runs_own_per_run_sessions() {
    run(async {
        let of_run = |request: SessionSlotRequest, run: &str| SessionSlotRequest {
            runs: vec![run.to_owned()],
            ..request
        };
        let pinned_to = |remote: &str, run: &str| SessionSlotRequest {
            pinned_to: Some(run.to_owned()),
            ..of_run(to_remote("p", remote, 1), run)
        };
        let both_full: MemberCaps = &[("a", 1), ("b", 1)];
        // One member, its one slot pinned by this run: no deadline, and still refused at once.
        let single = SessionSlots::default();
        assert!(single.try_acquire(&pinned_to("a", "run_1")).is_some());
        let refused = single
            .acquire(of_run(pooled(&["a"], both_full), "run_1"))
            .await
            .unwrap_err();
        assert!(refused.is(ErrorCode::ConfigInvalid));
        assert_eq!(
            refused.message(),
            "an agent slot can never be free for agent w: 1 of 1 in use on every member of pool builders (their \
             limits.maxAgentSessions), all held by per-run sessions of this same run (p), which keep their slots \
             until the run ends and the run cannot move on while this step waits; raise the cap, or give those \
             agents sessionMode: per-step"
        );
        // Both members pinned by this run: refused as well.
        let both = SessionSlots::default();
        both.try_acquire(&pinned_to("a", "run_1")).unwrap();
        both.try_acquire(&pinned_to("b", "run_1")).unwrap();
        let refused = both.acquire(of_run(pooled(&["a", "b"], both_full), "run_1")).await;
        assert!(refused.unwrap_err().is(ErrorCode::ConfigInvalid));
        // One member pinned by this run, the other full but held by another run: that one can come
        // free, so the step waits and gets it.
        let healthy = SessionSlots::default();
        healthy.try_acquire(&pinned_to("a", "run_1")).unwrap();
        let other = healthy.try_acquire(&of_run(to_remote("q", "b", 1), "run_2")).unwrap();
        let waiting = healthy.acquire(of_run(pooled(&["a", "b"], both_full), "run_1"));
        settled().await;
        assert_eq!(healthy.view().queued, 1);
        other.release();
        settled().await;
        assert_eq!(granted(&waiting), Some(Some("b".to_owned())));
    });
}

#[test]
fn says_a_wait_may_never_end_only_while_the_runs_that_pin_the_slots_wait_themselves() {
    run(async {
        let slots = SessionSlots::default();
        let of = |agent: &str, runs: &[&str], pinned_to: Option<&str>| SessionSlotRequest {
            runs: runs.iter().map(ToString::to_string).collect(),
            pinned_to: pinned_to.map(ToOwned::to_owned),
            ..request(agent, "local", caps(Some(1), None, None))
        };
        let parent = slots.try_acquire(&of("a", &["parent"], Some("parent"))).unwrap();
        let (told, on_wait) = reasons();
        let child = slots.acquire(SessionSlotRequest {
            on_wait: Some(on_wait),
            ..of("b", &["child", "parent"], None)
        });
        settled().await;
        // The parent's session is on its way out: the slot comes back by itself.
        parent.closing();
        settled().await;
        assert_eq!(
            *told.borrow(),
            [
                "waiting for an agent slot: 1 of 1 in use on this daemon; it may never be granted: the slots are held \
                 by per-run sessions (a) of runs that are themselves waiting on this queue; set limits.agentSlotWaitMs \
                 to bound the wait, raise the cap, or make those agents per-step",
                "waiting for an agent slot: 1 of 1 in use on this daemon",
            ]
        );
        parent.release();
        settled().await;
        assert!(granted(&child).is_some());
    });
}

#[test]
fn treats_a_member_with_no_known_cap_as_unlimited() {
    let slots = SessionSlots::default();
    for _ in 0..5 {
        assert_eq!(remote(slots.try_acquire(&pooled(&["a"], &[]))).as_deref(), Some("a"));
    }
}

#[test]
fn gives_a_draining_member_no_new_pool_step_and_counts_each_remotes_slots_in_the_view() {
    let slots = SessionSlots::default();
    let drain = Draining::new(vec!["a"].into());
    // a is the least used and listed first, and still never chosen.
    for _ in 0..3 {
        let step = draining(&["a", "b"], &[], &drain);
        assert_eq!(remote(slots.try_acquire(&step)).as_deref(), Some("b"));
    }
    // A step bound to a (a receipt-bound retry) still goes there.
    assert_eq!(remote(slots.try_acquire(&to_remote("w", "a", 1))).as_deref(), Some("a"));
    assert_eq!(in_use_of(&slots)["remotes"], json!({ "a": 1, "b": 3 }));
}

#[test]
fn re_reads_draining_while_a_step_waits_and_never_blocks_a_bound_step_on_the_draining_member() {
    run(async {
        let slots = SessionSlots::default();
        let drain = Draining::default();
        let step = || draining(&["a", "b"], &[("a", 1), ("b", 1)], &drain);
        let on_a = slots.try_acquire(&step()).unwrap();
        let on_b = slots.try_acquire(&step()).unwrap();
        assert_eq!((on_a.remote_id(), on_b.remote_id()), (Some("a"), Some("b")));
        let waiting = slots.acquire(step());
        settled().await;
        *drain.borrow_mut() = vec!["a"];
        on_a.release();
        settled().await;
        // a came free, but it is draining: the waiter does not take it...
        assert!(!waiting.is_settled());
        assert_eq!(slots.view().queued, 1);
        // ...nor hold up a step bound to a.
        let bound = slots.try_acquire(&to_remote("w", "a", 1)).unwrap();
        assert_eq!(bound.remote_id(), Some("a"));
        on_b.release();
        settled().await;
        assert_eq!(granted(&waiting), Some(Some("b".to_owned())));
        bound.release();
        assert_eq!(in_use_of(&slots)["remotes"], json!({ "b": 1 }));
    });
}

#[test]
fn refuses_a_pool_step_at_once_when_every_member_is_draining_and_a_waiting_one_once_the_last_starts() {
    let refused = |slot: Result<SessionSlot>| {
        let error = slot.unwrap_err();
        assert!(error.is(ErrorCode::DelegationRefused));
        assert_eq!(
            error.message(),
            "every member of pool builders is draining (a, b), so it takes no new steps. Nothing was sent. \
             Add a member, or take one out of pools[].draining."
        );
        assert_eq!(
            error.details().cloned().map(Value::Object),
            Some(json!({ "reason": "pool-draining", "profile": "builders" }))
        );
    };
    run(async move {
        let slots = SessionSlots::default();
        let all = Draining::new(vec!["b", "a"].into());
        assert!(slots.try_acquire(&draining(&["a", "b"], &[], &all)).is_none());
        let (told, on_wait) = reasons();
        refused(
            slots
                .acquire(SessionSlotRequest {
                    on_wait: Some(on_wait),
                    ..draining(&["a", "b"], &[], &all)
                })
                .await,
        );
        assert!(told.borrow().is_empty());
        assert_eq!(slots.view().queued, 0);
        // Waiting on a full member when the other one starts draining too: refused, not left waiting.
        let drain = Draining::new(vec!["a"].into());
        let step = || draining(&["a", "b"], &[("a", 1), ("b", 1)], &drain);
        assert_eq!(remote(slots.try_acquire(&step())).as_deref(), Some("b"));
        let waiting = slots.acquire(step());
        settled().await;
        assert_eq!(slots.view().queued, 1);
        *drain.borrow_mut() = vec!["a", "b"];
        slots.pump();
        refused(waiting.await);
        assert_eq!(slots.view().queued, 0);
    });
}

// ------------------------------------------------------------------ reserved slots (#1881)

#[test]
fn reserved_slots_are_outside_every_cap_bounded_by_their_own_class_and_held_until_confirmed_gone() {
    let slots = SessionSlots::new(|| ConfiguredSessionLimits {
        max_agent_sessions: Some(1),
        ..Default::default()
    });
    let step = || request("a", "h", caps(Some(1), Some(1), Some(1)));
    let coordinator = || ReservedSlotRequest {
        class: ReservedSlotClass::Coordinator,
        agent_id: "a".to_owned(),
        host_id: "h".to_owned(),
        max: 1,
    };
    let in_class = || serde_json::to_value(slots.reserved_in_use()).unwrap();
    let held = slots.try_acquire(&step()).unwrap();
    let reserved = slots.reserve(coordinator()).unwrap();
    // The class is full; the steps' count and caps are untouched.
    assert!(slots.reserve(coordinator()).is_none());
    assert_eq!(
        in_use_of(&slots),
        json!({ "total": 1, "agents": { "a": 1 }, "hosts": { "h": 1 }, "remotes": {} })
    );
    assert_eq!(in_class(), json!({ "coordinator": 1 }));
    // The reserved slot never counted toward the step cap: freeing the step frees the cap.
    held.release();
    assert!(slots.try_acquire(&step()).is_some());
    // An exit that could not be confirmed keeps it held and reported.
    reserved.closing();
    reserved.unconfirmed();
    assert_eq!(slots.view().teardown_unconfirmed, 1);
    assert_eq!(in_class(), json!({ "coordinator": 1 }));
    reserved.release();
    reserved.release();
    assert_eq!(in_class(), json!({}));
    assert!(slots.reserve(coordinator()).is_some());
}
