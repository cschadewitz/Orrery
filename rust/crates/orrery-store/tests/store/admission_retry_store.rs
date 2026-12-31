//! The retry journal: which key was claimed for what, and how far that got. Compacting and measuring a
//! journal (#399) stay commands in TypeScript; here a compaction is started as they start one, and the
//! next holder of the catalog finishes it. `admission_retry_vectors` reads journals of TypeScript's.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{CompactedRetryClaim, ErrorCode, Json, OrreryError, Promise, Resolver, Result, json};
use orrery_js::json as js;
use orrery_model::OrreryEventInput;
use orrery_model::admission_retry::{
    AdmissionRetryFaults, FreshValidation, RetryClaim, RetryClaimFinder as _, RetryClaimStore, RetryLimits,
    RetryOperationKind, RetryPhase, RetryRecord, RetryScope, RetryTombstones as _,
};
use orrery_store::{
    DEFAULT_RETRY_LIMITS, ExecutionInputs, ExecutionPayloadReference, ExecutionSensitivity, ExecutionStore,
    FileExecutionStore, FileRetryClaimStore, RetryClaimStoreOptions, RetryClosedWork, RetrySnapshots,
};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs;
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, names_in, read, typed, write};

type Answers = Box<dyn FnMut(&str) -> Option<Option<Json>>>;

/// Protected records on files, with what was written to them. `answers` can answer a read itself.
pub struct Watched {
    own: FileExecutionStore,
    puts: RefCell<Vec<String>>,
    answers: RefCell<Option<Answers>>,
}

impl Watched {
    pub fn new(dir: &str) -> Rc<Self> {
        Rc::new(Watched {
            own: FileExecutionStore::new(dir),
            puts: RefCell::default(),
            answers: RefCell::default(),
        })
    }

    /// The generations written since the last call.
    pub fn puts(&self) -> Vec<String> {
        self.puts.take()
    }
}

#[async_trait(?Send)]
impl ExecutionStore for Watched {
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        self.own.retry_snapshots()
    }

    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        let answer = self.answers.borrow_mut().as_mut().and_then(|answers| answers(id));
        match answer {
            Some(answer) => Ok(answer),
            None => self.own.get_generation(id).await,
        }
    }

    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.puts.borrow_mut().push(id.to_owned());
        self.own.put_generation(id, snapshot).await
    }

    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.own.get_inputs(run_id).await
    }

    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.own.put_inputs(inputs).await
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

struct Fixture {
    dir: TempDir,
    execution: Rc<Watched>,
    limits: RetryLimits,
    store: FileRetryClaimStore,
}

fn fixture_with(limits: RetryLimits) -> Fixture {
    let dir = TempDir::new();
    let execution = Watched::new(dir.path());
    let store = opened(&dir, &execution, limits, 2_000);
    Fixture {
        dir,
        execution,
        limits,
        store,
    }
}

fn fixture() -> Fixture {
    fixture_with(DEFAULT_RETRY_LIMITS)
}

fn per_principal(max_claims_per_principal: i64) -> RetryLimits {
    RetryLimits {
        max_claims_per_principal,
        ..DEFAULT_RETRY_LIMITS
    }
}

fn opened(dir: &TempDir, execution: &Rc<Watched>, limits: RetryLimits, lock_timeout_ms: i64) -> FileRetryClaimStore {
    FileRetryClaimStore::new(RetryClaimStoreOptions {
        store_dir: dir.path().to_owned(),
        execution: execution.clone(),
        faults: Rc::new(AdmissionRetryFaults),
        limits: Some(limits),
        lock_timeout_ms: Some(lock_timeout_ms),
    })
    .unwrap()
}

impl Fixture {
    /// Another store over the same files.
    fn another(&self, lock_timeout_ms: i64) -> FileRetryClaimStore {
        opened(&self.dir, &self.execution, self.limits, lock_timeout_ms)
    }

    fn journal(&self) -> String {
        self.dir.join("admission-retries")
    }

    fn file(&self, name: &str) -> String {
        format!("{}/{name}", self.journal())
    }

    fn pointer(&self, record: &RetryRecord) -> String {
        self.file(&format!("{}.json", record.operation_id))
    }

    fn catalog(&self) -> Json {
        js::parse(&read(&self.file("catalog.json"))).unwrap()
    }

    /// Leave a compaction of what `pointer` names to the next holder of the catalog.
    fn start_compaction(&self, pointer: Json) {
        let mut catalog = self.catalog();
        catalog["compacting"] = pointer;
        write(&self.file("catalog.json"), js::stringify(&catalog));
    }

    async fn compact(&self, record: &RetryRecord) {
        self.start_compaction(js::parse(&read(&self.pointer(record))).unwrap());
        self.store.batch().await.unwrap();
    }

    /// Every sealed snapshot of one claim: its phase and its ref.
    async fn snapshots(&self, operation_id: &str) -> Vec<(RetryPhase, String)> {
        let mut own = Vec::new();
        for name in names_in(&self.dir.join("private-execution")) {
            let Some(id) = name.strip_suffix(".generation.json") else {
                continue;
            };
            let Some(r#ref) = id.strip_prefix("admission-retry-").filter(|rest| rest.len() == 36) else {
                continue;
            };
            let record: RetryRecord = typed(self.execution.own.get_generation(id).await.unwrap().unwrap());
            if record.operation_id == operation_id {
                own.push((record.phase, r#ref.to_owned()));
            }
        }
        own
    }

    async fn snapshot(&self, record: &RetryRecord, phase: RetryPhase) -> String {
        let snapshots = self.snapshots(&record.operation_id).await;
        snapshots.into_iter().find(|(own, _)| *own == phase).unwrap().1
    }
}

fn scope_of(principal: &str, kind: RetryOperationKind) -> RetryScope {
    RetryScope {
        workspace_id: "workspace".into(),
        principal_id: principal.into(),
        kind,
    }
}

fn admits() -> RetryScope {
    scope_of("alice", RetryOperationKind::RunAdmit)
}

fn revises() -> RetryScope {
    scope_of("alice", RetryOperationKind::RevisionSubmit)
}

fn command(i: usize) -> Json {
    json!({ "workflowId": "review-and-fix", "requestId": format!("req_{i}"), "vars": { "issue": format!("#{i}") } })
}

/// `store.claim(scope, key, command, canonical)`
async fn claims(
    store: &FileRetryClaimStore,
    scope: &RetryScope,
    key: Option<&str>,
    command: Json,
    canonical: &str,
) -> Result<RetryClaim> {
    store.claim(scope, key, command, canonical, None).await
}

async fn replays(store: &FileRetryClaimStore, i: usize, command: Json) -> Result<RetryClaim> {
    let canonical = js::stringify(&command);
    claims(store, &admits(), Some(&format!("key-{i}")), command, &canonical).await
}

/// Write `record` under its operation's lock, as the engine does.
async fn writes(store: &FileRetryClaimStore, record: &RetryRecord) -> Result<()> {
    let write = Box::new(|| -> orrery_base::LocalBoxFuture<'_, _> { Box::pin(store.write(record)) });
    store.lock(&record.operation_id, write).await
}

async fn admit_as(
    store: &FileRetryClaimStore,
    i: usize,
    phase: RetryPhase,
    result: Json,
    kind: RetryOperationKind,
) -> Result<RetryRecord> {
    let value = command(i);
    let canonical = js::stringify(&value);
    let key = format!("key-{i}");
    let mut record = claims(store, &scope_of("alice", kind), Some(&key), value, &canonical)
        .await?
        .record;
    if phase != RetryPhase::Claimed {
        record.phase = RetryPhase::Bound;
        record.binding = Some(typed(json!({ "admissionId": format!("adm_{i}") })));
        writes(store, &record).await?;
    }
    if phase == RetryPhase::Accepted {
        record.phase = phase;
        record.result = Some(result);
        writes(store, &record).await?;
    }
    Ok(record)
}

fn accepted(i: usize) -> Json {
    json!({ "state": "accepted", "admissionId": format!("adm_{i}"), "runId": format!("run_{i}") })
}

/// Drive one keyed claim through claimed, bound and accepted.
async fn admit(store: &FileRetryClaimStore, i: usize) -> Result<RetryRecord> {
    admit_as(
        store,
        i,
        RetryPhase::Accepted,
        accepted(i),
        RetryOperationKind::RunAdmit,
    )
    .await
}

#[track_caller]
fn compacted<T>(result: Result<T>) -> CompactedRetryClaim {
    let error = result.map(|_| ()).unwrap_err();
    error
        .downcast_ref::<CompactedRetryClaim>()
        .expect("a compacted claim")
        .clone()
}

// ------------------------------------------------- fresh claims, recovery and closed observation

#[test]
fn quotas_are_positive_integers() {
    let dir = TempDir::new();
    for limits in [per_principal(0), per_principal(-1), per_principal(1 << 53)] {
        let opened = FileRetryClaimStore::new(RetryClaimStoreOptions {
            store_dir: dir.path().to_owned(),
            execution: Watched::new(dir.path()),
            faults: Rc::new(AdmissionRetryFaults),
            limits: Some(limits),
            lock_timeout_ms: None,
        });
        assert_code(opened.map(|_| ()), ErrorCode::ConfigInvalid);
    }
}

#[tokio::test(flavor = "local")]
async fn finds_a_claimed_key_without_ever_claiming_one() {
    let own = fixture();
    let scope = revises();
    // No claim yet: nothing is found, and nothing (not even the lookup salt) is created.
    assert_eq!(own.store.find(&scope, "same-key").await.unwrap(), None);
    assert!(names_in(own.dir.path()).is_empty());
    let claim = claims(&own.store, &scope, Some("same-key"), json!({}), "same").await;
    let record = claim.unwrap().record;
    for reader in [own.store.clone(), own.another(2_000)] {
        assert_eq!(reader.find(&scope, "same-key").await.unwrap().as_ref(), Some(&record));
    }
    assert_eq!(own.store.find(&scope, "other-key").await.unwrap(), None);
    let bob = scope_of("bob", scope.kind);
    assert_eq!(own.store.find(&bob, "same-key").await.unwrap(), None);
}

#[tokio::test(flavor = "local")]
async fn empty_recovery_batches_do_not_publish_an_unchanged_cursor() {
    for stored in [None, Some("0\n")] {
        let own = fixture();
        std::fs::create_dir(own.journal()).unwrap();
        if let Some(stored) = stored {
            write(&own.file("cursor.json"), stored);
        }
        for _ in 0..2 {
            assert!(own.store.batch().await.unwrap().is_empty());
            let names = names_in(&own.journal());
            match stored {
                None => assert!(names.is_empty()),
                Some(stored) => {
                    assert_eq!(names, ["cursor.json"]);
                    assert_eq!(read(&own.file("cursor.json")), stored);
                }
            }
        }
    }
}

#[tokio::test(flavor = "local")]
async fn repeated_full_page_recovery_preserves_the_settled_cursor_without_rewriting_it() {
    let own = fixture();
    let claim = claims(&own.store, &revises(), Some("same-key"), json!({}), "same").await;
    let id = claim.unwrap().record.operation_id;
    let cursor = own.file("cursor.json");
    assert_eq!(own.store.batch().await.unwrap(), std::slice::from_ref(&id));
    assert_eq!(read(&cursor), "1");
    // Equivalent noncanonical JSON makes any redundant publication observable without timing assumptions.
    write(&cursor, "1\n");
    for reader in [own.store.clone(), own.another(2_000)] {
        assert_eq!(reader.batch().await.unwrap(), std::slice::from_ref(&id));
        assert_eq!(read(&cursor), "1\n");
    }
}

#[tokio::test(flavor = "local")]
async fn closed_observation_neither_creates_a_journal_nor_advances_an_empty_existing_cursor() {
    let own = fixture();
    assert_eq!(own.store.closed_work_state().await, RetryClosedWork::Empty);
    assert!(names_in(own.dir.path()).is_empty());
    std::fs::create_dir(own.journal()).unwrap();
    write(&own.file("cursor.json"), "0");
    assert_eq!(own.store.closed_work_state().await, RetryClosedWork::Empty);
    assert_eq!(read(&own.file("cursor.json")), "0");
    assert_eq!(names_in(&own.journal()), ["cursor.json"]);
}

#[tokio::test(flavor = "local")]
async fn closed_observation_retains_what_it_finds_without_repairing_it() {
    let empty = json!({ "total": 0, "workspaces": {}, "principals": {} });
    let mut retained = empty.clone();
    retained["total"] = json!(1);
    let mut pending = empty.clone();
    pending["pending"] = json!({
        "operationId": "retry_00000000-0000-4000-8000-000000000001",
        "ref": "00000000-0000-4000-8000-000000000002",
        "ordinal": 1,
    });
    let mut counter = empty.clone();
    counter["workspaces"] = json!({ "workspace": 1 });
    let cases = [
        ("catalog.json", js::stringify(&retained), RetryClosedWork::Parked),
        ("catalog.json", js::stringify(&pending), RetryClosedWork::Parked),
        (
            "entry-1.json",
            js::stringify(&empty),
            RetryClosedWork::UnsupportedGeneration,
        ),
        ("catalog.json", "{".into(), RetryClosedWork::UnsupportedGeneration),
        (
            "catalog.json",
            js::stringify(&counter),
            RetryClosedWork::UnsupportedGeneration,
        ),
        ("cursor.json", "1".into(), RetryClosedWork::UnsupportedGeneration),
    ];
    for (name, body, state) in cases {
        let own = fixture();
        std::fs::create_dir(own.journal()).unwrap();
        write(&own.file(name), &body);
        assert_eq!(own.store.closed_work_state().await, state, "{name}: {body}");
        assert_eq!(read(&own.file(name)), body);
        assert_eq!(names_in(&own.journal()), [name]);
    }
}

#[tokio::test(flavor = "local")]
async fn a_rejection_publishes_no_claim_and_releases_the_mutex() {
    for key in [None, Some("same-key")] {
        let own = fixture_with(per_principal(1));
        let scope = revises();
        let refusal = OrreryError::new(ErrorCode::WorkflowInputInvalid, "Invalid fresh input");
        let calls = Cell::new(0);
        let validate: FreshValidation<'_> = Box::new(|| {
            calls.set(calls.get() + 1);
            Box::pin(async { Err(refusal.clone()) })
        });
        let command = json!({ "value": "invalid" });
        let refused = own.store.claim(&scope, key, command, "invalid", Some(validate)).await;
        let error = assert_code(refused, ErrorCode::WorkflowInputInvalid);
        assert_eq!(error.message(), "Invalid fresh input");
        assert_eq!(calls.get(), 1);
        // Initial salt creation is metadata only; no protected claim or keyed lookup is written.
        assert_eq!(own.execution.puts(), ["admission-retry-lookup"]);
        assert!(names_in(&own.journal()).is_empty());
        assert!(own.store.batch().await.unwrap().is_empty());

        let command = json!({ "value": "corrected" });
        let validate: FreshValidation<'_> = Box::new(|| Box::pin(async { Ok(()) }));
        let corrected = own
            .store
            .claim(&scope, key, command.clone(), "corrected", Some(validate));
        let corrected = corrected.await.unwrap();
        assert!(corrected.fresh);
        assert_eq!(
            (&corrected.record.command, corrected.record.phase),
            (&command, RetryPhase::Claimed)
        );
        assert_eq!(own.store.batch().await.unwrap(), [corrected.record.operation_id]);
        let another = claims(&own.store, &scope, Some("another-key"), json!({}), "different").await;
        assert_code(another, ErrorCode::RetryLimit);
    }
}

#[tokio::test(flavor = "local")]
async fn returns_existing_material_without_fresh_validation_even_for_changed_intent() {
    for phase in [RetryPhase::Claimed, RetryPhase::Bound, RetryPhase::Accepted] {
        let own = fixture_with(per_principal(1));
        let original = json!({ "value": "original" });
        let first = claims(&own.store, &revises(), Some("same-key"), original.clone(), "original").await;
        let mut record = first.unwrap().record;
        let revision = json!({ "revisionId": "revision" });
        record.phase = phase;
        record.binding = (phase != RetryPhase::Claimed).then(|| typed(revision.clone()));
        record.result = (phase == RetryPhase::Accepted).then_some(revision);
        writes(&own.store, &record).await.unwrap();
        for (command, canonical) in [(original, "original"), (json!({ "value": "changed" }), "changed")] {
            let validate: FreshValidation<'_> = Box::new(|| panic!("moving validation must not run for existing keys"));
            let claim = own
                .store
                .claim(&revises(), Some("same-key"), command, canonical, Some(validate))
                .await;
            let record = record.clone();
            assert_eq!(claim.unwrap(), RetryClaim { record, fresh: false });
        }
        assert_eq!(own.store.batch().await.unwrap(), [record.operation_id]);
    }
}

/// A validator that says when it was entered and waits to be let go.
fn waits(calls: &Rc<Cell<i32>>, entered: Resolver<()>, released: &Promise<()>) -> FreshValidation<'static> {
    let (calls, released) = (calls.clone(), released.clone());
    Box::new(move || {
        Box::pin(async move {
            calls.set(calls.get() + 1);
            entered.resolve(());
            released.await;
            Ok(())
        })
    })
}

#[tokio::test(flavor = "local")]
async fn serializes_same_key_contenders_through_one_validator_and_one_claim_publication() {
    let own = fixture_with(per_principal(1));
    let calls = Rc::new(Cell::new(0));
    let (released, release) = Promise::with_resolver();
    let contend = |store: FileRetryClaimStore| {
        let (ready, entered) = Promise::with_resolver();
        let validate = waits(&calls, entered, &released);
        let claiming = tokio::task::spawn_local(async move {
            let command = json!({ "value": "same" });
            store
                .claim(&revises(), Some("same-key"), command, "same", Some(validate))
                .await
        });
        (ready, claiming)
    };
    let (ready, first) = contend(own.store.clone());
    ready.await;
    let (_, second) = contend(own.another(2_000));
    release.resolve(());
    let one = first.await.unwrap().unwrap();
    let two = second.await.unwrap().unwrap();
    assert!(one.fresh);
    let record = one.record.clone();
    assert_eq!(two, RetryClaim { record, fresh: false });
    assert_eq!(calls.get(), 1);
    let puts = own.execution.puts();
    let keys = puts.iter().filter(|id| id.starts_with("admission-retry-key-"));
    assert_eq!(keys.count(), 1);
    // The salt, the claim and its key.
    assert_eq!(puts.len(), 3);
    assert_eq!(own.store.batch().await.unwrap(), [one.record.operation_id]);
}

/// A caller that goes away while its claim is being made: the claim is made whole or not at all.
#[tokio::test(flavor = "local")]
async fn a_claim_whose_caller_has_gone_is_made_whole_or_not_at_all() {
    let own = fixture();
    let calls = Rc::new(Cell::new(0));
    let (released, _never) = Promise::with_resolver();
    let (ready, entered) = Promise::with_resolver();
    let validate = waits(&calls, entered, &released);
    let store = own.store.clone();
    let claiming = tokio::task::spawn_local(async move {
        store
            .claim(&revises(), Some("same-key"), json!({}), "same", Some(validate))
            .await
    });
    ready.await;
    claiming.abort();
    // Nobody can validate it any more. The next claim gets the lock and finds nothing.
    let next = claims(&own.store, &revises(), Some("same-key"), json!({}), "same").await;
    let next = next.unwrap();
    assert!(next.fresh);
    assert_eq!(own.catalog()["total"], json!(1));

    let scope = revises();
    let abandoned = claims(&own.store, &scope, Some("other-key"), json!({}), "other");
    assert!(tokio::time::timeout(Duration::ZERO, abandoned).await.is_err());
    let found = async || own.store.find(&scope, "other-key").await.unwrap();
    while found().await.is_none() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(own.store.batch().await.unwrap().len(), 2);
}

/// #399: a busy catalog does not hide a finished admission from its replay, and nothing else is safe to
/// say without it.
#[tokio::test(flavor = "local")]
async fn a_busy_catalog_still_answers_a_replay_of_an_accepted_claim() {
    let own = fixture();
    let done = admit(&own.store, 1).await.unwrap();
    let bound = admit_as(
        &own.store,
        2,
        RetryPhase::Bound,
        Json::Null,
        RetryOperationKind::RunAdmit,
    );
    bound.await.unwrap();
    let old = admit(&own.store, 3).await.unwrap();
    own.compact(&old).await;
    let hurried = own.another(20);
    let options = FileLockOptions::default();
    let before = names_in(&own.dir.join("private-execution"));
    with_file_lock(own.file("catalog.lock"), &options, async |_| {
        let replay = replays(&hurried, 1, command(1)).await?;
        assert_eq!((&replay.record, replay.fresh), (&done, false));
        for i in [2, 3, 4] {
            assert_code(replays(&hurried, i, command(i)).await, ErrorCode::StoreLockTimeout);
        }
        let unkeyed = claims(&hurried, &admits(), None, json!({}), "{}").await;
        assert_code(unkeyed, ErrorCode::StoreLockTimeout);
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(names_in(&own.dir.join("private-execution")), before);
}

#[tokio::test(flavor = "local")]
async fn a_write_never_changes_what_was_claimed_or_bound() {
    let own = fixture();
    let bound = admit_as(
        &own.store,
        1,
        RetryPhase::Bound,
        Json::Null,
        RetryOperationKind::RunAdmit,
    );
    let bound = bound.await.unwrap();
    let pointer = read(&own.pointer(&bound));
    let change = |change: &dyn Fn(&mut RetryRecord)| {
        let mut record = bound.clone();
        change(&mut record);
        record
    };
    for record in [
        change(&|record| record.canonical.push(' ')),
        change(&|record| record.command = json!({})),
        change(&|record| record.scope.principal_id = "bob".into()),
        change(&|record| record.scope.kind = RetryOperationKind::RunCancel),
    ] {
        assert_code(writes(&own.store, &record).await, ErrorCode::RunState);
    }
    let rebound = change(&|record| record.binding = Some(typed(json!({ "admissionId": "adm_2" }))));
    assert_code(writes(&own.store, &rebound).await, ErrorCode::RetryConflict);
    let mut unknown = bound.clone();
    unknown.operation_id = "retry_00000000-0000-4000-8000-000000000000".into();
    assert_code(own.store.write(&unknown).await, ErrorCode::RunState);
    // The same again writes nothing.
    writes(&own.store, &bound).await.unwrap();
    assert_eq!(read(&own.pointer(&bound)), pointer);
    for id in ["retry_x", "../catalog", "retry_00000000-0000-4000-8000-00000000000G"] {
        assert_code(own.store.read(id).await, ErrorCode::RunState);
        assert_code(own.store.tombstone(id).await, ErrorCode::RunState);
        let never = Box::new(|| -> orrery_base::LocalBoxFuture<'_, _> { panic!("locked {id}") });
        assert_code(own.store.lock(id, never).await, ErrorCode::RunState);
    }
}

// ---------------------------------------------------------------------------- compacted claims

#[tokio::test(flavor = "local")]
async fn a_compacted_claim_keeps_its_key_taken_and_says_whether_the_command_matches() {
    let own = fixture();
    let store = &own.store;
    let record = admit(store, 1).await.unwrap();
    own.compact(&record).await;

    let operation_id = record.operation_id.clone();
    assert_eq!(store.read(&operation_id).await.unwrap(), None);
    let tombstone = store.tombstone(&operation_id).await.unwrap().unwrap();
    let left = json!({
        "operationId": operation_id,
        "workspaceId": "workspace",
        "principalId": "alice",
        "kind": "run.admit",
        "receipt": { "admissionId": "adm_1", "runId": "run_1" },
        "grants": { "workflowId": "review-and-fix", "requestId": "req_1" },
        "binding": { "admissionId": "adm_1" },
    });
    assert_eq!(js::to_value(&tombstone), left);
    // Never an answer from the store: the engine authorizes the caller first.
    let signal = |matches| CompactedRetryClaim {
        operation_id: operation_id.clone(),
        matches,
    };
    assert_eq!(compacted(replays(store, 1, command(1)).await), signal(Some(true)));
    assert_eq!(compacted(store.find(&admits(), "key-1").await), signal(None));
    assert_eq!(compacted(replays(store, 1, command(2)).await), signal(Some(false)));
    // The same key in another scope is another claim; a tombstone is never revealed across scopes.
    let bob = scope_of("bob", RetryOperationKind::RunAdmit);
    let claim = claims(store, &bob, Some("key-1"), command(1), &js::stringify(&command(1))).await;
    assert!(claim.unwrap().fresh);
}

#[tokio::test(flavor = "local")]
async fn a_compaction_moves_the_quota_charge_so_the_principal_can_claim_again() {
    let own = fixture_with(per_principal(2));
    let first = admit(&own.store, 1).await.unwrap();
    admit(&own.store, 2).await.unwrap();
    assert_code(admit(&own.store, 3).await, ErrorCode::RetryLimit);
    let current = own.snapshot(&first, RetryPhase::Accepted).await;
    own.compact(&first).await;
    let catalog = own.catalog();
    let counts = |of: &Json| of.as_object().unwrap().values().cloned().collect::<Vec<_>>();
    assert_eq!(catalog["total"], json!(2));
    assert_eq!(counts(&catalog["principals"]), [json!(1)]);
    assert_eq!(catalog["tombstones"]["total"], json!(1));
    assert_eq!(counts(&catalog["tombstones"]["principals"]), [json!(1)]);
    assert_eq!(catalog.get("compacting"), None);
    admit(&own.store, 3).await.unwrap();
    assert_eq!(own.catalog()["total"], json!(3));
    // The compacted claim's current snapshot is gone; its earlier phases are a reclaim's.
    let left = own.snapshots(&first.operation_id).await;
    assert_eq!(left.len(), if cfg!(windows) { 3 } else { 2 });
    assert_eq!(left.iter().any(|(_, r#ref)| *r#ref == current), cfg!(windows));
}

/// Only an accepted `run.admit` or `request.submit` claim whose receipt names a run is compacted.
#[tokio::test(flavor = "local")]
async fn a_compaction_leaves_every_claim_that_is_not_a_finished_admission() {
    use RetryOperationKind::{RequestSubmit, RevisionSubmit, RunAdmit};
    let own = fixture();
    let store = &own.store;
    let kept = [
        (RetryPhase::Claimed, Json::Null, RunAdmit),
        (RetryPhase::Bound, Json::Null, RunAdmit),
        (
            RetryPhase::Accepted,
            json!({ "state": "recoverable-failure", "admissionId": "adm_3" }),
            RunAdmit,
        ),
        (
            RetryPhase::Accepted,
            json!({ "state": "fenced", "admissionId": "fence_4" }),
            RunAdmit,
        ),
        (
            RetryPhase::Accepted,
            json!({ "state": "accepted", "runId": "run_5" }),
            RevisionSubmit,
        ),
        (
            RetryPhase::Accepted,
            json!({ "state": "accepted", "runId": "" }),
            RunAdmit,
        ),
    ];
    for (i, (phase, result, kind)) in kept.into_iter().enumerate() {
        let record = admit_as(store, i, phase, result, kind).await.unwrap();
        own.compact(&record).await;
        assert_eq!(own.catalog().get("compacting"), None);
        assert_eq!(own.catalog().get("tombstones"), None);
        assert_eq!(store.read(&record.operation_id).await.unwrap(), Some(record));
    }
    let result = json!({ "state": "accepted", "admissionId": "adm_7", "requestId": "req_7", "runId": "run_7" });
    let request = admit_as(store, 7, RetryPhase::Accepted, result, RequestSubmit).await;
    let request = request.unwrap();
    own.compact(&request).await;
    let tombstone = store.tombstone(&request.operation_id).await.unwrap().unwrap();
    assert_eq!(tombstone.scope.kind, RequestSubmit);
    assert_eq!(
        js::to_value(&tombstone.receipt),
        json!({ "admissionId": "adm_7", "requestId": "req_7", "runId": "run_7" })
    );
}

#[tokio::test(flavor = "local")]
async fn finishes_an_interrupted_compaction_exactly_once_whatever_step_it_stopped_after() {
    // Stopped after the write-ahead entry: the next catalog holder writes the tombstone.
    {
        let own = fixture();
        let record = admit(&own.store, 1).await.unwrap();
        own.start_compaction(js::parse(&read(&own.pointer(&record))).unwrap());
        admit(&own.store, 2).await.unwrap();
        let after = own.catalog();
        assert_eq!(after.get("compacting"), None);
        assert_eq!(after["tombstones"]["total"], json!(1));
        let principals = after["principals"].as_object().unwrap();
        assert_eq!(principals.values().collect::<Vec<_>>(), [&json!(1)]);
        compacted(replays(&own.store, 1, command(1)).await);
    }
    // Stopped after the pointer swap, before the catalog publication: counts move once.
    {
        let own = fixture();
        let record = admit(&own.store, 1).await.unwrap();
        let before = read(&own.file("catalog.json"));
        let pointer = js::parse(&read(&own.pointer(&record))).unwrap();
        own.compact(&record).await;
        let finished = own.catalog();
        write(&own.file("catalog.json"), before);
        own.start_compaction(pointer);
        for _ in 0..2 {
            own.store.batch().await.unwrap();
            assert_eq!(own.catalog(), finished);
        }
    }
    // A write-ahead entry whose claim has moved on is cleared without touching the claim.
    {
        let own = fixture();
        let record = admit(&own.store, 1).await.unwrap();
        let before = own.catalog();
        let moved = "00000000-0000-4000-8000-000000000000";
        own.start_compaction(json!({ "operationId": record.operation_id, "ref": moved }));
        own.store.batch().await.unwrap();
        assert_eq!(own.catalog(), before);
        assert_eq!(own.store.read(&record.operation_id).await.unwrap(), Some(record));
    }
}

#[tokio::test(flavor = "local")]
async fn skips_compacted_claims_in_the_recovery_batch() {
    let own = fixture();
    let one = admit(&own.store, 1).await.unwrap();
    let two = admit(&own.store, 2).await.unwrap();
    own.compact(&one).await;
    assert_eq!(own.store.batch().await.unwrap(), [two.operation_id]);
}

// ------------------------------------------------------- a reader without the operation mutex

fn pointer_to(record: &RetryRecord, r#ref: &str) -> String {
    js::stringify(&json!({ "operationId": record.operation_id, "ref": r#ref }))
}

#[tokio::test(flavor = "local")]
async fn a_reader_follows_a_pointer_that_moved_after_the_snapshot_it_named_was_reclaimed() {
    let own = fixture();
    let record = admit(&own.store, 0).await.unwrap();
    let bound = own.snapshot(&record, RetryPhase::Bound).await;
    let pointer = own.pointer(&record);
    let current = read(&pointer);
    // The reader read the pointer while it still named the bound snapshot...
    write(&pointer, pointer_to(&record, &bound));
    let gone = format!("admission-retry-{bound}");
    *own.execution.answers.borrow_mut() = Some(Box::new(move |id| {
        (id == gone).then(|| {
            // ...the writer published the accepted pointer and a reclaim removed the bound snapshot.
            write(&pointer, &current);
            None
        })
    }));
    assert_eq!(own.store.read(&record.operation_id).await.unwrap(), Some(record));
}

#[tokio::test(flavor = "local")]
async fn a_reader_refuses_and_never_reads_as_absent_when_the_pointer_stays_on_a_missing_snapshot() {
    let own = fixture();
    let record = admit(&own.store, 0).await.unwrap();
    let current = own.snapshot(&record, RetryPhase::Accepted).await;
    let snapshot = format!("private-execution/admission-retry-{current}.generation.json");
    fs::unlink(own.dir.join(&snapshot)).await.unwrap();
    assert_code(own.store.read(&record.operation_id).await, ErrorCode::RunState);
    assert_code(own.store.find(&admits(), "key-0").await, ErrorCode::RunState);
    // A replay is refused too: it never becomes a new claim.
    assert_code(replays(&own.store, 0, command(0)).await, ErrorCode::RunState);
}

#[tokio::test(flavor = "local")]
async fn a_reader_refuses_after_following_a_pointer_that_never_settles() {
    let own = fixture();
    let record = admit(&own.store, 0).await.unwrap();
    let pointer = own.pointer(&record);
    let reads = Rc::new(Cell::new(0));
    let (counted, moved) = (reads.clone(), record.clone());
    *own.execution.answers.borrow_mut() = Some(Box::new(move |_| {
        // Every read finds its snapshot gone and the pointer moved to yet another one.
        let n = counted.replace(counted.get() + 1);
        write(
            &pointer,
            pointer_to(&moved, &format!("00000000-0000-4000-8000-{n:012}")),
        );
        Some(None)
    }));
    assert_code(own.store.read(&record.operation_id).await, ErrorCode::RunState);
    assert_eq!(reads.get(), 5);
}
