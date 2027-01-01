//! Replay is deterministic, the live stream equals the replay of the same log, queues are bounded
//! without losing a durable event, and plan, memory and daemon records reach consumers:
//! packages/engine/test/lifecycle-bus-1932.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Listeners, Promise, Resolver, Result, Subscription, json};
use orrery_core::hooks::HookEventName;
use orrery_hooks::lifecycle::*;
use orrery_js::json::{from_value, to_value};
use orrery_model::hooks::check_deliverable_hook_envelope;
use orrery_store::{MemoryJournal, PlanJournal};
use orrery_testkit::local;

use crate::fixtures::*;

type Got = Rc<RefCell<Vec<LifecycleDelivery>>>;

/// Takes every delivery, once `gate` has opened when there is one. It has a bug: `stumbles_on` panics.
struct Collector {
    got: Got,
    names: Option<Vec<HookEventName>>,
    gate: Option<Promise<()>>,
    lost: RefCell<Vec<(LifecycleCursor, HookEventName)>>,
    stumbles_on: Cell<Option<HookEventName>>,
}

#[async_trait(?Send)]
impl LifecycleConsumer for Collector {
    fn name(&self) -> &str {
        "test"
    }

    fn names(&self) -> Option<Vec<HookEventName>> {
        self.names.clone()
    }

    async fn deliver(&self, delivery: LifecycleDelivery) -> Result<()> {
        if let Some(gate) = &self.gate {
            gate.clone().await;
        }
        assert_ne!(
            Some(delivery.event.name),
            self.stumbles_on.get(),
            "a bug in the consumer"
        );
        self.got.borrow_mut().push(delivery);
        Ok(())
    }

    fn lost(&self, cursor: &LifecycleCursor, name: HookEventName) -> Result<()> {
        self.lost.borrow_mut().push((cursor.clone(), name));
        Ok(())
    }
}

fn collector() -> (Got, Rc<Collector>) {
    collector_of(None, None)
}

fn collector_of(names: Option<Vec<HookEventName>>, gate: Option<Promise<()>>) -> (Got, Rc<Collector>) {
    let got = Got::default();
    let consumer = Collector {
        got: got.clone(),
        names,
        gate,
        lost: RefCell::default(),
        stumbles_on: Cell::default(),
    };
    (got, Rc::new(consumer))
}

/// A consumer that takes nothing until it is released.
fn blocked() -> (Got, Rc<Collector>, Resolver<()>) {
    let (gate, release) = Promise::with_resolver();
    let (got, consumer) = collector_of(None, Some(gate));
    (got, consumer, release)
}

fn names(got: &[LifecycleDelivery]) -> Vec<&'static str> {
    got.iter().map(|delivery| delivery.event.name.as_str()).collect()
}

fn bus_of(events: &Rc<Events>) -> LifecycleBus {
    LifecycleBus::new(LifecycleBusOptions::new(events.clone()))
}

fn sources(events: &Rc<Events>) -> LifecycleReplaySources {
    LifecycleReplaySources {
        events: events.clone(),
        plans: None,
        memory: None,
    }
}

async fn replay_run(events: &Rc<Events>, after: Option<&LifecycleCursor>) -> Result<Vec<LifecycleDelivery>> {
    replay_lifecycle(&sources(events), &LifecycleLog::run(RUN), after, &mut |refusal| {
        panic!("{refusal:?}")
    })
    .await
}

#[test]
fn a_replay_is_the_same_however_often_it_is_made() {
    local(async {
        let events = Rc::new(Events::default());
        events.add_all(&full_run_log(RUN));
        let first = replay_run(&events, None).await.unwrap();
        assert_eq!(first.len(), 15);
        assert_eq!(replay_run(&events, None).await.unwrap(), first);
        // Through the bus, too.
        let bus = bus_of(&events);
        for _ in 0..2 {
            assert_eq!(bus.replay(&LifecycleLog::run(RUN), None).await.unwrap(), first);
        }
    });
}

#[test]
fn a_replay_resumes_after_a_cursor_with_neither_a_gap_nor_a_repeat() {
    local(async {
        let events = Rc::new(Events::default());
        events.add_all(&full_run_log(RUN));
        let all = replay_run(&events, None).await.unwrap();
        for (index, delivery) in all.iter().enumerate() {
            let rest = replay_run(&events, Some(&delivery.cursor)).await.unwrap();
            assert_eq!(rest, all[index + 1..]);
        }
        let other = LifecycleCursor {
            key: "run_other".to_owned(),
            ..all[0].cursor.clone()
        };
        let error = replay_run(&events, Some(&other)).await.unwrap_err();
        assert_eq!(
            error.message(),
            format!("a cursor of run:run_other cannot resume run:{RUN}")
        );
        // Events are numbered by record and place within it.
        let first = LifecycleCursor {
            source: LifecycleSourceKind::Run,
            key: RUN.to_owned(),
            seq: 1,
            index: 0,
        };
        assert_eq!(all[0].cursor, first);
    });
}

/// Only an envelope leaves Orrery, never what the bus carries.
#[test]
fn every_delivery_the_bus_makes_is_refused_at_the_delivery_boundary() {
    local(async {
        let events = Rc::new(Events::default());
        events.add_all(&full_run_log(RUN));
        let deliveries = replay_run(&events, None).await.unwrap();
        assert!(!deliveries.is_empty());
        for LifecycleDelivery { cursor, event } in deliveries {
            let event = event.to_json();
            check_deliverable_hook_envelope(&event).unwrap_err();
            let delivery = json!({ "cursor": to_value(&cursor), "event": event });
            check_deliverable_hook_envelope(&delivery).unwrap_err();
        }
    });
}

#[test]
fn a_replay_refuses_a_source_it_was_not_given_and_a_log_with_a_hole() {
    local(async {
        let events = Rc::new(Events::default());
        for (log, message) in [
            (LifecycleLog::plan("p"), "no plan journal to replay"),
            (LifecycleLog::memory("m"), "no memory journal to replay"),
        ] {
            let error = replay_lifecycle(&sources(&events), &log, None, &mut |_| {})
                .await
                .unwrap_err();
            assert_eq!(error.message(), message);
        }
        let mut log = full_run_log(RUN);
        log.remove(3);
        events.add_all(&log);
        let error = replay_run(&events, None).await.unwrap_err();
        assert_eq!(error.message(), format!("run {RUN}: record 4 folded after record 2"));
    });
}

#[test]
fn the_live_bus_delivers_exactly_what_a_replay_of_the_same_log_yields() {
    local(async {
        let events = Rc::new(Events::default());
        let bus = bus_of(&events);
        bus.start();
        let (got, consumer) = collector();
        bus.subscribe(consumer, None).unwrap();
        events.add_all(&full_run_log(RUN));
        bus.settled().await;
        assert_eq!(got.take(), bus.replay(&LifecycleLog::run(RUN), None).await.unwrap());
    });
}

#[test]
fn the_live_bus_folds_what_a_run_wrote_before_it_listened_and_delivers_from_there() {
    local(async {
        let events = Rc::new(Events::default());
        let log = full_run_log(RUN);
        events.add_all(&log[..10]);
        let bus = bus_of(&events);
        bus.start();
        let (got, consumer) = collector();
        bus.subscribe(consumer, None).unwrap();
        events.add_all(&log[10..]);
        bus.settled().await;
        let all = bus.replay(&LifecycleLog::run(RUN), None).await.unwrap();
        let live: Vec<_> = all.into_iter().filter(|delivery| delivery.cursor.seq >= 10).collect();
        assert_eq!(*got.borrow(), live);
        // The answer knows its request's kind, which only the earlier, folded record holds.
        assert!(names(&got.borrow()).contains(&"input.answered"));
    });
}

#[test]
fn an_evicted_run_is_folded_again_from_its_log() {
    local(async {
        let events = Rc::new(Events::default());
        let bus = LifecycleBus::new(LifecycleBusOptions {
            limits: LifecycleLimits {
                run_folds: 1,
                ..LIFECYCLE_LIMITS
            },
            ..LifecycleBusOptions::new(events.clone())
        });
        bus.start();
        let (got, consumer) = collector();
        bus.subscribe(consumer, None).unwrap();
        for (a, b) in full_run_log("run_a").iter().zip(&full_run_log("run_b")) {
            events.add(a);
            events.add(b);
            bus.settled().await;
        }
        for run_id in ["run_a", "run_b"] {
            let of_run: Vec<_> = got
                .borrow()
                .iter()
                .filter(|d| d.cursor.key == run_id)
                .cloned()
                .collect();
            assert_eq!(of_run, bus.replay(&LifecycleLog::run(run_id), None).await.unwrap());
        }
    });
}

#[test]
fn a_consumer_gets_only_the_events_it_names() {
    local(async {
        let events = Rc::new(Events::default());
        let bus = bus_of(&events);
        bus.start();
        let (got, consumer) = collector_of(Some(vec![HookEventName::RunFinished]), None);
        bus.subscribe(consumer, None).unwrap();
        events.add_all(&full_run_log(RUN));
        bus.settled().await;
        assert_eq!(names(&got.borrow()), ["run.finished"]);
    });
}

fn reporting(events: &Rc<Events>) -> (LifecycleBus, Rc<RefCell<Vec<LifecycleProblem>>>) {
    let problems = Rc::new(RefCell::new(Vec::new()));
    let report = problems.clone();
    let bus = LifecycleBus::new(LifecycleBusOptions {
        problem: Some(Rc::new(move |problem| report.borrow_mut().push(problem))),
        ..LifecycleBusOptions::new(events.clone())
    });
    (bus, problems)
}

#[test]
fn an_event_its_schema_refuses_is_reported_and_the_stream_goes_on() {
    local(async {
        let events = Rc::new(Events::default());
        let (bus, problems) = reporting(&events);
        bus.start();
        let (got, consumer) = collector();
        bus.subscribe(consumer, None).unwrap();
        // A run whose log does not say when it was created has no duration, which its end needs.
        events.add_all(&run_log(
            RUN,
            &[
                json!({ "type": "run.completed", "payload": { "outcome": "success" } }),
                json!({ "type": "run.started", "payload": {} }),
            ],
        ));
        bus.settled().await;
        assert_eq!(names(&got.borrow()), ["run.started"]);
        let problems = problems.borrow();
        assert_eq!(problems.len(), 1);
        assert_eq!(
            problems[0].message,
            format!("run.finished from run {RUN} seq 0 is not a valid lifecycle event")
        );
        let cursor = LifecycleCursor {
            source: LifecycleSourceKind::Run,
            key: RUN.to_owned(),
            seq: 0,
            index: 0,
        };
        assert_eq!(problems[0].cursor, Some(cursor));
    });
}

#[test]
fn a_log_that_cannot_be_read_or_folded_is_reported() {
    local(async {
        let events = Rc::new(Events::default());
        let (bus, problems) = reporting(&events);
        bus.start();
        let (got, consumer) = collector();
        bus.subscribe(consumer, None).unwrap();
        // The bus hears of record 3 of a log that never held the ones before it.
        events.add(&full_run_log(RUN)[3]);
        bus.settled().await;
        assert!(got.borrow().is_empty());
        let messages: Vec<_> = problems
            .borrow()
            .iter()
            .map(|problem| problem.message.clone())
            .collect();
        assert_eq!(messages, [format!("run {RUN}: record 3 could not be mapped")]);
    });
}

#[test]
fn a_closed_bus_delivers_nothing() {
    local(async {
        let events = Rc::new(Events::default());
        let bus = bus_of(&events);
        bus.start();
        let (got, consumer) = collector();
        bus.subscribe(consumer.clone(), None).unwrap();
        bus.close();
        events.add_all(&full_run_log(RUN));
        bus.settled().await;
        assert!(got.borrow().is_empty());
        let error = bus.subscribe(consumer, None).err().unwrap();
        assert_eq!(error.message(), "the lifecycle bus is closed");
    });
}

#[test]
fn a_full_queue_is_read_back_from_the_log_in_order_once_each() {
    local(async {
        let events = Rc::new(Events::default());
        let bus = bus_of(&events);
        bus.start();
        let (slow, consumer, release) = blocked();
        let subscription = bus.subscribe(consumer, Some(2)).unwrap();
        let (fast, consumer) = collector();
        bus.subscribe(consumer, None).unwrap();
        for record in full_run_log(RUN) {
            events.add(&record);
            orrery_testkit::settle().await;
            assert!(subscription.queued() <= 2);
        }
        // The fast consumer has everything while the slow one still holds its first.
        assert_eq!(fast.borrow().len(), 15);
        assert!(slow.borrow().is_empty());
        release.resolve(());
        bus.settled().await;
        assert_eq!(slow.take(), bus.replay(&LifecycleLog::run(RUN), None).await.unwrap());
    });
}

/// Appends more of the run while its subscription reads the log back.
struct Appending {
    got: Got,
    gate: Promise<()>,
    events: Rc<Events>,
    late: RefCell<Vec<Json>>,
}

#[async_trait(?Send)]
impl LifecycleConsumer for Appending {
    fn name(&self) -> &str {
        "slow"
    }

    async fn deliver(&self, delivery: LifecycleDelivery) -> Result<()> {
        self.gate.clone().await;
        self.got.borrow_mut().push(delivery);
        if self.got.borrow().len() == 3 {
            for record in self.late.take() {
                self.events.add(&record);
                tokio::task::yield_now().await;
            }
        }
        Ok(())
    }
}

#[test]
fn catching_up_goes_on_with_what_is_appended_meanwhile() {
    local(async {
        let events = Rc::new(Events::default());
        let bus = bus_of(&events);
        bus.start();
        let mut log = full_run_log(RUN);
        let late = log.split_off(8);
        let (gate, release) = Promise::with_resolver();
        let got = Got::default();
        let consumer = Appending {
            got: got.clone(),
            gate,
            events: events.clone(),
            late: RefCell::new(late),
        };
        bus.subscribe(Rc::new(consumer), Some(1)).unwrap();
        events.add_all(&log);
        orrery_testkit::settle().await;
        release.resolve(());
        bus.settled().await;
        assert_eq!(got.borrow().len(), 15);
        assert_eq!(got.take(), bus.replay(&LifecycleLog::run(RUN), None).await.unwrap());
    });
}

#[test]
fn a_daemon_record_that_does_not_fit_is_lost_and_said_to_be() {
    local(async {
        let bus = bus_of(&Rc::default());
        bus.start();
        let (got, consumer, release) = blocked();
        let subscription = bus.subscribe(consumer.clone(), Some(1)).unwrap();
        bus.publish_daemon(&DaemonLifecycleRecord::DaemonStarted { at: at(0) });
        // The first is being delivered at once, the second is queued, the third has no room.
        bus.publish_daemon(&DaemonLifecycleRecord::ConfigApplied {
            at: at(1),
            generation_id: "gen_1".to_owned(),
            revision: "r1".to_owned(),
        });
        bus.publish_daemon(&DaemonLifecycleRecord::DaemonStopping { at: at(2) });
        let cursor = LifecycleCursor {
            source: LifecycleSourceKind::Daemon,
            key: "daemon".to_owned(),
            seq: 2,
            index: 0,
        };
        assert_eq!(*consumer.lost.borrow(), [(cursor, HookEventName::DaemonStopping)]);
        assert_eq!(subscription.lost_count(), 1);
        release.resolve(());
        bus.settled().await;
        assert_eq!(names(&got.borrow()), ["daemon.started", "config.applied"]);
    });
}

/// Not in the TypeScript suite: there a bug throws, and the bus catches it as any other failure.
#[test]
fn a_consumers_bug_costs_it_the_one_delivery() {
    local(async {
        let (bus, problems) = reporting(&Rc::default());
        bus.start();
        let (got, consumer) = collector();
        consumer.stumbles_on.set(Some(HookEventName::DaemonStarted));
        bus.subscribe(consumer, None).unwrap();
        bus.publish_daemon(&DaemonLifecycleRecord::DaemonStarted { at: at(0) });
        bus.publish_daemon(&DaemonLifecycleRecord::DaemonStopping { at: at(1) });
        bus.settled().await;
        assert_eq!(names(&got.borrow()), ["daemon.stopping"]);
        let problems = problems.borrow();
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].message, "test failed on daemon.started");
    });
}

#[test]
fn a_bus_takes_a_bounded_number_of_subscriptions() {
    local(async {
        let bus = LifecycleBus::new(LifecycleBusOptions {
            limits: LifecycleLimits {
                subscriptions: 1,
                ..LIFECYCLE_LIMITS
            },
            ..LifecycleBusOptions::new(Rc::<Events>::default())
        });
        let first = bus.subscribe(collector().1, None).unwrap();
        let error = bus.subscribe(collector().1, None).err().unwrap();
        assert_eq!(error.message(), "the lifecycle bus takes at most 1 subscriptions");
        first.close();
        bus.subscribe(collector().1, None).unwrap();
    });
}

#[test]
fn a_plans_journal_is_delivered_and_replayed() {
    local(async {
        let plans = Rc::new(Plans::default());
        let bus = LifecycleBus::new(LifecycleBusOptions {
            plans: Some(plans.clone()),
            ..LifecycleBusOptions::new(Rc::<Events>::default())
        });
        bus.start();
        let (got, consumer) = collector();
        bus.subscribe(consumer, None).unwrap();
        for (kind, payload) in [
            ("request.linked", json!({ "requestId": "req_1" })),
            (
                "dependency.resolved",
                json!({ "dependencyId": "dep_1", "status": "satisfied" }),
            ),
        ] {
            let input = json!({
                "planId": "plan_1", "type": kind, "origin": { "kind": "system" }, "payload": payload,
            });
            plans.append(from_value(input).unwrap()).await.unwrap();
        }
        bus.settled().await;
        let payloads: Vec<_> = got
            .borrow()
            .iter()
            .map(|delivery| json!([delivery.cursor.seq, delivery.event.payload]))
            .collect();
        assert_eq!(
            payloads,
            [
                json!([0, { "planId": "plan_1", "change": "request.linked", "itemIds": ["req_1"] }]),
                json!([1, { "planId": "plan_1", "change": "dependency.resolved", "itemIds": ["dep_1"] }]),
            ]
        );
        assert_eq!(
            bus.replay(&LifecycleLog::plan("plan_1"), None).await.unwrap(),
            *got.borrow()
        );
    });
}

#[derive(Default)]
struct Memory {
    journal: Rc<Memories>,
    changed: Listeners<()>,
    stopped: Rc<Cell<bool>>,
}

impl LifecycleMemorySource for Memory {
    fn journal(&self) -> Rc<dyn MemoryJournal> {
        self.journal.clone()
    }

    fn on_change(&self, listener: Rc<dyn Fn()>) -> Subscription {
        let heard = self.changed.subscribe(move |()| listener());
        let stopped = self.stopped.clone();
        Subscription::new(move || {
            heard.end();
            stopped.set(true);
        })
    }
}

#[test]
fn memory_is_read_when_it_says_it_changed_from_where_it_stood_when_attached() {
    local(async {
        let memory = Rc::new(Memory::default());
        let entry = |id: &str, status: &str| json!({ "entry": memory_entry(id, status) });
        memory.journal.add("ws", "memory.added", entry("mem_1", "proposed"));
        let bus = bus_of(&Rc::default());
        bus.start();
        let (got, consumer) = collector();
        bus.subscribe(consumer, None).unwrap();
        bus.attach_memory(memory.clone()).await.unwrap();
        memory
            .journal
            .add("ws", "memory.activated", json!({ "entryId": "mem_1" }));
        memory.journal.add("other", "memory.added", entry("mem_9", "active"));
        memory.changed.emit(&());
        memory.changed.emit(&());
        bus.settled().await;
        let seen: Vec<_> = got
            .borrow()
            .iter()
            .map(|delivery| json!([delivery.cursor.key, delivery.cursor.seq, delivery.event.payload]))
            .collect();
        assert_eq!(
            seen,
            [
                json!(["other", 0, { "noteId": "mem_9", "change": "added", "owner": "shared", "place": "project" }]),
                json!(["ws", 1, { "noteId": "mem_1", "change": "activated", "owner": "shared", "place": "project" }]),
            ]
        );
        let replayed = bus.replay(&LifecycleLog::memory("ws"), None).await.unwrap();
        assert_eq!(replayed[1..], got.borrow()[1..]);
        let error = bus.attach_memory(memory.clone()).await.unwrap_err();
        assert_eq!(error.message(), "the lifecycle bus already reads project memory");
        bus.close();
        assert!(memory.stopped.get());
    });
}
