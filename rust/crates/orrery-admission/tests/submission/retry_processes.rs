//! A keyed submission across processes: two that race, and one that is killed right after each durable
//! write, before it knows of it. From packages/engine/test/admission-retry-multiprocess.test.ts, the parts
//! about Requests. The other process is this test program itself, running [`worker`].

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Json, Result, Work, json};
use orrery_js::json::{self, from_value, to_value};
use orrery_model::OrreryEventPayload;
use orrery_model::admission_retry::{
    FreshValidation, RetryClaim, RetryClaimStore, RetryPhase, RetryRecord, RetryResult, RetryScope,
};
use orrery_model::submission::SubmissionResult;
use orrery_model::{OrreryEventInput, OrreryEventType};
use orrery_plan::{AdmissionState, AdmissionStore as _, FileAdmissionStore};
use orrery_store::admission_retry_store::FileRetryClaimStore;
use orrery_store::*;
use orrery_testkit::local;
use pretty_assertions::{assert_eq, assert_ne};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::faults::When;
use crate::fixture::*;
use crate::retry_fixture::*;

/// How long a lock held by another process is waited for. Generous, because the catalog mutex is held
/// through a synced publication and a loaded machine must not turn a healthy claim into a timeout.
const LOCK_MS: i64 = 5_000;
/// Only bounds a broken barrier; it never orders the tested race.
const DEADLINE: Duration = Duration::from_secs(30);
const ORDERS: &str = "ORRERY_TEST_RETRY_WORKER";
/// Starts a line that is a message and not the test program's own output.
const MARK: &str = "@@";

#[derive(Serialize, Deserialize)]
struct Orders {
    dir: String,
    /// The write after which the worker waits, by name.
    stop_at: Option<String>,
    /// Two workers claim one key: the one that comes second waits until the first holds the operation.
    race: bool,
    /// How long that second one then waits for the operation's lock, in place of `LOCK_MS`.
    contender_lock_ms: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct Message {
    r#type: String,
    data: Json,
}

fn read<T: DeserializeOwned>(text: &str) -> T {
    from_value(json::parse(text).unwrap()).unwrap()
}

// The worker's side.

/// Where a worker tells what it did, and waits to be released. It stands still while it waits: nothing of
/// it runs on, as nothing of a killed process does.
struct Gates {
    stop_at: Option<String>,
    released: RefCell<Receiver<String>>,
}

impl Gates {
    fn new(stop_at: Option<String>) -> Rc<Self> {
        let (release, released) = channel();
        std::thread::spawn(move || {
            for gate in std::io::stdin().lines() {
                let Ok(gate) = gate else { break };
                let _ = release.send(gate);
            }
            // Whoever started this is gone.
            std::process::exit(0);
        });
        Rc::new(Gates {
            stop_at,
            released: RefCell::new(released),
        })
    }

    fn send(&self, r#type: &str, data: Json) {
        let message = Message {
            r#type: r#type.to_owned(),
            data,
        };
        println!("\n{MARK}{}", to_value(&message));
        std::io::stdout().flush().unwrap();
    }

    fn gate(&self, name: &str, data: Json) {
        self.send(name, data);
        let released = self.released.borrow();
        while released.recv().unwrap() != name {}
    }

    /// A durable call was completed.
    fn boundary(&self, name: &str) {
        if self.stop_at.as_deref() == Some(name) {
            self.gate("boundary", name.into());
        }
    }
}

/// Private execution material whose writes are boundaries.
struct Stepping {
    own: Rc<dyn ExecutionStore>,
    gates: Rc<Gates>,
}

#[async_trait(?Send)]
impl ExecutionStore for Stepping {
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.own.get_generation(id).await
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.own.put_generation(id, snapshot).await?;
        if id.starts_with("admission-execution-policy:") {
            self.gates.boundary("policy");
        }
        if id.starts_with("fixture-owner:") {
            self.gates.boundary("owner");
        }
        Ok(())
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.own.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        let of_run = inputs.run_id.starts_with("run_");
        self.own.put_inputs(inputs).await?;
        self.gates.boundary(if of_run { "inputs" } else { "material" });
        Ok(())
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.own.add_sensitivity(run_id, sensitivity).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.own.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.own.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.own.put_payload(r#ref, input).await
    }
}

/// The claims of a worker.
struct Contended {
    own: FileRetryClaimStore,
    /// The same claims, for a worker that lost the race and waits only for so long.
    brief: Option<FileRetryClaimStore>,
    race: bool,
    lost: Cell<bool>,
    gates: Rc<Gates>,
}

#[async_trait(?Send)]
impl RetryClaimStore for Contended {
    async fn claim(
        &self,
        scope: &RetryScope,
        key: Option<&str>,
        command: Json,
        canonical: &str,
        validate_fresh: Option<FreshValidation<'_>>,
    ) -> Result<RetryClaim> {
        self.gates.gate("claim", Json::Null);
        let claim = self.own.claim(scope, key, command, canonical, validate_fresh).await?;
        let (fresh, id) = (claim.fresh, &claim.record.operation_id);
        self.gates.send("claimed", json!({ "fresh": fresh, "operationId": id }));
        self.gates.boundary("claimed");
        // Both callers entered `claim` on an empty ledger. Delay the one that does not own the claim until
        // the owner holds the operation's mutex, then prove bounded live contention.
        if self.race && !fresh {
            self.gates.gate("contender", Json::Null);
            self.lost.set(true);
        }
        Ok(claim)
    }
    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        self.own.read(operation_id).await
    }
    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        // Its catalog mutex is behind it. From here it waits only on the owner's operation lock, which a
        // test that wants the bounded refusal holds until that refusal arrives.
        let brief = self.brief.as_ref().filter(|_| self.lost.get());
        let locked = brief.unwrap_or(&self.own).lock(operation_id, action);
        // In this order: the call is under way when the message goes out.
        let said = async { self.gates.send("locking", Json::Null) };
        tokio::join!(biased; locked, said).0
    }
    async fn write(&self, record: &RetryRecord) -> Result<()> {
        self.own.write(record).await?;
        let accepted = record.phase == RetryPhase::Accepted;
        self.gates.boundary(if accepted { "receipt" } else { "bound" });
        Ok(())
    }
    async fn batch(&self) -> Result<Vec<String>> {
        self.own.batch().await
    }
}

/// Not a test of its own: the other process of the tests below, which start it with its orders.
#[test]
fn worker() {
    let Ok(orders) = std::env::var(ORDERS) else { return };
    let Orders {
        dir,
        stop_at,
        race,
        contender_lock_ms,
    } = read(&orders);
    let gates = Gates::new(stop_at);
    local(async move {
        let stores = |clock| {
            let mut stores = file_stores(&dir, Some(clock), None).unwrap();
            stores.execution = Rc::new(Stepping {
                own: stores.execution,
                gates: gates.clone(),
            });
            stores
        };
        let options = Options {
            strict_inputs: true,
            ..Options::default()
        };
        let f = Fixture::over(stores, Rc::new(FileAdmissionStore::new(&dir)), options).await;
        let at = gates.clone();
        f.requests.fail_put(move |request, when| {
            if when == When::After {
                let linked = request.program_run_id.is_some();
                at.boundary(if linked { "linked" } else { "request-document" });
            }
            false
        });
        let at = gates.clone();
        f.admissions.documents.fail_put(move |record, when| {
            if when == When::After && record.state == AdmissionState::Accepted {
                at.boundary("admission-accepted");
            }
            false
        });
        let at = gates.clone();
        let launches = Capturing::over(f.launches.generations.clone(), move || at.boundary("created"));
        let claims = |lock_ms| file_claims(&dir, f.stores.execution.clone(), lock_ms);
        let store = Contended {
            own: claims(LOCK_MS),
            brief: contender_lock_ms.map(claims),
            race,
            lost: Cell::new(false),
            gates: gates.clone(),
        };
        let own = Keyed::new(&f, launches.clone(), Rc::new(store), false);
        let ready = json!({
            "operations": own.store.batch().await.unwrap(),
            "runs": f.engine.list_runs().await,
            "starts": launches.started.get(),
        });
        gates.gate("ready", ready);
        let result = own.submit(json!({})).await.unwrap();
        gates.boundary("response");
        let result = json!({ "result": to_value(&result), "starts": launches.started.get() });
        gates.send("result", result);
    });
}

// The tests' side.

struct Worker {
    child: Child,
    release: ChildStdin,
    messages: Receiver<Message>,
    /// What came in while another message was waited for.
    kept: Vec<Message>,
}

/// What a submission answered, and how many runs its process started.
#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Answer {
    result: RetryResult<SubmissionResult>,
    starts: usize,
}

impl Worker {
    fn start(orders: &Orders) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "retry_processes::worker", "--nocapture", "--test-threads=1"])
            .env(ORDERS, to_value(orders).to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (said, messages) = channel();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        std::thread::spawn(move || {
            for line in lines.map_while(std::result::Result::ok) {
                if let Some(message) = line.strip_prefix(MARK) {
                    let _ = said.send(read::<Message>(message));
                }
            }
        });
        Worker {
            release: child.stdin.take().unwrap(),
            child,
            messages,
            kept: vec![],
        }
    }

    #[track_caller]
    fn wait(&mut self, r#type: &str) -> Json {
        if let Some(at) = self.kept.iter().position(|message| message.r#type == r#type) {
            return self.kept.remove(at).data;
        }
        loop {
            match self.messages.recv_timeout(DEADLINE) {
                Ok(message) if message.r#type == r#type => return message.data,
                Ok(message) => self.kept.push(message),
                Err(RecvTimeoutError::Timeout) => panic!("timed out waiting for {type}"),
                Err(RecvTimeoutError::Disconnected) => panic!("the worker ended before {type}"),
            }
        }
    }

    fn release(&mut self, gate: &str) {
        writeln!(self.release, "{gate}").unwrap();
    }

    /// Through its first two gates, into the claim.
    fn begin(&mut self) {
        for gate in ["ready", "claim"] {
            self.wait(gate);
            self.release(gate);
        }
    }

    /// Its answer, once it has ended as it should.
    #[track_caller]
    fn finish(&mut self) -> Answer {
        let answer = self.wait("result");
        assert!(self.child.wait().unwrap().success());
        from_value(answer).unwrap()
    }

    /// No destructor of the process runs, so it keeps every lock that it held.
    fn kill(&mut self) -> ExitStatus {
        self.child.kill().unwrap();
        self.child.wait().unwrap()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Store {
    folder: Folder,
    stores: Stores,
    ledger: FileRetryClaimStore,
    admissions: FileAdmissionStore,
}

impl Store {
    fn new() -> Self {
        let folder = Folder::new();
        let stores = file_stores(folder.path(), None, None).unwrap();
        Store {
            ledger: file_claims(folder.path(), stores.execution.clone(), LOCK_MS),
            admissions: FileAdmissionStore::new(folder.path()),
            stores,
            folder,
        }
    }

    fn orders(&self, stop_at: Option<&str>) -> Orders {
        Orders {
            dir: self.folder.path().to_owned(),
            stop_at: stop_at.map(str::to_owned),
            race: false,
            contender_lock_ms: None,
        }
    }

    /// The same submission from a new process.
    fn retry(&self) -> Answer {
        let mut worker = Worker::start(&self.orders(None));
        worker.begin();
        worker.finish()
    }

    async fn assert_durable(&self, result: &RetryResult<SubmissionResult>, runs: usize) {
        assert_eq!(self.ledger.batch().await.unwrap(), [result.operation_id()]);
        let ids = self.stores.events.list_runs().await.unwrap();
        assert_eq!(ids.len(), runs);
        for id in &ids {
            // Admission never drives execution. One and only one authenticated creation event.
            let events = self.stores.events.read(id).await.unwrap();
            let types: Vec<_> = events.iter().map(|event| event.payload.event_type()).collect();
            assert_eq!(types, [OrreryEventType::RunCreated]);
            let sync = self.stores.events.event_sync().unwrap();
            let original = sync.synchronize_event(&events[0]).await.unwrap();
            let OrreryEventPayload::RunCreated(created) = original.payload else {
                unreachable!()
            };
            assert_eq!(created.actor.unwrap().principal_id, "owner");
        }
        let requests = self.stores.requests.list().await.unwrap();
        assert!(requests.len() <= 1);
        let Some(SubmissionResult::Accepted { .. }) = result.result() else {
            return;
        };
        let (admission_id, request_id, run_id) = receipt(result);
        assert_eq!(ids, std::slice::from_ref(&run_id));
        let owner = format!("fixture-owner:{run_id}");
        let owner = self.stores.execution.get_generation(&owner).await.unwrap();
        assert_eq!(owner, Some(json!({ "principalId": "owner" })));
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].id, request_id);
        assert_eq!(requests[0].program_run_id.as_ref(), Some(&run_id));
        let admissions = self.admissions.records().list().await.unwrap();
        let [admission] = &admissions[..] else {
            panic!("one admission: {admissions:?}");
        };
        assert_eq!(admission.id, admission_id);
        assert_eq!(admission.request_id, request_id);
        assert_eq!(admission.run_id, Some(run_id));
        assert_eq!(admission.state, AdmissionState::Accepted);
    }
}

/// Two processes claim one key. The second gives up while the first is held, or waits for it.
fn race(second_gives_up: bool) {
    let store = Store::new();
    let orders = Orders {
        race: true,
        // The owner is held until the contender's own bounded wait runs out, so that wait is nearly all of
        // this test's time.
        contender_lock_ms: second_gives_up.then_some(250),
        ..store.orders(Some("bound"))
    };
    let mut pair = [Worker::start(&orders), Worker::start(&orders)];
    let ids: HashSet<u32> = pair.iter().map(|worker| worker.child.id()).collect();
    assert_eq!(ids.len(), 2);
    for worker in &mut pair {
        assert_eq!(
            worker.wait("ready"),
            json!({ "operations": [], "runs": [], "starts": 0 })
        );
    }
    pair.iter_mut().for_each(|worker| worker.release("ready"));
    for worker in &mut pair {
        worker.wait("claim");
    }
    // Both services reached the claim before either can publish a key.
    local(async { assert_eq!(store.ledger.batch().await.unwrap(), Vec::<String>::new()) });
    pair.iter_mut().for_each(|worker| worker.release("claim"));
    let claims = pair.each_mut().map(|worker| worker.wait("claimed"));
    assert_ne!(claims[0]["fresh"], claims[1]["fresh"]);
    assert_eq!(claims[0]["operationId"], claims[1]["operationId"]);
    if claims[1]["fresh"] == true {
        pair.reverse();
    }
    let [mut owner, mut contender] = pair;
    assert_eq!(owner.wait("boundary"), "bound");
    contender.wait("contender");
    contender.release("contender");
    // The contender's lock call is in flight before the owner can finish.
    contender.wait("locking");
    let waiting = if second_gives_up {
        let waiting = contender.finish();
        let operation_id = claims[0]["operationId"].as_str().unwrap();
        assert_eq!(waiting.result, RetryResult::in_progress(operation_id));
        assert_eq!(waiting.starts, 0);
        owner.release("boundary");
        None
    } else {
        owner.release("boundary");
        Some(contender.finish())
    };
    let first = owner.finish();
    receipt(&first.result);
    assert_eq!(first.starts, 1);
    assert_ne!(first.result, replayed(&first.result));
    let again = Answer {
        result: replayed(&first.result),
        starts: 0,
    };
    if let Some(waiting) = waiting {
        assert_eq!(waiting, again);
    }
    assert_eq!(store.retry(), again);
    local(store.assert_durable(&again.result, 1));
}

#[test]
fn two_processes_race_for_a_key_and_the_second_waits_for_the_same_admission() {
    race(false);
}

#[test]
fn two_processes_race_for_a_key_and_the_second_gives_up_in_bounded_time() {
    race(true);
}

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    InProgress,
    Uncertain,
    Accepted,
}

/// A process that is killed right after `boundary`: a new one gives `outcome` and starts `starts` runs, so
/// that there are `runs`.
fn killed_at(boundary: &str, outcome: Outcome, runs: usize, starts: usize) {
    let store = Store::new();
    let mut original = Worker::start(&store.orders(Some(boundary)));
    original.begin();
    let claim = original.wait("claimed");
    assert_eq!(claim["fresh"], true);
    let operation_id = claim["operationId"].as_str().unwrap();
    assert_eq!(original.wait("boundary"), boundary);
    assert!(original.kept.iter().all(|message| message.r#type != "result"));
    let (before, reserved_run_id) = local(async {
        let before = store.ledger.read(operation_id).await.unwrap().unwrap();
        let bound = before.binding.as_ref();
        let reserved = match bound.and_then(|bound| bound["admissionId"].as_str()) {
            Some(id) => store.stores.execution.get_inputs(id).await.unwrap(),
            None => None,
        };
        let reserved = reserved.map(|sealed| sealed.vars["admission"]["reservedRunId"].clone());
        (before, reserved)
    });
    assert!(!original.kill().success());

    let recovered = store.retry();
    assert_eq!(recovered.starts, starts);
    assert_eq!(recovered.result.operation_id(), operation_id);
    let after = local(store.ledger.read(operation_id)).unwrap().unwrap();
    if outcome == Outcome::InProgress {
        assert_eq!(recovered.result, RetryResult::in_progress(operation_id));
        assert_eq!(after, before);
    } else {
        assert_eq!(recovered.result, replayed(&recovered.result));
        let shown = to_value(&recovered.result)["result"].clone();
        let binding = before.binding.as_ref().expect("a bound claim");
        assert_eq!(shown["admissionId"], binding["admissionId"]);
        assert_eq!(shown["requestId"], binding["requestId"]);
        if outcome == Outcome::Accepted {
            assert_eq!(shown["state"], "accepted");
            assert_eq!(
                Some(&shown["runId"]),
                reserved_run_id.as_ref(),
                "the run that was reserved"
            );
        } else {
            assert_eq!(shown["state"], "recoverable-failure");
            assert_eq!(shown["failure"]["code"], "RUN_STATE");
            assert_eq!(shown["failure"]["recovery"], "reconcile");
        }
        assert_eq!(after.binding, before.binding);
        if ["receipt", "response"].contains(&boundary) {
            assert_eq!(before.phase, RetryPhase::Accepted);
            assert_eq!(before.result, Some(shown));
        }
    }
    // A further process must replay the same accepted OR explicitly uncertain result.
    let again = store.retry();
    assert_eq!(again.starts, 0);
    assert_eq!(again.result, recovered.result);
    local(store.assert_durable(&again.result, runs));
}

// Private inputs without a root, or a Request's root without policy, is deliberately uncertain.

#[test]
fn a_process_killed_before_anything_was_bound_leaves_its_key_in_progress() {
    killed_at("claimed", Outcome::InProgress, 0, 0);
}

#[test]
fn a_process_killed_before_the_run_was_sealed_and_known_leaves_an_uncertain_admission() {
    killed_at("bound", Outcome::Uncertain, 0, 0);
    killed_at("inputs", Outcome::Uncertain, 0, 0);
    killed_at("created", Outcome::Uncertain, 1, 0);
}

#[test]
fn a_process_killed_before_it_started_its_run_has_it_started_once_by_the_next() {
    killed_at("material", Outcome::Accepted, 1, 1);
    killed_at("request-document", Outcome::Accepted, 1, 1);
}

#[test]
fn a_process_killed_after_its_run_was_admitted_has_that_run_accepted_by_the_next() {
    for boundary in ["policy", "owner", "linked", "admission-accepted"] {
        killed_at(boundary, Outcome::Accepted, 1, 0);
    }
}

#[test]
fn a_process_killed_after_its_receipt_has_that_receipt_given_by_the_next() {
    for boundary in ["receipt", "response"] {
        killed_at(boundary, Outcome::Accepted, 1, 0);
    }
}
