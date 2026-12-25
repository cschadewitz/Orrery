//! packages/daemon/test/dashboard-hub-lifecycle-2012.test.ts, and of dashboard-fleet-2012.test.ts the
//! hub's schedule, what a failure means and what a hub relays.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{Json, OrreryError, Promise, json};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::host_resources::host_resources_for_reader;
use orrery_protocol::remote_access::TunnelRefusalCode;
use orrery_protocol::{
    DASHBOARD_FLEET_MAX_MEMBERS, DASHBOARD_MEMBER_STATES, DASHBOARD_OVERVIEW_METHOD, DashboardMemberReason as Reason,
    DashboardMemberState as State, OPERATOR_HOST_RESOURCES_METHOD, PROTOCOL_VERSION,
};
use orrery_testkit::{local, settle};
use pretty_assertions::assert_eq;

use super::hub::{
    DashboardHub, DashboardHubOptions, HUB_BACKOFF_MAX_MS, HUB_BACKOFF_MIN_MS, HUB_IDLE_POLL_MS, HUB_LATE_AFTER_MS,
    HUB_READ_DEADLINE_MS, HUB_RELAY_CONCURRENCY, HUB_WATCHED_POLL_MS, HubRelayOutcome, HubRelayedKind,
    MemberReadOutcome, classify_member_failure,
};
use super::hub_testing::{
    FakeMember, MEMBER_WORKSPACE, ManualClock, fault, hub_of, refusal, remote, tunnel, unreachable,
};

use crate::host_resource_fixtures::host_resource_fixture;

const RUNS: HubRelayedKind = HubRelayedKind::Runs;

fn failed(reason: Reason) -> HubRelayOutcome {
    HubRelayOutcome::Failed(reason)
}

/// A relay under way.
fn relay(hub: &DashboardHub, kind: HubRelayedKind) -> Promise<HubRelayOutcome> {
    let hub = hub.clone();
    Promise::spawn(async move { hub.relay("build-box", kind, json!({})).await.unwrap() })
}

fn shown(hub: &DashboardHub, index: usize) -> (State, Option<Reason>) {
    let member = &hub.fleet()[index];
    (member.state, member.reason)
}

/// An overview packet as a member answers it, with `runs` runs.
fn overview(revision: &str, runs: i64) -> Json {
    let counts = json!({
        "running": runs, "waiting": 0, "succeeded": 0, "failed": 0, "cancelled": 0, "blocked": 0, "held": 0,
        "stale": 0,
    });
    json!({
        "schema": { "major": 1, "minor": 0 },
        "kind": "overview",
        "context": {
            "workspaceId": MEMBER_WORKSPACE,
            "instanceId": "66666666-6666-4666-8666-666666666666",
            "principalId": "hub",
        },
        "asOf": "2026-12-11T12:00:00.000Z",
        "revision": revision,
        "data": {
            "daemon": {
                "release": "0.0.0-member",
                "protocol": { "major": 2, "minor": 0 },
                "startedAt": "2026-12-11T11:00:00.000Z",
                "readOnly": false,
                "draining": false,
            },
            "runs": { "state": "ok", "value": { "counts": counts, "total": runs } },
            "attention": { "state": "ok", "value": { "waiting": 0 } },
            "sessions": { "state": "ok", "value": { "inUse": 0, "queued": 0 } },
            "agents": { "state": "forbidden" },
            "host": { "state": "unavailable", "reason": "no-source" },
        },
    })
}

/// A member with one run that answers `unchanged` when it is asked `since` what it says now.
fn steady() -> (Rc<FakeMember>, Rc<RefCell<Json>>) {
    let says = Rc::new(RefCell::new(overview("rev-1", 1)));
    let held = says.clone();
    let member = FakeMember::new(move |_, params| {
        let mut packet = held.borrow().clone();
        if params["since"].is_string() && params["since"] == packet["revision"] {
            packet["data"] = json!({ "unchanged": true });
        }
        Promise::resolved(Ok(packet))
    });
    (member, says)
}

// ---------------------------------------------------------------- a read past its deadline keeps its slot

#[test]
fn answers_a_relays_caller_at_the_deadline_and_starts_no_more_than_the_bound_until_slow_reads_settle() {
    local(async {
        let (member, held) = FakeMember::held();
        // Reads that ignore the cancel.
        member.lingers.set(true);
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        let callers: Vec<_> = (0..HUB_RELAY_CONCURRENCY).map(|_| relay(&hub, RUNS)).collect();
        settle().await;
        assert_eq!(member.started.get(), HUB_RELAY_CONCURRENCY);
        assert_eq!(relay(&hub, RUNS).await, failed(Reason::Busy));

        // The deadline passes: every caller hears it at once, while the reads are still out.
        clock.advance(HUB_READ_DEADLINE_MS).await;
        for caller in callers {
            assert_eq!(caller.peek(), Some(failed(Reason::TimedOut)));
        }
        assert_eq!(member.active.get(), HUB_RELAY_CONCURRENCY);
        assert_eq!(hub.relays_running(), HUB_RELAY_CONCURRENCY);
        // So one more is busy, and nothing more is asked of the member.
        assert_eq!(relay(&hub, RUNS).await, failed(Reason::Busy));
        assert_eq!(member.started.get(), HUB_RELAY_CONCURRENCY);

        // One slow read settles: its slot is free, and one more read may start.
        held.release();
        settle().await;
        assert_eq!(hub.relays_running(), HUB_RELAY_CONCURRENCY - 1);
        let next = relay(&hub, RUNS);
        settle().await;
        assert_eq!(member.started.get(), HUB_RELAY_CONCURRENCY + 1);
        assert_eq!(relay(&hub, RUNS).await, failed(Reason::Busy));
        held.release_all();
        assert_eq!(next.await, HubRelayOutcome::NotFound);
        settle().await;
        assert_eq!(hub.relays_running(), 0);
        assert_eq!(member.peak.get(), HUB_RELAY_CONCURRENCY);
    });
}

#[test]
fn a_bug_that_an_answer_brings_out_costs_that_read_and_not_its_slot() {
    local(async {
        let member = FakeMember::new(|_, _| panic!("a bug"));
        let (hub, _) = hub_of(&[("build-box", &member)], None);
        for _ in 0..=HUB_RELAY_CONCURRENCY {
            assert_eq!(relay(&hub, RUNS).await, failed(Reason::Failed));
            assert_eq!(hub.relays_running(), 0);
        }
    });
}

#[test]
fn cancels_a_relay_past_its_deadline_and_frees_its_slot_once_the_cancelled_read_has_cleaned_up() {
    local(async {
        let (member, _held) = FakeMember::held();
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        let caller = relay(&hub, HubRelayedKind::Run);
        settle().await;
        assert_eq!(member.started.get(), 1);
        clock.advance(HUB_READ_DEADLINE_MS).await;
        assert_eq!(caller.await, failed(Reason::TimedOut));
        settle().await;
        assert_eq!(hub.relays_running(), 0);
        // The slot was given back only after the read's own cleanup ran.
        assert_eq!(member.active.get(), 0);
    });
}

#[test]
fn does_not_start_the_next_members_poll_while_a_poll_past_its_deadline_is_still_out() {
    local(async {
        let (member, held) = FakeMember::held();
        member.lingers.set(true);
        let (hub, clock) = hub_of(&[("build-box", &member), ("lab", &member)], Some(1));
        hub.start();
        clock.advance(0).await;
        assert_eq!(member.started.get(), 1);

        clock.advance(HUB_READ_DEADLINE_MS).await;
        // What the fleet shows moves at the deadline…
        assert_eq!(shown(&hub, 0), (State::Never, Some(Reason::TimedOut)));
        // …but the slot is the slow read's until it settles: the second member waits.
        assert_eq!(hub.polls_running(), 1);
        assert_eq!(member.started.get(), 1);
        assert_eq!(hub.reads(), 1);

        held.release();
        settle().await;
        assert_eq!(member.started.get(), 2);
        assert_eq!(hub.reads(), 2);
        assert_eq!(member.peak.get(), 1);
    });
}

#[test]
fn a_poll_and_a_relay_that_need_a_transport_at_once_open_one_between_them_with_one_dial() {
    local(async {
        let (member, held) = FakeMember::held();
        let open = member.hold_dial();
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        hub.start();
        clock.advance(0).await;
        // The poll has claimed the dial; the relay arrives before it has been opened.
        let relayed = relay(&hub, HubRelayedKind::Attention);
        settle().await;
        open.resolve(());
        settle().await;
        assert_eq!(member.started.get(), 2);
        assert_eq!(member.dials.get(), 1);
        assert_eq!(member.transports.get(), 1);
        assert_eq!(member.connects.get(), 2);
        held.release_all();
        assert_eq!(relayed.await, HubRelayOutcome::NotFound);
        settle().await;
        assert!(hub.idle());
        assert_eq!(member.dials.get(), 1);
        assert_eq!(member.closed.get(), 0);
    });
}

#[test]
fn closing_ends_every_read_and_every_link_and_nothing_is_read_or_dialled_again() {
    local(async {
        let (member, _held) = FakeMember::held();
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        hub.start();
        clock.advance(0).await;
        let relayed = relay(&hub, RUNS);
        settle().await;
        assert_eq!(member.active.get(), 2);
        hub.close().await;
        // Every stream was ended, so each read is over, and the caller is told so.
        assert_eq!(relayed.await, failed(Reason::Unreachable));
        settle().await;
        assert_eq!((member.active.get(), member.closed.get()), (0, 1));
        assert_eq!(relay(&hub, RUNS).await, failed(Reason::Unreachable));
        clock.advance(HUB_IDLE_POLL_MS).await;
        assert_eq!((hub.reads(), member.dials.get()), (1, 1));

        // A transport still being opened when the hub closes is closed as soon as it is open.
        let (late, _) = FakeMember::held();
        let open = late.hold_dial();
        let (hub, clock) = hub_of(&[("build-box", &late)], None);
        hub.start();
        clock.advance(0).await;
        hub.close().await;
        open.resolve(());
        settle().await;
        assert_eq!(
            (late.transports.get(), late.closed.get(), late.started.get()),
            (1, 1, 0)
        );
    });
}

// ---------------------------------------------------------------- the schedule

#[test]
fn reads_a_member_at_the_idle_interval_only_while_nobody_watches_the_fleet() {
    local(async {
        let (member, _) = steady();
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        hub.start();
        clock.advance(0).await;
        assert_eq!(hub.reads(), 1);
        assert_eq!(shown(&hub, 0), (State::Current, None));
        clock.advance(HUB_IDLE_POLL_MS - 1).await;
        assert_eq!(hub.reads(), 1);
        clock.advance(1).await;
        assert_eq!(hub.reads(), 2);
        for _ in 0..5 {
            clock.advance(HUB_IDLE_POLL_MS).await;
        }
        assert_eq!(hub.reads(), 7);
        // One transport served them all.
        assert_eq!((member.dials.get(), member.connects.get()), (1, 7));
    });
}

#[test]
fn reads_at_the_watched_interval_while_a_watch_is_open_and_goes_back_to_idle_when_the_last_one_ends() {
    local(async {
        let (member, _) = steady();
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        hub.start();
        clock.advance(0).await;
        let (first, second) = (hub.watch(), hub.watch());
        assert_eq!(hub.watching(), 2);
        for reads in [2, 3] {
            clock.advance(HUB_WATCHED_POLL_MS).await;
            assert_eq!(hub.reads(), reads);
        }
        // One watch ends: another is still open, so the pace holds, however long it stays open.
        first.end();
        assert_eq!(hub.watching(), 1);
        for _ in 0..12 {
            clock.advance(HUB_WATCHED_POLL_MS).await;
        }
        assert_eq!(hub.reads(), 15);
        // The last one ends: the read already due runs, and then the wait is the idle one.
        second.end();
        assert_eq!(hub.watching(), 0);
        clock.advance(HUB_WATCHED_POLL_MS).await;
        assert_eq!(hub.reads(), 16);
        clock.advance(HUB_IDLE_POLL_MS - 1).await;
        assert_eq!(hub.reads(), 16);
        clock.advance(1).await;
        assert_eq!(hub.reads(), 17);
    });
}

#[test]
fn backs_off_from_two_seconds_after_a_failure_doubling_to_a_minute() {
    local(async {
        let (member, _) = steady();
        *member.dial_fails.borrow_mut() = Some(tunnel(TunnelRefusalCode::SshFailed));
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        hub.start();
        clock.advance(0).await;
        assert_eq!(member.dials.get(), 1);
        assert_eq!(shown(&hub, 0), (State::Never, Some(Reason::Unreachable)));
        clock.advance(HUB_BACKOFF_MIN_MS - 1).await;
        assert_eq!(member.dials.get(), 1);
        clock.advance(1).await;
        assert_eq!(member.dials.get(), 2);
        for (more, wait) in [4_000, 8_000, 16_000, 32_000, 60_000, 60_000].into_iter().enumerate() {
            // A watch does not hurry a member that is backing off.
            let watching = hub.watch();
            clock.advance(wait - 1).await;
            assert_eq!(member.dials.get(), 2 + more);
            clock.advance(1).await;
            assert_eq!(member.dials.get(), 3 + more);
            watching.end();
        }
        assert_eq!(HUB_BACKOFF_MAX_MS, 60_000);
        // It answers again: the next wait is the ordinary one, and its next failure starts at 2 s.
        member.dial_fails.take();
        clock.advance(HUB_BACKOFF_MAX_MS).await;
        assert_eq!(shown(&hub, 0).0, State::Current);
        *member.ask_fails.borrow_mut() = Some(unreachable("ECONNREFUSED"));
        let reads = hub.reads();
        clock.advance(HUB_IDLE_POLL_MS).await;
        clock.advance(HUB_BACKOFF_MIN_MS).await;
        assert_eq!(hub.reads(), reads + 2);
    });
}

#[test]
fn drops_a_reply_from_a_read_that_passed_its_deadline() {
    local(async {
        let answer = Rc::new(RefCell::new(None));
        let held = answer.clone();
        let member = FakeMember::new(move |_, _| {
            let (promise, resolver) = Promise::with_resolver();
            *held.borrow_mut() = Some(resolver);
            promise
        });
        member.lingers.set(true);
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        hub.start();
        clock.advance(0).await;
        clock.advance(HUB_READ_DEADLINE_MS).await;
        assert_eq!(shown(&hub, 0), (State::Never, Some(Reason::TimedOut)));
        // Its transport is not used again.
        assert_eq!(member.closed.get(), 1);
        // The old connection now answers in full: nothing of it is kept.
        answer.take().unwrap().resolve(Ok(overview("rev-1", 1)));
        settle().await;
        assert!(hub.idle());
        assert_eq!(shown(&hub, 0), (State::Never, Some(Reason::TimedOut)));
    });
}

#[test]
fn shows_a_current_member_whose_reads_stopped_finishing_as_stale_late() {
    local(async {
        let (member, _) = steady();
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        hub.start();
        clock.advance(0).await;
        // Time passes the late bound and no read finishes (no timer is run).
        clock.jump(HUB_LATE_AFTER_MS);
        assert_eq!(shown(&hub, 0).0, State::Current);
        clock.jump(1);
        assert_eq!(shown(&hub, 0), (State::Stale, Some(Reason::Late)));
        assert!(hub.fleet()[0].overview.is_some());
    });
}

// ---------------------------------------------------------------- what is held, and what drops it

async fn read_once(member: &Rc<FakeMember>) -> (DashboardHub, Rc<ManualClock>) {
    let (hub, clock) = hub_of(&[("build-box", member)], None);
    assert_eq!(shown(&hub, 0), (State::Never, Some(Reason::NotReadYet)));
    hub.start();
    clock.advance(0).await;
    (hub, clock)
}

#[test]
fn holds_a_members_overview_with_when_it_was_heard_and_asks_since_what_it_holds() {
    local(async {
        let (member, says) = steady();
        let (hub, clock) = read_once(&member).await;
        let first = hub.fleet().remove(0);
        assert_eq!(
            json!([
                first.id,
                first.name,
                first.link,
                first.state,
                first.last_heard_at,
                first.release
            ]),
            json!([
                "build-box",
                "Member build-box",
                "ssh",
                "current",
                "2026-12-11T12:00:00.000Z",
                "0.0.0-member"
            ])
        );
        let held = first.overview.clone().unwrap();
        assert_eq!(*held.data, says.borrow()["data"]);
        // It says unchanged: the held packet stays, heard later.
        clock.advance(HUB_IDLE_POLL_MS).await;
        let again = hub.fleet().remove(0);
        assert_eq!(again.overview, first.overview);
        assert_eq!(again.last_heard_at.as_deref(), Some("2026-12-11T12:01:00.000Z"));
        assert_eq!(member.asked.borrow()[1].1, json!({ "since": "rev-1" }));

        // It stops answering: stale, with the last packet and when it was last heard.
        *member.ask_fails.borrow_mut() = Some(unreachable("ECONNREFUSED"));
        clock.advance(HUB_IDLE_POLL_MS).await;
        let stale = hub.fleet().remove(0);
        assert_eq!((stale.state, stale.reason), (State::Stale, Some(Reason::Unreachable)));
        assert_eq!(
            (stale.overview, stale.last_heard_at),
            (again.overview, again.last_heard_at)
        );
        // Its transport was dropped, and the next read opens a fresh one.
        assert_eq!((member.closed.get(), member.dials.get()), (1, 1));
        member.ask_fails.take();
        clock.advance(HUB_BACKOFF_MIN_MS).await;
        assert_eq!((shown(&hub, 0).0, member.dials.get()), (State::Current, 2));

        // Enrolled again with another credential: what was held is not this link's to show, so it is
        // not asked since that, and it is read over a transport of its own.
        *member.credential.borrow_mut() = "another".to_owned();
        clock.advance(HUB_IDLE_POLL_MS).await;
        assert_eq!(member.asked.borrow().last().unwrap().1, json!({}));
        assert_eq!((member.closed.get(), member.dials.get()), (2, 3));
    });
}

/// A Windows member that takes `protocol` only when it lists the read, and refuses the read otherwise.
#[test]
fn names_its_protocol_only_to_a_member_that_lists_the_read_and_holds_what_each_answers() {
    local(async {
        let operators = vec![OPERATOR_HOST_RESOURCES_METHOD.to_owned()];
        let both = [&operators[..], &[DASHBOARD_OVERVIEW_METHOD.to_owned()]].concat();
        for (listed, takes) in [
            (Some(both), true),
            // An earlier member, and one with a later minor that does not list it.
            (None, false),
            (Some(Vec::new()), false),
            (Some(operators), false),
        ] {
            let member = FakeMember::new(move |_, params| {
                let named = params.get("protocol").is_some();
                if named && !takes {
                    return Promise::resolved(Err(fault("PROTOCOL_MESSAGE")));
                }
                let windows = host_resource_fixture("windows");
                let reader = named.then_some(&PROTOCOL_VERSION);
                let mut packet = overview("rev-1", 1);
                let host = host_resources_for_reader(windows, reader);
                packet["data"]["host"] = json!({ "state": "ok", "value": host });
                Promise::resolved(Ok(packet))
            });
            *member.host_reading_methods.borrow_mut() = listed;
            let (hub, _) = read_once(&member).await;
            assert_eq!(shown(&hub, 0), (State::Current, None));
            let expected = if takes {
                json!({ "protocol": PROTOCOL_VERSION })
            } else {
                json!({})
            };
            assert_eq!(*member.asked.borrow(), [(DASHBOARD_OVERVIEW_METHOD, expected)]);
            let held = hub.fleet().remove(0).overview.unwrap();
            let host = &held.data["host"]["value"];
            assert_eq!(stringify(host).contains("node-os-"), takes);
            assert_eq!(host["cpu"]["status"], if takes { "available" } else { "unsupported" });
            assert_eq!(host["storage"], to_value(&host_resource_fixture("windows").storage));
            hub.close().await;
        }
    });
}

#[test]
fn what_only_a_person_can_fix_drops_the_held_overview_at_once() {
    local(async {
        let no_details = || json!({});
        let changed = |what: &str| json!({ "changed": what });
        for (error, state, reason) in [
            (fault("AUTH_INVALID"), State::Refused, Reason::CredentialRefused),
            (
                refusal("not-enrolled", no_details()),
                State::Refused,
                Reason::NotEnrolled,
            ),
            (
                refusal("scope-changed", changed("workspace")),
                State::IdentityChanged,
                Reason::WorkspaceChanged,
            ),
            (refusal("protocol", no_details()), State::Unsupported, Reason::Protocol),
        ] {
            let (member, _) = steady();
            let (hub, clock) = read_once(&member).await;
            *member.ask_fails.borrow_mut() = Some(error);
            clock.advance(HUB_IDLE_POLL_MS).await;
            let now = hub.fleet().remove(0);
            assert_eq!((now.state, now.reason), (state, Some(reason)));
            assert_eq!((now.overview, now.last_heard_at, now.release), (None, None, None));
        }
        // A daemon that serves no dashboard says so with its release, and is asked nothing.
        let (member, _) = steady();
        member.methods.borrow_mut().clear();
        let (hub, _) = read_once(&member).await;
        let now = hub.fleet().remove(0);
        assert_eq!((now.state, now.reason), (State::Unsupported, Some(Reason::NoDashboard)));
        assert_eq!(now.release.as_deref(), Some("0.0.0-member"));
        assert_eq!(*member.asked.borrow(), []);
        // A member that is not enrolled is refused before anything is opened.
        let (member, _) = steady();
        *member.link_fails.borrow_mut() = Some(refusal("not-enrolled", no_details()));
        let (hub, _) = read_once(&member).await;
        assert_eq!(shown(&hub, 0), (State::Refused, Some(Reason::NotEnrolled)));
        assert_eq!(member.dials.get(), 0);
    });
}

#[test]
fn keeps_nothing_of_an_answer_that_is_not_the_members_own_overview() {
    local(async {
        let (member, says) = steady();
        // About another workspace than the one its link proved.
        says.borrow_mut()["context"]["workspaceId"] = "99999999-9999-4999-8999-999999999999".into();
        let (hub, clock) = read_once(&member).await;
        assert_eq!(shown(&hub, 0), (State::IdentityChanged, Some(Reason::WorkspaceChanged)));
        assert_eq!(member.closed.get(), 1);
        for wrong in [json!({ "kind": "runs" }), json!("x".repeat(20_000)), Json::Null] {
            *says.borrow_mut() = wrong;
            clock.advance(HUB_BACKOFF_MAX_MS).await;
            assert_eq!(shown(&hub, 0), (State::Never, Some(Reason::InvalidAnswer)));
        }
        // `unchanged` with nothing held for it to be about.
        let mut same = overview("rev-1", 1);
        same["data"] = json!({ "unchanged": true });
        *says.borrow_mut() = same;
        clock.advance(HUB_BACKOFF_MAX_MS).await;
        assert_eq!(shown(&hub, 0), (State::Never, Some(Reason::InvalidAnswer)));
    });
}

#[test]
fn tells_a_listener_the_members_id_when_anything_but_its_times_moved() {
    local(async {
        let (member, says) = steady();
        let (hub, clock) = hub_of(&[("build-box", &member)], None);
        let heard = Rc::new(Cell::new(0));
        let hears = {
            let heard = heard.clone();
            hub.on_change(Rc::new(move |id| {
                assert_eq!(id, "build-box");
                heard.set(heard.get() + 1);
            }))
        };
        hub.start();
        clock.advance(0).await;
        assert_eq!(heard.get(), 1);
        clock.advance(HUB_IDLE_POLL_MS).await;
        assert_eq!(heard.get(), 1);
        *says.borrow_mut() = overview("rev-2", 2);
        clock.advance(HUB_IDLE_POLL_MS).await;
        assert_eq!(heard.get(), 2);
        *member.ask_fails.borrow_mut() = Some(fault("RATE_LIMITED"));
        clock.advance(HUB_IDLE_POLL_MS).await;
        assert_eq!(heard.get(), 3);
        hears.end();
        member.ask_fails.take();
        clock.advance(HUB_BACKOFF_MIN_MS).await;
        assert_eq!((heard.get(), shown(&hub, 0).0), (3, State::Current));
    });
}

// ---------------------------------------------------------------- what the hub relays

#[test]
fn asks_a_member_only_for_the_four_row_reads_each_by_its_fixed_name() {
    local(async {
        // Its packets.json fixture, as the member's own answers.
        let fixtures = orrery_js::json::parse(include_str!(
            "../../../../../packages/protocol/fixtures/dashboard-v1/packets.json"
        ))
        .unwrap();
        let says = Rc::new(RefCell::new(None::<Json>));
        let over = says.clone();
        let member = FakeMember::new(move |method, _| {
            let mut packet = fixtures[method.strip_prefix("dashboard.").unwrap()].clone();
            packet["context"]["workspaceId"] = MEMBER_WORKSPACE.into();
            Promise::resolved(Ok(over.borrow().clone().unwrap_or(packet)))
        });
        let (hub, _) = hub_of(&[("build-box", &member)], None);
        for kind in HubRelayedKind::ALL {
            let params = json!({ "limit": 3 });
            let answered = hub.relay("build-box", kind, params.clone()).await.unwrap();
            let HubRelayOutcome::Answered(packet) = answered else {
                panic!("{answered:?}")
            };
            assert_eq!(packet["kind"], kind.as_str());
            assert_eq!(*member.asked.borrow().last().unwrap(), (kind.method(), params));
            // An `unchanged` answer, another member's, or one relayed on, is not its own.
            for (field, wrong, reason) in [
                ("data", json!({ "unchanged": true }), Reason::InvalidAnswer),
                (
                    "member",
                    json!({ "id": "x", "state": "current", "asOf": "2026-12-11T12:00:00.000Z" }),
                    Reason::InvalidAnswer,
                ),
                ("kind", "overview".into(), Reason::InvalidAnswer),
            ] {
                let mut other = (*packet).clone();
                other[field] = wrong;
                *says.borrow_mut() = Some(other);
                let answered = hub.relay("build-box", kind, json!({})).await.unwrap();
                assert_eq!(answered, failed(reason), "{field}");
            }
            let mut other = (*packet).clone();
            other["context"]["workspaceId"] = "99999999-9999-4999-8999-999999999999".into();
            *says.borrow_mut() = Some(other);
            let answered = hub.relay("build-box", kind, json!({})).await.unwrap();
            assert_eq!(answered, failed(Reason::WorkspaceChanged));
            says.take();
        }
        // Not one of its members.
        let error = hub.relay("gpu-box", RUNS, json!({})).await.unwrap_err();
        assert!(error.is(orrery_base::ErrorCode::Internal));
        member.methods.borrow_mut().clear();
        assert_eq!(relay(&hub, RUNS).await, failed(Reason::NoDashboard));
        // A relayed read holds nothing and moves no member's state.
        assert_eq!(shown(&hub, 0), (State::Never, Some(Reason::NotReadYet)));
        assert_eq!(member.dials.get(), 1);
    });
}

// ---------------------------------------------------------------- what a failure means

#[test]
fn reads_a_failure_as_a_fixed_word() {
    use MemberReadOutcome::{IdentityChanged, Refused, Transient};
    let unsupported = |reason| MemberReadOutcome::Unsupported { reason, release: None };
    let refused = |reason: &str| refusal(reason, json!({}));
    let changed = |what: &str| refusal("scope-changed", json!({ "changed": what }));
    let unconfirmed = |status: i64| refusal("workspace-unconfirmed", json!({ "status": status }));
    for (error, expected) in [
        (refused("not-enrolled"), Refused(Reason::NotEnrolled)),
        (refused("profile-invalid"), Refused(Reason::NotEnrolled)),
        (refused("credential-missing"), Refused(Reason::NotEnrolled)),
        (
            refusal("credential-missing", json!({ "expired": true })),
            Refused(Reason::Expired),
        ),
        (refused("auth"), Refused(Reason::CredentialRefused)),
        (changed("authority"), Refused(Reason::ScopeChanged)),
        (changed("workspace"), IdentityChanged(Reason::WorkspaceChanged)),
        (changed("principal"), IdentityChanged(Reason::PrincipalChanged)),
        (unconfirmed(404), unsupported(Reason::NoDashboard)),
        (unconfirmed(429), Transient(Reason::Busy)),
        (refused("protocol"), unsupported(Reason::Protocol)),
        (refused("enrollment-in-progress"), Transient(Reason::Enrolling)),
        (refused("tunnel"), Transient(Reason::TunnelRefused)),
        (refused("something-new"), Transient(Reason::Failed)),
        (
            tunnel(TunnelRefusalCode::HostKeyChanged),
            Transient(Reason::TunnelRefused),
        ),
        (tunnel(TunnelRefusalCode::SshFailed), Transient(Reason::Unreachable)),
        (unreachable("timed out"), Transient(Reason::TimedOut)),
        (unreachable("ECONNRESET"), Transient(Reason::Unreachable)),
        (fault("AUTH_INVALID"), Refused(Reason::CredentialRefused)),
        (fault("RATE_LIMITED"), Transient(Reason::Busy)),
        (fault("RUN_STATE"), Transient(Reason::Failed)),
        (OrreryError::new("INTERNAL", "synthetic"), Transient(Reason::Failed)),
        (OrreryError::plain("synthetic"), Transient(Reason::Failed)),
    ] {
        assert_eq!(classify_member_failure(&error), expected, "{error:?}");
    }
}

#[test]
fn takes_each_member_once_and_at_most_sixteen() {
    let of = |ids: Vec<String>| {
        let (member, _) = steady();
        drop(member);
        struct None;
        impl super::hub::MemberLinks for None {
            fn link(
                &self,
                _: &orrery_model::RemoteDaemonSpec,
                _: i64,
            ) -> orrery_base::Result<Rc<dyn super::hub::MemberLink>> {
                Err(refusal("not-enrolled", json!({})))
            }
        }
        DashboardHub::new(DashboardHubOptions::new(
            Rc::new(|| vec![remote("a")]),
            ids,
            Rc::new(None),
        ))
    };
    let hub = of(vec!["a".to_owned(), "b".to_owned(), "a".to_owned()]).unwrap();
    assert_eq!(hub.ids(), ["a", "b"]);
    assert!(hub.has("b") && !hub.has("c"));
    let many = (0..=DASHBOARD_FLEET_MAX_MEMBERS)
        .map(|index| format!("m{index}"))
        .collect();
    let Err(error) = of(many) else { panic!("17 members") };
    assert!(error.is(orrery_base::ErrorCode::ConfigInvalid));
    assert_eq!(error.message(), "dashboard.members lists more than 16 members");
}

#[test]
fn names_every_member_state_in_the_contract() {
    let states = [
        "current",
        "stale",
        "never",
        "refused",
        "identity-changed",
        "unsupported",
        "forbidden",
    ];
    assert_eq!(DASHBOARD_MEMBER_STATES, states);
}

#[test]
fn the_configuration_takes_members_from_its_remotes_once_each_and_at_most_sixteen() {
    let configured = |remotes: &[String], dashboard: Json| {
        let destination = |id: &String| json!({ "id": id, "destination": format!("ops@{id}.example.invalid") });
        let remotes: Vec<_> = remotes.iter().map(destination).collect();
        orrery_model::config::parse_orrery_config(&json!({ "remotes": remotes, "dashboard": dashboard }))
    };
    let one = ["build-box".to_owned()];
    let config = configured(&one, json!({ "members": ["build-box"] })).unwrap();
    assert_eq!(config.dashboard.unwrap().members, one);
    let refusal = |remotes: &[String], dashboard| configured(remotes, dashboard).unwrap_err().to_string();
    assert!(refusal(&one, json!({ "members": ["gpu-box"] })).contains("no remotes[] entry has id gpu-box"));
    assert!(refusal(&one, json!({ "members": ["build-box", "build-box"] })).contains("listed twice"));
    refusal(&one, json!({ "members": [], "extra": true }));
    let many: Vec<_> = (0..=DASHBOARD_FLEET_MAX_MEMBERS).map(|at| format!("m{at}")).collect();
    refusal(&many, json!({ "members": many }));
    configured(&many, json!({ "members": many[1..] })).unwrap();
}
