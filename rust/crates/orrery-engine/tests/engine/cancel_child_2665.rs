//! Cancelling a run whose child is just starting or being closed (#2665). For a moment such a child has
//! no context to abort, only a lease somebody holds, and the refusal that gave was thrown away, with the
//! child left to run on. From packages/engine/test/cancel-child-2665.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{
    AbortController, AbortSignal, Clock, LocalBoxFuture, Promise, Resolver, Result, Work, spawn, system_clock,
};
use orrery_model::{OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType, RunState, RunStatus};
use orrery_run::model::WorkflowDefinition;
use orrery_run::orchestrator::{Orchestrator as _, run_lease_resource};
use orrery_run::step::{ChildTarget, RunChildOptions, StepOutcome};
use orrery_store::{
    EventFilter, EventListener, EventRange, EventStore, Lease, LeaseRequest, LeaseStore, Stores, memory_stores,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::time::sleep;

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

struct HookedLeases(Rc<dyn LeaseStore>, Hooks);

#[async_trait(?Send)]
impl LeaseStore for HookedLeases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.0.clock()
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.0.with_ownership(lease, write).await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        let (holder, note) = (request.holder.clone(), request.note.clone());
        let lease = self.0.acquire(request).await?;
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
    /// How often the child's own step ran.
    worked: Rc<Cell<usize>>,
    parent: String,
}

impl App {
    /// A run opened and not driven yet, whose one step starts a child run.
    async fn new(signal: Option<AbortSignal>) -> Self {
        let hooks = Hooks::default();
        let inner = memory_stores(Some(system_clock()));
        let stores = Stores {
            leases: Rc::new(HookedLeases(inner.leases.clone(), hooks.clone())),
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
        let work = {
            let worked = worked.clone();
            Custom::new("custom:work", move |_| {
                worked.set(worked.get() + 1);
                async { Ok(completed()) }
            })
        };
        let engine = Engine::with(
            [one_step("parent", "container"), one_step("child", "work")],
            |options| {
                options.clock = stores.leases.clock();
                options.stores = stores.clone();
                options.executors = Some(executors([container, work]));
            },
        );
        let parent = engine.open("parent").await;
        App {
            engine,
            stores: inner,
            hooks,
            worked,
            parent,
        }
    }

    fn when(&self, hook: impl Fn(At) -> LocalBoxFuture<'static, ()> + 'static) {
        self.hooks.replace(Some(Rc::new(hook)));
    }

    fn driving(&self) -> Promise<Result<RunState>> {
        let (orchestrator, parent) = (self.engine.orchestrator.clone(), self.parent.clone());
        Promise::spawn(async move { orchestrator.run(&parent).await })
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
        let held = Stop::new();
        let (stop, parent) = (held.clone(), app.parent.clone());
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
        held.reached.clone().await;
        let request = LeaseRequest {
            resource: run_lease_resource(&app.child().await.run.id),
            holder: "orc_other".to_owned(),
            ttl_ms: None,
            note: Some("cancel".to_owned()),
        };
        let other = app.stores.leases.acquire(request).await.unwrap();
        let cancelled = app.cancelling();
        held.release.resolve(());
        a_moment().await;
        app.stores.leases.release(&other).await.unwrap();
        cancelled.await.unwrap();
        assert_eq!(running.await.unwrap().run.status, RunStatus::Cancelled);
        app.assert_child_cancelled().await;
    });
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
