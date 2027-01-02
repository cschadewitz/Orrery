//! Exact events and whole histories read through the protected store: what is sealed is authenticated
//! before and after, and neither recovered, written nor shown.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, Result, Subscription, json, system_clock};
use orrery_core::workflow::parse_workflow;
use orrery_js::json as js;
use orrery_model::{OrreryEvent, OrreryEventInput};
use orrery_store::{
    EventFilter, EventListener, EventObservation, EventRange, EventStore, EventSync, ExecutionStore,
    FileExecutionStore, InMemoryEventStore, InMemoryWorkflowVersionStore, JsonlEventStore, ObservationLimits,
    ProtectedEventStore, RunMemo, WorkflowVersionStore,
};
use orrery_sys::fs::faults;
use pretty_assertions::assert_eq;

use crate::support::{
    TempDir, assert_code, at, count, fail_once, names_in, run_started, snapshot, typed, under, write,
};

const SECRET: &str = "synthetic-private-value";
const LIMITS: ObservationLimits = ObservationLimits {
    max_events: 100_000,
    max_bytes: 64 * 1024 * 1024,
};

/// The creation of a run, with some of its payload changed.
fn creation(run_id: &str, over: Json) -> OrreryEventInput {
    let mut payload = json!({
        "workflowId": "workflow",
        "workflowVersion": "1",
        "directAdmissionId": "admission-1",
        "workspace": { "hostId": "host", "cwd": "/workspace" },
        "vars": { "secret": SECRET },
    });
    payload
        .as_object_mut()
        .unwrap()
        .extend(over.as_object().unwrap().clone());
    typed(json!({ "runId": run_id, "type": "run.created", "payload": payload }))
}

struct Fixture {
    dir: TempDir,
    file: String,
    private: String,
    public: Rc<Interposed>,
    execution: Rc<FileExecutionStore>,
    events: ProtectedEventStore,
    created: OrreryEvent,
    started: OrreryEvent,
}

/// The log on files, with something done after it has synchronized an event.
struct Interposed {
    log: JsonlEventStore,
    after_sync: RefCell<Option<Box<dyn FnOnce()>>>,
    pages: Cell<u32>,
}

#[async_trait(?Send)]
impl EventStore for Interposed {
    fn observations(&self) -> Option<&dyn orrery_store::EventObservations> {
        self.log.observations()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        Some(self)
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.log.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.log.read(run_id).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.pages.set(self.pages.get() + 1);
        self.log.read_range(run_id, range).await
    }
    async fn revision(&self, run_id: &str) -> Result<Option<String>> {
        self.log.revision(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.log.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.log.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventSync for Interposed {
    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent> {
        let event = self.log.event_sync().unwrap().synchronize_event(expected).await;
        let after = self.after_sync.take();
        after.into_iter().for_each(|after| after());
        event
    }
}

async fn fixture(protected: bool) -> Fixture {
    let dir = TempDir::new();
    let public = Rc::new(Interposed {
        log: JsonlEventStore::new(dir.path(), system_clock(), None),
        after_sync: RefCell::new(None),
        pages: Cell::new(0),
    });
    let execution = Rc::new(FileExecutionStore::new(dir.path()));
    if protected {
        let inputs = json!({
            "runId": "run",
            "workflowId": "workflow",
            "workflowVersion": "1",
            "vars": { "secret": SECRET },
            "sensitiveNames": ["secret"],
            "secrets": [SECRET],
        });
        execution.put_inputs(typed(inputs)).await.unwrap();
    }
    let events = ProtectedEventStore::new(public.clone(), execution.clone(), None);
    let writer: &dyn EventStore = if protected { &events } else { &*public };
    let created = writer.append(creation("run", json!({}))).await.unwrap();
    let started = writer.append(run_started("run")).await.unwrap();
    public.pages.set(0);
    Fixture {
        file: dir.join("runs/run.jsonl"),
        private: dir.join("private-execution"),
        dir,
        public,
        execution,
        events,
        created,
        started,
    }
}

impl Fixture {
    /// The file with an event's original.
    fn original(&self, event: &OrreryEvent) -> String {
        let name = event.execution_payload_ref.as_ref().unwrap();
        format!("{}/{name}.payload.json", self.private)
    }

    /// The public log and every private file.
    fn everything(&self) -> Vec<impl PartialEq + std::fmt::Debug + use<>> {
        let private = names_in(&self.private);
        let private = private.iter().map(|name| format!("{}/{name}", self.private));
        std::iter::once(self.file.clone())
            .chain(private)
            .map(|file| snapshot(&file))
            .collect()
    }
}

async fn synchronize(events: &dyn EventStore, expected: &OrreryEvent) -> Result<OrreryEvent> {
    events.event_sync().unwrap().synchronize_event(expected).await
}

async fn observe(events: &dyn EventStore, run_id: &str, max_events: i64) -> Result<EventObservation> {
    let limits = ObservationLimits { max_events, ..LIMITS };
    events.observations().unwrap().read_observation(run_id, limits).await
}

fn changed(event: &OrreryEvent, change: Json) -> OrreryEvent {
    let mut raw = js::to_value(event);
    for (name, value) in change.as_object().unwrap() {
        raw[name] = value.clone();
    }
    typed(raw)
}

fn serialize<'a>(events: impl IntoIterator<Item = &'a OrreryEvent>) -> String {
    events.into_iter().map(|event| js::stringify(event) + "\n").collect()
}

/// Change one bit of the first byte of `file`.
fn tamper(file: &str) {
    let mut bytes = std::fs::read(file).unwrap();
    bytes[0] ^= 1;
    write(file, bytes);
}

/// How often a listener is called.
fn heard(events: &dyn EventStore) -> (Rc<Cell<u32>>, Subscription) {
    let calls = Rc::new(Cell::new(0));
    let counted = calls.clone();
    let listener = Rc::new(move |_: &OrreryEvent| counted.set(counted.get() + 1));
    (calls, events.subscribe(listener, EventFilter::default()))
}

// ------------------------------------------------------------------------------- exact events

#[tokio::test(flavor = "local")]
async fn returns_the_authenticated_original_and_leaves_every_byte_and_listener_alone() {
    let f = fixture(true).await;
    assert!(!js::stringify(&f.created).contains(SECRET));
    let before = f.everything();
    let (calls, _subscription) = heard(&f.events);
    let expected = changed(
        &f.created,
        json!({ "payload": js::to_value(&creation("run", json!({})))["payload"] }),
    );
    assert_eq!(synchronize(&f.events, &f.created).await.unwrap(), expected);
    assert_eq!(synchronize(&f.events, &f.started).await.unwrap(), f.started);
    assert_eq!(calls.get(), 0);
    assert_eq!(f.everything(), before);
}

#[tokio::test(flavor = "local")]
async fn refuses_tampered_or_missing_private_material_before_synchronizing() {
    for what in ["payload", "inputs", "key", "missing payload"] {
        let f = fixture(true).await;
        let original = f.original(&f.created);
        match what {
            "payload" => tamper(&original),
            "inputs" => tamper(&format!("{}/run.inputs.json", f.private)),
            "key" => tamper(&format!("{}/.execution-key", f.private)),
            // The later event still authenticates.
            _ => std::fs::remove_file(&original).unwrap(),
        }
        let before = snapshot(&f.file);
        f.public.after_sync.replace(Some(Box::new(|| panic!("synchronized"))));
        assert_code(synchronize(&f.events, &f.created).await, ErrorCode::RunState);
        assert_eq!(snapshot(&f.file), before, "{what}");
    }
}

/// What `RunMemo` keeps of a run (#2683) is not given while a read of the run would be refused.
#[tokio::test(flavor = "local")]
async fn gives_no_kept_answer_for_a_run_whose_private_records_are_gone_or_damaged() {
    for what in ["inputs", "key", "payload"] {
        let f = fixture(true).await;
        let file = match what {
            "inputs" => format!("{}/run.inputs.json", f.private),
            "key" => format!("{}/.execution-key", f.private),
            _ => {
                let set = json!({ "runId": "run", "type": "vars.set", "payload": { "vars": { "echoed": SECRET } } });
                f.original(&f.events.append(typed(set)).await.unwrap())
            }
        };
        let (memo, reads) = (RunMemo::<usize>::default(), Cell::new(0));
        let read = async || {
            reads.set(reads.get() + 1);
            Ok(f.events.read("run").await?.len())
        };
        let length = memo.get(&f.events, "run", read).await.unwrap();
        f.public.pages.set(0);
        assert_eq!(memo.get(&f.events, "run", read).await.unwrap(), length);
        // The kept answer cost no look into the log.
        assert_eq!((reads.get(), f.public.pages.get()), (1, 0));
        let sealed = std::fs::read(&file).unwrap();
        tamper(&file);
        assert_code(memo.get(&f.events, "run", read).await, ErrorCode::RunState);
        std::fs::remove_file(&file).unwrap();
        assert_code(memo.get(&f.events, "run", read).await, ErrorCode::RunState);
        // Put back, it is the run it was.
        write(&file, sealed);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(memo.get(&f.events, "run", read).await.unwrap(), length, "{what}");
        assert_eq!(reads.get(), 1);
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_changed_public_evidence_and_a_removed_protected_reference() {
    let f = fixture(true).await;
    let marker = changed(&f.created, json!({ "at": "changed-public-marker" }));
    write(&f.file, serialize([&marker, &f.started]));
    assert_code(synchronize(&f.events, &f.created).await, ErrorCode::RunState);
    let mut unprotected = f.created.clone();
    unprotected.execution_payload_ref = None;
    write(&f.file, serialize([&unprotected, &f.started]));
    assert_code(synchronize(&f.events, &unprotected).await, ErrorCode::RunState);
}

#[tokio::test(flavor = "local")]
async fn authenticates_again_after_synchronizing() {
    for what in ["public", "private", "key"] {
        let f = fixture(true).await;
        // A different valid authenticated original still cannot replace the evidence it entered with.
        let reference = f.created.execution_payload_ref.clone().unwrap();
        let original = f.original(&f.created);
        let kept = std::fs::read(&original).unwrap();
        std::fs::remove_file(&original).unwrap();
        let other = creation("run", json!({ "directAdmissionId": "changed-during-sync" }));
        f.execution.put_payload(&reference, other).await.unwrap();
        let replaced = std::fs::read(&original).unwrap();
        write(&original, kept);
        assert!(synchronize(&f.events, &f.created).await.is_ok());

        let (file, key) = (f.file.clone(), format!("{}/.execution-key", f.private));
        let marker = changed(&f.created, json!({ "at": "changed-during-sync" }));
        let history = serialize([&marker, &f.started]);
        f.public.after_sync.replace(Some(Box::new(move || match what {
            "public" => write(&file, history),
            "private" => write(&original, replaced),
            _ => tamper(&key),
        })));
        assert_code(synchronize(&f.events, &f.created).await, ErrorCode::RunState);
        assert!(f.public.after_sync.borrow().is_none(), "{what}");
    }
}

#[tokio::test(flavor = "local")]
async fn does_not_return_authenticated_evidence_when_the_public_log_cannot_be_synchronized() {
    let f = fixture(true).await;
    let before = f.everything();
    let failure = fail_once("fsync", at(&f.file));
    assert_eq!(
        synchronize(&f.events, &f.created).await.unwrap_err().errno(),
        Some("EIO")
    );
    assert!(failure.happened());
    assert_eq!(f.everything(), before);
}

#[tokio::test(flavor = "local")]
async fn a_history_that_is_only_public_makes_no_private_state() {
    let f = fixture(false).await;
    assert_eq!(synchronize(&f.events, &f.created).await.unwrap(), f.created);
    let workflows = Rc::new(InMemoryWorkflowVersionStore::default());
    let events = ProtectedEventStore::new(f.public.clone(), f.execution.clone(), Some(workflows));
    let observation = observe(&events, "run", LIMITS.max_events).await.unwrap();
    assert_eq!(observation.events, [f.created, f.started]);
    observation.verify_unchanged().await.unwrap();
    assert_eq!(names_in(f.dir.path()), ["runs"]);
}

/// A store that can neither observe nor synchronize, and refuses to be read or written instead.
struct Unsupported;

#[async_trait(?Send)]
impl EventStore for Unsupported {
    async fn append(&self, _: OrreryEventInput) -> Result<OrreryEvent> {
        panic!("appended")
    }
    async fn read(&self, _: &str) -> Result<Vec<OrreryEvent>> {
        panic!("read")
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        panic!("listed")
    }
    fn subscribe(&self, _: EventListener, _: EventFilter) -> Subscription {
        panic!("subscribed")
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_unsupported_stores_rather_than_substituting_a_read_or_an_append() {
    let f = fixture(false).await;
    let events = ProtectedEventStore::new(Rc::new(Unsupported), f.execution.clone(), None);
    assert_code(synchronize(&events, &f.created).await, ErrorCode::NotSupported);
    assert_code(observe(&events, "run", 1).await, ErrorCode::RunState);
}

// ---------------------------------------------------------------------------- whole histories

#[tokio::test(flavor = "local")]
async fn authenticates_after_releasing_the_append_lock_and_returns_only_public_payloads() {
    let f = fixture(true).await;
    let before = f.everything();
    let (opened, locked) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let guard = faults::on({
        let (opened, locked) = (opened.clone(), locked.clone());
        let (private, lock) = (f.private.clone(), format!("{}.lock", f.file));
        move |call| {
            if call.syscall == "open" && call.path.starts_with(&private) && call.path.ends_with(".json") {
                opened.fetch_add(1, Ordering::SeqCst);
                locked.fetch_or(std::path::Path::new(&lock).exists(), Ordering::SeqCst);
            }
            None
        }
    });
    let observed = observe(&f.events, "run", LIMITS.max_events).await.unwrap();
    assert_eq!(observed.events, [f.created.clone(), f.started.clone()]);
    assert!(!serialize(&observed.events).contains(SECRET));
    assert!(opened.swap(0, Ordering::SeqCst) > 0);
    // Private material is not decrypted a second time.
    observed.verify_unchanged().await.unwrap();
    assert_eq!(opened.load(Ordering::SeqCst), 0);
    assert!(!locked.load(Ordering::SeqCst));
    drop(guard);
    assert_eq!(f.public.pages.get(), 0);
    assert_eq!(f.everything(), before);
}

#[tokio::test(flavor = "local")]
async fn an_observation_refuses_tampered_private_material_without_recovery() {
    for what in ["payload", "inputs", "key"] {
        let f = fixture(true).await;
        let target = match what {
            "payload" => f.original(&f.started),
            "inputs" => format!("{}/run.inputs.json", f.private),
            _ => format!("{}/.execution-key", f.private),
        };
        tamper(&target);
        let before = f.everything();
        assert_code(observe(&f.events, "run", LIMITS.max_events).await, ErrorCode::RunState);
        assert_eq!(f.everything(), before, "{what}");
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_known_sensitive_legacy_ancestors_with_strict_reads_and_no_migration() {
    let f = fixture(false).await;
    let workflows = Rc::new(InMemoryWorkflowVersionStore::default());
    let definition = parse_workflow(
        concat!(
            "id: secret\nname: Secret\ninputSchema:\n  fields:\n    token: { type: string, sensitive: true }\n",
            "start: end\nnodes: { end: { type: end } }\nedges: []"
        ),
        "workflow",
    )
    .unwrap();
    workflows.put(&definition).await.unwrap();
    let parent = json!({ "workflowId": definition.id, "workflowVersion": definition.version });
    f.public.append(creation("parent", parent)).await.unwrap();
    let mut payload = js::to_value(&f.created)["payload"].clone();
    payload["parentRunId"] = json!("parent");
    write(
        &f.file,
        serialize([&changed(&f.created, json!({ "payload": payload }))]),
    );
    let before = snapshot(&f.file);
    let (writes, _guard) = count("write", under(f.dir.path(), ".jsonl"));
    let events = ProtectedEventStore::new(f.public.clone(), f.execution.clone(), Some(workflows));
    let refused = assert_code(observe(&events, "run", LIMITS.max_events).await, ErrorCode::RunState);
    assert_eq!(
        refused.message(),
        "legacy sensitive execution requires explicit migration before reading or resuming"
    );
    assert_eq!(f.public.pages.get(), 0);
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(snapshot(&f.file), before);
    assert_eq!(names_in(f.dir.path()), ["runs"]);
}

#[tokio::test(flavor = "local")]
async fn shares_the_event_budget_across_legacy_ancestors_and_caps_their_depth() {
    let dir = TempDir::new();
    let public = Rc::new(InMemoryEventStore::default());
    let events = ProtectedEventStore::new(
        public.clone(),
        Rc::new(FileExecutionStore::new(dir.path())),
        Some(Rc::new(InMemoryWorkflowVersionStore::default())),
    );
    for index in 0..35 {
        let over = match index {
            34 => json!({}),
            _ => json!({ "parentRunId": format!("ancestor-{}", index + 1) }),
        };
        public
            .append(creation(&format!("ancestor-{index}"), over))
            .await
            .unwrap();
    }
    let too_much = |observed: Result<EventObservation>| {
        let refused = assert_code(observed, ErrorCode::RunState);
        assert_eq!(refused.message(), "Event observation ancestry exceeds its read limit");
    };
    assert_eq!(observe(&events, "ancestor-34", 1).await.unwrap().events.len(), 1);
    let observation = observe(&events, "ancestor-33", 2).await.unwrap();
    assert_eq!(observation.events.len(), 1);
    observation.verify_unchanged().await.unwrap();
    too_much(observe(&events, "ancestor-33", 1).await);
    assert_eq!(
        observe(&events, "ancestor-2", LIMITS.max_events)
            .await
            .unwrap()
            .events
            .len(),
        1
    );
    too_much(observe(&events, "ancestor-1", LIMITS.max_events).await);
    public.append(run_started("ancestor-34")).await.unwrap();
    assert_code(observation.verify_unchanged().await, ErrorCode::RunState);
}
