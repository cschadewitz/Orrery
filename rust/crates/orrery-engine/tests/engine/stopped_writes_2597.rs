//! A write still waiting for the run's lease when the run is stopped is never made (#2597). From
//! packages/engine/test/stopped-writes-2597.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, OrreryError, Promise, Resolver, Result, Subscription, Work, spawn};
use orrery_model::{AgentPermission, OrreryEvent, OrreryEventInput, OrreryEventType, RunState, StepWaiting};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_run::run_context::RunContext;
use orrery_store::{
    EventFilter, EventListener, EventStore, Lease, LeaseRequest, LeaseStore, Stores, memory_stores, with_ownership,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use crate::support::{Custom, Engine, completed, executors, workflow};

const WORKFLOW: &str = r#"
id: two
name: two
start: s
nodes: { s: { type: start }, first: { type: "custom:first" }, next: { type: "custom:next" }, e: { type: end } }
edges: [{ from: s, to: first }, { from: first, to: next }, { from: next, to: e }]
"#;

async fn settle() {
    sleep(Duration::from_millis(30)).await;
}

/// The run's lease mutex, which another holder can be put in front of.
struct Leases {
    inner: Rc<dyn LeaseStore>,
    /// Set for the one write that is to wait: told once it waits, and what the holder waits for.
    queue: RefCell<Option<(Resolver<()>, Promise<()>)>>,
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.inner.clock()
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        let queue = self.queue.take();
        if let Some((queued, released)) = queue {
            let (held, holds) = Promise::with_resolver();
            let (inner, lease) = (self.inner.clone(), lease.clone());
            spawn(async move {
                let holder = async || {
                    holds.resolve(());
                    released.await;
                    Ok(())
                };
                with_ownership(&*inner, &lease, holder).await.unwrap();
            });
            held.await;
            queued.resolve(());
        }
        self.inner.with_ownership(lease, write).await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.inner.acquire(request).await
    }

    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.inner.renew(lease).await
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

/// The run's log, with something done once a `step.waiting` is written.
struct Events {
    inner: Rc<dyn EventStore>,
    written: RefCell<Option<Box<dyn FnOnce()>>>,
}

#[async_trait(?Send)]
impl EventStore for Events {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let written = self.inner.append(input).await?;
        if written.event_type() == OrreryEventType::StepWaiting
            && let Some(then) = self.written.take()
        {
            then();
        }
        Ok(written)
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.inner.last_seq(run_id).await
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

/// A run whose first step is working; `finish` ends that step.
struct Working {
    engine: Engine,
    leases: Rc<Leases>,
    events: Rc<Events>,
    run_id: String,
    rc: Rc<RunContext>,
    outcome: Promise<Result<RunState>>,
    finish: Resolver<()>,
    next: Rc<Cell<usize>>,
}

impl Working {
    async fn new() -> Self {
        let stores = memory_stores(None);
        let leases = Rc::new(Leases {
            inner: stores.leases.clone(),
            queue: RefCell::default(),
        });
        let events = Rc::new(Events {
            inner: stores.events.clone(),
            written: RefCell::default(),
        });
        let stores = Stores {
            leases: leases.clone(),
            events: events.clone(),
            ..stores
        };
        let (started, reached) = Promise::with_resolver();
        let (finished, finish) = Promise::<()>::with_resolver();
        let next = Rc::new(Cell::new(0));
        let first = Custom::new("custom:first", move |ctx| {
            let finished = finished.clone();
            reached.resolve(ctx.run().clone());
            async move {
                finished.await;
                Ok(completed())
            }
        });
        let counted = next.clone();
        let second = Custom::new("custom:next", move |_| {
            counted.set(counted.get() + 1);
            async { Ok(completed()) }
        });
        let engine = Engine::with([workflow(WORKFLOW)], |options| {
            options.stores = stores;
            options.executors = Some(executors([first, second]));
        });
        let run_id = engine.open("two").await;
        let (orchestrator, id) = (engine.orchestrator.clone(), run_id.clone());
        let outcome = Promise::spawn(async move { orchestrator.run(&id).await });
        let rc = started.await;
        Working {
            engine,
            leases,
            events,
            run_id,
            rc,
            outcome,
            finish,
            next,
        }
    }

    async fn types(&self) -> Vec<&'static str> {
        self.engine.types(&self.run_id).await
    }

    /// Ends the first step, with the interpreter's next write behind another holder of the run's own
    /// lease mutex. Returns once it waits there; the holder lets go when what is returned is resolved.
    async fn queue_next_write(&self) -> Resolver<()> {
        let (queued, waits) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        self.leases.queue.replace(Some((waits, released)));
        self.finish.resolve(());
        queued.await;
        release
    }

    /// Whether the mutex is free: nobody waits for ever while holding it.
    fn free(&self) -> Promise<Result<()>> {
        let (leases, lease) = (self.leases.inner.clone(), self.rc.lease.borrow().clone().unwrap());
        Promise::spawn(async move { with_ownership(&*leases, &lease, async || Ok(())).await })
    }

    /// `rc.emit(waiting(...), prepare)`, and whether it ended.
    fn emit(&self, prepare: impl Future<Output = ()> + 'static) -> Rc<Cell<bool>> {
        let ended = Rc::new(Cell::new(false));
        let (rc, over) = (self.rc.clone(), ended.clone());
        let step = rc.state.borrow().step_order.last().unwrap().clone();
        spawn(async move {
            let waiting = StepWaiting::new(step, "human-input".to_owned());
            let prepare: Work = Box::new(|| {
                Box::pin(async {
                    prepare.await;
                    Ok(())
                })
            });
            drop(rc.emit_prepared(waiting, prepare).await);
            over.set(true);
        });
        ended
    }
}

// a run stopped while its next write waits for the lease

#[test]
fn records_nothing_and_starts_nothing_once_the_process_is_stopping() {
    local(async {
        let f = Working::new().await;
        let queue = f.queue_next_write().await;
        let before = f.types().await;
        f.engine.orchestrator.halt();
        queue.resolve(());
        settle().await;
        assert_eq!(f.types().await, before);
        assert_eq!(before.last(), Some(&"step.started"));
        assert_eq!(f.next.get(), 0);
        assert_eq!(*f.outcome.clone().await.unwrap_err().code(), ErrorCode::RunState);
        f.free().await.unwrap();
    });
}

#[test]
fn records_nothing_and_starts_nothing_once_the_run_is_interrupted() {
    local(async {
        let f = Working::new().await;
        let queue = f.queue_next_write().await;
        let before = f.types().await;
        let error = OrreryError::new(ErrorCode::RunState, "authority ended");
        f.rc.interrupt(&error);
        let free = f.free();
        queue.resolve(());
        settle().await;
        free.await.unwrap();
        assert_eq!(f.types().await, before);
        assert_eq!(f.next.get(), 0);
        assert_eq!(f.outcome.clone().await.unwrap_err().message(), error.message());
    });
}

// a write in progress when the process stops

#[test]
fn is_not_made_when_the_stop_comes_while_it_is_being_prepared() {
    local(async {
        let f = Working::new().await;
        let before = f.types().await;
        let (preparing, begun) = Promise::with_resolver();
        let (prepared, done) = Promise::with_resolver();
        let ended = f.emit(async move {
            begun.resolve(());
            prepared.await;
        });
        preparing.await;
        f.engine.orchestrator.halt();
        done.resolve(());
        settle().await;
        assert_eq!(f.types().await, before);
        assert!(!ended.get());
        f.free().await.unwrap();
    });
}

#[test]
fn lets_nothing_follow_a_write_that_had_just_been_made() {
    local(async {
        let f = Working::new().await;
        let orchestrator = f.engine.orchestrator.clone();
        let halt: Box<dyn FnOnce()> = Box::new(move || orchestrator.halt());
        f.events.written.replace(Some(halt));
        let ended = f.emit(async {});
        settle().await;
        assert_eq!(f.types().await.last(), Some(&"step.waiting"));
        assert!(!ended.get());
    });
}

/// A session reports a decision while the process stops, or just before. Its record is not made then, and nobody is
/// told: the log ends as after a kill.
#[test]
fn makes_no_record_of_a_decision_once_the_process_is_stopping() {
    local(async {
        let f = Working::new().await;
        let failed = Rc::new(Cell::new(0));
        let decide = || {
            let step = f.rc.state.borrow().step_order.last().unwrap().clone();
            let (event, failed) = (
                AgentPermission::new(step, "sess_1".into(), "Read a.md".into(), "allow".into()),
                failed.clone(),
            );
            f.rc.emit_detached(event, move |_| failed.set(failed.get() + 1));
        };
        let (held, holds) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        f.leases.queue.replace(Some((holds, released)));
        let before = f.types().await;
        decide();
        held.await;
        f.engine.orchestrator.halt();
        decide();
        release.resolve(());
        settle().await;
        assert_eq!(f.types().await, before);
        assert_eq!(failed.get(), 0);
        f.free().await.unwrap();
    });
}

#[test]
fn refuses_a_caller_that_is_not_the_interpreter_instead_of_holding_it() {
    local(async {
        let f = Working::new().await;
        f.engine.orchestrator.halt();
        let refused = f.rc.owned_write(async || Ok(())).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::RunState);
    });
}

// children side by side when the process stops

const FAN: &str = r#"
id: fan
name: fan
start: s
nodes:
  s: { type: start }
  all: { type: parallel, branches: { a: { workflow: item }, b: { workflow: item }, c: { workflow: item } } }
  e: { type: end }
edges: [{ from: s, to: all }, { from: all, to: e }]
"#;
const ITEM: &str = r#"
id: item
name: item
start: s
nodes: { s: { type: start }, work: { type: "custom:work" }, e: { type: end } }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

/// The agents of all three stay at their turns, as after a kill. In TypeScript every branch has let go of
/// the fan-out's signal by the time the first one that is refused halts it, so none cancels another.
#[test]
fn cancels_no_branch_for_another_one_that_was_refused() {
    local(async {
        let (started, cancelled) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let work = {
            let (started, cancelled) = (started.clone(), cancelled.clone());
            Custom::new("custom:work", move |ctx| {
                started.set(started.get() + 1);
                let cancelled = cancelled.clone();
                async move {
                    ctx.signal().wait().await;
                    cancelled.set(cancelled.get() + 1);
                    Ok(completed())
                }
            })
        };
        let engine = Engine::with([workflow(FAN), workflow(ITEM)], |options| {
            options.executors = Some(executors([work]));
        });
        let run_id = engine.open("fan").await;
        let (orchestrator, id) = (engine.orchestrator.clone(), run_id.clone());
        let outcome = Promise::spawn(async move { orchestrator.run(&id).await });
        while started.get() < 3 {
            settle().await;
        }
        let before = engine.types(&run_id).await;
        engine.orchestrator.halt();
        assert_eq!(*outcome.await.unwrap_err().code(), ErrorCode::RunState);
        settle().await;
        assert_eq!(cancelled.get(), 0);
        assert_eq!(engine.types(&run_id).await, before);
    });
}
