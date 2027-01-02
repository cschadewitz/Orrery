//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): what a plugin reaches through
//! `api.lifecycle`, and the registry behind it.
//!
//! A plugin is owner code that already runs for the daemon, so it needs no trust record; it gets the
//! same events hooks get, under the same rule. `on(name, observer)` observes an event the bus
//! publishes, after its record is durable, in log order per run. `gate(name, gate)` is asked at a
//! decision point and may only make the decision there stricter (`gates.rs`). A gate name passed to
//! `on`, an observe name passed to `gate`, a reserved or unknown name, are refused with the
//! contract's message. So is a gate on a tool call (`tool.pre`, `permission.request`): only hooks are
//! asked there, and a plugin that guards tool calls has to learn that it does not. There are no
//! matchers here: a plugin filters in its own code.
//!
//! Observers and gates run with their event's default timeout (`hook_timeout_seconds`); a signal
//! tells them when it ran out. An observer that throws or runs out is reported, by a fixed message
//! that never carries what it threw, and blocks nothing. A gate's `reason` is kept only when it is
//! registered with `retain_reason: true` (`gates.rs`). A gate's `id` is at most `HOOK_LIMITS.id_chars`.
//! Registration closes when bootstrap has loaded every plugin (`seal`).
//!
//! `api.lifecycle` exists only with the flag on; without it a plugin sees no `lifecycle` at all.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortController, AbortSignal, Json, OrreryError, Result, json};
use orrery_core::hooks::{
    HOOK_LIMITS, HookDecisionValue, HookEventName, hook_event_name_problem, hook_timeout_seconds, is_hook_fixed_event,
    is_hook_gate_event,
};
use orrery_js::string;

use super::cursor::{LifecycleCursor, LifecycleDelivery};
use super::event::RawLifecycleEvent;
use super::gates::{Gate, GateFailure, GateVerdict, LifecycleGateRunner, RunGatesOptions, run_gates};
use super::limits::LIFECYCLE_LIMITS;
use super::subscription::LifecycleConsumer;

#[async_trait(?Send)]
pub trait LifecycleObserver {
    async fn observe(&self, event: RawLifecycleEvent, signal: AbortSignal) -> Result<()>;
}

/// What a plugin's gate function is: `Gate::gate`, without the id its registration gives it.
#[async_trait(?Send)]
pub trait PluginGate {
    async fn gate(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: AbortSignal,
    ) -> Result<Option<Json>>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginGateOptions {
    /// Names the gate in failure records and step errors; at most `HOOK_LIMITS.id_chars` characters.
    pub id: Option<String>,
    /// Keep the gate's `reason` with what it decided (a blocked step's error details), redacted by
    /// the run's redaction and cut to `HOOK_LIMITS.reason_chars`. Off by default: the reason is
    /// dropped.
    pub retain_reason: bool,
}

/// An observer that threw or ran out of time. Its event was delivered to the others all the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObserverFailure {
    pub event: HookEventName,
    pub cursor: LifecycleCursor,
    pub reason: ObserverFailureReason,
    /// Fixed text, never what the observer threw.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObserverFailureReason {
    Threw,
    Timeout,
}

impl ObserverFailureReason {
    pub fn as_str(self) -> &'static str {
        match self {
            ObserverFailureReason::Threw => "threw",
            ObserverFailureReason::Timeout => "timeout",
        }
    }
}

#[derive(Clone, Default)]
pub struct LifecycleRegistryOptions {
    /// How long an observer or a gate of `name` may take, in milliseconds. Default: its event's
    /// default timeout.
    pub timeout_ms: Option<Rc<dyn Fn(HookEventName) -> u64>>,
    /// Told of each gate failure.
    pub gate_failed: Option<Rc<dyn Fn(&GateFailure)>>,
    /// Told of each observer failure.
    pub observer_failed: Option<Rc<dyn Fn(ObserverFailure)>>,
}

type Observers = IndexMap<HookEventName, Vec<Rc<dyn LifecycleObserver>>>;
type Gates = IndexMap<HookEventName, Vec<Rc<dyn Gate>>>;

/// Plugins' observers and gates: the `api.lifecycle` they register through, a bus consumer and a
/// gate runner. Clones are the same registry.
#[derive(Clone, Default)]
pub struct LifecycleRegistry(Rc<Inner>);

#[derive(Default)]
struct Inner {
    options: LifecycleRegistryOptions,
    observers: RefCell<Observers>,
    gates: RefCell<Gates>,
    sealed: Cell<bool>,
    gate_count: Cell<u64>,
}

/// Stops one observer or gate. Dropping it does nothing: a plugin may ignore what it registered.
pub struct Unregister(Box<dyn Fn()>);

impl Unregister {
    pub fn stop(&self) {
        (self.0)();
    }
}

struct RegisteredGate {
    id: String,
    retain_reason: bool,
    gate: Rc<dyn PluginGate>,
}

#[async_trait(?Send)]
impl Gate for RegisteredGate {
    fn id(&self) -> &str {
        &self.id
    }

    fn retain_reason(&self) -> bool {
        self.retain_reason
    }

    async fn gate(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: AbortSignal,
    ) -> Result<Option<Json>> {
        self.gate.gate(event, current, signal).await
    }
}

impl LifecycleRegistry {
    pub fn new(options: LifecycleRegistryOptions) -> Self {
        LifecycleRegistry(Rc::new(Inner {
            options,
            ..Inner::default()
        }))
    }

    /// Close registration: called once every plugin is loaded.
    pub fn seal(&self) {
        self.0.sealed.set(true);
    }

    /// Whether any observer is registered: without one, nothing need subscribe to the bus.
    pub fn observing(&self) -> bool {
        self.0.observers.borrow().values().any(|list| !list.is_empty())
    }

    /// Whether any gate is registered at all.
    pub fn gating(&self) -> bool {
        self.0.gates.borrow().values().any(|list| !list.is_empty())
    }

    /// The bus consumer that hands each event to its observers, one after another.
    pub fn consumer(&self) -> Rc<dyn LifecycleConsumer> {
        let observers = self.0.observers.borrow();
        let observed = observers.iter().filter(|(_, list)| !list.is_empty());
        Rc::new(PluginConsumer {
            names: observed.map(|(name, _)| *name).collect(),
            registry: self.clone(),
        })
    }

    /// Observe `name`. Returns how to stop.
    pub fn on(&self, name: &str, observer: Rc<dyn LifecycleObserver>) -> Result<Unregister> {
        self.open()?;
        let event = HookEventName::parse(name);
        let Some(event) = event.filter(|event| !is_hook_gate_event(*event)) else {
            return Err(OrreryError::plain(if event.is_some() {
                format!("{name} is a gate: register it with api.lifecycle.gate")
            } else {
                hook_event_name_problem(Some(&json!(name)))
            }));
        };
        let mut observers = self.0.observers.borrow_mut();
        let list = observers.entry(event).or_default();
        if list.len() >= LIFECYCLE_LIMITS.observers_per_event {
            return Err(OrreryError::plain(format!(
                "at most {} plugin observers of {name}",
                LIFECYCLE_LIMITS.observers_per_event
            )));
        }
        list.push(observer.clone());
        let own = Rc::downgrade(&self.0);
        Ok(Unregister(Box::new(move || {
            let Some(own) = Weak::upgrade(&own) else { return };
            if let Some(list) = own.observers.borrow_mut().get_mut(&event) {
                remove(list, &observer);
            }
        })))
    }

    /// Be asked at `name`'s decision points. Returns how to stop.
    pub fn gate(&self, name: &str, gate: Rc<dyn PluginGate>, options: PluginGateOptions) -> Result<Unregister> {
        self.open()?;
        let event = HookEventName::parse(name);
        let Some(event) = event.filter(|event| is_hook_gate_event(*event)) else {
            return Err(OrreryError::plain(if event.is_some() {
                format!("{name} is an observe event: register it with api.lifecycle.on")
            } else {
                hook_event_name_problem(Some(&json!(name)))
            }));
        };
        if is_hook_fixed_event(event) {
            return Err(OrreryError::plain(format!(
                "a plugin's gate is not asked at {name}: configure a hook there (docs/hooks.md)"
            )));
        }
        let id = options.id.unwrap_or_else(|| {
            let count = self.0.gate_count.get() + 1;
            self.0.gate_count.set(count);
            format!("plugin-gate-{count}")
        });
        if id.is_empty() || string::len(&id) > HOOK_LIMITS.id_chars {
            return Err(OrreryError::plain(format!(
                "a gate's id is a non-empty string of at most {} characters",
                HOOK_LIMITS.id_chars
            )));
        }
        let mut gates = self.0.gates.borrow_mut();
        let list = gates.entry(event).or_default();
        if list.len() >= LIFECYCLE_LIMITS.gates_per_event {
            return Err(OrreryError::plain(format!(
                "at most {} plugin gates at {name}",
                LIFECYCLE_LIMITS.gates_per_event
            )));
        }
        let entry: Rc<dyn Gate> = Rc::new(RegisteredGate {
            id,
            retain_reason: options.retain_reason,
            gate,
        });
        list.push(entry.clone());
        let own = Rc::downgrade(&self.0);
        Ok(Unregister(Box::new(move || {
            let Some(own) = Weak::upgrade(&own) else { return };
            if let Some(list) = own.gates.borrow_mut().get_mut(&event) {
                remove(list, &entry);
            }
        })))
    }

    fn open(&self) -> Result<()> {
        if self.0.sealed.get() {
            return Err(OrreryError::plain(
                "api.lifecycle takes registrations only while the plugin is registering",
            ));
        }
        Ok(())
    }

    fn timeout_ms(&self, name: HookEventName) -> u64 {
        match &self.0.options.timeout_ms {
            Some(timeout_ms) => timeout_ms(name),
            None => hook_timeout_seconds(name).default.unsigned_abs() * 1000,
        }
    }

    async fn deliver(&self, delivery: LifecycleDelivery) {
        let name = delivery.event.name;
        let observers = self.0.observers.borrow().get(&name).cloned().unwrap_or_default();
        for observer in observers {
            let Err(reason) = self.ask(&observer, &delivery).await else {
                continue;
            };
            let Some(observer_failed) = &self.0.options.observer_failed else {
                continue;
            };
            observer_failed(ObserverFailure {
                event: name,
                cursor: delivery.cursor.clone(),
                reason,
                // Never what it threw: that may hold anything, a secret included.
                message: match reason {
                    ObserverFailureReason::Timeout => format!("no return within {} ms", self.timeout_ms(name)),
                    ObserverFailureReason::Threw => "the observer threw".to_owned(),
                },
            });
        }
    }

    /// One observer, within its time. It goes on until it heeds its signal: it runs as its own task.
    async fn ask(
        &self,
        observer: &Rc<dyn LifecycleObserver>,
        delivery: &LifecycleDelivery,
    ) -> Result<(), ObserverFailureReason> {
        let controller = AbortController::new();
        let mut work = orrery_base::spawn({
            let (observer, event, signal) = (observer.clone(), delivery.event.clone(), controller.signal());
            async move { observer.observe(event, signal).await }
        });
        let timeout = Duration::from_millis(self.timeout_ms(delivery.event.name));
        tokio::select! {
            biased;
            done = &mut work => match done {
                Ok(Ok(())) => Ok(()),
                Ok(Err(_)) | Err(_) => Err(ObserverFailureReason::Threw),
            },
            () = tokio::time::sleep(timeout) => {
                controller.abort(OrreryError::plain(""));
                Err(ObserverFailureReason::Timeout)
            }
        }
    }
}

#[async_trait(?Send)]
impl LifecycleGateRunner for LifecycleRegistry {
    fn has(&self, name: HookEventName) -> bool {
        self.0.gates.borrow().get(&name).is_some_and(|list| !list.is_empty())
    }

    async fn decide(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: Option<AbortSignal>,
    ) -> Result<GateVerdict> {
        // A copy, so a gate that unregisters mid-decision changes nothing.
        let gates = self.0.gates.borrow().get(&event.name).cloned().unwrap_or_default();
        let options = RunGatesOptions {
            timeout_ms: self.timeout_ms(event.name),
            signal,
            failed: self.0.options.gate_failed.clone(),
        };
        run_gates(event, current, &gates, &options).await
    }
}

struct PluginConsumer {
    names: Vec<HookEventName>,
    registry: LifecycleRegistry,
}

#[async_trait(?Send)]
impl LifecycleConsumer for PluginConsumer {
    fn name(&self) -> &str {
        "plugins"
    }

    fn names(&self) -> Option<Vec<HookEventName>> {
        Some(self.names.clone())
    }

    async fn deliver(&self, delivery: LifecycleDelivery) -> Result<()> {
        self.registry.deliver(delivery).await;
        Ok(())
    }
}

fn remove<T: ?Sized>(list: &mut Vec<Rc<T>>, entry: &Rc<T>) {
    if let Some(at) = list.iter().position(|other| Rc::ptr_eq(other, entry)) {
        list.remove(at);
    }
}
