//! #2007: the dashboard's invalidations, over scripted sources and a clock the test moves.
//!
//! What the hub itself decides: which collections a change names, that the watcher's own
//! authorization check and credential are read again before every frame, that a frame holds names
//! and ids only, how a burst is coalesced, what is bounded, that a change a caller may not see
//! changes nothing about its watch, and that nothing is sent because time passed.

use orrery_auth::principal::{Grant, Permission, ResourceScope};
use orrery_testkit::{local_paused, settle};

use super::super::watch_testing::*;
use super::*;

/// One watcher: what it was sent, and a credential the test can change or take away.
struct Seat {
    credential: String,
    /// What its transport can reread; `None`, every collection.
    collections: Option<Vec<DashboardCollection>>,
    principal: RefCell<Option<Rc<Principal>>>,
    reads: Cell<usize>,
    full: Cell<bool>,
    frames: RefCell<Vec<Json>>,
    /// The daemon's clock at each frame, beside `frames`.
    sent_at: RefCell<Vec<f64>>,
    clock: Monotonic,
    ended: RefCell<Vec<DashboardInvalidationReason>>,
}
impl WatchSubscriber for Seat {
    fn credential_id(&self) -> &str {
        &self.credential
    }
    fn current(&self) -> Option<Rc<Principal>> {
        self.reads.set(self.reads.get() + 1);
        self.principal.borrow().clone()
    }
    fn collections(&self) -> Option<&[DashboardCollection]> {
        self.collections.as_deref()
    }
    fn send(&self, params: &DashboardInvalidatedParams) {
        self.frames
            .borrow_mut()
            .push(serde_json::to_value(params).expect("a frame"));
        self.sent_at.borrow_mut().push(self.clock.now());
    }
    fn congested(&self) -> bool {
        self.full.get()
    }
    fn ended(&self, reason: DashboardInvalidationReason) {
        self.ended.borrow_mut().push(reason);
    }
}

struct Watching {
    seat: Rc<Seat>,
    opened: std::result::Result<DashboardWatch, WatchRefusal>,
}
impl Watching {
    fn watch(&self) -> &DashboardWatch {
        self.opened.as_ref().expect("a watch")
    }
    fn refused(&self) -> Option<WatchRefusal> {
        self.opened.as_ref().err().copied()
    }
    fn frames(&self) -> Vec<Json> {
        self.seat.frames.borrow().clone()
    }
    fn count(&self) -> usize {
        self.seat.frames.borrow().len()
    }
    fn clear(&self) {
        self.seat.frames.borrow_mut().clear();
    }
    fn of(&self, collection: &str) -> Vec<Json> {
        self.frames()
            .into_iter()
            .filter(|frame| frame["collection"] == collection)
            .collect()
    }
    fn of_run(&self, collection: &str, run_id: &str) -> Vec<Json> {
        self.of(collection)
            .into_iter()
            .filter(|frame| frame["runId"] == run_id)
            .collect()
    }
    fn run_ids(&self, collection: &str) -> Vec<String> {
        let named = |frame: &Json| frame["runId"].as_str().expect("a run").to_owned();
        self.of(collection).iter().map(named).collect()
    }
    fn collections(&self) -> Vec<String> {
        let mut named: Vec<String> = self
            .frames()
            .iter()
            .map(|frame| frame["collection"].as_str().expect("a collection").to_owned())
            .collect();
        named.sort();
        named
    }
    fn now(&self, principal: Option<Principal>) {
        *self.seat.principal.borrow_mut() = principal.map(Rc::new);
    }
    fn reads(&self) -> usize {
        self.seat.reads.get()
    }
    fn ended(&self) -> Vec<DashboardInvalidationReason> {
        self.seat.ended.borrow().clone()
    }
    fn closed(&self) -> bool {
        self.watch().closed()
    }
}

struct Setup {
    hub: DashboardInvalidations,
    sources: Rc<Sources>,
    guard: Rc<Guard>,
    clock: Monotonic,
}
fn setup() -> Setup {
    limited(|_| {})
}
fn limited(change: impl FnOnce(&mut DashboardWatchLimits)) -> Setup {
    let mut limits = DASHBOARD_WATCH_LIMITS;
    change(&mut limits);
    let sources = Sources::new();
    let guard = Rc::new(Guard::default());
    let hub = DashboardInvalidations::new(DashboardInvalidationsOptions {
        source: Some(sources.clone()),
        agents: Some(sources.clone()),
        live_inputs: Some(sources.clone()),
        fleet: None,
        authorizer: guard.clone(),
        limits,
    });
    Setup {
        hub,
        sources,
        guard,
        clock: Monotonic::start(),
    }
}
impl Setup {
    /// Without waiting for what it starts.
    fn announce(&self, event: &OrreryEvent) {
        self.sources.announce(event);
    }
    async fn emit(&self, events: &[OrreryEvent]) {
        for event in events {
            self.announce(event);
        }
        self.guard.quiesce().await;
    }
    async fn agent_changed(&self) {
        self.sources.agent_changed();
        self.guard.quiesce().await;
    }
    async fn live_lapsed(&self, run_id: &str) {
        self.sources.live_lapsed(run_id);
        self.guard.quiesce().await;
    }
    fn watcher(&self, initial: Principal) -> Watching {
        self.reading(initial, None)
    }
    fn reading(&self, initial: Principal, collections: Option<&[DashboardCollection]>) -> Watching {
        let opened = Rc::new(initial);
        let seat = Rc::new(Seat {
            credential: opened.credential_id.clone().expect("a credential"),
            collections: collections.map(<[_]>::to_vec),
            principal: RefCell::new(Some(opened.clone())),
            reads: Cell::new(0),
            full: Cell::new(false),
            frames: RefCell::default(),
            sent_at: RefCell::default(),
            clock: self.clock,
            ended: RefCell::default(),
        });
        Watching {
            opened: self.hub.watch(seat.clone(), opened),
            seat,
        }
    }
    fn shows(&self, principal: &str, runs: &[&str]) {
        self.guard.shows(principal, runs);
    }
    fn checks(&self) -> usize {
        self.guard.checks.borrow().len()
    }
    fn checks_of(&self, principal: &str) -> usize {
        let checks = self.guard.checks.borrow();
        checks.iter().filter(|check| check.principal == principal).count()
    }
    fn listening(&self) -> [usize; 3] {
        let Sources { events, agents, live } = &*self.sources;
        [events.len(), agents.len(), live.len()]
    }
}

const GRANT_CHANGED: DashboardInvalidationReason = DashboardInvalidationReason::GrantChanged;
const OVERFLOW: DashboardInvalidationReason = DashboardInvalidationReason::Overflow;
/// What `ended` holds of a watch the daemon did not end.
const NOT_ENDED: [DashboardInvalidationReason; 0] = [];

mod what_a_change_names {
    use super::*;

    #[test]
    fn names_the_collections_each_source_notification_makes_stale_and_nothing_else() {
        let sources: Vec<(&str, Vec<&str>)> = NotificationMethod::ALL
            .iter()
            .filter(|method| !invalidation_sources(**method).is_empty())
            .map(|method| {
                let named = invalidation_sources(*method)
                    .iter()
                    .map(|named| named.as_str())
                    .collect();
                (method.as_str(), named)
            })
            .collect();
        assert_eq!(
            sources,
            [
                ("run.changed", vec!["overview", "runs", "attention"]),
                ("step.changed", vec!["overview", "runs", "agents"]),
                ("input.opened", vec!["overview", "attention"]),
                ("input.answered", vec!["overview", "attention"]),
                ("input.invalidated", vec!["overview", "attention"]),
                ("agent.changed", vec!["overview", "agents"]),
            ]
        );
        assert_eq!(
            DASHBOARD_ANNOUNCED_COLLECTIONS.map(|named| named.as_str()),
            ["overview", "runs", "attention", "agents", "session"]
        );
    }

    #[test]
    fn sends_one_invalidation_of_each_collection_for_a_runs_status_change_to_a_caller_that_can_see_the_run() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            let changed = run_started("run-a");
            h.emit(std::slice::from_ref(&changed)).await;
            assert_eq!(
                owner.frames(),
                [
                    json!({ "collection": "runs", "runId": "run-a", "seq": changed.seq, "reason": "changed" }),
                    json!({ "collection": "attention", "runId": "run-a", "seq": changed.seq, "reason": "changed" }),
                    json!({ "collection": "overview", "reason": "changed" }),
                ]
            );
            // Nothing more follows on its own.
            advance(60_000).await;
            assert_eq!(owner.count(), 3);
        });
    }

    #[test]
    fn sends_none_to_a_caller_whose_scope_hides_the_run_and_none_to_one_without_runs_read() {
        local_paused(async {
            let h = setup();
            let alice = h.watcher(alice());
            let bob = h.watcher(scoped("bob", &[Permission::RunsRead], owned()));
            let config = h.watcher(who("config", &[Permission::ConfigRead]));
            h.shows("alice", &["run-a"]);
            h.shows("bob", &["run-b"]);
            h.emit(&[run_started("run-a"), step_started("run-a")]).await;
            advance(5000).await;
            assert!(!alice.of_run("runs", "run-a").is_empty());
            assert!(!alice.of("overview").is_empty());
            // Not the run, and not the overview or the agents a hidden run moved either.
            assert_eq!(bob.count(), 0);
            assert_eq!(config.count(), 0);
            // Each watcher was put to the check as itself, for the run and nothing else.
            for principal in ["alice", "bob", "config"] {
                assert!(h.checks_of(principal) > 0, "{principal}");
            }
            for check in h.guard.checks.borrow().iter() {
                assert_eq!(check.params, json!({ "runId": "run-a" }));
            }
        });
    }

    #[test]
    fn names_a_steps_run_and_the_agents_an_asks_attention_and_an_agents_health_without_a_run() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            let runs_only = h.watcher(who("runs-only", &[Permission::RunsRead]));
            h.emit(&[step_started("run-a")]).await;
            assert_eq!(owner.collections(), ["agents", "overview", "runs"]);
            // The steps in progress on an agent are the run reader's own read too.
            assert_eq!(runs_only.collections(), ["agents", "overview", "runs"]);

            advance(5000).await;
            owner.clear();
            runs_only.clear();
            let asked = event(
                "human.requested",
                "run-a",
                json!({
                    "stepRunId": "run-a-step",
                    "requestId": "ask-1",
                    "kind": "decision",
                    "question": CANARY,
                    "options": [{ "id": CANARY, "label": CANARY }],
                    "context": {},
                }),
            );
            h.emit(std::slice::from_ref(&asked)).await;
            assert_eq!(
                owner.frames(),
                [
                    json!({ "collection": "attention", "runId": "run-a", "seq": asked.seq, "reason": "changed" }),
                    json!({ "collection": "overview", "reason": "changed" }),
                ]
            );

            advance(5000).await;
            owner.clear();
            runs_only.clear();
            h.agent_changed().await;
            assert_eq!(
                owner.frames(),
                [
                    json!({ "collection": "overview", "reason": "changed" }),
                    json!({ "collection": "agents", "reason": "changed" }),
                ]
            );
            // An agent's health is `agents.read`'s: a run reader is told nothing of it.
            assert_eq!(runs_only.count(), 0);

            advance(5000).await;
            owner.clear();
            h.live_lapsed("run-a").await;
            assert_eq!(
                owner.frames(),
                [
                    json!({ "collection": "attention", "runId": "run-a", "reason": "changed" }),
                    json!({ "collection": "overview", "reason": "changed" }),
                ]
            );
        });
    }

    #[test]
    fn is_silent_for_agent_output_and_for_events_no_folded_notification_is_made_of() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.emit(&[
                event(
                    "agent.update",
                    "run-a",
                    json!({ "stepRunId": "s", "sessionId": "x", "update": { "kind": "agent_message_chunk", "text": CANARY } }),
                ),
                event("vars.set", "run-a", json!({ "vars": { "note": CANARY } })),
                event("step.inputs", "run-a", json!({ "stepRunId": "s", "artifactIds": [] })),
            ])
            .await;
            advance(5000).await;
            assert_eq!(owner.count(), 0);
            assert_eq!(h.checks(), 0);
        });
    }

    #[test]
    fn withholds_a_change_whose_check_fails_and_says_nothing_of_the_failure() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.guard.failing.set(true);
            h.emit(&[run_started("run-a")]).await;
            advance(5000).await;
            assert_eq!(owner.count(), 0);
            assert!(!owner.closed());
        });
    }
}

mod a_frame_holds_names_and_ids_only {
    use super::*;

    #[test]
    fn carries_nothing_of_the_event_behind_it_no_type_status_text_count_or_time() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.emit(&[
                event(
                    "run.failed",
                    "run-a",
                    json!({ "error": { "code": "AGENT_FAILED", "message": CANARY, "details": { "path": CANARY } } }),
                ),
                event(
                    "step.failed",
                    "run-a",
                    json!({ "stepRunId": CANARY, "willRetry": false, "error": { "code": "X", "message": CANARY } }),
                ),
                event(
                    "human.requested",
                    "run-a",
                    json!({ "stepRunId": "s", "requestId": CANARY, "kind": "decision", "question": CANARY, "options": [], "context": {} }),
                ),
                event(
                    "human.answered",
                    "run-a",
                    json!({ "stepRunId": "s", "requestId": "ask", "answer": CANARY }),
                ),
            ])
            .await;
            h.agent_changed().await;
            h.live_lapsed("run-a").await;
            advance(5000).await;
            let frames = owner.frames();
            assert!(frames.len() > 4);
            for frame in &frames {
                let keys = frame.as_object().expect("an object").keys();
                for key in keys {
                    assert!(
                        ["collection", "runId", "seq", "reason"].contains(&key.as_str()),
                        "{key}"
                    );
                }
                assert_eq!(frame["reason"], "changed");
            }
            let sent = Json::from(frames).to_string();
            for word in [CANARY, "failed", "AGENT_FAILED", "decision", "2026", "builder", "ask"] {
                assert!(!sent.contains(word), "{word}");
            }
        });
    }
}

mod coalescing {
    use super::*;

    #[test]
    fn sends_at_most_two_invalidations_of_a_run_for_a_burst_of_100_changes_inside_a_second() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            let burst: Vec<OrreryEvent> = (0..100)
                .map(|index| match index % 2 {
                    0 => event("run.resumed", "run-a", json!({})),
                    _ => step_started("run-a"),
                })
                .collect();
            // Spread over 990 ms of the daemon's clock.
            for one in &burst {
                h.emit(std::slice::from_ref(one)).await;
                advance(10).await;
            }
            advance(10_000).await;
            for collection in ["runs", "attention"] {
                let sent = owner.of_run(collection, "run-a").len();
                assert!((1..=2).contains(&sent), "{collection}: {sent}");
            }
            for collection in ["overview", "agents"] {
                let sent = owner.of(collection).len();
                assert!((1..=2).contains(&sent), "{collection}: {sent}");
            }
            // The last frame of the run says where the run got to.
            let last = owner.of_run("runs", "run-a").pop().expect("a frame");
            assert_eq!(last["seq"], burst[99].seq);
            // And the check ran for what was held and sent, not once a change: two releases of two
            // notifications, each checked when it was first held and again before its frame.
            assert!(h.checks() <= 8, "{}", h.checks());
        });
    }

    #[test]
    fn sends_the_same_two_when_the_100_changes_arrive_in_one_turn_of_the_loop() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            let burst: Vec<OrreryEvent> = (0..100).map(|_| run_started("run-a")).collect();
            h.emit(&burst).await;
            // The whole burst is in the intake before anyone is asked, so the first frame already
            // says where the run got to; the TypeScript asks about the first change at once.
            let first = json!({ "collection": "runs", "runId": "run-a", "seq": burst[99].seq, "reason": "changed" });
            let first = [first];
            assert_eq!(owner.of_run("runs", "run-a"), first);
            advance(60_000).await;
            assert_eq!(owner.of_run("runs", "run-a"), first);
            assert_eq!(owner.of("overview").len(), 1);
        });
    }

    #[test]
    fn holds_a_change_made_inside_the_interval_until_the_interval_has_passed() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            let (first, last) = (run_started("run-a"), run_started("run-a"));
            h.emit(std::slice::from_ref(&first)).await;
            h.emit(&[run_started("run-a"), last.clone()]).await;
            let frame = |of: &OrreryEvent| json!({ "collection": "runs", "runId": "run-a", "seq": of.seq, "reason": "changed" });
            assert_eq!(owner.of_run("runs", "run-a"), [frame(&first)]);
            advance(999).await;
            assert_eq!(owner.of_run("runs", "run-a").len(), 1);
            advance(1).await;
            let last = OrreryEvent {
                seq: first.seq + 2,
                ..last
            };
            assert_eq!(owner.of_run("runs", "run-a"), [frame(&first), frame(&last)]);
            advance(60_000).await;
            assert_eq!(owner.of_run("runs", "run-a").len(), 2);
            assert_eq!(owner.of("overview").len(), 2);
        });
    }

    #[test]
    fn holds_a_whole_collection_to_one_a_second_however_many_runs_name_it() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            for run_id in runs("run", 20) {
                h.emit(&[run_started(&run_id)]).await;
                advance(40).await;
            }
            // 20 runs in 800 ms: each run is named at once, the overview once and then once more.
            assert_eq!(owner.of("runs").len(), 20);
            assert_eq!(owner.of("overview").len(), 1);
            advance(10_000).await;
            assert_eq!(owner.of("overview").len(), 2);
        });
    }

    #[test]
    fn does_not_delay_one_run_for_another() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            advance(100).await;
            h.emit(&[run_started("run-b")]).await;
            assert_eq!(owner.run_ids("runs"), ["run-a", "run-b"]);
        });
    }
}

mod the_caller_is_read_again_before_every_frame {
    use super::*;

    #[test]
    fn sends_nothing_more_once_the_credential_is_gone_held_frames_included() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            let before = owner.count();
            assert!(before > 0);
            // A second change is held for the interval; the credential is revoked while it waits.
            h.emit(&[run_started("run-a")]).await;
            owner.now(None);
            advance(10_000).await;
            assert_eq!(owner.count(), before);
            assert!(owner.closed());
            // It ended without a frame: the transport closes a revoked credential's connection
            // itself.
            assert_eq!(owner.ended(), NOT_ENDED);
            assert_eq!(h.hub.len(), 0);
            h.emit(&[run_started("run-b")]).await;
            assert_eq!(owner.count(), before);
        });
    }

    #[test]
    fn reads_the_credential_for_each_frame_it_sends() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            assert_eq!(owner.count(), 3);
            // Before the check and after it, and again for the overview.
            assert!(owner.reads() >= 3);
        });
    }

    #[test]
    fn withholds_a_frame_when_the_credential_lapses_while_its_check_is_waiting() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.announce(&run_started("run-a"));
            while h.checks() == 0 {
                tokio::task::yield_now().await;
            }
            // The check is in flight.
            owner.now(None);
            settle().await;
            advance(5000).await;
            assert_eq!(owner.count(), 0);
            assert!(owner.closed());
        });
    }

    #[test]
    fn ends_the_watch_with_one_session_invalidation_when_the_grant_changes() {
        let before: Vec<Permission> = owner_permissions()
            .into_iter()
            .filter(|held| *held != Permission::HostTelemetryRead)
            .collect();
        let widened = [before.clone(), vec![Permission::HostTelemetryRead]].concat();
        let re_scoped = ResourceScope {
            workflows: Grant::Only(vec!["only".to_owned()]),
            ..owned()
        };
        for (how, now) in [
            ("narrowed", who("owner", &[Permission::RunsRead])),
            ("widened", who("owner", &widened)),
            ("re-scoped", scoped("owner", &before, re_scoped)),
        ] {
            local_paused(async {
                let h = setup();
                let owner = h.watcher(who("owner", &before));
                h.emit(&[run_started("run-a")]).await;
                owner.clear();
                owner.now(Some(now));
                advance(5000).await;
                h.emit(&[run_started("run-b")]).await;
                // Nothing of run-b, under either grant: the one frame says the watch is over.
                let last = [json!({ "collection": "session", "reason": "grant-changed" })];
                assert_eq!(owner.frames(), last, "{how}");
                assert_eq!(owner.ended(), [GRANT_CHANGED], "{how}");
                assert!(owner.closed(), "{how}");
                h.emit(&[run_started("run-c")]).await;
                advance(5000).await;
                assert_eq!(owner.count(), 1, "{how}");
            });
        }
    }

    #[test]
    fn ends_a_held_frames_watch_too_a_narrowed_grant_never_sees_what_was_held_under_the_wider_one() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            h.emit(&[run_started("run-a")]).await;
            owner.clear();
            owner.now(Some(who("owner", &[Permission::ConfigRead])));
            advance(5000).await;
            let last = [json!({ "collection": "session", "reason": "grant-changed" })];
            assert_eq!(owner.frames(), last);
        });
    }

    #[test]
    fn ends_an_idle_watch_when_its_transport_asks_with_no_change_to_send() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            assert!(owner.watch().check());
            assert_eq!(owner.count(), 0);
            owner.now(Some(who("owner", &[Permission::RunsRead])));
            assert!(!owner.watch().check());
            let last = [json!({ "collection": "session", "reason": "grant-changed" })];
            assert_eq!(owner.frames(), last);
            assert_eq!(owner.ended(), [GRANT_CHANGED]);
            assert!(!owner.watch().check());

            let gone = h.watcher(who("viewer", &[Permission::RunsRead]));
            gone.now(None);
            assert!(!gone.watch().check());
            assert_eq!(gone.count(), 0);
            assert!(gone.closed());
        });
    }

    #[test]
    fn ends_the_watch_when_another_principal_answers_for_the_credential() {
        local_paused(async {
            let h = setup();
            let watcher = h.watcher(owner());
            watcher.now(Some(Principal {
                id: "someone-else".to_owned(),
                ..owner()
            }));
            h.emit(&[run_started("run-a")]).await;
            let last = [json!({ "collection": "session", "reason": "grant-changed" })];
            assert_eq!(watcher.frames(), last);
        });
    }
}

mod what_is_bounded {
    use super::*;

    #[test]
    fn ends_a_watch_that_would_hold_changes_for_more_runs_than_it_may_and_says_so() {
        local_paused(async {
            let h = limited(|limits| limits.max_pending_runs = 8);
            let owner = h.watcher(owner());
            h.emit(&all_started(&runs("run", 9))).await;
            advance(5000).await;
            let last = json!({ "collection": "session", "reason": "overflow" });
            assert_eq!(owner.frames().last(), Some(&last));
            assert_eq!(owner.of("session").len(), 1);
            assert_eq!(owner.ended(), [OVERFLOW]);
            assert!(owner.closed());
            assert_eq!(h.hub.len(), 0);
        });
    }

    #[test]
    fn reads_the_caller_before_the_overflow_frame_as_before_any_other() {
        local_paused(async {
            let h = limited(|limits| limits.max_pending_runs = 2);
            let gone = h.watcher(who("gone", &owner_permissions()));
            let narrowed = h.watcher(who("narrowed", &owner_permissions()));
            h.emit(&all_started(&runs("run", 2))).await;
            gone.clear();
            narrowed.clear();
            gone.now(None);
            narrowed.now(Some(who("narrowed", &[Permission::RunsRead])));
            h.emit(&[run_started("run-2")]).await;
            // Neither is told that it overflowed: one is no longer a caller, the other's grants
            // moved.
            assert_eq!(gone.count(), 0);
            assert_eq!(gone.ended(), NOT_ENDED);
            let last = [json!({ "collection": "session", "reason": "grant-changed" })];
            assert_eq!(narrowed.frames(), last);
            assert_eq!(narrowed.ended(), [GRANT_CHANGED]);
        });
    }

    #[test]
    fn holds_as_many_runs_as_its_limit_across_an_interval_and_frees_them_when_it_passes() {
        local_paused(async {
            let h = limited(|limits| limits.max_pending_runs = 8);
            let owner = h.watcher(owner());
            for round in 0..5 {
                h.emit(&all_started(&runs(&format!("run-{round}"), 8))).await;
                advance(1000).await;
            }
            assert!(!owner.closed());
            assert_eq!(owner.of("runs").len(), 40);
        });
    }

    #[test]
    fn ends_the_watch_of_a_connection_that_has_stopped_reading_with_one_last_frame() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            owner.clear();
            owner.seat.full.set(true);
            advance(5000).await;
            h.emit(&[run_started("run-b"), run_started("run-c")]).await;
            advance(5000).await;
            let last = [json!({ "collection": "session", "reason": "overflow" })];
            assert_eq!(owner.frames(), last);
            assert_eq!(owner.ended(), [OVERFLOW]);
            assert_eq!(h.hub.len(), 0);
        });
    }

    #[test]
    fn refuses_a_watcher_past_the_daemons_limit_or_the_credentials_and_takes_one_when_another_closes() {
        local_paused(async {
            let h = limited(|limits| {
                limits.max_watchers = 3;
                limits.max_per_credential = 2;
            });
            let reader = |id| who(id, &[Permission::RunsRead]);
            let first = h.watcher(reader("alice"));
            let second = h.watcher(reader("alice"));
            assert!(first.opened.is_ok() && second.opened.is_ok());
            assert_eq!(h.watcher(reader("alice")).refused(), Some(WatchRefusal::Credential));
            assert!(h.watcher(reader("bob")).opened.is_ok());
            assert_eq!(h.watcher(reader("carol")).refused(), Some(WatchRefusal::Daemon));
            assert_eq!(h.hub.len(), 3);
            first.watch().close();
            first.watch().close();
            assert_eq!(h.hub.len(), 2);
            assert!(h.watcher(reader("carol")).opened.is_ok());
        });
    }

    #[test]
    fn ships_the_limits_the_design_names() {
        local_paused(async {
            assert_eq!(
                DASHBOARD_WATCH_LIMITS,
                DashboardWatchLimits {
                    max_watchers: 128,
                    max_per_credential: 16,
                    max_pending_runs: 256,
                    max_intake_runs: 4096,
                    interval_ms: 1000,
                }
            );
            assert_eq!(
                serde_json::to_value(setup().hub.describe()).expect("an answer"),
                json!({
                    "collections": ["overview", "runs", "attention", "agents", "session"],
                    "intervalMs": 1000,
                })
            );
        });
    }
}

/// A synthetic daemon with two tenants. `alice` reads her own runs (`alice-*`); every other run,
/// the agent registry and every lapsed ask are outside what her reads show. What happens out there
/// must not change one frame of her watch, when it is sent, or whether the watch goes on.
mod a_change_the_caller_may_not_see_changes_nothing_about_its_watch {
    use super::*;

    /// Alice's own work over three seconds: two runs, a burst, a held frame, a quiet stretch.
    const OWN: [(u64, &str, &str); 6] = [
        (0, "run", "alice-1"),
        (40, "step", "alice-1"),
        (300, "run", "alice-2"),
        (320, "resumed", "alice-1"),
        (1500, "step", "alice-2"),
        (2600, "run", "alice-1"),
    ];

    /// Play Alice's work, with `between` run before each of her changes and after the last. The
    /// event positions are the same in every play, so two plays can be compared frame for frame.
    async fn play(h: &Setup, between: impl AsyncFn(usize)) -> Watching {
        h.shows("alice", &["alice-1", "alice-2"]);
        let alice = h.watcher(alice());
        let mut at = 0;
        for (index, (when, what, run_id)) in OWN.into_iter().enumerate() {
            between(index).await;
            advance(when - at).await;
            at = when;
            SEQ.set(1000 + index as i64);
            let change = match what {
                "run" => run_started(run_id),
                "step" => step_started(run_id),
                _ => event("run.resumed", run_id, json!({})),
            };
            h.emit(&[change]).await;
        }
        between(OWN.len()).await;
        advance(10_000).await;
        alice
    }

    fn trace(watcher: &Watching) -> (Vec<(f64, Json)>, Vec<DashboardInvalidationReason>, bool, usize) {
        let sent_at = watcher.seat.sent_at.borrow().clone();
        let frames = sent_at.into_iter().zip(watcher.frames()).collect();
        (frames, watcher.ended(), watcher.closed(), watcher.reads())
    }

    #[test]
    fn sends_the_same_frames_at_the_same_times_and_reads_the_caller_as_often_whatever_else_the_daemon_does() {
        let alone = local_paused(async {
            let quiet = setup();
            let alice = play(&quiet, async |_| {}).await;
            (trace(&alice), alice.of("agents").len())
        });
        local_paused(async {
            // The same daemon, busy: before each of Alice's changes, and after the last, other runs
            // change at once, twice as many as the daemon's intake holds and 32 times what one
            // watcher may; the agent registry moves; and asks lapse on runs she cannot see.
            let busy = setup();
            let intake = DASHBOARD_WATCH_LIMITS.max_intake_runs;
            let with_others = play(&busy, async |step| {
                let hidden: Vec<OrreryEvent> = runs(&format!("other-{step}"), 2 * intake)
                    .iter()
                    .enumerate()
                    .map(|(index, run_id)| match index % 2 {
                        0 => step_started(run_id),
                        _ => run_started(run_id),
                    })
                    .collect();
                busy.emit(&hidden).await;
                busy.agent_changed().await;
                busy.live_lapsed(&format!("other-{step}-0")).await;
            })
            .await;
            // The intake did fill, each time.
            assert!(busy.hub.unheard() >= (OWN.len() * intake) as u64);

            assert!(alone.0.0.len() > 6);
            assert_eq!(trace(&with_others), alone.0);
            assert!(!with_others.closed());
            assert_eq!(with_others.ended(), NOT_ENDED);
            // No frame names anything of the other tenant's, and none says the watch was under
            // pressure.
            let sent = Json::from(with_others.frames()).to_string();
            for word in ["other-", "session", "overflow"] {
                assert!(!sent.contains(word), "{word}");
            }
            assert_eq!(with_others.of("agents").len(), alone.1);
            // The busy daemon did put the hidden changes it held to her check: that is all they
            // cost her.
            assert!(busy.checks_of("alice") > OWN.len() * intake);
            // And it left no timer behind for work she was never sent.
            assert_eq!(busy.hub.timers(), 0);
        });
    }

    #[test]
    fn leaves_a_watch_that_may_see_none_of_it_untouched_no_frame_no_end_no_read_of_its_caller_no_timer() {
        local_paused(async {
            let h = limited(|limits| limits.max_pending_runs = 8);
            h.shows("alice", &[]);
            let alice = h.watcher(alice());
            let config = h.watcher(who("config", &[Permission::ConfigRead]));
            for round in 0..3 {
                h.emit(&all_started(&runs(&format!("other-{round}"), 100))).await;
                h.agent_changed().await;
                h.live_lapsed(&format!("other-{round}-0")).await;
                assert_eq!(h.hub.timers(), 0);
                advance(400).await;
            }
            advance(60_000).await;
            for watcher in [&alice, &config] {
                assert_eq!(watcher.count(), 0);
                assert_eq!(watcher.ended(), NOT_ENDED);
                assert!(!watcher.closed());
                assert_eq!(watcher.reads(), 0);
            }
            assert_eq!(h.hub.len(), 2);
            // Each was asked, as itself, and that is all.
            assert!(h.checks_of("alice") > 0);
            assert!(h.checks_of("config") > 0);
        });
    }

    #[test]
    fn does_not_let_hidden_changes_take_room_a_full_interval_of_the_callers_own_runs_still_fits_after_them() {
        local_paused(async {
            let h = limited(|limits| limits.max_pending_runs = 8);
            let mine = runs("alice", 8);
            h.shows("alice", &mine.iter().map(String::as_str).collect::<Vec<_>>());
            let alice = h.watcher(alice());
            h.emit(&all_started(&runs("other", 200))).await;
            h.emit(&all_started(&mine)).await;
            let steps: Vec<OrreryEvent> = runs("other", 200).iter().map(|run_id| step_started(run_id)).collect();
            h.emit(&steps).await;
            advance(5000).await;
            assert!(!alice.closed());
            assert_eq!(alice.ended(), NOT_ENDED);
            assert_eq!(alice.run_ids("runs"), mine);
            assert_eq!(alice.of("session").len(), 0);
        });
    }

    #[test]
    fn still_bounds_what_the_caller_may_see_one_more_of_its_own_runs_than_it_may_hold_ends_its_watch_and_only_its() {
        local_paused(async {
            let h = limited(|limits| limits.max_pending_runs = 8);
            let mine = runs("alice", 9);
            h.shows("alice", &mine.iter().map(String::as_str).collect::<Vec<_>>());
            h.shows("bob", &["bob-1"]);
            let alice = h.watcher(alice());
            let bob = h.watcher(scoped("bob", &[Permission::RunsRead], owned()));
            h.emit(&all_started(&runs("other", 200))).await;
            assert!(!alice.closed());
            h.emit(&all_started(&mine)).await;
            advance(5000).await;
            // Eight of her runs were held and announced; the ninth had no room.
            assert_eq!(alice.run_ids("runs"), mine[..8]);
            let last = json!({ "collection": "session", "reason": "overflow" });
            assert_eq!(alice.frames().last(), Some(&last));
            assert_eq!(alice.of("session").len(), 1);
            assert_eq!(alice.ended(), [OVERFLOW]);
            assert!(alice.closed());
            // Her overflow is hers alone: the tenant beside her saw nothing of it.
            assert_eq!(bob.count(), 0);
            assert_eq!(bob.ended(), NOT_ENDED);
            assert!(!bob.closed());
            h.emit(&[run_started("bob-1")]).await;
            assert_eq!(bob.of_run("runs", "bob-1").len(), 1);
        });
    }

    #[test]
    fn is_held_to_the_grants_it_was_opened_with_a_hidden_change_is_no_reason_to_read_a_caller_whose_grants_moved() {
        local_paused(async {
            let h = setup();
            let config = h.watcher(who("config", &[Permission::ConfigRead]));
            // Widened since: the next thing that reads the caller ends the watch. A run it could
            // not hear of when it opened is not that thing.
            let widened = who("config", &[Permission::ConfigRead, Permission::RunsRead]);
            config.now(Some(widened));
            h.emit(&[run_started("run-a")]).await;
            advance(5000).await;
            assert_eq!(config.count(), 0);
            assert_eq!(config.reads(), 0);
            assert!(!config.closed());
            // The transport's own revalidation is.
            assert!(!config.watch().check());
            let last = [json!({ "collection": "session", "reason": "grant-changed" })];
            assert_eq!(config.frames(), last);
        });
    }

    #[test]
    fn puts_a_run_the_daemons_intake_has_no_room_for_to_nobody_whoever_may_see_it() {
        local_paused(async {
            let h = limited(|limits| limits.max_intake_runs = 5);
            h.shows("alice", &["alice-1"]);
            let alice = h.watcher(alice());
            let owner = h.watcher(owner());
            // Ten runs in one turn: five wait, and five find no room. The last of the five is one
            // Alice may see, and it is passed over like the rest.
            let runs = [runs("other", 9), vec!["alice-1".to_owned()]].concat();
            h.emit(&all_started(&runs)).await;
            advance(5000).await;
            assert_eq!(h.hub.unheard(), 5);
            assert_eq!(owner.run_ids("runs"), runs[..5]);
            for watcher in [&alice, &owner] {
                assert_eq!(watcher.of("session").len(), 0);
                assert_eq!(watcher.ended(), NOT_ENDED);
                assert!(!watcher.closed());
            }
            assert_eq!(alice.count(), 0);
            assert_eq!(alice.reads(), 0);
            // The agent registry is one entry and is never the one without room.
            for run_id in &runs {
                h.announce(&step_started(run_id));
            }
            h.agent_changed().await;
            advance(5000).await;
            assert!(!owner.of("agents").is_empty());
            // And what comes after the intake has emptied is announced as ever.
            h.emit(&[run_started("alice-1")]).await;
            assert_eq!(alice.of_run("runs", "alice-1").len(), 1);
            assert_eq!(owner.of_run("runs", "alice-1").len(), 1);
        });
    }
}

mod a_transport_that_reaches_only_some_reads {
    use super::DashboardCollection::{Fleet, Overview, Runs, Session};
    use super::*;

    #[test]
    fn is_sent_the_collections_it_can_reread_and_no_other() {
        local_paused(async {
            let h = setup();
            let overview = h.reading(owner(), Some(&[Overview, Session]));
            let lists = h.reading(owner(), Some(&[Overview, Runs]));
            let all = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            h.emit(&[step_started("run-a")]).await;
            h.agent_changed().await;
            h.live_lapsed("run-b").await;
            advance(5000).await;
            let named = |watcher: &Watching| {
                let mut named = watcher.collections();
                named.dedup();
                named
            };
            assert_eq!(named(&all), ["agents", "attention", "overview", "runs"]);
            assert_eq!(named(&lists), ["overview", "runs"]);
            // A run is named only where a collection it reads takes one.
            assert!(lists.run_ids("runs").iter().all(|run_id| run_id == "run-a"));
            let changed = json!({ "collection": "overview", "reason": "changed" });
            assert_eq!(overview.frames(), [changed.clone(), changed]);
            // Coalesced like any whole collection: the same overview frames the unfiltered watcher
            // got.
            assert_eq!(overview.frames(), all.of("overview"));
        });
    }

    #[test]
    fn holds_nothing_by_run_for_a_caller_that_rereads_no_collection_by_run_so_no_number_of_runs_ends_its_watch() {
        local_paused(async {
            let h = limited(|limits| limits.max_pending_runs = 8);
            let overview = h.reading(owner(), Some(&[Overview, Session]));
            let all = h.watcher(owner());
            for round in 0..3 {
                h.emit(&all_started(&runs(&format!("run-{round}"), 100))).await;
                advance(1000).await;
            }
            assert_eq!(all.ended(), [OVERFLOW]);
            assert_eq!(overview.ended(), NOT_ENDED);
            assert!(!overview.closed());
            for frame in overview.frames() {
                assert_eq!(frame, json!({ "collection": "overview", "reason": "changed" }));
            }
            // At most two a second, however many runs: the first change at once, the rest together.
            assert!((3..=6).contains(&overview.count()), "{}", overview.count());
            // And it asks no more than it has to: once a collection is due, more changes are not
            // checked.
            assert!(h.checks_of("owner") < 100, "{}", h.checks_of("owner"));
        });
    }

    #[test]
    fn does_not_check_hold_or_send_a_change_that_names_nothing_it_can_reread() {
        local_paused(async {
            let h = setup();
            let none = h.reading(owner(), Some(&[Session]));
            let fleet = h.reading(who("other", &owner_permissions()), Some(&[Fleet]));
            h.emit(&[run_started("run-a"), step_started("run-a")]).await;
            h.agent_changed().await;
            h.live_lapsed("run-a").await;
            advance(5000).await;
            for watcher in [&none, &fleet] {
                assert_eq!(watcher.count(), 0);
                assert_eq!(watcher.reads(), 0);
                assert!(!watcher.closed());
            }
            assert_eq!(h.checks(), 0);
            assert_eq!(h.hub.timers(), 0);
            // Its own ending is still sent, whatever it can reread.
            none.now(Some(who("owner", &[Permission::RunsRead])));
            assert!(!none.watch().check());
            let last = [json!({ "collection": "session", "reason": "grant-changed" })];
            assert_eq!(none.frames(), last);
        });
    }

    #[test]
    fn still_makes_the_callers_own_check_a_run_its_reads_hide_moves_no_collection_for_it() {
        local_paused(async {
            let h = setup();
            h.shows("alice", &["alice-1"]);
            let alice = h.reading(alice(), Some(&[Overview, Session]));
            h.emit(&all_started(&runs("other", 300))).await;
            h.agent_changed().await;
            advance(5000).await;
            assert_eq!(alice.count(), 0);
            assert_eq!(alice.reads(), 0);
            h.emit(&[run_started("alice-1")]).await;
            let changed = [json!({ "collection": "overview", "reason": "changed" })];
            assert_eq!(alice.frames(), changed);
            // The caller was read before that frame.
            assert!(alice.reads() > 0);
        });
    }
}

mod nothing_ticks {
    use super::*;

    #[test]
    fn listens_to_a_source_only_while_someone_watches() {
        local_paused(async {
            let h = setup();
            assert_eq!(h.listening(), [0, 0, 0]);
            let one = h.watcher(owner());
            let two = h.watcher(who("viewer", &[Permission::RunsRead]));
            assert_eq!(h.listening(), [1, 1, 1]);
            one.watch().close();
            assert_eq!(h.listening(), [1, 1, 1]);
            two.watch().close();
            assert_eq!(h.listening(), [0, 0, 0]);
        });
    }

    #[test]
    fn sets_no_timer_and_sends_nothing_while_nothing_changes() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            assert_eq!(h.hub.timers(), 0);
            advance(3_600_000).await;
            assert_eq!(owner.count(), 0);
            assert_eq!(owner.reads(), 0);
            assert_eq!(h.checks(), 0);
            assert_eq!(h.hub.timers(), 0);
        });
    }

    #[test]
    fn leaves_no_timer_behind_once_a_burst_has_been_sent() {
        local_paused(async {
            let h = setup();
            let owner = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            h.emit(&[run_started("run-a"), step_started("run-b")]).await;
            assert_eq!(h.hub.timers(), 1);
            advance(1000).await;
            let sent = owner.count();
            assert_eq!(h.hub.timers(), 0);
            advance(3_600_000).await;
            assert_eq!(owner.count(), sent);
        });
    }

    #[test]
    fn drops_what_it_held_and_its_timer_when_the_watch_closes_or_the_daemon_does() {
        local_paused(async {
            let h = setup();
            let one = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            h.emit(&[run_started("run-a")]).await;
            let sent = one.count();
            one.watch().close();
            assert_eq!(h.hub.timers(), 0);
            advance(5000).await;
            assert_eq!(one.count(), sent);

            let other = h.watcher(owner());
            h.emit(&[run_started("run-a")]).await;
            h.emit(&[run_started("run-a")]).await;
            let sent = other.count();
            h.hub.close();
            assert!(other.closed());
            assert_eq!(other.ended(), NOT_ENDED);
            assert_eq!(h.listening(), [0, 0, 0]);
            advance(5000).await;
            assert_eq!(other.count(), sent);
            assert_eq!(h.watcher(owner()).refused(), Some(WatchRefusal::Daemon));
        });
    }
}
