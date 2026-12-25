//! What keeps this daemon busy, and the fence an updater puts in front of new work. From
//! packages/daemon/src/runtime-activity.ts. It never installs, cancels or replays work.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, Subscription};
use orrery_protocol::RuntimeActivityReason;
use orrery_run::live_input::{ExecutionActivity, ExecutionActivityReason};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivitySnapshot {
    pub available: bool,
    pub active: Vec<RuntimeActivityReason>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedFence {
    pub held: bool,
    pub active: Vec<RuntimeActivityReason>,
}

type Sources = Rc<dyn Fn() -> Result<ActivitySnapshot>>;
type AdmissionClosed = Rc<dyn Fn() -> bool>;

#[derive(Default)]
struct State {
    active: RefCell<Vec<(u64, RuntimeActivityReason)>>,
    next: Cell<u64>,
    token: RefCell<Option<String>>,
    draining: Cell<bool>,
    revision: Cell<u64>,
    closed: Cell<bool>,
    bound: RefCell<Option<(Sources, AdmissionClosed)>>,
}

/// Every clone is the same activity.
#[derive(Clone, Default)]
pub struct RuntimeActivity(Rc<State>);

fn refused(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

fn add_missing(list: &mut Vec<RuntimeActivityReason>, more: impl IntoIterator<Item = RuntimeActivityReason>) {
    for reason in more {
        if !list.contains(&reason) {
            list.push(reason);
        }
    }
}

impl RuntimeActivity {
    pub fn new() -> Self {
        Self::default()
    }

    /// Changes whenever an activity starts or ends.
    pub fn revision(&self) -> u64 {
        self.0.revision.get()
    }

    pub fn bind(
        &self,
        sources: impl Fn() -> Result<ActivitySnapshot> + 'static,
        admission_closed: impl Fn() -> bool + 'static,
    ) -> Result<()> {
        let mut bound = self.0.bound.borrow_mut();
        if bound.is_some() {
            return Err(refused("Runtime activity already bound"));
        }
        *bound = Some((Rc::new(sources), Rc::new(admission_closed)));
        Ok(())
    }

    /// Counts work until the subscription is dropped.
    pub fn enter(&self, reason: RuntimeActivityReason, new_admission: bool) -> Result<Subscription> {
        let state = &self.0;
        let fenced = self.held() && (!state.draining.get() || new_admission);
        if state.closed.get() || fenced || self.admission_closed() {
            return Err(refused("Runtime admission is closed"));
        }
        let id = state.next.replace(state.next.get() + 1);
        state.active.borrow_mut().push((id, reason));
        self.changed();
        let own = self.clone();
        Ok(Subscription::new(move || {
            own.0.active.borrow_mut().retain(|(other, _)| *other != id);
            own.changed();
        }))
    }

    /// Whether work that entered here is still under way.
    pub fn is_active(&self) -> bool {
        !self.0.active.borrow().is_empty()
    }

    pub fn snapshot(&self) -> ActivitySnapshot {
        let sources = self.0.bound.borrow().as_ref().map(|(sources, _)| sources.clone());
        let source = match sources.map(|read| read()).transpose() {
            Ok(source) => source,
            Err(_) => {
                return ActivitySnapshot {
                    available: false,
                    active: vec![RuntimeActivityReason::Unavailable],
                };
            }
        };
        let available = !self.0.closed.get() && source.as_ref().is_some_and(|source| source.available);
        let mut active = self.reserved();
        add_missing(&mut active, source.into_iter().flat_map(|source| source.active));
        ActivitySnapshot { available, active }
    }

    /// Refuse new admissions, while work that already runs may still go on. Whether it is fenced.
    pub fn begin_drain(&self, token: &str) -> Result<bool> {
        self.owned_by(token)?;
        if self.held() && !self.0.draining.get() {
            return Ok(true);
        }
        if !self.snapshot().available || self.admission_closed() {
            return Ok(false);
        }
        self.0.token.replace(Some(token.to_owned()));
        self.0.draining.set(true);
        Ok(true)
    }

    /// Refuse all work, if there is none now.
    pub fn prepare(&self, token: &str, observed_revision: Option<u64>) -> Result<PreparedFence> {
        self.owned_by(token)?;
        let busy = |active| PreparedFence { held: false, active };
        let snapshot = self.snapshot();
        if !snapshot.available || (self.admission_closed() && !self.held()) {
            return Ok(busy(vec![RuntimeActivityReason::Unavailable]));
        }
        // Reading the sources may itself have started work, so the reservations are read again
        // before the fence is published.
        let mut active = snapshot.active;
        add_missing(&mut active, self.reserved());
        if !active.is_empty() {
            return Ok(busy(active));
        }
        if observed_revision.is_some_and(|observed| observed != self.revision()) {
            return Ok(busy(vec![RuntimeActivityReason::Unavailable]));
        }
        self.0.token.replace(Some(token.to_owned()));
        self.0.draining.set(false);
        Ok(PreparedFence {
            held: true,
            active: Vec::new(),
        })
    }

    pub fn resume(&self, token: &str) -> Result<()> {
        if self.0.token.borrow().as_deref() != Some(token) || token.is_empty() {
            return Err(refused("Runtime admission owner changed"));
        }
        if !self.snapshot().available {
            return Err(refused("Runtime idle proof unavailable"));
        }
        self.0.token.replace(None);
        self.0.draining.set(false);
        Ok(())
    }

    pub fn close(&self) {
        self.0.closed.set(true);
    }

    fn held(&self) -> bool {
        self.0.token.borrow().as_deref().is_some_and(|token| !token.is_empty())
    }

    fn owned_by(&self, token: &str) -> Result<()> {
        if self.held() && self.0.token.borrow().as_deref() != Some(token) {
            return Err(refused("Another updater owns runtime admission"));
        }
        Ok(())
    }

    fn admission_closed(&self) -> bool {
        let closed = self.0.bound.borrow().as_ref().map(|(_, closed)| closed.clone());
        closed.is_some_and(|closed| closed())
    }

    fn reserved(&self) -> Vec<RuntimeActivityReason> {
        let mut reasons = Vec::new();
        add_missing(&mut reasons, self.0.active.borrow().iter().map(|(_, reason)| *reason));
        reasons
    }

    fn changed(&self) {
        self.0.revision.set(self.0.revision.get() + 1);
    }
}

impl ExecutionActivity for RuntimeActivity {
    fn enter(&self, reason: ExecutionActivityReason, new_admission: bool) -> Result<Subscription> {
        let reason = match reason {
            ExecutionActivityReason::Execution => RuntimeActivityReason::Execution,
            ExecutionActivityReason::Callback => RuntimeActivityReason::Callback,
            ExecutionActivityReason::Renewal => RuntimeActivityReason::Renewal,
            ExecutionActivityReason::Dispatch => RuntimeActivityReason::Dispatch,
            ExecutionActivityReason::Continuation => RuntimeActivityReason::Continuation,
            ExecutionActivityReason::Recovery => RuntimeActivityReason::Recovery,
        };
        RuntimeActivity::enter(self, reason, new_admission)
    }

    fn identity(&self) -> *const () {
        Rc::as_ptr(&self.0).cast()
    }
}
