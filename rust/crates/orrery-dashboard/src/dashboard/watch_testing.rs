//! Scripted sources and a scripted guard for the invalidation tests.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::principal::{Permission, PresetName, Principal, PrincipalKind, ResourceScope, RunScope};
use orrery_base::{Json, OrreryError, Result, Subscription, json};
use orrery_model::OrreryEvent;
use orrery_protocol::NotificationMethod;
use orrery_testkit::settle;

use super::invalidations::{WatchAgentSource, WatchAuthorizer, WatchEventSource, WatchLiveInputSource};

pub const CANARY: &str = "SYNTHETIC-CANARY-INVALIDATION-k2Vd7Rm4Xq9Tz1Ls";

/// Move the clock `ms` forward, running each timer at its own time and letting what it started
/// settle.
pub async fn advance(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    settle().await;
}

pub fn owner_permissions() -> Vec<Permission> {
    PresetName::Owner.permissions().into_iter().collect()
}
pub fn owner_scope() -> ResourceScope {
    PresetName::Owner.scope()
}
pub fn owned() -> ResourceScope {
    ResourceScope {
        runs: RunScope::Owned,
        ..owner_scope()
    }
}
pub fn scoped(id: &str, permissions: &[Permission], scope: ResourceScope) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(format!("cred-{id}")),
        permissions: permissions.iter().copied().collect(),
        scope,
        ..orrery_auth::principal::local_principal()
    }
}
pub fn who(id: &str, permissions: &[Permission]) -> Principal {
    scoped(id, permissions, owner_scope())
}
pub fn owner() -> Principal {
    who("owner", &owner_permissions())
}
pub fn alice() -> Principal {
    scoped("alice", &[Permission::RunsRead], owned())
}

thread_local!(pub static SEQ: Cell<i64> = const { Cell::new(0) });
pub fn event(kind: &str, run_id: &str, payload: Json) -> OrreryEvent {
    let seq = SEQ.get() + 1;
    SEQ.set(seq);
    serde_json::from_value(json!({
        "id": format!("event-{seq}"),
        "type": kind,
        "runId": run_id,
        "seq": seq,
        "at": "2026-12-01T00:00:00.000Z",
        "payload": payload,
    }))
    .expect("an event")
}
pub fn run_started(run_id: &str) -> OrreryEvent {
    event("run.started", run_id, json!({}))
}
pub fn step_started(run_id: &str) -> OrreryEvent {
    event(
        "step.started",
        run_id,
        json!({ "stepRunId": format!("{run_id}-step"), "inputArtifactIds": [] }),
    )
}
pub fn runs(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|index| format!("{prefix}-{index}")).collect()
}
pub fn all_started(runs: &[String]) -> Vec<OrreryEvent> {
    runs.iter().map(|run_id| run_started(run_id)).collect()
}

/// A source's listeners.
pub struct Listeners<L: ?Sized>(Rc<RefCell<Vec<(u32, Rc<L>)>>>);
impl<L: ?Sized + 'static> Listeners<L> {
    pub fn new() -> Self {
        Listeners(Rc::default())
    }
    pub fn attach(&self, listener: Rc<L>) -> Subscription {
        thread_local!(static NEXT: Cell<u32> = const { Cell::new(0) });
        let id = NEXT.replace(NEXT.get() + 1);
        self.0.borrow_mut().push((id, listener));
        let set = self.0.clone();
        Subscription::new(move || set.borrow_mut().retain(|(one, _)| *one != id))
    }
    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }
    pub fn all(&self) -> Vec<Rc<L>> {
        self.0.borrow().iter().map(|(_, listener)| listener.clone()).collect()
    }
}

pub struct Sources {
    pub events: Listeners<dyn Fn(&OrreryEvent)>,
    pub agents: Listeners<dyn Fn()>,
    pub live: Listeners<dyn Fn(&str)>,
}
impl Sources {
    pub fn new() -> Rc<Self> {
        Rc::new(Sources {
            events: Listeners::new(),
            agents: Listeners::new(),
            live: Listeners::new(),
        })
    }
    /// Without waiting for what it starts.
    pub fn announce(&self, event: &OrreryEvent) {
        for listener in self.events.all() {
            listener(event);
        }
    }
    pub fn agent_changed(&self) {
        for listener in self.agents.all() {
            listener();
        }
    }
    pub fn live_lapsed(&self, run_id: &str) {
        for listener in self.live.all() {
            listener(run_id);
        }
    }
}
impl WatchEventSource for Sources {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>) -> Subscription {
        self.events.attach(listener)
    }
}
impl WatchAgentSource for Sources {
    fn on_change(&self, listener: Rc<dyn Fn()>) -> Subscription {
        self.agents.attach(listener)
    }
}
impl WatchLiveInputSource for Sources {
    fn on_invalidated(&self, listener: Rc<dyn Fn(&str)>) -> Subscription {
        self.live.attach(listener)
    }
}

pub struct Check {
    pub principal: String,
    pub params: Json,
}
#[derive(Default)]
pub struct Guard {
    /// Every check the hub made, in order.
    pub checks: RefCell<Vec<Check>>,
    /// The runs each principal's own reads show. Absent: every run.
    pub visible: RefCell<HashMap<String, HashSet<String>>>,
    pub failing: Cell<bool>,
}
#[async_trait(?Send)]
impl WatchAuthorizer for Guard {
    /// The guard's own rule (`Authorizer::allows_notification`), over the scripted visibility.
    async fn allows_notification(&self, principal: &Principal, method: &str, params: &Json) -> Result<bool> {
        self.checks.borrow_mut().push(Check {
            principal: principal.id.clone(),
            params: params.clone(),
        });
        tokio::task::yield_now().await;
        if self.failing.get() {
            return Err(OrreryError::new("STORE_CORRUPT", CANARY));
        }
        if method == NotificationMethod::AgentChanged.as_str() {
            return Ok(principal.permissions.contains(&Permission::AgentsRead));
        }
        if !principal.permissions.contains(&Permission::RunsRead) {
            return Ok(false);
        }
        let visible = self.visible.borrow();
        let run_id = params["runId"].as_str().expect("a run");
        Ok(visible.get(&principal.id).is_none_or(|runs| runs.contains(run_id)))
    }
}
impl Guard {
    pub fn shows(&self, principal: &str, runs: &[&str]) {
        let runs = runs.iter().map(|run_id| (*run_id).to_owned()).collect();
        self.visible.borrow_mut().insert(principal.to_owned(), runs);
    }
    /// Settle until the hub has put everything it took to every watcher, however much that was.
    pub async fn quiesce(&self) {
        loop {
            let asked = self.checks.borrow().len();
            settle().await;
            if self.checks.borrow().len() == asked {
                return;
            }
        }
    }
}
