//! What the coordinator's tests share: JSON as the TypeScript tests compare it, a journal that can
//! crash before a write, and a gateway over made-up reads.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, FakeClock, Json, OrreryError, Promise, Result, iso_from_ms, json};
use orrery_contracts::agents::AgentRegistry;
use orrery_coordinator::gateway::{CoordinatorApprovals, CoordinatorInvocation, CoordinatorInvoke, ReadApproval};
use orrery_coordinator::host::{CoordinatorHost, CoordinatorHostConfig, CoordinatorHostOptions};
use orrery_coordinator::service::CoordinatorServiceConfig;
use orrery_coordinator::transport::in_process_tool_transport;
use orrery_core::coordinator::CoordinatorThreadState;
use orrery_engine::session_slots::SessionSlots;
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, to_value};
use orrery_model::coordinator::CoordinatorThread;
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_model::{
    AgentSpec, CoordinatorEvent, CoordinatorEventInput, CoordinatorEventType, LocalHost as LocalSpec, MutationActor,
};
use orrery_schema::Parse;
use orrery_store::{
    CoordinatorDurableAppend, CoordinatorJournal, CoordinatorJournalOptions, InMemoryCoordinatorJournal,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::scripted::{Factory, ScriptedCoordinator};

/// 2026-12-11T00:00:00Z, where these tests' clocks start.
pub const START_MS: i64 = 1_796_947_200_000;

/// The flag on, for as long as the answer is held.
pub fn coordinator_on() -> OnlyFeatures {
    only_features(&["coordinator"])
}

/// A value of `T`, written as the TypeScript test writes it.
#[track_caller]
pub fn typed<T: DeserializeOwned>(value: Json) -> T {
    match from_value(value.clone()) {
        Ok(typed) => typed,
        Err(error) => panic!("{error}: {value}"),
    }
}

/// `toMatchObject`: every field of `expected` is in `actual`, and lists are as long.
#[track_caller]
pub fn assert_includes(actual: &(impl Serialize + ?Sized), expected: Json) {
    let actual = to_value(actual);
    let mut problems = String::new();
    differences(&actual, &expected, "", &mut problems);
    assert!(problems.is_empty(), "{problems}in {actual:#}");
}

fn differences(actual: &Json, expected: &Json, at: &str, out: &mut String) {
    match (actual, expected) {
        (Json::Object(actual), Json::Object(expected)) => {
            for (name, expected) in expected {
                let at = format!("{at}.{name}");
                match actual.get(name) {
                    Some(actual) => differences(actual, expected, &at, out),
                    None => _ = writeln!(out, "{at}: absent, expected {expected}"),
                }
            }
        }
        (Json::Array(actual), Json::Array(expected)) if actual.len() == expected.len() => {
            for (n, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                differences(actual, expected, &format!("{at}[{n}]"), out);
            }
        }
        _ if actual == expected => {}
        _ => _ = writeln!(out, "{at}: {actual}, expected {expected}"),
    }
}

/// The error's wire code and its `reason`, when it has one.
#[track_caller]
pub fn refusal<T>(result: Result<T>) -> (String, Option<String>) {
    let Err(error) = result else {
        panic!("expected a refusal");
    };
    let reason = error.detail("reason").and_then(Json::as_str).map(str::to_owned);
    (orrery_protocol::wire_error(&error).code, reason)
}

/// The same, as a test compares it.
#[track_caller]
pub fn assert_refused<T>(result: Result<T>, code: &str, reason: Option<&str>) {
    let (got, why) = refusal(result);
    assert_eq!((got.as_str(), why.as_deref()), (code, reason));
}

pub fn actor(principal: &str, credential: &str) -> MutationActor {
    MutationActor {
        credential_id: Some(credential.to_owned()),
        ..MutationActor::new(principal.to_owned())
    }
}

/// An event to append. A tool's event names no refs unless the test does.
#[track_caller]
pub fn event_input(kind: &str, origin: Json, mut payload: Json) -> CoordinatorEventInput {
    if kind.starts_with("tool.") && payload.get("refs").is_none() {
        payload["refs"] = json!([]);
    }
    typed(json!({ "type": kind, "origin": origin, "payload": payload }))
}

pub fn from_daemon() -> Json {
    json!({ "kind": "daemon" })
}

pub fn from_person(principal: &str) -> Json {
    json!({ "kind": "person", "principal": principal })
}

pub fn from_agent(session: &str) -> Json {
    json!({ "kind": "agent", "sessionId": session })
}

type Check = Box<dyn Fn(&CoordinatorEventInput) -> Result<()>>;
type Retold = Box<dyn Fn(CoordinatorThreadState) -> CoordinatorThreadState>;

/// A journal in memory. An append "crashes" when the test's check fails: nothing is written then.
pub struct TestJournal {
    inner: InMemoryCoordinatorJournal,
    pub before_append: RefCell<Option<Check>>,
    pub before_durable: RefCell<Option<Check>>,
    /// What the journal says of a thread, instead of the state its events make.
    pub retold: RefCell<Option<Retold>>,
    pub purges: Cell<usize>,
    /// The append that records a tool call returns only once this has: it is written by then.
    pub holds_calls: RefCell<Option<Promise<()>>>,
}

impl TestJournal {
    pub fn new(clock: &FakeClock) -> Rc<Self> {
        Rc::new(TestJournal {
            inner: InMemoryCoordinatorJournal::in_memory(CoordinatorJournalOptions {
                clock: Some(Rc::new(clock.clone())),
                ..Default::default()
            }),
            before_append: RefCell::default(),
            before_durable: RefCell::default(),
            retold: RefCell::default(),
            purges: Cell::new(0),
            holds_calls: RefCell::default(),
        })
    }

    /// The durable append of `key` throws before anything is written.
    pub fn crash_on(&self, key: &'static str) {
        *self.before_durable.borrow_mut() = Some(Box::new(move |input| {
            if orrery_store::coordinator_action_key(&input.payload).as_deref() == Some(key) {
                return Err(OrreryError::plain(format!("crashed before {key}")));
            }
            Ok(())
        }));
    }

    pub fn work_again(&self) {
        *self.before_durable.borrow_mut() = None;
        *self.before_append.borrow_mut() = None;
    }

    async fn held(&self, event: &CoordinatorEvent) {
        let held = self.holds_calls.borrow().clone();
        if let Some(held) = held.filter(|_| event.payload.event_type() == CoordinatorEventType::ToolCalled) {
            held.await;
        }
    }

    pub fn flushed(&self) -> Vec<String> {
        self.inner.flushed()
    }

    pub async fn thread(&self, id: &str) -> CoordinatorThread {
        self.state(id).await.unwrap().thread.expect("the thread")
    }

    /// The thread as JSON, as a test reads into it.
    pub async fn thread_json(&self, id: &str) -> Json {
        to_value(&self.thread(id).await)
    }

    pub async fn add(&self, id: &str, kind: &str, origin: Json, payload: Json) -> CoordinatorEvent {
        self.append(id, event_input(kind, origin, payload)).await.unwrap()
    }

    pub async fn add_durable(&self, id: &str, kind: &str, origin: Json, payload: Json) -> CoordinatorDurableAppend {
        self.append_durable(id, event_input(kind, origin, payload))
            .await
            .unwrap()
    }

    pub async fn types(&self, id: &str) -> Vec<&'static str> {
        let events = self.read(id).await.unwrap();
        events.iter().map(|event| event.payload.event_type().as_str()).collect()
    }

    pub async fn count(&self, id: &str, kind: &str) -> usize {
        self.types(id).await.iter().filter(|at| **at == kind).count()
    }
}

fn checked(check: &RefCell<Option<Check>>, input: &CoordinatorEventInput) -> Result<()> {
    check.borrow().as_ref().map_or(Ok(()), |check| check(input))
}

#[async_trait(?Send)]
impl CoordinatorJournal for TestJournal {
    async fn append(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorEvent> {
        checked(&self.before_append, &input)?;
        let event = self.inner.append(thread_id, input).await?;
        self.held(&event).await;
        Ok(event)
    }
    async fn append_durable(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorDurableAppend> {
        checked(&self.before_durable, &input)?;
        self.inner.append_durable(thread_id, input).await
    }
    async fn read(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        self.inner.read(thread_id).await
    }
    async fn state(&self, thread_id: &str) -> Result<CoordinatorThreadState> {
        let state = self.inner.state(thread_id).await?;
        Ok(match &*self.retold.borrow() {
            Some(retold) => retold(state),
            None => state,
        })
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.inner.list().await
    }
    async fn purge(&self, thread_id: &str) -> Result<usize> {
        self.purges.set(self.purges.get() + 1);
        self.inner.purge(thread_id).await
    }
}

/// `new Date(clock.now() + ms).toISOString()`.
pub fn after(clock: &FakeClock, ms: i64) -> String {
    iso_from_ms(clock.now() + ms)
}

/// The `coordinator:` section of these tests: one live session, closed after ten idle minutes.
pub fn service_config() -> CoordinatorServiceConfig {
    CoordinatorServiceConfig {
        host: CoordinatorHostConfig {
            agent: None,
            max_live_sessions: 1,
            idle_close_minutes: 10,
        },
        summary_after_chars: None,
        retention_days: None,
        action_expiry_minutes: None,
        mandates: None,
        one_off_max_turns: None,
    }
}

/// The same, with the scripted agent.
pub fn agent_config() -> CoordinatorServiceConfig {
    let mut config = service_config();
    config.host.agent = Some(AGENT.to_owned());
    config
}

pub const AGENT: &str = "coord";

/// A host whose sessions `script` plays, on this machine.
pub fn scripted_host(
    script: &Rc<ScriptedCoordinator>,
    slots: SessionSlots,
    scratch_root: &Path,
) -> Rc<CoordinatorHost> {
    Rc::new(CoordinatorHost::new(CoordinatorHostOptions {
        session_factory: Rc::new(Factory(script.clone())),
        agents: Rc::new(|| {
            let agents = AgentRegistry::default();
            agents
                .add_host(Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))))
                .unwrap();
            let agent = AgentSpec::parse(&json!({ "id": AGENT, "command": "scripted-coordinator" })).unwrap();
            agents.add_agent(agent).unwrap();
            Rc::new(agents)
        }),
        slots,
        scratch_root: scratch_root.to_str().unwrap().to_owned(),
        transport: in_process_tool_transport(),
        logger: None,
    }))
}

/// Every change asked for, and every read allowed.
pub fn ask_everything() -> CoordinatorApprovals {
    use orrery_coordinator::gateway::ActionApproval::Ask;
    CoordinatorApprovals {
        read: ReadApproval::Allow,
        message: Some(Ask),
        mutate: Some(Ask),
        run: Some(Ask),
    }
}

/// A daemon's reads, as the gateway asks for them.
pub fn invoke(answer: impl AsyncFn(CoordinatorInvocation) -> Result<Json> + 'static) -> CoordinatorInvoke {
    let answer = Rc::new(answer);
    Rc::new(move |call| {
        let answer = answer.clone();
        Box::pin(async move { answer(call).await })
    })
}

pub fn not_supported(method: &str) -> OrreryError {
    OrreryError::new(orrery_base::ErrorCode::NotSupported, method)
}

/// The guard's refusal of a method the caller may not call.
pub fn forbidden() -> OrreryError {
    OrreryError::foreign(orrery_protocol::ProtocolFault::new(
        orrery_protocol::ProtocolOnlyErrorCode::AuthForbidden,
        "forbidden",
    ))
}

pub const WORKSPACE: &str = "a05d4634-3cb0-451c-b0ba-6255ac03bf89";
pub const INSTANCE: &str = "030ed95f-f03c-49c0-a3ae-8c932c508311";

pub fn target() -> Json {
    json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE })
}

/// What `operator.discover` answers `laptop`, who reads everything, on a daemon of these methods.
pub fn discovery(operations: &[&str]) -> Json {
    json!({
        "target": target(),
        "protocol": { "major": 2, "minor": 85 },
        "orcaVersion": "test",
        "orreryVersion": "test",
        "principalId": "laptop",
        "authentication": "credential",
        "scope": {
            "runs": "all",
            "workflows": "*",
            "permissions": ["runs.read", "artifacts.read", "workflows.read", "plan.read", "agents.read"],
        },
        "operations": operations,
        "allOperations": operations,
        "asOf": "1970-01-01T00:00:00.000Z",
        "collections": [],
    })
}
