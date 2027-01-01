//! `hook-daemon-records-1937.test.ts`: `orrery serve` publishes the daemon's own lifecycle records on the
//! bus with the `hooks` flag on (`daemon.started`, `config.applied` per activated generation,
//! `daemon.stopping`), and nothing without a bus, which is what the flag being off means.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{FakeClock, Json, Listeners, Result, Subscription, json};
use orrery_daemon::hook_daemon_records::{FollowedGenerations, publish_daemon_lifecycle};
use orrery_hooks::lifecycle::{LifecycleBus, LifecycleBusOptions, LifecycleConsumer, LifecycleDelivery};
use orrery_store::InMemoryEventStore;
use orrery_testkit::local;

struct Generations {
    active: RefCell<(String, String)>,
    listeners: Listeners<()>,
}

impl Generations {
    fn new() -> Rc<Self> {
        Rc::new(Generations {
            active: RefCell::new(("gen_1".to_owned(), "rev-1".to_owned())),
            listeners: Listeners::new(),
        })
    }

    fn activate(&self, id: &str, saved_revision: &str) {
        self.active.replace((id.to_owned(), saved_revision.to_owned()));
        self.listeners.emit(&());
    }
}

impl FollowedGenerations for Generations {
    fn active(&self) -> (String, String) {
        self.active.borrow().clone()
    }

    fn on_change(&self, listener: Box<dyn Fn()>) -> Subscription {
        self.listeners.subscribe(move |()| listener())
    }
}

#[derive(Default)]
struct Got(RefCell<Vec<Json>>);

#[async_trait(?Send)]
impl LifecycleConsumer for Got {
    fn name(&self) -> &str {
        "test"
    }

    async fn deliver(&self, delivery: LifecycleDelivery) -> Result<()> {
        let event = &delivery.event;
        self.0.borrow_mut().push(json!([
            orrery_js::json::to_value(&delivery.cursor.source),
            event.name.as_str(),
            event.payload,
        ]));
        Ok(())
    }
}

/// 2026-12-10T21:00:00.000Z.
fn clock() -> Rc<FakeClock> {
    Rc::new(FakeClock::at(1_796_936_400_000))
}

#[test]
fn publishes_the_start_each_new_generation_and_the_stop() {
    local(async {
        let bus = LifecycleBus::new(LifecycleBusOptions::new(Rc::new(InMemoryEventStore::default())));
        let got = Rc::new(Got::default());
        let _subscription = bus.subscribe(got.clone(), None).unwrap();
        let generations = Generations::new();
        let records = publish_daemon_lifecycle(Some(&bus), generations.clone(), clock()).unwrap();
        generations.activate("gen_1", "rev-1"); // the same generation: nothing
        generations.activate("gen_2", "rev-2");
        records.stopping();
        records.stopping();
        generations.activate("gen_3", "rev-3"); // after stopping: nothing
        bus.settled().await;
        let expected = [
            json!(["daemon", "daemon.started", {}]),
            json!(["daemon", "config.applied", { "generationId": "gen_2", "revision": "rev-2" }]),
            json!(["daemon", "daemon.stopping", {}]),
        ];
        assert_eq!(*got.0.borrow(), expected);
    });
}

#[test]
fn publishes_nothing_without_a_bus() {
    let generations = Generations::new();
    assert!(publish_daemon_lifecycle(None, generations, clock()).is_none());
}
