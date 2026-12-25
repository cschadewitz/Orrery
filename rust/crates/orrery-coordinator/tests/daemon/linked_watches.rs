//! coordinator-linked-watches-1900.test.ts, what needs both daemons: watches on a linked daemon and the loss
//! of its connection, the thread view of such a watch, and its owner's cancel. The coordinator here polls
//! `run-gate` on `box` over the hop of `routing`, which a test makes unreachable. This daemon's own store
//! has a `run-gate` too, which never fires a watch on the linked one. Synthetic credentials only.
//!
//! "The gateway's linked watch reads", which need no daemon, are in `tests/remote`, in its `linked_watches`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ops::Deref;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Clock as _, FakeClock, Json, Result, json, system_clock};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_coordinator::gateway::{COORDINATOR_FIRST_USE_KEY, link_receipt};
use orrery_js::date;
use orrery_js::json::{parse, to_value};
use orrery_model::coordinator::{CoordinatorTurn, CoordinatorWatch};
use orrery_model::{
    COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES, CoordinatorEvent, CoordinatorTurnCause, CoordinatorTurnStatus,
};
use orrery_protocol::OperatorTarget;
use orrery_protocol::generated::coordinator::CoordinatorThreadView;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_store::{CoordinatorJournalOptions, InMemoryCoordinatorJournal};
use orrery_testkit::{local, until};
use pretty_assertions::assert_eq;
use tokio::sync::Notify;
use tokio::time::{Instant, sleep, timeout};

use crate::coordinated::Service;
use crate::fixture::Fixture;
use crate::preset::remote_on;
use crate::routing::{Linked, Person, asking};
use crate::scripted::{Step, call, say};
use crate::support::assert_includes;

/// How often a watch polls `box` while it answers.
const POLL: Duration = Duration::from_millis(25);
/// How long a test waits for what must happen.
const PATIENCE: Duration = Duration::from_secs(5);

/// Where something waits until the test lets it go.
#[derive(Default)]
struct Gate {
    reached: Notify,
    released: Notify,
}

impl Gate {
    async fn pass(&self) {
        self.reached.notify_one();
        self.released.notified().await;
    }

    /// Wait until something waits here.
    async fn reached(&self) {
        timeout(PATIENCE, self.reached.notified()).await.expect("nothing came");
    }

    fn release(&self) {
        self.released.notify_one();
    }
}

/// The gate at which the next session of the agent waits to open, once a test has set one.
type Opening = Rc<RefCell<Option<Rc<Gate>>>>;

struct Gated {
    sessions: Rc<dyn SessionFactory>,
    opening: Opening,
}

#[async_trait(?Send)]
impl SessionFactory for Gated {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let gate = self.opening.take();
        if let Some(gate) = gate {
            gate.pass().await;
        }
        self.sessions.open(options, origin).await
    }
}

/// This daemon, whose coordinator polls `box` every [`POLL`].
struct Watching {
    linked: Linked,
    /// The clock of the service and of its journal.
    clock: FakeClock,
    opening: Opening,
}

impl Deref for Watching {
    type Target = Linked;

    fn deref(&self) -> &Linked {
        &self.linked
    }
}

impl Watching {
    /// Over a thread of `laptop`, who enrolled `box`.
    async fn start() -> Self {
        Self::over(Person::Laptop, 10).await
    }

    async fn over(person: Person, idle_close_minutes: i64) -> Self {
        let clock = FakeClock::at(system_clock().now());
        let journal = InMemoryCoordinatorJournal::in_memory(CoordinatorJournalOptions {
            clock: Some(Rc::new(clock.clone())),
            ..CoordinatorJournalOptions::default()
        });
        let opening = Opening::default();
        let gates = opening.clone();
        let mut service = Service {
            journal: Rc::new(journal),
            clock: Rc::new(clock.clone()),
            with: Some(Box::new(move |source| {
                source.linked_watch_poll_ms = POLL.as_millis() as i64;
                let host = source.host.as_mut().unwrap();
                host.session_factory = Rc::new(Gated {
                    sessions: host.session_factory.clone(),
                    opening: gates,
                });
            })),
            ..asking(Service::playing(vec![vec![say("Ready.")]]))
        };
        service.section.service.host.idle_close_minutes = idle_close_minutes;
        Watching {
            linked: Linked::over(service, person).await,
            clock,
            opening,
        }
    }

    /// Play `steps`, then "Done.", for every later prompt.
    fn script(&self, mut steps: Vec<Step>) {
        steps.push(say("Done."));
        *self.talk.script.turns.borrow_mut() = vec![steps];
    }

    /// What every call of the agent was answered so far.
    fn answers(&self) -> Vec<Json> {
        let records = self.talk.script.records.borrow();
        let answers = records.iter().flat_map(|record| record.answers());
        answers.map(|answer| parse(&answer).unwrap()).collect()
    }

    /// Every prompt of the agent so far.
    fn prompts(&self) -> Vec<String> {
        let records = self.talk.script.records.borrow();
        let prompts = records.iter().map(|record| record.prompts.borrow().clone());
        prompts.flatten().collect()
    }

    /// One turn the person starts; answers what the agent's calls were told.
    async fn turn(&self, steps: Vec<Step>) -> Vec<Json> {
        self.script(steps);
        let before = self.answers().len();
        self.talk.turn("go").await;
        self.answers().split_off(before)
    }

    /// The owner approves `box` in the thread (a first-use card of `watch_run`), then sets the watch.
    /// Answers its id.
    async fn armed(&self, until: &[&str]) -> String {
        let asked = self.turn(vec![watch_there(until)]).await;
        assert_eq!(asked[0]["waiting"], json!(true));
        let card = self.talk.actions().await.remove(0);
        let mut args = json!({ "daemon": "box", "runId": "run-gate" });
        args[COORDINATOR_FIRST_USE_KEY] = json!({ "target": self.hop.target() });
        assert_includes(
            &card,
            json!({ "tool": "watch_run", "daemon": "box", "status": "proposed", "args": args }),
        );
        self.talk.approve(&card.id).await;
        let receipt = link_receipt("box", self.hop.target());
        assert_includes(
            &self.talk.actions().await[0],
            json!({ "status": "executed", "receipt": receipt }),
        );
        let set = self.turn(vec![watch_there(until)]).await;
        assert_includes(
            &set[0],
            json!({ "daemon": "box", "runId": "run-gate", "watching": true }),
        );
        set[0]["watchId"].as_str().unwrap().to_owned()
    }

    /// The watch as journaled.
    async fn watch(&self, id: &str) -> CoordinatorWatch {
        self.talk.state().await.watches[id].clone()
    }

    /// Wait until the watch as journaled has every field of `expected`.
    async fn until_watch(&self, id: &str, expected: Json) {
        until_includes(expected, async || to_value(&self.watch(id).await)).await;
    }

    async fn until_unreachable(&self, id: &str) {
        self.until_watch(id, json!({ "link": { "state": "unreachable" } }))
            .await;
    }

    /// The person's view of the thread.
    async fn view(&self) -> CoordinatorThreadView {
        self.talk.on.thread(&self.talk.thread).await
    }

    /// The first watch of that view.
    async fn first_view(&self) -> Json {
        to_value(&self.view().await.watches.unwrap()[0])
    }

    /// The turns a watch started.
    async fn watch_turns(&self) -> Vec<CoordinatorTurn> {
        let turns = self.talk.state().await.turns.into_values();
        turns.filter(|turn| turn.cause == CoordinatorTurnCause::Watch).collect()
    }

    /// Wait until `n` watch turns have ended.
    async fn woken(&self, n: usize) {
        eventually(async || {
            let turns = self.watch_turns().await;
            let ended = turns
                .iter()
                .filter(|turn| turn.status != CoordinatorTurnStatus::Running);
            ended.count() == n && self.talk.state().await.running_turn.is_none()
        })
        .await;
    }

    /// The journal's events of this type.
    async fn events(&self, kind: &str) -> Vec<CoordinatorEvent> {
        let mut events = self.talk.journal.read(&self.talk.thread).await.unwrap();
        events.retain(|event| event.payload.event_type().as_str() == kind);
        events
    }

    /// Each state of the link that was recorded.
    async fn link_states(&self) -> Vec<String> {
        let events = self.events("watch.link").await.into_iter();
        events
            .map(|event| to_value(&event)["payload"]["state"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The linked run finishes.
    async fn finish_there(&self) {
        finish(&self.hop.daemon().fixture).await;
    }

    /// This daemon's own run of the same id finishes.
    async fn finish_here(&self) {
        finish(&self.talk.on.daemon.fixture).await;
    }

    async fn cancel(&self, watch: &str) -> Json {
        let params = json!({ "threadId": self.talk.thread, "watchId": watch });
        self.talk.call("coordinator.watches.cancel", params).await.unwrap()
    }

    /// The first page of events that `box` answers from now on says there is another, and waits at the gate
    /// before it is told. That other page is answered with nothing, and counted.
    fn between_pages(&self) -> Rc<BetweenPages> {
        let pages = Rc::new(BetweenPages::default());
        let (seen, there) = (pages.clone(), self.hop.target().clone());
        self.hop.answer(async move |asked| {
            if asked.params["collection"] != "events" {
                return asked.forward().await;
            }
            if asked.params["cursor"] == "next" {
                seen.after.set(seen.after.get() + 1);
                return Ok(empty_page(&there, false));
            }
            let mut page = asked.forward().await?;
            if !seen.held.replace(true) {
                seen.gate.pass().await;
                page["nextCursor"] = json!("next");
                page["truncated"] = json!(true);
            }
            Ok(page)
        });
        pages
    }
}

#[derive(Default)]
struct BetweenPages {
    gate: Gate,
    held: Cell<bool>,
    /// How often the page after the first was asked for.
    after: Cell<usize>,
}

fn empty_page(target: &OperatorTarget, restart_required: bool) -> Json {
    json!({
        "target": target,
        "items": [],
        "asOf": system_clock().iso_now(),
        "revision": "r",
        "truncated": false,
        "restartRequired": restart_required,
    })
}

fn watch_there(until: &[&str]) -> Step {
    let args = json!({ "daemon": "box", "runId": "run-gate", "until": until });
    call("watch_run", args)
}

async fn finish(fixture: &Fixture) {
    let done = json!({ "outcome": "success" });
    fixture.append("run.completed", "run-gate", done).await;
}

/// Wait until `ready` says so, for at most [`PATIENCE`].
#[track_caller]
fn eventually(ready: impl AsyncFn() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = Instant::now() + PATIENCE;
        while !ready().await {
            assert!(Instant::now() < deadline, "still not so, at {caller}");
            sleep(Duration::from_millis(5)).await;
        }
    }
}

/// Wait until `read` answers something with every field of `expected`.
async fn until_includes(expected: Json, read: impl AsyncFn() -> Json) {
    let waited = timeout(PATIENCE, async {
        while !includes(&read().await, &expected) {
            sleep(Duration::from_millis(5)).await;
        }
    });
    if waited.await.is_err() {
        // Says what differs.
        assert_includes(&read().await, expected);
    }
}

/// Whether every field of `expected` is in `actual`.
fn includes(actual: &Json, expected: &Json) -> bool {
    match (actual, expected) {
        (Json::Object(actual), Json::Object(expected)) => {
            let mut fields = expected.iter();
            fields.all(|(name, expected)| actual.get(name).is_some_and(|actual| includes(actual, expected)))
        }
        _ => actual == expected,
    }
}

#[test]
fn fires_once_when_the_linked_run_finishes_and_never_for_this_daemons_run_of_the_same_id() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        // The record names the daemon and the store its discovery named, so a view can label it.
        let set = json!({
            "daemon": "box", "target": s.hop.target(), "status": "active", "runId": "run-gate",
        });
        assert_includes(&s.watch(&id).await, set);
        // This daemon's own run-gate finishing is not the linked run.
        s.finish_here().await;
        sleep(6 * POLL).await;
        assert_eq!(s.watch(&id).await.fires, []);
        assert_eq!(s.watch_turns().await, []);

        s.script(vec![say("Woken.")]);
        let before = s.prompts().len();
        s.finish_there().await;
        s.woken(1).await;
        let prompt = s.prompts()[before..].join("\n");
        let fired = format!("Watch {id} on run run-gate on linked daemon box: finished, run.completed");
        assert!(prompt.contains(&fired), "{prompt}");
        assert!(prompt.contains("Orrery started this turn, not the person"), "{prompt}");
        let ended = s.watch(&id).await;
        assert_includes(&ended, json!({ "status": "ended", "endReason": "run-finished" }));
        assert_eq!(ended.fires.len(), 1);
        // The poll stops with the watch.
        let opened = s.hop.count();
        sleep(6 * POLL).await;
        assert_eq!(s.hop.count(), opened);
    });
}

#[test]
fn marks_a_lost_connection_unreachable_once_then_fires_once_when_the_daemon_answers_again() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        until(|| s.hop.count() > 0).await;
        s.hop.reachable.set(false);
        s.until_unreachable(&id).await;
        let note = to_value(&s.events("watch.link").await[0]);
        // When it was last heard is said, never guessed.
        assert_includes(&note["payload"], json!({ "watchId": id, "state": "unreachable" }));
        assert!(note["payload"]["lastHeardAt"].is_string(), "{note}");
        // The run finishes while the daemon is away; nothing fires for being unreachable.
        s.finish_there().await;
        sleep(12 * POLL).await;
        assert_eq!(s.events("watch.link").await.len(), 1);
        assert_includes(&s.watch(&id).await, json!({ "status": "active", "fires": [] }));
        assert_eq!(s.watch_turns().await, []);

        s.script(vec![say("Woken.")]);
        s.hop.reachable.set(true);
        s.woken(1).await;
        let watch = s.watch(&id).await;
        assert_includes(
            &watch,
            json!({ "status": "ended", "endReason": "run-finished", "link": { "state": "reachable" } }),
        );
        assert_eq!(watch.fires.len(), 1);
        assert_eq!(s.link_states().await, ["unreachable", "reachable"]);
        assert_eq!(s.events("watch.fired").await.len(), 1);
    });
}

/// Past the time a watch may be unreachable.
const PAST_THE_BOUND_MS: i64 = COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES * 60_000 + 1000;

#[test]
fn ends_a_watch_unreachable_past_the_bound_never_as_the_run_finishing() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        s.hop.reachable.set(false);
        s.until_unreachable(&id).await;
        s.clock.advance(PAST_THE_BOUND_MS);
        s.until_watch(&id, json!({ "status": "ended", "endReason": "unreachable" }))
            .await;
        assert_eq!(s.watch(&id).await.fires, []);
        assert_eq!(s.watch_turns().await, []);
    });
}

#[test]
fn ends_the_watch_with_nothing_sent_once_the_link_is_another_persons() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished", "step-change"]).await;
        s.enrolled_by(Some("desk"));
        s.finish_there().await;
        s.until_watch(&id, json!({ "status": "ended", "endReason": "authority" }))
            .await;
        let opened = s.hop.count();
        sleep(6 * POLL).await;
        assert_eq!(s.hop.count(), opened);
        assert_eq!(s.watch(&id).await.fires, []);
        assert_eq!(s.watch_turns().await, []);
    });
}

#[test]
fn ends_the_watch_link_changed_once_the_daemon_is_no_longer_linked() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        s.links.borrow_mut().clear();
        s.finish_there().await;
        s.until_watch(&id, json!({ "status": "ended", "endReason": "link-changed" }))
            .await;
        assert_eq!(s.watch(&id).await.fires, []);
        assert_eq!(s.watch_turns().await, []);
    });
}

#[test]
fn withholds_a_fire_at_dispatch_when_the_link_stopped_being_the_owners_while_the_turns_session_opened() {
    local(async {
        let _on = remote_on();
        // The person's session closes when idle, here at once: the watch's turn opens a fresh one.
        let s = Watching::over(Person::Laptop, 0).await;
        let id = s.armed(&["finished"]).await;
        until(|| {
            let records = s.talk.script.records.borrow();
            records.iter().all(|record| record.closed.get())
        })
        .await;
        let gate = Rc::new(Gate::default());
        *s.opening.borrow_mut() = Some(gate.clone());
        s.script(vec![say("Woken.")]);
        let before = s.prompts().len();
        s.finish_there().await;
        gate.reached().await;
        // The fire was recorded and woke the thread under the link as it stood; it changes before the prompt.
        assert_eq!(s.watch(&id).await.fires.len(), 1);
        s.enrolled_by(Some("desk"));
        gate.release();
        eventually(async || {
            let turns = s.watch_turns().await;
            turns.len() == 1 && turns[0].status != CoordinatorTurnStatus::Running
        })
        .await;
        assert_eq!(s.prompts()[before..], [""; 0]);
        let turn = s.watch_turns().await.remove(0);
        assert_includes(&turn, json!({ "status": "cancelled", "code": "fires-withheld" }));
        assert_includes(
            &s.watch(&id).await.fires[0],
            json!({ "turnId": turn.id, "withheld": "authority" }),
        );
    });
}

#[test]
fn sends_no_further_page_once_the_link_stops_being_the_owners_between_two_pages() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        let pages = s.between_pages();
        pages.gate.reached().await;
        // The first page is answered; the link becomes another person's before the next is asked for.
        s.enrolled_by(Some("desk"));
        pages.gate.release();
        s.until_watch(&id, json!({ "status": "ended", "endReason": "authority" }))
            .await;
        assert_eq!(pages.after.get(), 0);
        assert_eq!(s.watch(&id).await.fires, []);
    });
}

#[test]
fn sends_no_further_page_once_the_thread_closes_between_two_pages() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        let pages = s.between_pages();
        pages.gate.reached().await;
        // The person closes the thread while the poll's connection still answers.
        let thread = json!({ "threadId": s.talk.thread });
        s.talk.call("coordinator.threads.close", thread).await.unwrap();
        pages.gate.release();
        until_includes(json!({ "status": "closed" }), async || to_value(&s.talk.state().await)).await;
        sleep(6 * POLL).await;
        assert_eq!(pages.after.get(), 0);
        assert_eq!(s.watch(&id).await.fires, []);
    });
}

/// When the watch expires, by this daemon's clock.
async fn expiry(s: &Watching, id: &str) -> i64 {
    date::parse(&s.watch(id).await.expires_at).unwrap()
}

/// The clock passes `expires_at`.
fn pass(clock: &FakeClock, expires_at: i64) {
    clock.advance(expires_at - clock.now() + 1);
}

/// Of a watch that ended `expired` after `box` was away: no recovery was recorded, and nothing fired.
async fn assert_only_expired(s: &Watching, id: &str) {
    assert_includes(
        &s.watch(id).await,
        json!({ "fires": [], "link": { "state": "unreachable" } }),
    );
    assert_eq!(s.link_states().await, ["unreachable"]);
    assert_eq!(s.events("watch.fired").await, []);
    assert_eq!(s.watch_turns().await, []);
}

#[test]
fn ends_a_watch_expired_opening_no_read_when_a_backoff_poll_comes_due_after_its_deadline() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        s.hop.reachable.set(false);
        s.until_unreachable(&id).await;
        let expires_at = expiry(&s, &id).await;
        // The daemon answers again, with the run finished, but only after the deadline: the next backoff
        // poll is due past it.
        s.finish_there().await;
        s.hop.reachable.set(true);
        pass(&s.clock, expires_at);
        s.until_watch(&id, json!({ "status": "ended", "endReason": "expired" }))
            .await;
        sleep(6 * POLL).await;
        // Each read opened, by this daemon's clock as it was opened.
        let opened: Vec<_> = s.hop.opened.borrow().iter().map(|opened| opened.clock_ms).collect();
        assert!(opened.iter().all(|at| *at < expires_at), "{opened:?}, {expires_at}");
        assert_only_expired(&s, &id).await;
    });
}

#[test]
fn sends_no_further_page_once_the_watchs_deadline_passes_between_two_pages_and_ends_it_expired() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        s.hop.reachable.set(false);
        s.until_unreachable(&id).await;
        let expires_at = expiry(&s, &id).await;
        let pages = s.between_pages();
        s.finish_there().await;
        s.hop.reachable.set(true);
        pages.gate.reached().await;
        // The first page is answered; the watch's deadline passes before the next is asked for.
        pass(&s.clock, expires_at);
        pages.gate.release();
        s.until_watch(&id, json!({ "status": "ended", "endReason": "expired" }))
            .await;
        sleep(6 * POLL).await;
        assert_eq!(pages.after.get(), 0);
        // Recorded as expiry: no recovery, no lost authority or link, and the finish read before it fires
        // nothing.
        assert_only_expired(&s, &id).await;
        let ended = s.events("watch.ended").await;
        let reasons: Vec<_> = ended
            .iter()
            .map(|event| to_value(event)["payload"]["reason"].clone())
            .collect();
        assert_eq!(reasons, [json!("expired")]);
    });
}

#[test]
fn treats_a_read_the_log_kept_moving_under_as_no_recovery_backs_off_and_fires_once_when_it_reads_through() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        until(|| s.hop.count() > 0).await;
        s.hop.reachable.set(false);
        s.until_unreachable(&id).await;
        // The daemon answers again, but every page says the log moved: the read never completes.
        let moving = Rc::new(Cell::new(true));
        // How many such pages each connection was sent, by its number.
        let pages: Rc<RefCell<BTreeMap<usize, usize>>> = Rc::default();
        let before = s.hop.count();
        {
            let (moving, pages) = (moving.clone(), pages.clone());
            let (there, hop) = (s.hop.target().clone(), Rc::downgrade(&s.hop));
            s.hop.answer(async move |asked| {
                if asked.params["collection"] != "events" || !moving.get() {
                    return asked.forward().await;
                }
                let connection = hop.upgrade().unwrap().count();
                *pages.borrow_mut().entry(connection).or_default() += 1;
                Ok(empty_page(&there, true))
            });
        }
        s.finish_there().await;
        s.hop.reachable.set(true);
        until(|| s.hop.count() >= before + 3).await;
        // No recovery recorded, nothing inferred from the run, and the watch goes on.
        assert_includes(
            &s.watch(&id).await,
            json!({ "status": "active", "fires": [], "link": { "state": "unreachable" } }),
        );
        assert_eq!(s.link_states().await, ["unreachable"]);
        assert_eq!(s.watch_turns().await, []);
        // Each poll stopped after the restart budget (the latest may still be reading), and the backoff kept
        // growing rather than resetting.
        let latest = s.hop.count();
        let mut read = pages.borrow().clone();
        read.remove(&latest);
        assert!(!read.is_empty() && read.values().all(|pages| *pages == 4), "{read:?}");
        let opened = s.hop.opened.borrow()[before..].to_vec();
        assert!(opened[2].at - opened[1].at >= 4 * POLL);

        // The log holds still: the run is read on from the watch's cursor, recovery is recorded, and the
        // finish fires once.
        s.script(vec![say("Woken.")]);
        moving.set(false);
        s.woken(1).await;
        let done = s.watch(&id).await;
        assert_includes(
            &done,
            json!({ "status": "ended", "endReason": "run-finished", "link": { "state": "reachable" } }),
        );
        assert_eq!(done.fires.len(), 1);
        assert_eq!(s.link_states().await, ["unreachable", "reachable"]);
        assert_eq!(s.events("watch.fired").await.len(), 1);
    });
}

#[test]
fn refuses_a_watch_through_another_persons_link_with_no_card_and_nothing_sent() {
    local(async {
        let _on = remote_on();
        let s = Watching::over(Person::Desk, 10).await;
        let answers = s.turn(vec![watch_there(&["finished"])]).await;
        assert_includes(&answers[0], json!({ "error": { "code": "LINK_NOT_OWNED" } }));
        assert_eq!(s.talk.actions().await, []);
        assert_eq!(s.hop.count(), 0);
        assert!(s.talk.state().await.watches.is_empty());
    });
}

#[test]
fn a_turn_a_watch_started_asks_for_no_first_use_and_sends_nothing_to_an_unapproved_daemon() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        // A watch on this daemon's own run-gate wakes the thread.
        let here = json!({ "runId": "run-gate", "until": ["finished"] });
        s.turn(vec![call("watch_run", here)]).await;
        s.script(vec![
            watch_there(&["finished"]),
            call("list_runs", json!({ "daemon": "box" })),
        ]);
        let before = s.answers().len();
        s.finish_here().await;
        s.woken(1).await;
        let refused = json!({ "error": { "code": "WATCH_TURN" } });
        assert_includes(&s.answers()[before..], json!([refused, refused]));
        assert_eq!(s.talk.actions().await, []);
        assert_eq!(s.hop.count(), 0);
    });
}

#[test]
fn labels_the_watch_with_its_daemon_and_says_when_its_polls_stopped_reaching_it() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        let armed = s.first_view().await;
        assert_includes(
            &armed,
            json!({ "id": id, "runId": "run-gate", "daemon": "box", "state": "armed" }),
        );
        // Reachable is the default: no link state is carried while its polls reach the daemon.
        assert!(armed.get("link").is_none(), "{armed}");
        assert_eq!(s.view().await.watching, Some(1));

        s.hop.reachable.set(false);
        eventually(async || s.first_view().await.get("link").is_some()).await;
        let away = s.first_view().await;
        let recorded = s.watch(&id).await.link.unwrap();
        assert!(recorded.last_heard_at.is_some(), "{recorded:?}");
        let link = json!({
            "state": "unreachable", "since": recorded.since, "lastHeardAt": recorded.last_heard_at,
        });
        assert_includes(&away, json!({ "daemon": "box", "state": "armed", "link": link }));

        // Past the bound it ends `unreachable`: `ended`, never `fired` and never the run finishing.
        s.clock.advance(PAST_THE_BOUND_MS);
        until_includes(json!({ "state": "ended" }), async || s.first_view().await).await;
        assert_includes(
            &s.first_view().await,
            json!({
                "daemon": "box",
                "endReason": "unreachable",
                "fireCount": 0,
                "link": { "state": "unreachable" },
            }),
        );
        assert_eq!(s.view().await.watching, None);
    });
}

#[test]
fn says_a_watch_ended_for_its_link_as_withheld() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        s.links.borrow_mut().clear();
        until_includes(json!({ "id": id, "state": "withheld" }), async || s.first_view().await).await;
        assert_includes(
            &s.first_view().await,
            json!({ "daemon": "box", "endReason": "link-changed" }),
        );
    });
}

#[test]
fn lets_the_owner_cancel_a_linked_watch_it_stops_polling_and_the_run_finishing_wakes_nothing() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished", "step-change"]).await;
        until(|| s.hop.count() > 0).await;

        let cancelled = json!({ "id": id, "daemon": "box", "state": "cancelled", "endReason": "cancelled" });
        assert_includes(&s.cancel(&id).await, json!({ "cancelled": true, "watch": cancelled }));
        let ended = to_value(&s.events("watch.ended").await);
        assert_eq!(ended.as_array().unwrap().len(), 1);
        assert_eq!(ended[0]["origin"], json!({ "kind": "person", "principal": "laptop" }));
        assert_eq!(ended[0]["payload"], json!({ "watchId": id, "reason": "cancelled" }));
        // No poll goes to the linked daemon after the cancel (one already reading when it landed settles).
        sleep(2 * POLL).await;
        let opened = s.hop.count();
        s.finish_there().await;
        sleep(8 * POLL).await;
        assert_eq!(s.hop.count(), opened);
        assert_eq!(s.watch(&id).await.fires, []);
        assert_eq!(s.watch_turns().await, []);
        // Idempotent: a second cancel answers the watch as it is.
        assert_includes(
            &s.cancel(&id).await,
            json!({ "cancelled": false, "watch": { "state": "cancelled", "daemon": "box" } }),
        );
        assert_eq!(s.events("watch.ended").await.len(), 1);
    });
}

#[test]
fn stops_the_backoff_polls_of_an_unreachable_linked_watch_on_cancel() {
    local(async {
        let _on = remote_on();
        let s = Watching::start().await;
        let id = s.armed(&["finished"]).await;
        s.hop.reachable.set(false);
        s.until_unreachable(&id).await;
        let watch = json!({ "state": "cancelled", "daemon": "box", "link": { "state": "unreachable" } });
        assert_includes(&s.cancel(&id).await, json!({ "cancelled": true, "watch": watch }));
        sleep(2 * POLL).await;
        let opened = s.hop.count();
        s.hop.reachable.set(true);
        s.finish_there().await;
        // Past the unreachable bound too: nothing more is written for a cancelled watch.
        s.clock.advance(PAST_THE_BOUND_MS);
        sleep(12 * POLL).await;
        assert_eq!(s.hop.count(), opened);
        assert_eq!(s.events("watch.link").await.len(), 1);
        assert_includes(
            &s.watch(&id).await,
            json!({ "status": "ended", "endReason": "cancelled", "fires": [] }),
        );
    });
}
