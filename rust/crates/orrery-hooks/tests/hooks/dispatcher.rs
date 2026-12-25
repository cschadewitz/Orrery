//! `hooks-dispatcher-1937.test.ts`: the observe hook dispatcher over the hook journal. Matching, lanes,
//! limits, the launch checks, the one way a command hook's answer is read (`require_verified_completion`),
//! crash recovery with at most one redelivery, redaction, and nothing at all with the flag off. Every
//! wait is a deterministic injection point: a held runner, a manual scheduler, a fake clock, a journal
//! whose writes can be cut as a power cut would.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, FakeClock, Json, OrreryError, Result, json};
use orrery_core::features::only_features;
use orrery_core::hooks::{DeclaredHook, HookOrigin, HookRefusedRoot};
use orrery_hooks::hook_runner::{HookCommandFailure, HookCompletion};
use orrery_hooks::hooks::*;
use orrery_hooks::lifecycle::{
    DaemonLifecycleRecord, LifecycleBus, LifecycleBusOptions, LifecycleDelivery, LifecycleEvent, LifecycleLog,
    LifecycleReplaySources, LifecycleSourceKind, replay_lifecycle,
};
use orrery_js::json::{stringify, to_value};
use orrery_model::HookEventName as Event;
use orrery_store::{
    HookDelivery, HookDeliveryOpen, HookDeliveryRetry, HookDeliverySettle, HookFailureReason, HookJournal,
    HookJournalCursor, HookJournalCursorSource, HookJournalRecord, HookJournalWrite, HookJournalWriteOptions,
    HookUntrustedReason, InMemoryHookJournal, open_hook_journal,
};
use orrery_testkit::{local, until};

use crate::fixtures::{Events, RUN, STEP, run_log};
use crate::support::*;

const CANARY: &str = "canary-7f3e-not-for-hooks";

/// A run log of the events the tests deliver, with `CANARY` in text a run wrote.
fn log() -> Vec<Json> {
    run_log(
        RUN,
        &[
            json!({
                "type": "run.created",
                "payload": {
                    "workflowId": "ai-sdlc",
                    "workflowVersion": "3",
                    "workspace": { "hostId": "local", "cwd": "/w" },
                    "vars": {},
                },
            }),
            json!({ "type": "run.started", "payload": {} }),
            json!({
                "type": "step.scheduled",
                "payload": { "stepRunId": STEP, "nodeId": "build", "nodeType": "agent", "attempt": 1 },
            }),
            json!({ "type": "step.started", "payload": { "stepRunId": STEP, "inputArtifactIds": [] } }),
            json!({
                "type": "step.waiting",
                "payload": { "stepRunId": STEP, "on": "human", "detail": format!("token {CANARY} here") },
            }),
            json!({
                "type": "step.completed",
                "payload": { "stepRunId": STEP, "result": { "artifactIds": [], "data": {} } },
            }),
            json!({ "type": "run.completed", "payload": { "outcome": "success" } }),
        ],
    )
}

fn redaction() -> HookEnvelopeRedaction {
    HookEnvelopeRedaction::new(|value| match value {
        Json::String(text) => Json::String(text.replace(CANARY, "[REDACTED]")),
        other => other,
    })
}

fn run_scope(event: &LifecycleEvent) -> Option<HookEnvelopeScope> {
    let run_id = event.run_id.clone()?;
    Some(HookEnvelopeScope {
        run: HookEnvelopeRun {
            id: run_id.clone(),
            root_run_id: run_id,
            workflow_id: "ai-sdlc".to_owned(),
            workflow_version: "3".to_owned(),
        },
        step: event.step_run_id.clone().map(|id| HookEnvelopeStep {
            agent_id: Some("claude".to_owned()),
            host_id: Some("local".to_owned()),
            ..HookEnvelopeStep::new(id, "build".to_owned(), "agent".to_owned(), 1)
        }),
        secrets: redaction(),
    })
}

/// A scheduler the test advances by hand.
struct Scheduler {
    clock: Rc<FakeClock>,
    timers: RefCell<Vec<(u64, i64, Box<dyn FnOnce()>)>>,
    next_id: Cell<u64>,
}

impl Scheduler {
    fn new(clock: &Rc<FakeClock>) -> Rc<Self> {
        Rc::new(Scheduler {
            clock: clock.clone(),
            timers: RefCell::default(),
            next_id: Cell::new(0),
        })
    }

    fn schedule(self: &Rc<Self>) -> HookSchedule {
        let timers = self.clone();
        Rc::new(move |ms, wake| {
            let id = timers.next_id.replace(timers.next_id.get() + 1);
            let at = timers.clock.now() + ms as i64;
            timers.timers.borrow_mut().push((id, at, wake));
            let timers = timers.clone();
            Box::new(move || timers.timers.borrow_mut().retain(|(timer, ..)| *timer != id))
        })
    }

    /// Move the clock to the next timer and fire it.
    fn next(&self) -> bool {
        let (_, at, wake) = {
            let mut timers = self.timers.borrow_mut();
            let Some(first) = (0..timers.len()).min_by_key(|&timer| timers[timer].1) else {
                return false;
            };
            timers.remove(first)
        };
        self.clock.advance((at - self.clock.now()).max(0));
        wake();
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Write {
    Open,
    Start,
    Retry,
    Settle,
}

/// A journal whose writes fail once `cut` is set, as after a power cut.
struct Cuttable {
    journal: Rc<dyn HookJournal>,
    cut: Cell<bool>,
    cut_on: Cell<Option<Write>>,
}

impl Cuttable {
    fn new(journal: Rc<dyn HookJournal>) -> Rc<Self> {
        Rc::new(Cuttable {
            journal,
            cut: Cell::new(false),
            cut_on: Cell::new(None),
        })
    }

    fn guard(&self, write: Write) -> Result<()> {
        if self.cut_on.get() == Some(write) {
            self.cut.set(true);
        }
        if self.cut.get() {
            return Err(OrreryError::plain(format!("power cut before {write:?}: {CANARY}")));
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl HookJournal for Cuttable {
    async fn open(
        &self,
        id: &str,
        input: HookDeliveryOpen,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.guard(Write::Open)?;
        self.journal.open(id, input, options).await
    }

    async fn start(
        &self,
        id: &str,
        delivery: &str,
        attempt: i64,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.guard(Write::Start)?;
        self.journal.start(id, delivery, attempt, options).await
    }

    async fn retry(
        &self,
        id: &str,
        delivery: &str,
        attempt: i64,
        retry: HookDeliveryRetry,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.guard(Write::Retry)?;
        self.journal.retry(id, delivery, attempt, retry, options).await
    }

    async fn settle(
        &self,
        id: &str,
        delivery: &str,
        attempt: i64,
        settle: HookDeliverySettle,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.guard(Write::Settle)?;
        self.journal.settle(id, delivery, attempt, settle, options).await
    }

    async fn reopen(
        &self,
        id: &str,
        delivery: &str,
        expected: orrery_store::HookDeliveryReopen,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.journal.reopen(id, delivery, expected, options).await
    }

    async fn read(&self, id: &str) -> Result<Vec<HookJournalRecord>> {
        self.journal.read(id).await
    }

    async fn deliveries(&self, id: &str) -> Result<Vec<HookDelivery>> {
        self.journal.deliveries(id).await
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.journal.list().await
    }
}

struct Harness {
    dispatcher: HookDispatcher,
    journal: Rc<dyn HookJournal>,
    problems: Rc<RefCell<Vec<HookDispatchProblem>>>,
    deliveries: Vec<LifecycleDelivery>,
}

/// What a test changes of the harness.
struct Setup<'a> {
    fixture: &'a Fixture,
    hooks: Vec<DeclaredHook>,
    options: HookDispatcherOptions,
    events: Rc<Events>,
    problems: Rc<RefCell<Vec<HookDispatchProblem>>>,
}

fn stored(fixture: &Fixture) -> Rc<dyn HookJournal> {
    Rc::new(open_hook_journal(&fixture.store_dir, None))
}

fn recorded_events() -> Rc<Events> {
    let events = Rc::new(Events::default());
    events.add_all(&log());
    events
}

impl<'a> Setup<'a> {
    fn new(fixture: &'a Fixture, hooks: Vec<DeclaredHook>, runner: HookCommandRunner) -> Self {
        Self::over(fixture, hooks, runner, recorded_events())
    }

    fn over(fixture: &'a Fixture, hooks: Vec<DeclaredHook>, runner: HookCommandRunner, events: Rc<Events>) -> Self {
        let mut setup = fixture.setup(Trust::all(fixture));
        setup.runner = Some(runner);
        let roots = fixture.roots();
        let sources = events.clone();
        let mut options = HookDispatcherOptions::new(
            setup,
            stored(fixture),
            scope_of(fixture, hooks.clone(), None),
            Rc::new(move |_| {
                let roots = roots.clone();
                Box::pin(async move { Ok(roots) })
            }),
            Rc::new(move |log| {
                let events = sources.clone();
                Box::pin(async move { replay(events, &log).await })
            }),
            "boot-1",
        );
        let problems: Rc<RefCell<Vec<HookDispatchProblem>>> = Rc::default();
        let reported = problems.clone();
        options.problem = Some(Rc::new(move |problem| reported.borrow_mut().push(problem)));
        Setup {
            fixture,
            hooks,
            options,
            events,
            problems,
        }
    }

    fn with(mut self, change: impl FnOnce(&mut HookDispatcherOptions)) -> Self {
        change(&mut self.options);
        self
    }

    fn queue_per_hook(mut self, limit: usize) -> Self {
        self.options.scope = scope_of(self.fixture, self.hooks.clone(), Some(limit));
        self
    }

    async fn build(self) -> Harness {
        let journal = self.options.journal.clone();
        Harness {
            dispatcher: HookDispatcher::new(self.options).unwrap(),
            journal,
            problems: self.problems,
            deliveries: replay(self.events, &run()).await.unwrap(),
        }
    }
}

async fn replay(events: Rc<Events>, log: &LifecycleLog) -> Result<Vec<LifecycleDelivery>> {
    let sources = LifecycleReplaySources {
        events,
        plans: None,
        memory: None,
    };
    replay_lifecycle(&sources, log, None, &mut |_| ()).await
}

fn run() -> LifecycleLog {
    LifecycleLog {
        source: LifecycleSourceKind::Run,
        key: RUN.to_owned(),
    }
}

fn scope_of(fixture: &Fixture, hooks: Vec<DeclaredHook>, queue_per_hook: Option<usize>) -> HookEventScopes {
    let variables = fixture.variables();
    Rc::new(move |event| {
        let scope = HookEventScope {
            hooks: hooks.clone(),
            variables: variables.clone(),
            run: run_scope(&event),
            queue_per_hook,
            allowed_urls: None,
        };
        Box::pin(async move { Ok(Some(scope)) })
    })
}

impl Harness {
    fn named(&self, name: Event) -> LifecycleDelivery {
        self.deliveries
            .iter()
            .find(|delivery| delivery.event.name == name)
            .unwrap()
            .clone()
    }

    async fn accept_all(&self) {
        for delivery in &self.deliveries {
            self.dispatcher.accept(delivery.clone()).await;
        }
    }

    async fn accept(&self, name: Event) {
        self.dispatcher.accept(self.named(name)).await;
    }

    async fn journaled(&self) -> Vec<HookDelivery> {
        journaled(&self.journal).await
    }

    async fn records(&self) -> Vec<HookJournalRecord> {
        records(&self.journal).await
    }
}

async fn journaled(journal: &Rc<dyn HookJournal>) -> Vec<HookDelivery> {
    let first = journal.list().await.unwrap().remove(0);
    journal.deliveries(&first).await.unwrap()
}

async fn records(journal: &Rc<dyn HookJournal>) -> Vec<HookJournalRecord> {
    let first = journal.list().await.unwrap().remove(0);
    journal.read(&first).await.unwrap()
}

/// A delivery's state, reason and attempts, as the journal spells them.
fn end(delivery: &HookDelivery) -> (&str, Option<&str>, i64) {
    let reason = delivery.reason.map(|reason| reason.as_str());
    (delivery.state.as_str(), reason, delivery.attempts)
}

fn record_types(records: &[HookJournalRecord]) -> Vec<String> {
    let types = records
        .iter()
        .map(|record| to_value(record)["type"].as_str().unwrap().to_owned());
    types.collect()
}

/// Everything the journal's files hold.
fn store_bytes(fixture: &Fixture) -> String {
    let Ok(entries) = fs::read_dir(format!("{}/hook-journal", fixture.store_dir)) else {
        return String::new();
    };
    let files = entries.map(|entry| entry.unwrap().path());
    let logs = files.filter(|file| file.extension().is_some_and(|extension| extension == "jsonl"));
    logs.map(|file| fs::read_to_string(file).unwrap()).collect()
}

fn notify(events: Json) -> DeclaredHook {
    hook("notify", json!({ "event": events }))
}

#[test]
fn with_the_flag_off_refuses_to_construct_a_dispatcher_so_nothing_is_matched_journaled_or_run() {
    let fixture = Fixture::new();
    let runner = Runner::new();
    let setup = Setup::new(&fixture, vec![notify(json!("run.started"))], runner.run());
    let _off = only_features(&[]);
    let error = HookDispatcher::new(setup.options).err().unwrap();
    assert!(error.is(ErrorCode::NotSupported));
    assert_eq!(runner.count(), 0);
    assert!(fs::read_dir(&fixture.store_dir).is_err());
}

#[test]
fn a_dispatcher_needs_this_processs_boot_id() {
    let fixture = Fixture::new();
    let setup = Setup::new(&fixture, vec![], Runner::new().run()).with(|options| options.boot_id.clear());
    let error = HookDispatcher::new(setup.options).err().unwrap();
    assert!(error.is(ErrorCode::Internal));
}

mod a_command_hooks_answer_is_taken_only_when_its_end_was_verified {
    use super::*;

    #[test]
    fn judges_every_completion_only_verified_could_succeed() {
        let unverified = HookJudged::Failed {
            reason: HookFailureReason::CompletionUnverified,
            retry: false,
        };
        assert_eq!(judge_hook_command_result(&observed()), unverified);
        let mut unknown = observed();
        unknown.completion = HookCompletion::Unknown;
        unknown.outcome = orrery_hooks::hook_runner::HookCommandOutcome::Timeout;
        unknown.failure = Some(HookCommandFailure::Timeout);
        assert_eq!(judge_hook_command_result(&unknown), unverified);
        assert_eq!(
            judge_hook_command_result(&not_started(HookCommandFailure::Spawn, "")),
            HookJudged::Failed {
                reason: HookFailureReason::Spawn,
                retry: true
            }
        );
        assert_eq!(
            judge_hook_command_result(&not_started(HookCommandFailure::Refused, "")),
            HookJudged::Failed {
                reason: HookFailureReason::Refused,
                retry: false
            }
        );
        assert_eq!(judge_hook_command_result(&verified()), HookJudged::Succeeded);
    }

    #[test]
    fn records_a_started_command_delivery_as_failed_completion_unverified_never_succeeded_never_retried() {
        local(async {
            let fixture = Fixture::new();
            let runner = Runner::new();
            let harness = Setup::new(&fixture, vec![notify(json!("run.started"))], runner.run())
                .build()
                .await;
            harness.accept_all().await;
            harness.dispatcher.settled().await;
            assert_eq!(runner.count(), 1);
            let delivery = &harness.journaled().await[0];
            assert_eq!(end(delivery), ("failed", Some("completion-unverified"), 1));
            let outcome = to_value(&delivery.outcome);
            assert_eq!(outcome["completion"], "observed");
            assert_eq!(outcome["exitCode"], 0);
            assert!(!store_bytes(&fixture).contains("\"succeeded\""));
        });
    }

    #[test]
    fn sends_only_the_envelope_builders_bytes_redacted_deliverable_for_this_hook_and_delivery() {
        local(async {
            let fixture = Fixture::new();
            let runner = Runner::new();
            let notify = notify(json!("step.waiting"));
            let harness = Setup::new(&fixture, vec![notify.clone()], runner.run()).build().await;
            harness.accept_all().await;
            harness.dispatcher.settled().await;
            let request = runner.calls.borrow()[0].clone();
            let waiting = harness.named(Event::StepWaiting);
            let cursor = HookJournalCursor {
                source: HookJournalCursorSource::Run,
                key: RUN.to_owned(),
                seq: waiting.cursor.seq,
                index: 0,
            };
            let delivery_id = hook_delivery_id(&notify.r#ref, &cursor);
            let context = HookEnvelopeContext {
                hook: HookEnvelopeHook {
                    id: "notify".to_owned(),
                    payload: None,
                },
                delivery: HookEnvelopeDelivery {
                    id: delivery_id.clone(),
                    redelivery: false,
                },
                daemon: daemon(),
                workspace_root: fixture.workspace.clone(),
                remote_paths: false,
                run: run_scope(&waiting.event),
            };
            let HookEnvelopeResult::Built(expected) = build_hook_envelope(&waiting.event, &context).unwrap() else {
                panic!("expected an envelope");
            };
            assert_eq!(request.envelope, expected.bytes);
            assert!(orrery_model::hooks::check_deliverable_hook_bytes(request.envelope.clone()).is_ok());
            assert!(!String::from_utf8(request.envelope).unwrap().contains(CANARY));
            assert_eq!(request.hook_id, "notify");
            assert_eq!(request.event, Event::StepWaiting);
            assert_eq!(request.delivery_id, delivery_id);
            assert_eq!(request.timeout_seconds, 30);
            // Only the trust store's pinned copy, with the digest it was trusted with.
            assert_eq!(request.program.path, fixture.pinned);
            assert_eq!(request.program.digest, sha("p"));
        });
    }
}

mod skips_with_their_reasons {
    use super::*;

    #[test]
    fn records_an_untrusted_a_disabled_and_an_http_hook_as_skipped_and_runs_none_of_them() {
        local(async {
            let fixture = Fixture::new();
            let runner = Runner::new();
            let started = |more: Json| {
                let mut definition = json!({ "event": "run.started" });
                for (key, value) in more.as_object().unwrap() {
                    definition[key] = value.clone();
                }
                definition
            };
            let untrusted = hook("untrusted", started(json!({})));
            let edited = hook("edited", started(json!({})));
            let trust = Trust::all(&fixture);
            trust.distrust(&untrusted.r#ref, HookUntrustedReason::Untrusted);
            trust.distrust(&edited.r#ref, HookUntrustedReason::ProgramChanged);
            let hooks = vec![
                untrusted,
                edited,
                hook("disabled", started(json!({ "enabled": false }))),
                hook("http", started(json!({ "http": { "url": "https://h.example.com/x" } }))),
            ];
            let harness = Setup::new(&fixture, hooks, runner.run())
                .with(|options| options.setup.trust = trust)
                .build()
                .await;
            harness.accept_all().await;
            harness.dispatcher.settled().await;
            assert_eq!(runner.count(), 0);
            let deliveries = harness.journaled().await;
            let states: Vec<_> = deliveries.iter().map(|d| (d.hook.id.as_str(), end(d))).collect();
            assert_eq!(
                states,
                [
                    ("untrusted", ("skipped", Some("untrusted"), 0)),
                    ("edited", ("skipped", Some("program-changed"), 0)),
                    ("disabled", ("skipped", Some("disabled"), 0)),
                    ("http", ("skipped", Some("handler-unavailable"), 0)),
                ]
            );
        });
    }

    #[test]
    fn rechecks_every_writable_root_at_launch_a_directory_a_session_added_since_included() {
        local(async {
            let fixture = Fixture::new();
            let runner = Runner::new();
            let roots = Rc::new(RefCell::new(fixture.roots()));
            let now = roots.clone();
            let harness = Setup::new(
                &fixture,
                vec![notify(json!(["run.started", "step.started"]))],
                runner.run(),
            )
            .with(|options| {
                options.writable_roots = Rc::new(move |_| {
                    let roots = now.borrow().clone();
                    Box::pin(async move { Ok(roots) })
                });
            })
            .build()
            .await;
            harness.accept(Event::RunStarted).await;
            harness.dispatcher.settled().await;
            assert_eq!(runner.count(), 1);
            // A session adds the hooks directory: the next launch is refused.
            roots.borrow_mut().push(HookRefusedRoot {
                source: "additionalDirectories[0]".to_owned(),
                path: format!("{}/hooks", fixture.config_dir),
            });
            harness.accept(Event::StepStarted).await;
            harness.dispatcher.settled().await;
            assert_eq!(runner.count(), 1);
            let deliveries = harness.journaled().await;
            assert_eq!(
                end(deliveries.last().unwrap()),
                ("skipped", Some("program-in-writable-root"), 0)
            );
        });
    }

    #[test]
    fn asks_the_trust_store_at_launch_so_a_revocation_after_the_delivery_opened_is_honoured() {
        local(async {
            let fixture = Fixture::new();
            let runner = Runner::new();
            let notify = notify(json!("run.started"));
            let trust = Trust::all(&fixture);
            let harness = Setup::new(&fixture, vec![notify.clone()], runner.run())
                .with(|options| {
                    options.setup.trust = trust.clone();
                    let scope = options.scope.clone();
                    options.scope = Rc::new(move |event| {
                        // Revoked between the open (first scope) and the launch (trust check).
                        trust.distrust(&notify.r#ref, HookUntrustedReason::Untrusted);
                        scope(event)
                    });
                })
                .build()
                .await;
            harness.accept(Event::RunStarted).await;
            harness.dispatcher.settled().await;
            assert_eq!(runner.count(), 0);
            assert_eq!(end(&harness.journaled().await[0]), ("skipped", Some("untrusted"), 0));
        });
    }
}

mod matching {
    use super::*;

    #[test]
    fn matches_context_and_payload_fields_and_a_nodes_hook_only_on_its_own_node() {
        local(async {
            let fixture = Fixture::new();
            let harness = Setup::new(&fixture, vec![], Runner::new().run()).build().await;
            let matches = |hook: DeclaredHook, name: Event| {
                let event = harness.named(name).event;
                hook_matches(&hook, name, &event.payload, run_scope(&event).as_ref())
            };
            let waiting = |origin: HookOrigin, more: Json| {
                let mut definition = json!({ "event": "step.waiting" });
                if !more.is_null() {
                    definition["match"] = more;
                }
                matches(hook_of(origin, "a", definition), Event::StepWaiting)
            };
            let node = |node_id: &str| HookOrigin::Node {
                workflow_id: "ai-sdlc".to_owned(),
                node_id: node_id.to_owned(),
            };
            assert!(waiting(HookOrigin::Daemon, json!({ "node": "bu*" })));
            assert!(!waiting(HookOrigin::Daemon, json!({ "node": ["x", "y"] })));
            assert!(waiting(node("build"), Json::Null));
            assert!(!waiting(node("review"), Json::Null));
            let other = HookOrigin::Workflow {
                workflow_id: "other".to_owned(),
            };
            assert!(!waiting(other, Json::Null));
            let finished = |outcome: &str| {
                let definition = json!({ "event": "run.finished", "match": { "outcome": outcome } });
                matches(hook("f", definition), Event::RunFinished)
            };
            assert!(finished("success"));
            assert!(!finished("failure"));
        });
    }

    #[test]
    fn gives_a_delivery_one_id_however_often_its_event_is_seen() {
        let cursor = HookJournalCursor {
            source: HookJournalCursorSource::Run,
            key: RUN.to_owned(),
            seq: 3,
            index: 0,
        };
        let id = hook_delivery_id("daemon/a", &cursor);
        let digits = id.strip_prefix("hd_").unwrap();
        assert_eq!(digits.len(), 26);
        assert!(
            digits
                .chars()
                .all(|digit| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(digit))
        );
        assert_eq!(hook_delivery_id("daemon/a", &cursor.clone()), id);
        assert_ne!(hook_delivery_id("daemon/b", &cursor), id);
        assert_ne!(
            hook_delivery_id("daemon/a", &HookJournalCursor { index: 1, ..cursor }),
            id
        );
    }
}

mod lanes_attempts_and_limits {
    use super::*;

    #[test]
    fn runs_one_hooks_deliveries_for_one_run_serially_and_in_log_order_and_other_hooks_alongside() {
        local(async {
            let fixture = Fixture::new();
            let (slow, fast) = (Runner::new(), Runner::new());
            let events = json!({ "event": ["run.started", "step.started"] });
            let hooks = vec![hook("slow", events.clone()), hook("fast", events)];
            let (hold, run) = (slow.hold(), fast.run());
            let runner: HookCommandRunner = Rc::new(move |request, options| {
                if request.hook_id == "slow" {
                    hold(request, options)
                } else {
                    run(request, options)
                }
            });
            let harness = Setup::new(&fixture, hooks, runner).build().await;
            harness.accept_all().await;
            // The slow hook's first delivery holds its lane; the fast hook has run both of its own.
            until(|| fast.count() == 2).await;
            assert_eq!(slow.events(), ["run.started"]);
            slow.release(0, observed());
            until(|| slow.held() == 2).await;
            assert_eq!(slow.events(), ["run.started", "step.started"]);
            slow.release(1, observed());
            harness.dispatcher.settled().await;
        });
    }

    #[test]
    fn retries_a_launch_that_did_not_start_with_backoff_five_attempts_at_most_later_ones_as_redeliveries() {
        local(async {
            let fixture = Fixture::new();
            let clock = Rc::new(FakeClock::at(
                orrery_js::date::parse("2026-12-10T21:00:00.000Z").unwrap(),
            ));
            let timers = Scheduler::new(&clock);
            let runner = Runner::new();
            let spawn = runner.answering(|_, _| not_started(HookCommandFailure::Spawn, CANARY));
            let harness = Setup::new(&fixture, vec![notify(json!("run.started"))], spawn)
                .with(|options| {
                    options.clock = Some(clock.clone());
                    options.schedule = Some(timers.schedule());
                })
                .build()
                .await;
            harness.accept(Event::RunStarted).await;
            loop {
                harness.dispatcher.settled().await;
                if !timers.next() {
                    break;
                }
            }
            assert_eq!(runner.count(), 5);
            let redelivery: Vec<Json> = runner
                .envelopes()
                .iter()
                .map(|sent| sent["redelivery"].clone())
                .collect();
            assert_eq!(json!(redelivery), json!([false, true, true, true, true]));
            let ids: BTreeSet<String> = runner
                .calls
                .borrow()
                .iter()
                .map(|call| call.delivery_id.clone())
                .collect();
            assert_eq!(ids.len(), 1);
            assert_eq!(end(&harness.journaled().await[0]), ("failed", Some("spawn"), 5));
            let records: Vec<Json> = harness.records().await.iter().map(to_value).collect();
            let retried = records
                .iter()
                .filter(|record| record["type"] == "hook.delivery.retried");
            let not_before: Vec<Json> = retried.map(|record| record["notBefore"].clone()).collect();
            assert_eq!(
                json!(not_before),
                json!([
                    "2026-12-10T21:00:01.000Z",
                    "2026-12-10T21:00:05.000Z",
                    "2026-12-10T21:00:21.000Z",
                    "2026-12-10T21:01:21.000Z",
                ])
            );
        });
    }

    #[test]
    fn records_every_delivery_past_queue_per_hook_as_skipped_backlog_raises_attention_once_and_drops_none() {
        local(async {
            let fixture = Fixture::new();
            let runner = Runner::new();
            let attention: Rc<RefCell<Vec<HookBacklogAttention>>> = Rc::default();
            let raised = attention.clone();
            let notify = notify(json!([
                "run.started",
                "step.started",
                "step.waiting",
                "step.finished",
                "run.finished"
            ]));
            let harness = Setup::new(&fixture, vec![notify.clone()], runner.hold())
                .queue_per_hook(2)
                .with(|options| options.attention = Some(Rc::new(move |item| raised.borrow_mut().push(item))))
                .build()
                .await;
            harness.accept_all().await;
            until(|| runner.held() == 1).await;
            let all = harness.journaled().await;
            let states: Vec<_> = all
                .iter()
                .map(|delivery| (delivery.event.as_str(), end(delivery).0, end(delivery).1))
                .collect();
            assert_eq!(
                states,
                [
                    ("run.started", "running", None),
                    ("step.started", "pending", None),
                    ("step.waiting", "skipped", Some("backlog")),
                    ("step.finished", "skipped", Some("backlog")),
                    ("run.finished", "skipped", Some("backlog")),
                ]
            );
            assert_eq!(
                *attention.borrow(),
                [HookBacklogAttention {
                    hook_ref: notify.r#ref,
                    queue_per_hook: 2
                }]
            );
            runner.release(0, observed());
            until(|| runner.held() == 2).await;
            runner.release(1, observed());
            harness.dispatcher.settled().await;
            let all = harness.journaled().await;
            assert!(
                all.iter()
                    .all(|delivery| ["failed", "skipped"].contains(&end(delivery).0))
            );
        });
    }
}

mod crash_recovery_one_final_state_at_most_one_redelivery {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Crash {
        Start,
        During,
        Settle,
    }

    struct Crashed {
        crashed: Vec<HookDelivery>,
        after: Vec<HookDelivery>,
        records: Vec<HookJournalRecord>,
        first: Runner,
        second: Runner,
    }

    async fn crash_at(fixture: &Fixture, point: Crash) -> Crashed {
        let hooks = vec![notify(json!("run.started"))];
        let real = stored(fixture);
        let cut = Cuttable::new(real.clone());
        let events = recorded_events();
        let first = Runner::new();
        let a = Setup::over(fixture, hooks.clone(), first.hold(), events.clone())
            .with(|options| options.journal = cut.clone())
            .build()
            .await;
        match point {
            Crash::Start => cut.cut_on.set(Some(Write::Start)),
            Crash::Settle => cut.cut_on.set(Some(Write::Settle)),
            Crash::During => {}
        }
        a.accept(Event::RunStarted).await;
        if point != Crash::Start {
            until(|| first.held() == 1).await;
            // The daemon dies while the hook runs: nothing it does afterwards reaches the disk.
            if point == Crash::During {
                cut.cut.set(true);
            }
            first.release(0, observed());
        }
        a.dispatcher.settled().await;
        let crashed = journaled(&real).await;

        // A new daemon over the same store.
        let second = Runner::new();
        let b = Setup::over(fixture, hooks, second.run(), events)
            .with(|options| options.boot_id = "boot-2".to_owned())
            .build()
            .await;
        b.dispatcher.recover(vec![]).await;
        b.dispatcher.settled().await;
        Crashed {
            crashed,
            after: journaled(&real).await,
            records: records(&real).await,
            first,
            second,
        }
    }

    #[test]
    fn before_the_hook_ran_delivers_it_once_not_as_a_redelivery() {
        local(async {
            let fixture = Fixture::new();
            let found = crash_at(&fixture, Crash::Start).await;
            assert_eq!(end(&found.crashed[0]), ("pending", None, 0));
            assert_eq!(found.first.count(), 0);
            assert_eq!(found.second.count(), 1);
            assert_eq!(found.second.envelopes()[0]["redelivery"], false);
            assert_eq!(found.after.len(), 1);
            assert_eq!(end(&found.after[0]), ("failed", Some("completion-unverified"), 1));
            assert_eq!(found.after[0].redeliveries, 0);
            let types = record_types(&found.records);
            let settled = types.iter().filter(|kind| *kind == "hook.delivery.settled");
            assert_eq!(settled.count(), 1);
        });
    }

    #[test]
    fn during_or_after_the_hook_ran_before_its_end_was_recorded_redelivers_it_once_same_id() {
        for point in [Crash::During, Crash::Settle] {
            local(async {
                let fixture = Fixture::new();
                let found = crash_at(&fixture, point).await;
                assert_eq!(end(&found.crashed[0]), ("running", None, 1));
                assert_eq!(found.second.count(), 1);
                assert_eq!(
                    found.second.calls.borrow()[0].delivery_id,
                    found.first.calls.borrow()[0].delivery_id
                );
                assert_eq!(found.second.envelopes()[0]["redelivery"], true);
                assert_eq!(found.after.len(), 1);
                assert_eq!(end(&found.after[0]), ("failed", Some("completion-unverified"), 2));
                assert_eq!(found.after[0].redeliveries, 1);
                assert_eq!(
                    record_types(&found.records),
                    [
                        "hook.delivery.opened",
                        "hook.delivery.started",
                        "hook.delivery.retried",
                        "hook.delivery.started",
                        "hook.delivery.settled",
                    ]
                );
                assert_eq!(to_value(&found.records[2])["reason"], "interrupted");
            });
        }
    }

    #[test]
    fn after_its_end_was_recorded_runs_nothing_again() {
        local(async {
            let fixture = Fixture::new();
            let hooks = vec![notify(json!("run.started"))];
            let (first, second) = (Runner::new(), Runner::new());
            let events = recorded_events();
            let a = Setup::over(&fixture, hooks.clone(), first.run(), events.clone())
                .build()
                .await;
            a.accept(Event::RunStarted).await;
            a.dispatcher.settled().await;
            let b = Setup::over(&fixture, hooks, second.run(), events)
                .with(|options| options.boot_id = "boot-2".to_owned())
                .build()
                .await;
            b.dispatcher.recover(vec![run()]).await;
            b.dispatcher.settled().await;
            assert_eq!(first.count(), 1);
            assert_eq!(second.count(), 0);
            assert_eq!(b.records().await.len(), 3);
        });
    }

    #[test]
    fn matches_after_a_restart_what_a_followed_log_made_durable_while_the_daemon_was_down() {
        local(async {
            let fixture = Fixture::new();
            let hooks = vec![notify(json!(["run.started", "run.finished"]))];
            let events = recorded_events();
            let a = Setup::over(&fixture, hooks.clone(), Runner::new().run(), events.clone())
                .build()
                .await;
            a.accept(Event::RunStarted).await;
            a.dispatcher.settled().await;
            // run.finished was durable but never reached the dispatcher before the crash.
            let second = Runner::new();
            let b = Setup::over(&fixture, hooks, second.run(), events)
                .with(|options| options.boot_id = "boot-2".to_owned())
                .build()
                .await;
            b.dispatcher.recover(vec![]).await;
            b.dispatcher.settled().await;
            assert_eq!(second.events(), ["run.finished"]);
        });
    }

    #[test]
    fn keeps_a_daemon_record_whole_so_it_is_delivered_after_a_restart_though_it_has_no_log() {
        local(async {
            let fixture = Fixture::new();
            let hooks = vec![hook("hello", json!({ "event": "daemon.started" }))];
            let bus = LifecycleBus::new(LifecycleBusOptions::new(Rc::new(Events::default())));
            let cut = Cuttable::new(stored(&fixture));
            cut.cut_on.set(Some(Write::Start));
            let a = Setup::new(&fixture, hooks.clone(), Runner::new().run())
                .with(|options| options.journal = cut)
                .build()
                .await;
            let _subscription = bus.subscribe(a.dispatcher.consumer(), Default::default()).unwrap();
            bus.publish_daemon(&DaemonLifecycleRecord::DaemonStarted {
                at: "2026-12-10T21:00:00.000Z".to_owned(),
            });
            bus.settled().await;
            a.dispatcher.settled().await;
            let second = Runner::new();
            let b = Setup::new(&fixture, hooks, second.run())
                .with(|options| options.boot_id = "boot-2".to_owned())
                .build()
                .await;
            b.dispatcher.recover(vec![]).await;
            b.dispatcher.settled().await;
            assert_eq!(second.events(), ["daemon.started"]);
            assert_eq!(b.journal.list().await.unwrap(), ["daemon"]);
            let delivery = &b.journaled().await[0];
            assert_eq!(end(delivery).0, "failed");
            assert_eq!(
                delivery.cursor,
                HookJournalCursor {
                    source: HookJournalCursorSource::Daemon,
                    key: "boot-1".to_owned(),
                    seq: 0,
                    index: 0,
                }
            );
        });
    }
}

mod an_attempt_is_launched_only_when_this_dispatcher_newly_claimed_it {
    use super::*;

    /// A synthetic journal over an in-memory one. With `replay_start` set, every start is first recorded by
    /// "someone else" and then proposed again, so the dispatcher's own start is the replay of an already
    /// recorded one (`fresh: false`).
    struct Synthetic {
        inner: InMemoryHookJournal,
        replay_start: bool,
        starts: RefCell<Vec<(i64, bool)>>,
        claimed: RefCell<Option<Vec<HookJournalRecord>>>,
    }

    #[async_trait(?Send)]
    impl HookJournal for Synthetic {
        async fn open(
            &self,
            id: &str,
            input: HookDeliveryOpen,
            options: HookJournalWriteOptions,
        ) -> Result<HookJournalWrite> {
            self.inner.open(id, input, options).await
        }

        async fn start(
            &self,
            id: &str,
            delivery: &str,
            attempt: i64,
            options: HookJournalWriteOptions,
        ) -> Result<HookJournalWrite> {
            if self.replay_start {
                // Another owner claimed this attempt and is still running it.
                self.inner
                    .start(id, delivery, attempt, HookJournalWriteOptions::default())
                    .await?;
                let records = self.inner.read(id).await?;
                self.claimed.replace(Some(records));
            }
            let written = self.inner.start(id, delivery, attempt, options).await?;
            self.starts.borrow_mut().push((attempt, written.fresh));
            Ok(written)
        }

        async fn retry(
            &self,
            id: &str,
            delivery: &str,
            attempt: i64,
            retry: HookDeliveryRetry,
            options: HookJournalWriteOptions,
        ) -> Result<HookJournalWrite> {
            self.inner.retry(id, delivery, attempt, retry, options).await
        }

        async fn settle(
            &self,
            id: &str,
            delivery: &str,
            attempt: i64,
            settle: HookDeliverySettle,
            options: HookJournalWriteOptions,
        ) -> Result<HookJournalWrite> {
            self.inner.settle(id, delivery, attempt, settle, options).await
        }

        async fn reopen(
            &self,
            id: &str,
            delivery: &str,
            expected: orrery_store::HookDeliveryReopen,
            options: HookJournalWriteOptions,
        ) -> Result<HookJournalWrite> {
            self.inner.reopen(id, delivery, expected, options).await
        }

        async fn read(&self, id: &str) -> Result<Vec<HookJournalRecord>> {
            self.inner.read(id).await
        }

        async fn deliveries(&self, id: &str) -> Result<Vec<HookDelivery>> {
            self.inner.deliveries(id).await
        }

        async fn list(&self) -> Result<Vec<String>> {
            self.inner.list().await
        }
    }

    async fn dispatch(fixture: &Fixture, replay_start: bool) -> (Runner, Rc<Synthetic>, Harness) {
        let journal = Rc::new(Synthetic {
            inner: InMemoryHookJournal::new(None),
            replay_start,
            starts: RefCell::default(),
            claimed: RefCell::default(),
        });
        let runner = Runner::new();
        let harness = Setup::new(fixture, vec![notify(json!("run.started"))], runner.run())
            .with(|options| options.journal = journal.clone())
            .build()
            .await;
        harness.accept(Event::RunStarted).await;
        harness.dispatcher.settled().await;
        (runner, journal, harness)
    }

    #[test]
    fn launches_exactly_once_on_a_fresh_start() {
        local(async {
            let fixture = Fixture::new();
            let (runner, journal, harness) = dispatch(&fixture, false).await;
            assert_eq!(*journal.starts.borrow(), [(1, true)]);
            assert_eq!(runner.count(), 1);
            let after = harness.journaled().await;
            assert_eq!(after.len(), 1);
            assert_eq!(end(&after[0]), ("failed", Some("completion-unverified"), 1));
        });
    }

    #[test]
    fn launches_nothing_on_a_replayed_start_and_leaves_the_owners_in_flight_attempt_unchanged() {
        local(async {
            let fixture = Fixture::new();
            let (runner, journal, harness) = dispatch(&fixture, true).await;
            assert_eq!(*journal.starts.borrow(), [(1, false)]);
            assert_eq!(runner.count(), 0);
            // Not settled by the replay: still the owner's running attempt, as the owner left it.
            let after = harness.journaled().await;
            assert_eq!(after.len(), 1);
            assert_eq!(end(&after[0]), ("running", None, 1));
            assert_eq!(after[0].redeliveries, 0);
            assert_eq!(after[0].outcome, None);
            let records = harness.records().await;
            assert_eq!(
                record_types(&records),
                ["hook.delivery.opened", "hook.delivery.started"]
            );
            let whole = |records: &Vec<HookJournalRecord>| stringify(&to_value(records));
            assert_eq!(whole(&records), whole(journal.claimed.borrow().as_ref().unwrap()));
            assert_eq!(*harness.problems.borrow(), []);
        });
    }
}

#[test]
fn keeps_no_secret_stdout_stderr_or_message_in_the_journal_or_the_problem_reports() {
    local(async {
        let fixture = Fixture::new();
        let runner = Runner::new();
        let answers = runner.answering(|_, n| {
            if n > 1 {
                return not_started(HookCommandFailure::Refused, CANARY);
            }
            let mut result = observed();
            result.stderr = format!("leak {CANARY}");
            result.message = Some(format!("msg {CANARY}"));
            result.outcome = orrery_hooks::hook_runner::HookCommandOutcome::Failed;
            result.failure = Some(HookCommandFailure::ExitCode);
            result
        });
        let cut = Cuttable::new(stored(&fixture));
        let harness = Setup::new(&fixture, vec![notify(json!(["step.waiting", "run.finished"]))], answers)
            .with(|options| options.journal = cut.clone())
            .build()
            .await;
        harness.accept_all().await;
        harness.dispatcher.settled().await;
        cut.cut.set(true); // a failing journal's error text never reaches a report either
        harness.accept(Event::RunFinished).await;
        let bytes = store_bytes(&fixture);
        assert!(!bytes.contains(CANARY));
        assert!(!bytes.contains("leak"));
        assert!(bytes.contains("completion-unverified"));
        assert_eq!(harness.problems.borrow().len(), 1);
        assert!(!format!("{:?}", harness.problems.borrow()).contains(CANARY));
        for envelope in runner.envelopes() {
            assert!(!envelope.to_string().contains(CANARY));
        }
    });
}

/// "does not delay the run's next step: the run finishes while the hook still runs": the bus takes the
/// run's whole log while the hook sleeps on its first delivery. The run itself is in the engine's tests.
#[test]
fn a_hung_observe_hook_does_not_delay_what_the_run_records_next() {
    local(async {
        let fixture = Fixture::new();
        let runner = Runner::new();
        let events = Rc::new(Events::default());
        let bus = LifecycleBus::new(LifecycleBusOptions::new(events.clone()));
        bus.start();
        let hooks = vec![notify(json!([
            "run.started",
            "step.started",
            "step.waiting",
            "run.finished"
        ]))];
        let harness = Setup::over(&fixture, hooks, runner.hold(), events.clone())
            .build()
            .await;
        let _subscription = bus
            .subscribe(harness.dispatcher.consumer(), Default::default())
            .unwrap();
        events.add_all(&log());
        bus.settled().await;
        // Every record was taken; the hook is still on its first delivery, the rest wait in its lane.
        until(|| runner.held() == 1).await;
        let states = |deliveries: Vec<HookDelivery>| {
            let states = deliveries.iter().map(|delivery| end(delivery).0.to_owned());
            states.collect::<Vec<_>>()
        };
        assert_eq!(
            states(harness.journaled().await),
            ["running", "pending", "pending", "pending"]
        );
        for call in 0..4 {
            until(|| runner.held() == call + 1).await;
            runner.release(call, observed());
        }
        harness.dispatcher.settled().await;
        for delivery in harness.journaled().await {
            assert_eq!(end(&delivery), ("failed", Some("completion-unverified"), 1));
        }
        harness.dispatcher.close().await;
        bus.close();
    });
}

/// Only a pid namespace shows a verified end (#2073). Every host runs this (#1948): where command hooks
/// are refused, the delivery fails closed.
#[test]
fn with_the_real_runner_launches_the_pinned_copy_and_records_what_this_hosts_containment_shows() {
    local(async {
        let fixture = Fixture::new();
        let out = format!("{}/out.json", fixture.store_dir);
        let digest = fixture.pin(&format!("#!/bin/sh\ncat > \"{out}\"\n"));
        fs::create_dir_all(&fixture.store_dir).unwrap();
        let (runner, best) = real_runner().await;
        let harness = Setup::new(&fixture, vec![notify(json!("run.started"))], runner)
            .with(|options| options.setup.trust = Trust::with_digest(&fixture, digest))
            .build()
            .await;
        harness.accept(Event::RunStarted).await;
        harness.dispatcher.settled().await;
        let deliveries = harness.journaled().await;
        let Some(best) = best else {
            assert!(fs::read_to_string(&out).is_err());
            assert_eq!(end(&deliveries[0]), ("failed", Some("refused"), 1));
            return;
        };
        let sent = orrery_js::json::parse(&fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(sent["event"], "run.started");
        assert_eq!(sent["redelivery"], false);
        // A verified end (pid namespace) settles the delivery; an observed one (cgroup leaf) never does.
        let expected = match best {
            HookCompletion::Verified => ("succeeded", None, 1),
            _ => ("failed", Some("completion-unverified"), 1),
        };
        assert_eq!(end(&deliveries[0]), expected);
        assert_eq!(to_value(&deliveries[0].outcome)["completion"], best.as_str());
    });
}
