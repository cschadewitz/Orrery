//! The single-writer lease per run (#101): two interpreters over one store must not both drive one
//! run id. From packages/engine/test/run-lease.test.ts.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, OrreryError, Promise, Resolver, Result, Work, json, system_clock};
use orrery_engine::orchestrator::RunLeaseOptions;
use orrery_model::{EffectReviewDecision, OrreryEvent, OrreryEventInput, OrreryEventType, RunState, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, ReviewOptions, run_lease_resource};
use orrery_store::{
    EventFilter, EventListener, EventRange, EventStore, Lease, LeaseRequest, LeaseStore, Stores, memory_stores,
};
use orrery_testkit::{Lines, assert_includes, local, local_paused, until};
use pretty_assertions::assert_eq;
use tokio::time::{Instant, sleep};

use crate::support::{Custom, Engine, completed, executors, workflow};

const WORKFLOW: &str = r#"
id: leased
name: leased
start: s
nodes:
  s: { type: start }
  work: { type: "custom:gate" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

const LOST: &str = "run lease lost; stopping this interpreter";

/// A step that reports when it is reached and then waits to be let go.
struct Gate {
    entered: Promise<()>,
    reached: Resolver<()>,
    released: Promise<()>,
    release: Resolver<()>,
}

impl Gate {
    fn new() -> Rc<Self> {
        let (entered, reached) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        Rc::new(Gate {
            entered,
            reached,
            released,
            release,
        })
    }

    /// One that lets every step through.
    fn open() -> Rc<Self> {
        let gate = Self::new();
        gate.release.resolve(());
        gate
    }
}

struct App {
    engine: Engine,
    stores: Stores,
    /// The only observable a heartbeat has.
    logged: Rc<Lines>,
}

impl App {
    fn new(stores: Stores, gate: &Rc<Gate>) -> Self {
        Self::leased(stores, gate, None, None)
    }

    fn leased(stores: Stores, gate: &Rc<Gate>, ttl_ms: Option<i64>, renew_ms: Option<i64>) -> Self {
        let logged = Lines::new();
        let gate = gate.clone();
        let custom = Custom::new("custom:gate", move |_| {
            let gate = gate.clone();
            async move {
                gate.reached.resolve(());
                gate.released.clone().await;
                Ok(completed())
            }
        });
        let engine = Engine::with([workflow(WORKFLOW)], |options| {
            options.clock = stores.leases.clock();
            options.stores = stores.clone();
            options.executors = Some(executors([custom]));
            options.logger = Some(logged.clone());
            options.lease = RunLeaseOptions {
                ttl_ms,
                renew_ms,
                ..RunLeaseOptions::default()
            };
        });
        App { engine, stores, logged }
    }

    async fn open(&self) -> String {
        self.engine.open("leased").await
    }

    /// `orchestrator.run(runId)`, not waited for.
    fn driving(&self, run_id: &str) -> Promise<Result<RunState>> {
        let (orchestrator, run_id) = (self.engine.orchestrator.clone(), run_id.to_owned());
        Promise::spawn(async move { orchestrator.run(&run_id).await })
    }

    async fn run(&self, run_id: &str) -> Result<RunState> {
        self.engine.orchestrator.run(run_id).await
    }

    async fn log(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.stores.events.read(run_id).await.unwrap()
    }

    fn times_logged(&self, message: &str) -> usize {
        self.logged.all().iter().filter(|line| line.message == message).count()
    }

    async fn lease(&self, run_id: &str) -> Option<Lease> {
        self.stores.leases.get(&run_lease_resource(run_id)).await.unwrap()
    }

    async fn break_lease(&self, run_id: &str) {
        self.engine.orchestrator.break_lease(run_id, true, false).await.unwrap();
    }

    /// The dead interpreter was inside a step that may have acted. A successor refuses to run it again,
    /// writing nothing, until an operator reviews it (#357).
    async fn review_interrupted(&self, run_id: &str) {
        let before = self.log(run_id).await;
        let refused = self.run(run_id).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::EffectReviewRequired);
        assert_eq!(self.log(run_id).await, before);
        let orchestrator = &self.engine.orchestrator;
        let state = orchestrator.get_state(run_id).await.unwrap();
        orchestrator
            .review_effect(
                run_id,
                state.step_order.last().unwrap(),
                EffectReviewDecision::RunAgain,
                ReviewOptions::default(),
            )
            .await
            .unwrap();
    }
}

fn code<T: std::fmt::Debug>(result: Result<T>) -> ErrorCode {
    result.unwrap_err().code().clone()
}

/// In memory, on the real clock.
fn stores() -> Stores {
    memory_stores(Some(system_clock()))
}

/// The time of a runtime whose clock is stopped.
struct TimerClock(Instant);

impl Clock for TimerClock {
    fn now(&self) -> i64 {
        1_767_225_600_000 + i64::try_from(self.0.elapsed().as_millis()).unwrap()
    }
}

/// A lease store with some of its answers changed.
struct ChangedLeases {
    inner: Rc<dyn LeaseStore>,
    renew: Box<dyn Fn() -> Result<Option<Lease>>>,
    acquired: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl LeaseStore for ChangedLeases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.inner.clock()
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.inner.with_ownership(lease, write).await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        let lease = self.inner.acquire(request).await?;
        self.acquired.set(true);
        Ok(lease)
    }

    async fn renew(&self, _: &Lease) -> Result<Option<Lease>> {
        (self.renew)()
    }

    async fn release(&self, lease: &Lease) -> Result<()> {
        self.inner.release(lease).await
    }

    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.get(resource).await
    }

    async fn list(&self) -> Result<Vec<Lease>> {
        self.inner.list().await
    }

    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.force_release(resource).await
    }
}

/// The same store, with something done before every *full* read. `read_types` goes to the inner store
/// directly, so the cheap summary projection an attach begins with is not taken for reducing the whole
/// log - which is the thing a refused interpreter must not do (#267).
struct WatchedReads {
    inner: Rc<dyn EventStore>,
    full: Rc<Cell<usize>>,
    /// Holds the next full read until this has happened, once `armed`.
    until: Option<(Rc<Cell<bool>>, Promise<()>)>,
}

#[async_trait(?Send)]
impl EventStore for WatchedReads {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.inner.append(input).await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.full.set(self.full.get() + 1);
        if let Some((armed, happened)) = &self.until
            && armed.take()
        {
            happened.clone().await;
            // A moment more, so the keeper's beat has settled what is held and told who asked.
            sleep(Duration::from_millis(5)).await;
        }
        self.inner.read(run_id).await
    }

    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.inner.read_types(run_id, types).await
    }

    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.inner.read_range(run_id, range).await
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.inner.last_seq(run_id).await
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> orrery_base::Subscription {
        self.inner.subscribe(listener, filter)
    }
}

/// Stores that lose the run's lease in the one window the keeper cannot act in (#267): after the lease
/// was taken and while the context is still being reduced from the log, when there is nothing yet to
/// stop. The first heartbeat reports the lease gone, and the full read is held open until that has
/// happened, so the race is a certainty rather than a coin flip.
fn lease_lost_while_loading(inner: &Stores) -> Stores {
    let (beaten, beat) = Promise::with_resolver();
    // Armed only once the lease has been taken, so a `read` from anywhere else is left alone.
    let armed = Rc::new(Cell::new(false));
    let leases = ChangedLeases {
        inner: inner.leases.clone(),
        renew: Box::new(move || {
            beat.resolve(());
            Ok(None)
        }),
        acquired: armed.clone(),
    };
    let events = WatchedReads {
        inner: inner.events.clone(),
        full: Rc::default(),
        until: Some((armed, beaten)),
    };
    Stores {
        leases: Rc::new(leases),
        events: Rc::new(events),
        ..inner.clone()
    }
}

#[test]
fn persistent_renewal_errors_stop_execution_at_the_ttl_without_corrupting_the_successors_log() {
    local_paused(async {
        let inner = memory_stores(Some(Rc::new(TimerClock(Instant::now()))));
        let leases = ChangedLeases {
            inner: inner.leases.clone(),
            renew: Box::new(|| Err(OrreryError::plain("heartbeat disk error"))),
            acquired: Rc::default(),
        };
        let stores = Stores {
            leases: Rc::new(leases),
            ..inner
        };
        let gate = Gate::new();
        let first = App::leased(stores.clone(), &gate, Some(20), Some(5));
        let run_id = first.open().await;
        let driving = first.driving(&run_id);
        gate.entered.clone().await;
        sleep(Duration::from_millis(21)).await;
        assert_eq!(first.times_logged(LOST), 1);
        let successor = App::new(stores, &Gate::open());
        successor.review_interrupted(&run_id).await;
        assert_eq!(successor.run(&run_id).await.unwrap().run.status, RunStatus::Completed);
        let events = first.log(&run_id).await;
        gate.release.resolve(());
        assert_eq!(code(driving.await), ErrorCode::RunLeased);
        sleep(Duration::from_millis(100)).await;
        assert_eq!(first.times_logged(LOST), 1);
        assert_eq!(first.log(&run_id).await, events);
    });
}

#[test]
fn rejects_the_old_holders_next_event_before_its_next_heartbeat_after_takeover() {
    local(async {
        let gate = Gate::new();
        let first = App::leased(stores(), &gate, None, Some(1_000_000));
        let run_id = first.open().await;
        let driving = first.driving(&run_id);
        gate.entered.clone().await;
        let successor = App::new(first.stores.clone(), &Gate::open());
        successor.break_lease(&run_id).await;
        successor.review_interrupted(&run_id).await;
        successor.run(&run_id).await.unwrap();
        let events = first.log(&run_id).await;
        gate.release.resolve(());
        assert_eq!(code(driving.await), ErrorCode::RunLeased);
        assert_eq!(first.log(&run_id).await, events);
    });
}

#[test]
fn a_second_interpreter_is_refused_while_the_first_is_attached_and_let_in_once_it_detaches() {
    local(async {
        let gate = Gate::new();
        let first = App::new(stores(), &gate);
        let run_id = first.open().await;
        let driving = first.driving(&run_id);
        gate.entered.clone().await;

        let second = App::new(first.stores.clone(), &Gate::open());
        let refused = second.run(&run_id).await.unwrap_err();
        // The refusal has to say where the other interpreter is, or an operator has nothing to act on.
        assert_eq!(*refused.code(), ErrorCode::RunLeased);
        assert_includes(
            &refused.details(),
            json!({
                "runId": run_id,
                "pid": std::process::id(),
                "holder": first.engine.orchestrator.lease_holder(),
            }),
        );

        gate.release.resolve(());
        assert_eq!(driving.await.unwrap().run.status, RunStatus::Completed);
        // Detaching gives the lease back, so nothing has to lapse before the next attach.
        assert_eq!(first.lease(&run_id).await, None);
        assert_eq!(second.run(&run_id).await.unwrap().run.status, RunStatus::Completed);
    });
}

#[test]
fn the_lease_is_dropped_when_a_run_ends_whichever_way_it_ends() {
    local(async {
        for cancel in [false, true] {
            let gate = Gate::new();
            let app = App::new(stores(), &gate);
            let run_id = app.open().await;
            let driving = app.driving(&run_id);
            gate.entered.clone().await;
            let orchestrator = &app.engine.orchestrator;
            assert_eq!(app.lease(&run_id).await.unwrap().holder, orchestrator.lease_holder());

            if cancel {
                let reason = Some("by hand".to_owned());
                orchestrator.cancel(&run_id, reason, None, None).await.unwrap();
            }
            gate.release.resolve(());
            driving.await.unwrap();
            assert_eq!(app.lease(&run_id).await, None);
        }
    });
}

#[test]
fn a_lapsed_lease_is_taken_over_silently_since_a_crashed_interpreter_must_not_wedge_the_run() {
    local(async {
        let gate = Gate::new();
        // A short TTL with a heartbeat that never fires is what a dead holder looks like on disk.
        let first = App::leased(stores(), &gate, Some(30), Some(1_000_000));
        let run_id = first.open().await;
        let _driving = first.driving(&run_id);
        gate.entered.clone().await;

        // Waiting longer than the TTL is enough on any machine: a lease nobody renews cannot un-lapse,
        // so a slow box only makes this more true.
        sleep(Duration::from_millis(60)).await;
        let second = App::new(first.stores.clone(), &Gate::open());
        assert!(second.engine.orchestrator.list_leases().await.unwrap()[0].lapsed);
        // Taking the run over is silent; running its interrupted step again is not (#357).
        second.review_interrupted(&run_id).await;
        assert_eq!(second.run(&run_id).await.unwrap().run.status, RunStatus::Completed);
        assert_eq!(first.stores.leases.list().await.unwrap(), []);
    });
}

#[test]
fn losing_the_lease_mid_run_stops_that_interpreter_without_writing_to_the_log_it_no_longer_owns() {
    local(async {
        let gate = Gate::new();
        let app = App::leased(stores(), &gate, None, Some(2));
        let run_id = app.open().await;
        let driving = app.driving(&run_id);
        gate.entered.clone().await;

        let before = app.log(&run_id).await;
        app.break_lease(&run_id).await;
        until(|| app.times_logged(LOST) > 0).await;
        gate.release.resolve(());

        // Not one event after the break: a `step.cancelled`/`run.cancelled` from here would land in the
        // log the operator has just handed to somebody else, and cancel *their* run (#267).
        assert_eq!(app.log(&run_id).await, before);
        let orchestrator = &app.engine.orchestrator;
        let summary = orchestrator.get_summary(&run_id).await.unwrap();
        assert_eq!(summary.status, RunStatus::Running);
        // The caller is told rather than handed a state that stopped for no stated reason.
        assert_eq!(code(driving.await), ErrorCode::RunLeased);
        assert_eq!(
            app.times_logged("run lease lost; stopping without writing to the run's log"),
            1
        );
        // The lease that was taken away is the new holder's now; stopping must not release it.
        assert_eq!(app.lease(&run_id).await, None);
        assert_eq!(app.log(&run_id).await, before);
    });
}

#[test]
fn a_refused_interpreter_reduces_nothing_so_a_refusal_leaves_no_context_behind() {
    local(async {
        let gate = Gate::new();
        let first = App::new(stores(), &gate);
        let run_id = first.open().await;
        let driving = first.driving(&run_id);
        gate.entered.clone().await;

        let full = Rc::new(Cell::new(0));
        let events = WatchedReads {
            inner: first.stores.events.clone(),
            full: full.clone(),
            until: None,
        };
        let watched = Stores {
            events: Rc::new(events),
            ..first.stores.clone()
        };
        let second = App::new(watched, &Gate::open());
        assert_eq!(code(second.run(&run_id).await), ErrorCode::RunLeased);
        // The lease is decided before the log is read, so the refusal has nothing to cache: the next
        // attach reduces the log the *holder* left, never the one this attempt saw.
        assert_eq!(full.get(), 0);

        gate.release.resolve(());
        driving.await.unwrap();
        let summary = second.engine.orchestrator.get_summary(&run_id).await.unwrap();
        assert_eq!(summary.status, RunStatus::Completed);
        assert_eq!(second.run(&run_id).await.unwrap().run.status, RunStatus::Completed);
    });
}

#[test]
fn a_lease_lost_while_the_context_loads_refuses_the_run_instead_of_executing_without_one() {
    local(async {
        let base = App::new(stores(), &Gate::open());
        let run_id = base.open().await;
        let before = base.log(&run_id).await;

        let lost = lease_lost_while_loading(&base.stores);
        let app = App::leased(lost, &Gate::open(), None, Some(1));
        let outcome = app.run(&run_id).await;

        // Without the check after the context is loaded this run executes to completion with no lease:
        // the heartbeat fired too early for there to be an interpreter to stop.
        assert_eq!(code(outcome), ErrorCode::RunLeased);
        assert_eq!(base.log(&run_id).await, before);
        assert_eq!(app.times_logged(LOST), 1);
    });
}

#[test]
fn a_finished_run_is_not_leased_at_all_since_reading_it_back_must_not_leave_a_lease_on_file() {
    local(async {
        let app = App::new(stores(), &Gate::open());
        let run_id = app.open().await;
        for _ in 0..2 {
            assert_eq!(app.run(&run_id).await.unwrap().run.status, RunStatus::Completed);
            assert_eq!(app.stores.leases.list().await.unwrap(), []);
        }
    });
}

#[test]
fn break_lease_refuses_a_live_lease_without_force_and_then_finds_nothing_left_to_break() {
    local(async {
        let gate = Gate::new();
        let first = App::new(stores(), &gate);
        let run_id = first.open().await;
        let driving = first.driving(&run_id);
        gate.entered.clone().await;

        let second = App::new(first.stores.clone(), &Gate::open());
        let orchestrator = &second.engine.orchestrator;
        let refused = orchestrator.break_lease(&run_id, false, false).await;
        assert_eq!(code(refused), ErrorCode::RunState);
        let broken = orchestrator.break_lease(&run_id, true, false).await.unwrap();
        let broken: Vec<_> = broken.iter().map(|lease| (&*lease.run_id, lease.lapsed)).collect();
        assert_eq!(broken, [(&*run_id, false)]);
        let refused = orchestrator.break_lease(&run_id, false, false).await;
        assert_eq!(code(refused), ErrorCode::LeaseNotFound);

        gate.release.resolve(());
        assert_eq!(code(driving.await), ErrorCode::RunLeased);
    });
}

#[test]
fn list_leases_names_the_run_and_the_workflow_behind_each_lease() {
    local(async {
        let gate = Gate::new();
        let app = App::new(stores(), &gate);
        let run_id = app.open().await;
        let driving = app.driving(&run_id);
        gate.entered.clone().await;

        let leases = app.engine.orchestrator.list_leases().await.unwrap();
        let leases: Vec<_> = leases
            .iter()
            .map(|held| (&*held.run_id, held.lapsed, held.lease.note.as_deref()))
            .collect();
        assert_eq!(leases, [(&*run_id, false, Some("leased"))]);

        gate.release.resolve(());
        driving.await.unwrap();
    });
}

#[test]
fn cancelling_a_run_another_interpreter_holds_is_refused_rather_than_raced_into_its_log() {
    local(async {
        let gate = Gate::new();
        let first = App::new(stores(), &gate);
        let run_id = first.open().await;
        let driving = first.driving(&run_id);
        gate.entered.clone().await;

        let second = App::new(first.stores.clone(), &Gate::open());
        let reason = Some("from elsewhere".to_owned());
        let refused = second.engine.orchestrator.cancel(&run_id, reason, None, None).await;
        assert_eq!(code(refused), ErrorCode::RunLeased);

        gate.release.resolve(());
        assert_eq!(driving.await.unwrap().run.status, RunStatus::Completed);
    });
}
