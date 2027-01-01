//! Cancelling a run whose child is just starting or being closed (#2665). For a moment such a child has
//! no context to abort, only a lease somebody holds, and the refusal that gave was thrown away, with the
//! child left to run on. From packages/engine/test/cancel-child-2665.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{
    AbortController, AbortSignal, Clock, ErrorCode, LocalBoxFuture, OrreryError, Promise, Resolver, Result, Work,
    spawn, system_clock,
};
use orrery_model::{OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType, RunState, RunStatus};
use orrery_run::model::WorkflowDefinition;
use orrery_run::orchestrator::{CancelGuard, Orchestrator as _, OrchestratorControl as _, run_lease_resource};
use orrery_run::step::{ChildTarget, RunChildOptions, StepOutcome};
use orrery_store::{
    EventFilter, EventListener, EventRange, EventStore, Lease, LeaseRequest, LeaseStore, Stores, memory_stores,
};
use orrery_testkit::{local, local_paused};
use pretty_assertions::assert_eq;
use tokio::time::{Instant, sleep};

use crate::support::{Custom, Engine, completed, executors, workflow};

fn one_step(id: &str, step: &str) -> WorkflowDefinition {
    workflow(&format!(
        r#"
id: {id}
name: {id}
start: s
nodes:
  s: {{ type: start }}
  work: {{ type: "custom:{step}" }}
  e: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: e }}]
"#
    ))
}

/// A point the code under test stops at until the test lets it go.
struct Stop {
    reached: Promise<()>,
    arrive: Resolver<()>,
    open: Promise<()>,
    release: Resolver<()>,
}

impl Stop {
    fn new() -> Rc<Self> {
        let (reached, arrive) = Promise::with_resolver();
        let (open, release) = Promise::with_resolver();
        Rc::new(Stop {
            reached,
            arrive,
            open,
            release,
        })
    }

    async fn here(&self) {
        self.arrive.resolve(());
        self.open.clone().await;
    }
}

/// What the store does at a moment the test waits for.
enum At {
    /// A lease was asked for, whoever has it.
    Asked,
    /// After a lease was asked for and given, with its note.
    Leased(String, Option<String>),
    Read(String),
    Appended(String, OrreryEventType),
}

type Hook = Rc<dyn Fn(At) -> LocalBoxFuture<'static, ()>>;
/// Set once the test has what it needs for it.
type Hooks = Rc<RefCell<Option<Hook>>>;

async fn told(hooks: &Hooks, at: At) {
    let hook = hooks.borrow().clone();
    if let Some(hook) = hook {
        hook(at).await;
    }
}

/// Where the next thing to be written under a lease waits, and whether it fails then.
type Preparing = Rc<RefCell<Option<(Rc<Stop>, bool)>>>;

struct HookedLeases(Rc<dyn LeaseStore>, Hooks, Preparing);

#[async_trait(?Send)]
impl LeaseStore for HookedLeases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.0.clock()
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        let preparing = self.2.take();
        if let Some((stop, refused)) = preparing {
            stop.here().await;
            if refused {
                return Err(OrreryError::plain("cannot prepare"));
            }
        }
        self.0.with_ownership(lease, write).await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        let (holder, note) = (request.holder.clone(), request.note.clone());
        let lease = self.0.acquire(request).await?;
        told(&self.1, At::Asked).await;
        if lease.holder == holder {
            let run_id = lease.resource.trim_start_matches("run:").to_owned();
            told(&self.1, At::Leased(run_id, note)).await;
        }
        Ok(lease)
    }

    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.0.renew(lease).await
    }

    async fn release(&self, lease: &Lease) -> Result<()> {
        self.0.release(lease).await
    }

    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.0.get(resource).await
    }

    async fn list(&self) -> Result<Vec<Lease>> {
        self.0.list().await
    }

    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.0.force_release(resource).await
    }
}

struct HookedEvents(Rc<dyn EventStore>, Hooks);

#[async_trait(?Send)]
impl EventStore for HookedEvents {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let event = self.0.append(input).await?;
        told(&self.1, At::Appended(event.run_id.clone(), event.event_type())).await;
        Ok(event)
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        told(&self.1, At::Read(run_id.to_owned())).await;
        self.0.read(run_id).await
    }

    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.0.read_types(run_id, types).await
    }

    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.0.read_range(run_id, range).await
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.0.last_seq(run_id).await
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.0.list_runs().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> orrery_base::Subscription {
        self.0.subscribe(listener, filter)
    }
}

struct App {
    engine: Engine,
    stores: Stores,
    hooks: Hooks,
    preparing: Preparing,
    /// How often the child's own step ran.
    worked: Rc<Cell<usize>>,
    /// Where that step waits, if it does.
    work: Rc<RefCell<Option<Rc<Stop>>>>,
    parent: String,
}

impl App {
    /// A run opened and not driven yet, whose one step starts a child run.
    async fn new(signal: Option<AbortSignal>) -> Self {
        Self::over(memory_stores(Some(system_clock())), signal).await
    }

    async fn over(inner: Stores, signal: Option<AbortSignal>) -> Self {
        let hooks = Hooks::default();
        let preparing = Preparing::default();
        let stores = Stores {
            leases: Rc::new(HookedLeases(inner.leases.clone(), hooks.clone(), preparing.clone())),
            events: Rc::new(HookedEvents(inner.events.clone(), hooks.clone())),
            ..inner.clone()
        };
        let container = Custom::new("custom:container", move |ctx| {
            let options = RunChildOptions {
                signal: signal.clone(),
                ..RunChildOptions::default()
            };
            async move {
                let target = ChildTarget::Workflow("child".to_owned());
                let child = ctx.run_child(target, options).await?;
                let mut outcome = completed();
                if let StepOutcome::Completed { result } = &mut outcome {
                    result.message = Some(child.run.status.as_str().to_owned());
                }
                Ok(outcome)
            }
        });
        let worked = Rc::new(Cell::new(0));
        let stopped = Rc::<RefCell<Option<Rc<Stop>>>>::default();
        let work = {
            let (worked, stopped) = (worked.clone(), stopped.clone());
            Custom::new("custom:work", move |_| {
                worked.set(worked.get() + 1);
                let stop = stopped.borrow().clone();
                async move {
                    if let Some(stop) = stop {
                        stop.here().await;
                    }
                    Ok(completed())
                }
            })
        };
        let engine = Engine::with(
            [
                one_step("parent", "container"),
                one_step("child", "work"),
                one_step("cancel", "work"),
            ],
            |options| {
                options.clock = stores.leases.clock();
                options.stores = stores.clone();
                options.executors = Some(executors([container, work]));
                // An interpreter whose run was taken over finds out soon.
                options.lease.renew_ms = Some(5);
            },
        );
        let parent = engine.open("parent").await;
        App {
            engine,
            stores: inner,
            hooks,
            preparing,
            worked,
            work: stopped,
            parent,
        }
    }

    fn when(&self, hook: impl Fn(At) -> LocalBoxFuture<'static, ()> + 'static) {
        self.hooks.replace(Some(Rc::new(hook)));
    }

    fn driving(&self) -> Promise<Result<RunState>> {
        self.driving_run(&self.parent)
    }

    fn driving_run(&self, run_id: &str) -> Promise<Result<RunState>> {
        let (orchestrator, run_id) = (self.engine.orchestrator.clone(), run_id.to_owned());
        Promise::spawn(async move { orchestrator.run(&run_id).await })
    }

    fn cancelling(&self) -> Promise<Result<()>> {
        let (orchestrator, parent) = (self.engine.orchestrator.clone(), self.parent.clone());
        Promise::start(async move {
            orchestrator
                .cancel(&parent, Some("enough".to_owned()), None, None)
                .await
        })
    }

    async fn child(&self) -> RunState {
        for id in self.stores.events.list_runs().await.unwrap() {
            let state = self.engine.orchestrator.get_state(&id).await.unwrap();
            if state.run.parent_run_id.as_deref() == Some(&self.parent) {
                return state;
            }
        }
        panic!("no child yet")
    }

    async fn assert_child_cancelled(&self) {
        assert_eq!(self.child().await.run.status, RunStatus::Cancelled);
        assert_eq!(self.worked.get(), 0);
    }

    /// Stop the first two reads of a run's log once it has its lease: the first is of its attachment.
    fn stop_reads_once_leased(&self, first: &Rc<Stop>, second: &Rc<Stop>) {
        let holds = Rc::<RefCell<VecDeque<Rc<Stop>>>>::default();
        let (first, second) = (first.clone(), second.clone());
        self.when(move |at| {
            let mut queue = holds.borrow_mut();
            let stop = match &at {
                At::Leased(_, note) if note.as_deref() != Some("cancel") => {
                    queue.extend([first.clone(), second.clone()]);
                    None
                }
                At::Read(_) => queue.pop_front(),
                _ => None,
            };
            Box::pin(async move {
                if let Some(stop) = stop {
                    stop.here().await;
                }
            })
        });
    }

    /// Take a run away from whoever drives it, for an interpreter that is not here.
    async fn take_over(&self, run_id: &str) {
        take_over(&self.stores, run_id).await;
    }

    fn cancelling_run(&self, run_id: &str) -> Promise<Result<()>> {
        let (orchestrator, run_id) = (self.engine.orchestrator.clone(), run_id.to_owned());
        Promise::start(async move { orchestrator.cancel(&run_id, None, None, None).await })
    }

    /// Stop the child at `stop` once it has its lease, before it has a context.
    fn stop_child_attaching(&self, stop: &Rc<Stop>) {
        let (stop, parent) = (stop.clone(), self.parent.clone());
        self.when(move |at| {
            let stop = stop.clone();
            let own = matches!(&at, At::Leased(id, note) if *id != parent && note.as_deref() != Some("cancel"));
            Box::pin(async move {
                if own {
                    stop.here().await;
                }
            })
        });
    }
}

async fn take_over(stores: &Stores, run_id: &str) {
    let resource = run_lease_resource(run_id);
    stores.leases.force_release(&resource).await.unwrap();
    let request = LeaseRequest {
        resource,
        holder: "elsewhere".to_owned(),
        ttl_ms: Some(60_000),
        note: Some("child".to_owned()),
    };
    assert_eq!(stores.leases.acquire(request).await.unwrap().holder, "elsewhere");
    a_moment().await;
}

/// Long enough for every refusal there is to happen.
async fn a_moment() {
    sleep(Duration::from_millis(40)).await;
}

#[test]
fn ends_a_child_that_took_its_lease_and_has_no_context_yet() {
    local(async {
        let app = App::new(None).await;
        let loading = Stop::new();
        app.stop_child_attaching(&loading);
        let running = app.driving();
        loading.reached.clone().await;
        let cancelled = app.cancelling();
        a_moment().await;
        loading.release.resolve(());
        cancelled.await.unwrap();
        assert_eq!(running.await.unwrap().run.status, RunStatus::Cancelled);
        app.assert_child_cancelled().await;
    });
}

#[test]
fn ends_a_child_whose_lease_another_cancel_holds_and_gives_back_unused() {
    local(async {
        let app = App::new(None).await;
        let spawned = Stop::new();
        let (stop, parent) = (spawned.clone(), app.parent.clone());
        app.when(move |at| {
            let stop = stop.clone();
            let spawned = matches!(&at, At::Appended(id, OrreryEventType::ChildSpawned) if *id == parent);
            Box::pin(async move {
                if spawned {
                    stop.here().await;
                }
            })
        });
        let running = app.driving();
        spawned.reached.clone().await;
        let asking = Stop::new();
        let stop = asking.clone();
        let guard = CancelGuard {
            before_cancel: Some(Rc::new(move || {
                let stop = stop.clone();
                Box::pin(async move {
                    stop.here().await;
                    Err(OrreryError::plain("no longer wanted"))
                })
            })),
            ..CancelGuard::default()
        };
        let (orchestrator, child) = (app.engine.orchestrator.clone(), app.child().await.run.id);
        let other = Promise::start(async move { orchestrator.cancel(&child, None, None, Some(guard)).await });
        asking.reached.clone().await;
        let cancelled = app.cancelling();
        spawned.release.resolve(());
        a_moment().await;
        asking.release.resolve(());
        assert_eq!(other.await.unwrap_err().message(), "no longer wanted");
        cancelled.await.unwrap();
        assert_eq!(running.await.unwrap().run.status, RunStatus::Cancelled);
        app.assert_child_cancelled().await;
    });
}

#[test]
fn refuses_at_once_to_cancel_a_run_of_a_workflow_named_cancel_that_another_interpreter_drives() {
    local(async {
        let working = Stop::new();
        let elsewhere = App::new(None).await;
        elsewhere.work.replace(Some(working.clone()));
        let asked = Rc::<Cell<usize>>::default();
        let here = App::over(elsewhere.stores.clone(), None).await;
        let count = asked.clone();
        here.when(move |at| {
            if matches!(at, At::Asked) {
                count.set(count.get() + 1);
            }
            Box::pin(async {})
        });
        let run_id = elsewhere.engine.open("cancel").await;
        let running = elsewhere.driving_run(&run_id);
        working.reached.clone().await;
        // The note on its lease is the workflow's name, as it is on the lease of a cancel.
        let resource = run_lease_resource(&run_id);
        let lease = here.stores.leases.get(&resource).await.unwrap().unwrap();
        assert_eq!(lease.note.as_deref(), Some("cancel"));
        let log = here.stores.events.read(&run_id).await.unwrap();
        let refused = here.engine.orchestrator.cancel(&run_id, None, None, None).await;
        let refused = refused.unwrap_err();
        assert!(refused.is(ErrorCode::RunLeased));
        assert_eq!(refused.details().unwrap()["holder"], lease.holder.as_str());
        assert_eq!(asked.get(), 1);
        assert_eq!(here.stores.events.read(&run_id).await.unwrap(), log);
        let now = here.stores.leases.get(&resource).await.unwrap().unwrap();
        assert_eq!(now.holder, lease.holder);
        working.release.resolve(());
        assert_eq!(running.await.unwrap().run.status, RunStatus::Completed);
    });
}

fn assert_driven_elsewhere(cancelled: Result<()>) {
    let refused = cancelled.unwrap_err();
    assert!(refused.is(ErrorCode::RunLeased));
    assert_eq!(refused.details().unwrap()["holder"], "elsewhere");
}

#[test]
fn does_not_say_a_run_was_cancelled_that_was_taken_over_while_it_was_loaded_here() {
    local(async {
        let app = App::new(None).await;
        let (loading, looking) = (Stop::new(), Stop::new());
        let run_id = app.engine.open("child").await;
        app.stop_reads_once_leased(&loading, &looking);
        let running = app.driving_run(&run_id);
        loading.reached.clone().await;
        let cancelled = app.cancelling_run(&run_id);
        looking.reached.clone().await;
        app.take_over(&run_id).await;
        let log = app.stores.events.read(&run_id).await.unwrap();
        loading.release.resolve(());
        assert!(running.await.unwrap_err().is(ErrorCode::RunLeased));
        looking.release.resolve(());
        assert_driven_elsewhere(cancelled.await);
        assert_eq!(app.stores.events.read(&run_id).await.unwrap(), log);
        let lease = app.stores.leases.get(&run_lease_resource(&run_id)).await.unwrap();
        assert_eq!(lease.unwrap().holder, "elsewhere");
        assert_eq!(app.worked.get(), 0);
    });
}

#[test]
fn does_not_say_a_run_was_cancelled_that_was_taken_over_while_its_step_still_ends_here() {
    local(async {
        let app = App::new(None).await;
        let working = Stop::new();
        app.work.replace(Some(working.clone()));
        let run_id = app.engine.open("child").await;
        let running = app.driving_run(&run_id);
        working.reached.clone().await;
        app.take_over(&run_id).await;
        let log = app.stores.events.read(&run_id).await.unwrap();
        assert_driven_elsewhere(app.cancelling_run(&run_id).await);
        working.release.resolve(());
        let _ = running.await;
        assert_eq!(app.stores.events.read(&run_id).await.unwrap(), log);
    });
}

#[test]
fn gives_up_a_child_that_was_taken_over_while_its_step_still_ends_here() {
    local(async {
        let app = App::new(None).await;
        let working = Stop::new();
        app.work.replace(Some(working.clone()));
        let running = app.driving();
        working.reached.clone().await;
        app.take_over(&app.child().await.run.id).await;
        let asked = Rc::<Cell<usize>>::default();
        let count = asked.clone();
        app.when(move |at| {
            if matches!(at, At::Asked) {
                count.set(count.get() + 1);
            }
            Box::pin(async {})
        });
        assert_driven_elsewhere(app.cancelling().await);
        a_moment().await;
        // Once for the cancel of the parent, once for the step that waits for the child.
        assert_eq!(asked.get(), 2);
        working.release.resolve(());
        assert_eq!(running.await.unwrap().run.status, RunStatus::Cancelled);
    });
}

#[test]
fn asks_for_the_lease_again_when_a_run_was_taken_over_during_the_check_of_a_cancel() {
    local(async {
        let app = App::new(None).await;
        let working = Stop::new();
        app.work.replace(Some(working.clone()));
        let run_id = app.engine.open("child").await;
        let running = app.driving_run(&run_id);
        working.reached.clone().await;
        let checked = Rc::<Cell<usize>>::default();
        let (count, stores, id) = (checked.clone(), app.stores.clone(), run_id.clone());
        let guard = CancelGuard {
            before_cancel: Some(Rc::new(move || {
                count.set(count.get() + 1);
                let (stores, id) = (stores.clone(), id.clone());
                Box::pin(async move {
                    take_over(&stores, &id).await;
                    Ok(())
                })
            })),
            ..CancelGuard::default()
        };
        let cancelled = app.engine.orchestrator.cancel(&run_id, None, None, Some(guard));
        assert_driven_elsewhere(cancelled.await);
        assert_eq!(checked.get(), 1);
        working.release.resolve(());
        let _ = running.await;
    });
}

async fn ends_a_run_cancelled_while_it_is_prepared(refused: bool) {
    let app = App::new(None).await;
    let preparing = Stop::new();
    let run_id = app.engine.open("child").await;
    app.preparing.replace(Some((preparing.clone(), refused)));
    let running = app.driving_run(&run_id);
    preparing.reached.clone().await;
    // The run has a context by now, and nothing that would read an abort of it.
    let cancelled = app.cancelling_run(&run_id);
    a_moment().await;
    assert!(cancelled.peek().is_none());
    preparing.release.resolve(());
    cancelled.await.unwrap();
    let outcome = running.await;
    if refused {
        assert_eq!(outcome.unwrap_err().message(), "cannot prepare");
    }
    let events = app.stores.events.read(&run_id).await.unwrap();
    let cancelled = |event: &&OrreryEvent| event.event_type() == OrreryEventType::RunCancelled;
    assert_eq!(events.iter().filter(cancelled).count(), 1);
    assert_eq!(app.worked.get(), 0);
}

#[test]
fn ends_a_run_cancelled_while_it_is_prepared_when_that_is_refused() {
    local(ends_a_run_cancelled_while_it_is_prepared(true));
}

#[test]
fn ends_a_run_cancelled_while_it_is_prepared_when_that_goes_on() {
    local(ends_a_run_cancelled_while_it_is_prepared(false));
}

#[test]
fn ends_a_run_whose_attachment_was_refused_after_the_run_was_loaded() {
    local(async {
        let app = App::new(None).await;
        let (loading, looking) = (Stop::new(), Stop::new());
        let run_id = app.engine.open("child").await;
        let refuse = |_: &_, _: Option<&_>| Some(OrreryError::new(ErrorCode::RunState, "not this one"));
        app.engine.orchestrator.refuse_run.set(Some(Rc::new(refuse)));
        app.stop_reads_once_leased(&loading, &looking);
        let running = app.driving_run(&run_id);
        loading.reached.clone().await;
        let cancelled = app.cancelling_run(&run_id);
        looking.reached.clone().await;
        loading.release.resolve(());
        assert_eq!(running.await.unwrap_err().message(), "not this one");
        looking.release.resolve(());
        cancelled.await.unwrap();
        let state = app.engine.orchestrator.get_state(&run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Cancelled);
        assert_eq!(app.worked.get(), 0);
    });
}

#[test]
fn lets_go_of_a_cancel_that_waits_when_orrery_stops_and_writes_nothing() {
    local(async {
        let app = App::new(None).await;
        let loading = Stop::new();
        app.stop_child_attaching(&loading);
        let running = app.driving();
        loading.reached.clone().await;
        let child = app.child().await.run.id;
        let (orchestrator, id) = (app.engine.orchestrator.clone(), child.clone());
        let cancelled = Promise::start(async move { orchestrator.cancel(&id, None, None, None).await });
        a_moment().await;
        let log = app.stores.events.read(&child).await.unwrap();
        app.engine.orchestrator.halt();
        assert!(cancelled.await.unwrap_err().is(ErrorCode::RunLeased));
        assert!(running.await.unwrap_err().is(ErrorCode::RunState));
        loading.release.resolve(());
        a_moment().await;
        assert_eq!(app.stores.events.read(&child).await.unwrap(), log);
        assert_eq!(app.worked.get(), 0);
    });
}

#[test]
fn refuses_a_cancel_when_the_run_hangs_for_too_long_and_still_ends_the_child_once_it_gets_on() {
    local_paused(async {
        let app = App::new(None).await;
        let loading = Stop::new();
        app.stop_child_attaching(&loading);
        let running = app.driving();
        loading.reached.clone().await;
        let asked = Instant::now();
        let refused = app.cancelling().await.unwrap_err();
        assert!(refused.is(ErrorCode::RunLeased));
        assert_eq!(asked.elapsed().as_secs(), 10);
        // Longer than a cancel waits once: the parent has not given the child up.
        sleep(Duration::from_secs(25)).await;
        loading.release.resolve(());
        assert_eq!(running.await.unwrap().run.status, RunStatus::Cancelled);
        app.assert_child_cancelled().await;
    });
}

/// The cancel is stuck in the store when the child gets its context, and the child is as quick as it can
/// be: `hangs` is how long it hung before.
async fn ends_a_child_while_its_cancel_looks_at_it(hangs: Duration) {
    let own = AbortController::new();
    let app = App::new(Some(own.signal())).await;
    let (loading, looking) = (Stop::new(), Stop::new());
    let armed = Rc::<Cell<bool>>::default();
    let (load, look, arm, parent) = (loading.clone(), looking.clone(), armed.clone(), app.parent.clone());
    app.when(move |at| {
        let stop = match &at {
            At::Leased(id, note) if *id != parent && note.as_deref() != Some("cancel") => Some(load.clone()),
            At::Read(id) if *id != parent && arm.take() => Some(look.clone()),
            _ => None,
        };
        Box::pin(async move {
            if let Some(stop) = stop {
                stop.here().await;
            }
        })
    });
    let running = app.driving();
    loading.reached.clone().await;
    if hangs.is_zero() {
        armed.set(true);
        own.abort("a sibling decided");
    } else {
        own.abort("a sibling decided");
        sleep(hangs - Duration::from_millis(1)).await;
        armed.set(true);
    }
    looking.reached.clone().await;
    loading.release.resolve(());
    a_moment().await;
    app.assert_child_cancelled().await;
    looking.release.resolve(());
    running.await.unwrap();
    let events = app.stores.events.read(&app.child().await.run.id).await.unwrap();
    let cancelled = |event: &&OrreryEvent| event.event_type() == OrreryEventType::RunCancelled;
    assert_eq!(events.iter().filter(cancelled).count(), 1);
}

#[test]
fn ends_a_child_that_gets_its_context_while_its_cancel_first_looks_at_the_child() {
    local_paused(ends_a_child_while_its_cancel_looks_at_it(Duration::ZERO));
}

#[test]
fn ends_a_child_that_gets_its_context_while_its_cancel_looks_again_after_it_waited_for_too_long() {
    local_paused(ends_a_child_while_its_cancel_looks_at_it(Duration::from_secs(10)));
}

#[test]
fn ends_a_child_that_was_still_being_created_when_its_parent_was_cancelled() {
    local(async {
        let app = App::new(None).await;
        let creating = Stop::new();
        let stop = creating.clone();
        app.when(move |at| {
            let stop = stop.clone();
            Box::pin(async move {
                if matches!(at, At::Appended(_, OrreryEventType::RunCreated)) {
                    stop.here().await;
                }
            })
        });
        let running = app.driving();
        creating.reached.clone().await;
        app.cancelling().await.unwrap();
        creating.release.resolve(());
        assert_eq!(running.await.unwrap().run.status, RunStatus::Cancelled);
        app.assert_child_cancelled().await;
    });
}

#[test]
fn ends_one_child_its_step_gives_up_while_it_takes_its_lease() {
    local(async {
        let own = AbortController::new();
        let app = App::new(Some(own.signal())).await;
        let loading = Stop::new();
        app.stop_child_attaching(&loading);
        let running = app.driving();
        loading.reached.clone().await;
        own.abort("a sibling decided");
        a_moment().await;
        loading.release.resolve(());
        running.await.unwrap();
        app.assert_child_cancelled().await;
    });
}

#[test]
fn goes_on_with_a_child_its_own_cancel_closed_before_the_child_could_start() {
    local(async {
        let own = Rc::new(AbortController::new());
        let app = App::new(Some(own.signal())).await;
        let closing = Stop::new();
        let parent = app.parent.clone();
        app.when(move |at| {
            let (closing, own) = (closing.clone(), own.clone());
            let child_read = matches!(&at, At::Read(id) if *id != parent);
            Box::pin(async move {
                if child_read && !own.signal().aborted() {
                    // The child is about to ask for its lease: its cancel is first.
                    own.abort("a sibling decided");
                    closing.reached.clone().await;
                } else if matches!(&at, At::Leased(_, note) if note.as_deref() == Some("cancel")) {
                    let later = closing.clone();
                    spawn(async move {
                        a_moment().await;
                        later.release.resolve(());
                    });
                    closing.here().await;
                }
            })
        });
        let state = app.driving().await.unwrap();
        assert_eq!(state.run.status, RunStatus::Completed);
        let messages = state
            .steps
            .values()
            .filter_map(|step| step.result.as_ref()?.message.as_deref());
        assert_eq!(messages.collect::<Vec<_>>(), ["cancelled"]);
        let events = app.stores.events.read(&app.child().await.run.id).await.unwrap();
        let reasons = events.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::RunCancelled(cancelled) => Some(cancelled.reason.as_deref()),
            _ => None,
        });
        assert_eq!(reasons.collect::<Vec<_>>(), [Some("a sibling decided")]);
        app.assert_child_cancelled().await;
    });
}
