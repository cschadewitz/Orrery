//! From packages/engine/test/revision-input.test.ts. The journal and the retry claims are the real
//! ones, over a log and a claim store in memory.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::revision::delivery::{
    RevisionDelivery, RevisionDeliveryAuthority, RevisionDeliveryTarget, reject_undelivered_revision,
};
use orrery_admission::revision::input::{
    BoundaryStatus, RevisionAccess, RevisionAccessSource, RevisionBoundary, RevisionGrants, RevisionHandoffState,
    RevisionInputService, RevisionInputServices, RevisionJournal, RevisionRecord, RevisionServiceOptions, Stale,
    register_revision_input_operation, revision_canonical, validate_revision_command, with_run,
};
use orrery_admission::revision::journal::{RevisionJournalEntry, RevisionLog, RunRevisionJournal};
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Resolver, Result, Work, json};
use orrery_js::json::from_value;
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaimStore, RetryFaults, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_model::revision_input::{
    PendingRevisionTarget, PendingRevisionView, ReplacePendingRevisionCommand, RevisionCommand, RevisionPayload,
    RevisionReceipt, RevisionState, RevisionUnavailable,
};
use orrery_model::{MutationActor, RevisionCapability};
use orrery_testkit::claims::MemoryRetryClaims;
use pretty_assertions::assert_eq;

fn stale() -> Stale {
    Rc::new(|| OrreryError::new(ErrorCode::RevisionStale, "stale revision"))
}

fn text(text: &str) -> RevisionPayload {
    RevisionPayload::Text { text: text.into() }
}

fn boundary() -> RevisionBoundary {
    from_value(json!({
        "target": { "runId": "run", "stepRunId": "gate", "requestId": "ask", "destinationId": "dest", "expectedRevision": "v0" },
        "capability": {
            "actionId": "changes",
            "destinationNodeId": "build",
            "payload": { "kind": "text", "maxBytes": 128 },
            "composition": "replace-revision-slot",
        },
        "destinationDescription": "Build agent",
        "attemptId": "attempt",
        "generationId": "generation",
        "workflowRevision": "workflow",
        "status": "waiting",
    }))
    .unwrap()
}

fn command() -> RevisionCommand {
    RevisionCommand {
        target: boundary().target,
        payload: text("Fix the boundary check."),
        action_id: "changes".into(),
        supersedes_revision_id: None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Interrupt {
    Before,
    After,
}

#[derive(Default)]
struct Queue {
    waiting: Vec<Resolver<()>>,
    reversed: bool,
}

/// Durable entries, shared by the journals of restarted services.
#[derive(Default)]
struct Log {
    entries: RefCell<Vec<RevisionJournalEntry>>,
    fence: tokio::sync::Mutex<()>,
    fail: Cell<Option<Interrupt>>,
    status: Cell<Option<BoundaryStatus>>,
    /// Holds the next two callers at the fence until both are there, then lets them in one after
    /// the other.
    queue: RefCell<Option<Queue>>,
}

impl Log {
    fn new(capability: Option<RevisionCapability>) -> Rc<Self> {
        let mut boundary = boundary();
        if let Some(capability) = capability {
            boundary.capability = capability;
        }
        let log = Log::default();
        log.entries
            .borrow_mut()
            .push(RevisionJournalEntry::Boundary { boundary });
        Rc::new(log)
    }

    fn arrive(&self) -> Option<Promise<()>> {
        let mut queue = self.queue.borrow_mut();
        let waiting = &mut queue.as_mut()?.waiting;
        let (promise, resolver) = Promise::with_resolver();
        waiting.push(resolver);
        if waiting.len() == 2 {
            let Queue { mut waiting, reversed } = queue.take()?;
            if reversed {
                waiting.reverse();
            }
            waiting[0].resolve(());
            let second = waiting.remove(1);
            // Its turn comes once the first holds the fence, which it takes in order.
            orrery_base::spawn(async move {
                for _ in 0..3 {
                    tokio::task::yield_now().await;
                }
                second.resolve(());
            });
        }
        Some(promise)
    }

    fn answers(&self) -> usize {
        let entries = self.entries.borrow();
        let decided = |entry: &&RevisionJournalEntry| matches!(entry, RevisionJournalEntry::Commit { change } if change.decision.is_some());
        entries.iter().filter(decided).count()
    }

    fn commits(&self) -> usize {
        let entries = self.entries.borrow();
        let commit = |entry: &&RevisionJournalEntry| matches!(entry, RevisionJournalEntry::Commit { .. });
        entries.iter().filter(commit).count()
    }
}

#[async_trait(?Send)]
impl RevisionLog for Log {
    async fn with_run(&self, run_id: &str, work: Work<'_>) -> Result<()> {
        let turn = self.arrive();
        if let Some(turn) = turn {
            turn.await;
        }
        let _fence = self.fence.lock().await;
        if run_id != "run" {
            return Err(stale()());
        }
        work().await
    }

    async fn read(&self, _: &str) -> Result<Vec<RevisionJournalEntry>> {
        // As from disk: what cannot be written and read back does not survive.
        let text = orrery_js::json::stringify(&*self.entries.borrow());
        Ok(from_value(orrery_js::json::parse(&text).unwrap()).unwrap())
    }

    async fn append(&self, _: &str, entry: RevisionJournalEntry) -> Result<()> {
        let fail = self.fail.take();
        if fail == Some(Interrupt::Before) {
            return Err(OrreryError::new(ErrorCode::StoreWrite, "interrupted"));
        }
        self.entries.borrow_mut().push(entry);
        if fail == Some(Interrupt::After) {
            return Err(OrreryError::new(ErrorCode::StoreWrite, "response lost"));
        }
        Ok(())
    }

    async fn status(&self, _: &str, boundary: &RevisionBoundary) -> Result<BoundaryStatus> {
        Ok(self.status.get().unwrap_or(boundary.status))
    }
}

struct Faults;

impl RetryFaults for Faults {
    fn conflict(&self) -> OrreryError {
        OrreryError::new(ErrorCode::RetryConflict, "retry conflict")
    }
    fn limit(&self) -> OrreryError {
        OrreryError::new(ErrorCode::RetryLimit, "retry limit")
    }
}

/// A person's live grants, as every check asks for them.
struct Person {
    id: String,
    revoked: Cell<bool>,
    hidden: Cell<bool>,
}

impl Person {
    fn new(id: &str) -> Rc<Self> {
        Rc::new(Person {
            id: id.into(),
            revoked: Cell::new(false),
            hidden: Cell::new(false),
        })
    }

    fn check(&self, run_id: &str) -> Result<()> {
        if self.revoked.get() || run_id != "run" {
            return Err(OrreryError::new(ErrorCode::RunNotFound, "unavailable"));
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl RevisionAccess for Person {
    fn principal_id(&self) -> &str {
        &self.id
    }
    fn workspace_id(&self) -> &str {
        "workspace"
    }
    async fn actor(&self) -> Result<MutationActor> {
        Ok(MutationActor {
            principal_id: self.id.clone(),
            credential_id: Some("credential".into()),
            via: None,
        })
    }
    async fn read(&self, run_id: &str) -> Result<RevisionGrants> {
        self.check(run_id)?;
        let content = !self.hidden.get();
        Ok(RevisionGrants {
            content,
            mutate: content,
        })
    }
    async fn mutate(&self, run_id: &str) -> Result<()> {
        self.check(run_id)
    }
}

#[async_trait(?Send)]
impl RetryAuthority for Person {
    fn principal_id(&self) -> &str {
        &self.id
    }
    fn workspace_id(&self) -> &str {
        "workspace"
    }
    async fn authorize(&self, command: &Json) -> Result<()> {
        self.check(command["target"]["runId"].as_str().unwrap())
    }
}

#[async_trait(?Send)]
impl RevisionDeliveryAuthority for Person {
    async fn authorize(&self, run_id: &str) -> Result<()> {
        self.check(run_id)
    }
}

struct Fixture {
    log: Rc<Log>,
    store: Rc<MemoryRetryClaims>,
    person: Rc<Person>,
    journal: Rc<RunRevisionJournal>,
    service: RevisionInputService,
    delivery: RevisionDelivery,
}

fn options(journal: Rc<RunRevisionJournal>) -> RevisionServiceOptions {
    RevisionServiceOptions {
        journal,
        read_journal: None,
        assert_retry_fence: None,
        stale: stale(),
        now: None,
    }
}

fn setup_over(log: Rc<Log>, store: Rc<MemoryRetryClaims>) -> Fixture {
    let person = Person::new("human");
    let journal = Rc::new(RunRevisionJournal::new(log.clone(), stale()));
    let claims = Rc::new(RegisteredRetryClaims::new(store.clone(), Rc::new(Faults)));
    let access = RevisionAccessSource::Fixed(person.clone());
    let service = RevisionInputService::new(options(journal.clone()), claims.clone(), access);
    for operation in [&service.submit_operation, &service.replace_operation] {
        register_revision_input_operation(&claims, operation, journal.clone(), None).unwrap();
    }
    Fixture {
        delivery: RevisionDelivery::new(journal.clone(), person.clone(), stale()),
        log,
        store,
        person,
        journal,
        service,
    }
}

fn setup() -> Fixture {
    setup_over(Log::new(None), Rc::new(MemoryRetryClaims::new(Rc::new(Faults))))
}

fn keyed(key: &str) -> RetryOptions {
    RetryOptions {
        idempotency_key: Some(key.into()),
    }
}

fn receipt(result: RetryResult<RevisionReceipt>) -> RevisionReceipt {
    result.result().expect("a receipt").clone()
}

impl Fixture {
    async fn submit_as(&self, command: &RevisionCommand, key: &str) -> Result<RevisionReceipt> {
        let result = self.service.submit(command, keyed(key), self.person.clone()).await;
        result.map(receipt)
    }

    async fn submit(&self) -> Result<RevisionReceipt> {
        self.submit_as(&command(), "intent").await
    }

    async fn replace(&self, original: &RevisionReceipt, payload: &str, key: &str) -> Result<RevisionReceipt> {
        let command = ReplacePendingRevisionCommand {
            target: target(original),
            expected_revision: original.expected_revision.clone(),
            payload: text(payload),
        };
        let result = self
            .service
            .replace_pending(&command, keyed(key), self.person.clone())
            .await;
        result.map(receipt)
    }

    async fn view(&self, receipt: &RevisionReceipt) -> PendingRevisionView {
        self.service.read_pending(&target(receipt)).await.unwrap()
    }

    async fn record(&self, revision_id: &str) -> RevisionRecord {
        let journal: &dyn RevisionJournal = &*self.journal;
        with_run(journal, "run", async |tx| tx.record(revision_id).await)
            .await
            .unwrap()
            .unwrap()
    }
}

fn target(receipt: &RevisionReceipt) -> PendingRevisionTarget {
    PendingRevisionTarget {
        run_id: "run".into(),
        revision_id: receipt.revision_id.clone(),
        destination_id: "dest".into(),
        attempt_id: receipt.attempt_id.clone(),
    }
}

fn delivery_target(receipt: &RevisionReceipt) -> RevisionDeliveryTarget {
    RevisionDeliveryTarget {
        pending: target(receipt),
        node_id: "build".into(),
    }
}

async fn local<T>(work: impl Future<Output = T>) -> T {
    tokio::task::LocalSet::new().run_until(work).await
}

fn code<T: std::fmt::Debug>(answer: Result<T>) -> ErrorCode {
    answer.unwrap_err().code().clone()
}

#[tokio::test]
async fn records_one_action_and_retries_the_same_receipt() {
    local(async {
        let f = setup();
        let first = f.submit().await.unwrap();
        assert_eq!(f.submit().await.unwrap(), first);
        assert_eq!(f.log.answers(), 1);
        let record = f.record(&first.revision_id).await;
        assert_eq!(record.payload, command().payload);
        assert_eq!(record.provenance.actor.principal_id, "human");
        let different = RevisionCommand {
            payload: text("different"),
            ..command()
        };
        assert_eq!(code(f.submit_as(&different, "intent").await), ErrorCode::RetryConflict);
        f.person.revoked.set(true);
        assert_eq!(f.submit().await.unwrap_err().message(), "unavailable");
    })
    .await;
}

#[tokio::test]
async fn recovers_around_the_single_commit_marker_without_a_second_answer() {
    for point in [Interrupt::Before, Interrupt::After] {
        local(async {
            let f = setup();
            f.log.fail.set(Some(point));
            assert_eq!(code(f.submit().await), ErrorCode::StoreWrite);
            assert_eq!(f.log.answers(), usize::from(point == Interrupt::After));
            let restarted = setup_over(f.log, f.store);
            let result = restarted.submit().await.unwrap();
            assert_eq!((restarted.log.answers(), restarted.log.commits()), (1, 1));
            assert_eq!(result.attempt_id, "attempt");
        })
        .await;
    }
}

#[tokio::test]
async fn replaces_pending_input_and_refuses_a_second_clients_stale_edit() {
    local(async {
        let f = setup();
        let original = f.submit().await.unwrap();
        let view = f.view(&original).await;
        assert!(view.replacement_allowed);
        assert_eq!(view.boundary.unwrap().target.expected_revision, view.expected_revision);
        let (a, b) = futures_util::join!(
            f.replace(&original, "Updated correction", "edit-a"),
            f.replace(&original, "Updated correction", "edit-b"),
        );
        a.unwrap();
        assert_eq!(code(b), ErrorCode::RevisionStale);
        assert_eq!((f.log.answers(), f.log.commits()), (1, 2));
        let view = f.view(&original).await;
        assert_eq!(view.state, RevisionState::Superseded);
        assert_eq!(view.payload, Some(command().payload));
        assert!(!view.replacement_allowed);
    })
    .await;
}

#[tokio::test]
async fn validates_the_payload_and_exact_source_before_any_claim_or_gate_effect() {
    local(async {
        let f = setup();
        let large = RevisionCommand {
            payload: text(&"x".repeat(65537)),
            ..command()
        };
        assert_eq!(code(f.submit_as(&large, "k").await), ErrorCode::WorkflowInputInvalid);
        assert_eq!(f.store.batch().await.unwrap(), Vec::<String>::new());
        for change in [
            |command: &mut RevisionCommand| command.target.run_id = "wrong".into(),
            |command: &mut RevisionCommand| command.target.step_run_id = "wrong".into(),
            |command: &mut RevisionCommand| command.target.request_id = "wrong".into(),
            |command: &mut RevisionCommand| command.target.expected_revision = "wrong".into(),
        ] {
            let mut command = command();
            change(&mut command);
            let answer = f.service.submit(&command, RetryOptions::default(), f.person.clone());
            assert!(answer.await.is_err());
        }
        let command = command();
        let other = f
            .service
            .submit(&command, RetryOptions::default(), Person::new("other"));
        assert_eq!(code(other.await), ErrorCode::RunState);
        assert_eq!(f.log.answers(), 0);
    })
    .await;
}

#[test]
fn refuses_commands_with_other_fields() {
    let command = orrery_js::json::to_value(&command());
    let with = |path: &[&str], value: Json| {
        let mut changed = command.clone();
        let (last, parents) = path.split_last().unwrap();
        let parent = parents.iter().fold(&mut changed, |at, name| &mut at[*name]);
        parent[*last] = value;
        changed
    };
    validate_revision_command(&command, false).unwrap();
    validate_revision_command(&with(&["supersedesRevisionId"], json!("one")), false).unwrap();
    for bad in [
        with(&["note"], json!("not a correction")),
        with(&["target", "nodeId"], json!("n")),
        with(&["target", "runId"], json!("")),
        with(&["target", "runId"], json!(1)),
        with(&["supersedesRevisionId"], json!("")),
        with(&["payload"], json!(null)),
        with(&["payload"], json!({ "kind": "other", "text": "x" })),
        with(&["payload"], json!({ "kind": "text", "text": "" })),
        with(&["payload"], json!({ "kind": "text", "text": "x", "values": {} })),
        with(&["payload"], json!({ "kind": "values", "values": [] })),
        json!(null),
        json!({}),
    ] {
        let error = validate_revision_command(&bad, false).unwrap_err();
        assert_eq!(error.message(), "Invalid or oversized revision input", "{bad}");
        assert!(validate_revision_command(&bad, true).is_err());
    }
}

fn values_capability(max_bytes: i64, input_schema: Json) -> RevisionCapability {
    RevisionCapability {
        payload: from_value(json!({ "kind": "values", "inputSchema": input_schema, "maxBytes": max_bytes })).unwrap(),
        ..boundary().capability
    }
}

fn values(values: Json) -> RevisionCommand {
    RevisionCommand {
        payload: from_value(json!({ "kind": "values", "values": values })).unwrap(),
        ..command()
    }
}

#[tokio::test]
async fn applies_the_workflow_schema_and_its_defaults_only_inside_the_slot() {
    local(async {
        let schema = json!({
            "unknown": "reject",
            "fields": {
                "count": { "type": "integer", "required": true, "minimum": 1 },
                "mode": { "type": "string", "default": "safe" },
            },
        });
        let log = Log::new(Some(values_capability(100, schema)));
        let f = setup_over(log, Rc::new(MemoryRetryClaims::new(Rc::new(Faults))));
        let refused = f.submit_as(&values(json!({ "count": "1" })), "a").await;
        assert_eq!(code(refused), ErrorCode::WorkflowInputInvalid);
        let receipt = f.submit_as(&values(json!({ "count": 1 })), "b").await.unwrap();
        let record = f.record(&receipt.revision_id).await;
        assert_eq!(record.payload, values(json!({ "count": 1, "mode": "safe" })).payload);
        let to = delivery_target(&receipt);
        let handoff = f.delivery.claim(&to, async |slot| {
            assert_eq!(slot.payload, record.payload);
            Ok("Unchanged".into())
        });
        assert_eq!(handoff.await.unwrap().prompt, "Unchanged");
    })
    .await;
}

#[tokio::test]
async fn omits_protected_content_independently_of_replacement_state() {
    local(async {
        let f = setup();
        let receipt = f.submit().await.unwrap();
        f.person.hidden.set(true);
        let expected = PendingRevisionView {
            target: target(&receipt),
            expected_revision: receipt.expected_revision.clone(),
            state: RevisionState::Pending,
            payload: None,
            boundary: None,
            replacement_allowed: false,
            unavailable_reason: None,
        };
        assert_eq!(f.view(&receipt).await, expected);
    })
    .await;
}

#[tokio::test]
async fn assembles_one_slot_and_refuses_replacement_and_repeat_claim() {
    local(async {
        let f = setup();
        let receipt = f.submit().await.unwrap();
        let to = delivery_target(&receipt);
        let claimed = f.delivery.claim(&to, async |slot| {
            assert_eq!(slot.provenance.actor.principal_id, "human");
            Ok("Base instructions".into())
        });
        let handoff = claimed.await.unwrap();
        let expected = format!(
            "Base instructions\n\nHuman revision ({})\nThe following correction applies to this attempt only. Tool permissions and workflow gates still apply.\n\nFix the boundary check.",
            receipt.revision_id
        );
        assert_eq!(handoff.prompt, expected);
        let view = f.view(&receipt).await;
        assert_eq!(view.state, RevisionState::Pending);
        assert_eq!(view.unavailable_reason, Some(RevisionUnavailable::DeliveryUncertain));
        assert!(!view.replacement_allowed);
        assert_eq!(code(f.replace(&receipt, "again", "k").await), ErrorCode::RevisionStale);
        let again = f.delivery.claim(&to, async |_| Ok("again".into())).await;
        assert_eq!(code(again), ErrorCode::RevisionStale);
        f.delivery.before_send(&handoff).await.unwrap();
        f.delivery.confirm(&handoff).await.unwrap();
        f.delivery.confirm(&handoff).await.unwrap();
        assert_eq!(code(f.delivery.uncertain(&handoff).await), ErrorCode::RevisionStale);
        let view = f.view(&receipt).await;
        assert_eq!(view.state, RevisionState::Delivered);
        assert_eq!(view.unavailable_reason, Some(RevisionUnavailable::Delivered));
    })
    .await;
}

#[tokio::test]
async fn a_claim_survives_a_restart_and_is_never_sent_again() {
    local(async {
        let f = setup();
        let receipt = f.submit().await.unwrap();
        let to = delivery_target(&receipt);
        f.delivery.claim(&to, async |_| Ok("base".into())).await.unwrap();
        let restarted = setup_over(f.log, f.store);
        let view = restarted.view(&receipt).await;
        assert_eq!(view.state, RevisionState::Pending);
        assert_eq!(view.unavailable_reason, Some(RevisionUnavailable::DeliveryUncertain));
        let again = restarted.delivery.claim(&to, async |_| Ok("base".into())).await;
        assert_eq!(code(again), ErrorCode::RevisionStale);
    })
    .await;
}

#[tokio::test]
async fn another_attempt_node_or_run_and_cancelled_input_are_not_dispatched() {
    local(async {
        let f = setup();
        let receipt = f.submit().await.unwrap();
        for change in [
            |to: &mut RevisionDeliveryTarget| to.pending.attempt_id = "other".into(),
            |to: &mut RevisionDeliveryTarget| to.node_id = "other".into(),
            |to: &mut RevisionDeliveryTarget| to.pending.run_id = "other".into(),
        ] {
            let mut to = delivery_target(&receipt);
            change(&mut to);
            assert!(f.delivery.claim(&to, async |_| Ok("base".into())).await.is_err());
        }
        f.log.status.set(Some(BoundaryStatus::Cancelled));
        let record = f.record(&receipt.revision_id).await;
        let expected = record.receipt.expected_revision.clone();
        let rejected = reject_undelivered_revision(record);
        assert_eq!(rejected.receipt.state, RevisionState::Rejected);
        assert_ne!(rejected.receipt.expected_revision, expected);
        assert_eq!(reject_undelivered_revision(rejected.clone()), rejected);
        let journal: &dyn RevisionJournal = &*f.journal;
        with_run(journal, "run", async |tx| tx.transition(rejected, &expected).await)
            .await
            .unwrap();
        let view = f.view(&receipt).await;
        assert_eq!(view.state, RevisionState::Rejected);
        assert_eq!(view.unavailable_reason, Some(RevisionUnavailable::Cancelled));
        let to = delivery_target(&receipt);
        let claimed = f.delivery.claim(&to, async |_| Ok("base".into()));
        assert_eq!(code(claimed.await), ErrorCode::RevisionStale);
    })
    .await;
}

#[test]
fn canonical_json_sorts_maps_only() {
    let value = json!({ "z": 1, "a": ["é", "e\u{301}"] });
    let canonical = revision_canonical(&value).unwrap();
    assert_eq!(
        orrery_js::json::stringify(&canonical),
        "{\"a\":[\"é\",\"e\u{301}\"],\"z\":1}"
    );
    let deep = (0..33).fold(json!(1), |inner, _| json!([inner]));
    assert!(revision_canonical(&deep[0]).is_ok());
    assert!(revision_canonical(&deep).is_err());
    assert!(revision_canonical(&json!("x".repeat(256 * 1024))).is_err());
}

#[tokio::test]
async fn cancellation_after_a_claim_leaves_the_delivery_uncertain() {
    local(async {
        let f = setup();
        let receipt = f.submit().await.unwrap();
        let to = delivery_target(&receipt);
        let claimed = f.delivery.claim(&to, async |_| Ok("base".into()));
        let handoff = claimed.await.unwrap();
        f.log.status.set(Some(BoundaryStatus::Cancelled));
        let view = f.view(&receipt).await;
        assert_eq!(view.state, RevisionState::Pending);
        assert_eq!(view.unavailable_reason, Some(RevisionUnavailable::DeliveryUncertain));
        assert_eq!(code(f.delivery.before_send(&handoff).await), ErrorCode::RevisionStale);
    })
    .await;
}

#[tokio::test]
async fn one_registration_keeps_concurrent_callers_apart() {
    local(async {
        let log = Log::new(None);
        let journal = Rc::new(RunRevisionJournal::new(log.clone(), stale()));
        let store = Rc::new(MemoryRetryClaims::new(Rc::new(Faults)));
        let claims = Rc::new(RegisteredRetryClaims::new(store, Rc::new(Faults)));
        let services = RevisionInputServices::new(options(journal), claims.clone());
        services.register(&claims).unwrap();
        let kinds = services.operations().map(|operation| operation.kind());
        assert_eq!(
            kinds,
            [RetryOperationKind::RevisionSubmit, RetryOperationKind::RevisionReplace]
        );

        let (alice, bob) = (Person::new("alice"), Person::new("bob"));
        let (as_alice, as_bob) = (services.for_access(alice.clone()), services.for_access(bob.clone()));
        let command = command();
        let (first, second) = futures_util::join!(
            as_alice.submit(&command, keyed("same"), alice.clone()),
            as_bob.submit(&command, keyed("same"), bob),
        );
        let accepted = receipt(first.unwrap());
        assert_eq!(code(second), ErrorCode::RevisionStale);
        {
            let entries = log.entries.borrow();
            let RevisionJournalEntry::Commit { change } = &entries[1] else {
                panic!("a commit follows the boundary");
            };
            assert_eq!(change.record.provenance.actor.principal_id, "alice");
        }
        // A cached receipt is checked against the journal, in the scope of whoever asks.
        let replayed = as_alice.submit(&command, keyed("same"), alice.clone()).await.unwrap();
        assert_eq!(receipt(replayed), accepted);
        log.entries.borrow_mut().truncate(1);
        let uncertain = as_alice.submit(&command, keyed("same"), alice).await.unwrap_err();
        assert_eq!(
            uncertain.detail("reason"),
            Some(&json!("revision-publication-uncertain"))
        );
    })
    .await;
}

#[tokio::test]
async fn replacement_winning_the_race_prevents_dispatch_of_the_superseded_payload() {
    local(async {
        let f = setup();
        let receipt = f.submit().await.unwrap();
        f.replace(&receipt, "new", "k").await.unwrap();
        let to = delivery_target(&receipt);
        let claimed = f.delivery.claim(&to, async |_| Ok("base".into())).await;
        assert_eq!(code(claimed), ErrorCode::RevisionStale);
    })
    .await;
}

#[tokio::test]
async fn whichever_of_replacement_and_delivery_comes_first_wins() {
    for replacement_first in [false, true] {
        local(async {
            let f = setup();
            let receipt = f.submit().await.unwrap();
            f.log.queue.replace(Some(Queue {
                waiting: Vec::new(),
                reversed: replacement_first,
            }));
            let to = delivery_target(&receipt);
            let (delivered, replaced) = futures_util::join!(
                f.delivery.claim(&to, async |_| Ok("base".into())),
                f.replace(&receipt, "Updated", "k"),
            );
            assert_eq!(
                (delivered.is_ok(), replaced.is_ok()),
                (!replacement_first, replacement_first)
            );
            assert_eq!(f.log.answers(), 1);
        })
        .await;
    }
}

#[tokio::test]
async fn reauthorizes_after_the_prompt_is_assembled() {
    local(async {
        let f = setup();
        let receipt = f.submit().await.unwrap();
        let person = f.person.clone();
        let to = delivery_target(&receipt);
        let claimed = f.delivery.claim(&to, async move |_| {
            person.revoked.set(true);
            Ok("base".into())
        });
        assert_eq!(claimed.await.unwrap_err().message(), "unavailable");
        let record = f.record(&receipt.revision_id).await;
        assert_eq!(record.delivery, RevisionHandoffState::Unclaimed);
    })
    .await;
}

#[tokio::test]
async fn a_journal_refuses_entries_that_do_not_follow() {
    local(async {
        let f = setup();
        let receipt = f.submit().await.unwrap();
        let entries = f.log.entries.borrow().clone();
        for extra in &entries {
            // The same boundary or commit a second time.
            f.log.entries.borrow_mut().push(extra.clone());
            let view = f.service.read_pending(&target(&receipt)).await;
            assert_eq!(code(view), ErrorCode::RevisionStale);
            f.log.entries.borrow_mut().pop();
        }
        f.view(&receipt).await;
    })
    .await;
}
