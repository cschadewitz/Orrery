//! From packages/engine/test/revision-runtime-retry.test.ts. New revision intents acquire real run
//! ownership before creating durable retry claims.

mod child;

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::input::with_run;
use orrery_base::{ErrorCode, Json, Promise, Resolver, Result, json};
use orrery_core::events::reduce_run;
use orrery_js::json::{stringify, to_value};
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaimStore as _, RetryClaims as _, RetryContext, RetryOperation, RetryOperationKind,
    RetryOptions, RetryResult, RetryScope,
};
use orrery_model::revision_input::{ReplacePendingRevisionCommand, RevisionCommand, RevisionReceipt};
use orrery_model::{OrreryEvent, OrreryEventPayload, OrreryEventType};
use orrery_store::Stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::admission::{path_of, refused, run_state};
use crate::support::revision::{Composition, Fixture, Party, again, assert_accepted, reached, receipt, text};

type Answer = Result<RetryResult<RevisionReceipt>>;

async fn fixture() -> Rc<Fixture> {
    Fixture::new(Composition::Fenced).await
}

fn replacement(receipt: &RevisionReceipt) -> ReplacePendingRevisionCommand {
    crate::support::revision::replacement(receipt, "REPLACEMENT")
}

/// The events that committed a correction.
async fn commits(f: &Fixture) -> usize {
    let recorded = [OrreryEventType::RevisionRecorded];
    let events = f.stores.events.read_types("run", &recorded).await.unwrap();
    let committed = |event: &&OrreryEvent| matches!(&event.payload, OrreryEventPayload::RevisionRecorded(own) if own.revision_id.is_some());
    events.iter().filter(committed).count()
}

/// A writer-owned transaction that has finished its work; its final lease release is paused.
struct HeldRead {
    proceed: Resolver<()>,
    reading: Promise<Result<()>>,
}

impl HeldRead {
    async fn new<F: Future<Output = Result<()>> + 'static>(
        f: &Rc<Fixture>,
        read: impl FnOnce(Rc<Fixture>) -> F,
    ) -> Self {
        let (entered, enter) = Promise::with_resolver();
        let (proceeding, proceed) = Promise::with_resolver();
        let stores = f.stores.clone();
        f.spies.release.before_next(async move |lease| {
            assert_eq!(stores.leases.get("run:run").await?, Some(lease));
            enter.resolve(());
            proceeding.await;
            Ok(())
        });
        let reading = Promise::spawn(read(f.clone()));
        reached(entered).await;
        HeldRead { proceed, reading }
    }

    async fn release(self) {
        self.proceed.resolve(());
        self.reading.await.unwrap();
    }
}

/// The person who submits, whose grants are taken away while the run is owned.
struct Revocable {
    stores: Rc<Stores>,
    revoked: Cell<Option<&'static str>>,
}

impl Revocable {
    fn new(f: &Fixture) -> Rc<Self> {
        let stores = f.stores.clone();
        let revoked = Cell::new(None);
        Rc::new(Revocable { stores, revoked })
    }

    async fn submit(self: &Rc<Self>, f: &Fixture) -> Answer {
        let retry = RetryOptions::keyed("submit");
        f.service.submit(&f.command, retry, self.clone()).await
    }
}

#[async_trait(?Send)]
impl RetryAuthority for Revocable {
    fn principal_id(&self) -> &str {
        "user"
    }
    fn workspace_id(&self) -> &str {
        "workspace"
    }
    async fn authorize(&self, _: &Json) -> Result<()> {
        let Some(message) = self.revoked.get() else {
            return Ok(());
        };
        assert!(self.stores.leases.get("run:run").await?.is_some());
        Err(run_state(message))
    }
}

#[test]
fn refuses_submission_during_a_writer_owned_boundary_transaction_without_consuming_its_key() {
    local(async {
        let f = fixture().await;
        let held = HeldRead::new(&f, async |f| {
            let read = async |_| f.runtime.read_boundaries("run").await;
            with_run(&*f.journal, "run", read).await.map(drop)
        });
        let held = held.await;
        refused(f.submit().await, ErrorCode::RunLeased);
        assert_eq!(f.spies.claim.calls(), 0);
        assert_eq!(f.claimed().await, Vec::<String>::new());
        assert_eq!(commits(&f).await, 0);
        held.release().await;
        let first = f.submit().await.unwrap();
        assert_accepted(&first);
        assert_eq!(f.submit().await.unwrap(), again(&first));
        assert_eq!(f.spies.submit.prepare.calls(), 1);
        assert_eq!(f.spies.submit.recover.calls(), 0);
        assert_eq!(commits(&f).await, 1);
    });
}

#[test]
fn refuses_replacement_during_a_writer_owned_transaction_without_consuming_its_key_then_commits_once() {
    for reads_pending in [false, true] {
        local(async {
            let f = fixture().await;
            let first = f.submit().await.unwrap();
            let command = replacement(receipt(&first));
            f.spies.clear();
            let target = command.target.clone();
            let held = HeldRead::new(&f, async move |f| {
                let read = async |_| match reads_pending {
                    false => f.runtime.read_boundaries("run").await.map(drop),
                    true => f.service.read_pending(&target).await.map(drop),
                };
                with_run(&*f.journal, "run", read).await
            });
            let held = held.await;
            let replace = async || f.replace_as(&command, "replace").await;
            refused(replace().await, ErrorCode::RunLeased);
            assert_eq!(f.spies.claim.calls(), 0);
            assert_eq!(f.claimed().await, [first.operation_id()]);
            assert_eq!(commits(&f).await, 1);
            held.release().await;
            let second = replace().await.unwrap();
            assert_accepted(&second);
            assert_eq!(replace().await.unwrap(), again(&second));
            assert_eq!(commits(&f).await, 2);
            let events = f.stores.events.read("run").await.unwrap();
            let state = reduce_run(&events).unwrap();
            assert_eq!(state.human_inputs["ask"].answer.as_deref(), Some("changes"));
        });
    }
}

#[test]
fn rechecks_current_authority_under_actual_ownership_before_calling_the_shared_registry() {
    local(async {
        let f = fixture().await;
        let person = Revocable::new(&f);
        let revoking = person.clone();
        f.spies.acquire.after_next(async move |()| {
            revoking.revoked.set(Some("authority revoked"));
            Ok(())
        });
        let refusal = refused(person.submit(&f).await, ErrorCode::RunState);
        assert_eq!(refusal.message(), "authority revoked");
        assert_eq!(f.spies.execute.calls(), 0);
        assert_eq!(f.spies.claim.calls(), 0);
        assert_eq!(f.lease().await, None);
        person.revoked.set(None);
        assert_accepted(&person.submit(&f).await.unwrap());
    });
}

/// The submission under the name of another operation.
struct Renamed(Rc<dyn RetryOperation>);

#[async_trait(?Send)]
impl RetryOperation for Renamed {
    fn kind(&self) -> RetryOperationKind {
        RetryOperationKind::RunAdmit
    }
    fn canonicalize(&self, command: &Json) -> Result<Json> {
        self.0.canonicalize(command)
    }
    fn validates_fresh(&self) -> bool {
        self.0.validates_fresh()
    }
    async fn validate_fresh(&self, command: Json) -> Result<()> {
        self.0.validate_fresh(command).await
    }
    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.0.prepare(command, context).await
    }
    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.0.recover(command, context).await
    }
}

#[test]
fn rejects_malformed_commands_and_nonrevision_operations_before_taking_a_lease_or_creating_a_claim() {
    local(async {
        let f = fixture().await;
        let adapter = f.runtime.fence_retries(f.claims.clone());
        let submit = f.service.submit_operation.clone();
        let command = to_value(&f.command);
        let other = RetryOptions::keyed("other");
        let renamed = adapter.execute(
            Rc::new(Renamed(submit.clone())),
            command.clone(),
            other,
            f.authority.clone(),
        );
        refused(renamed.await, ErrorCode::RunState);
        let mut malformed = command;
        malformed["target"]["runId"] = json!("");
        let malformed = adapter.execute(submit, malformed, RetryOptions::default(), f.authority.clone());
        refused(malformed.await, ErrorCode::WorkflowInputInvalid);
        assert_eq!(f.spies.acquire.calls(), 0);
        assert_eq!(f.spies.claim.calls(), 0);
    });
}

#[test]
fn preserves_old_unbound_ambiguity_without_rebinding_preparing_recovering_or_committing() {
    local(async {
        let f = fixture().await;
        let scope = RetryScope {
            principal_id: "user".to_owned(),
            workspace_id: "workspace".to_owned(),
            kind: RetryOperationKind::RevisionSubmit,
        };
        let intent = f.service.submit_operation.canonicalize(&to_value(&f.command)).unwrap();
        let canonical = stringify(&intent);
        let legacy = f.claim_store.claim(&scope, Some("submit"), intent, &canonical, None);
        let id = legacy.await.unwrap().record.operation_id;
        let before = f.claim(&id).await;
        f.spies.clear();
        assert_eq!(f.submit().await.unwrap(), RetryResult::in_progress(&id));
        let reconciled = f.claims.reconcile(&id, f.authority.clone()).await;
        assert_eq!(reconciled.unwrap(), RetryResult::in_progress(&id));
        assert_eq!(f.claim(&id).await, before);
        assert_eq!(f.spies.claim_writes(), 0);
        assert_eq!(f.spies.submit.validate_fresh.calls(), 0);
        assert_eq!(f.spies.submit.prepare.calls(), 0);
        assert_eq!(f.spies.submit.recover.calls(), 0);
        assert_eq!(commits(&f).await, 0);
    });
}

#[test]
fn refuses_a_fresh_invalid_intent_without_a_claim_and_accepts_corrected_intent_using_the_same_key() {
    for (failure, code) in [
        ("stale-submit", ErrorCode::RevisionStale),
        ("stale-replace", ErrorCode::RevisionStale),
        ("missing-boundary", ErrorCode::NotSupported),
        ("capability-payload", ErrorCode::WorkflowInputInvalid),
    ] {
        local(async {
            let f = fixture().await;
            let first = f.submit().await.unwrap();
            let accepted = receipt(&first).clone();
            let command = replacement(&accepted);
            let key = "new-rejected-key";
            f.spies.clear();
            let submits = failure == "stale-submit";
            let mut refusable = command.clone();
            match failure {
                "stale-replace" => refusable.expected_revision = "outdated".to_owned(),
                "missing-boundary" => refusable.target.destination_id = "missing".to_owned(),
                "capability-payload" => refusable.payload = text(&"x".repeat(1025)),
                _ => {}
            }
            for _ in 0..2 {
                let answer = match submits {
                    true => f.submit_as(&f.command, key).await,
                    false => f.replace_as(&refusable, key).await,
                };
                refused(answer, code.clone());
            }
            assert_eq!(f.spies.claim_writes(), 0, "{failure}");
            assert_eq!(f.claimed().await, [first.operation_id()]);
            assert_eq!(commits(&f).await, 1);
            let mut superseding = RevisionCommand {
                supersedes_revision_id: Some(accepted.revision_id.clone()),
                target: accepted.target.clone(),
                ..f.command.clone()
            };
            superseding.target.expected_revision = accepted.expected_revision.clone();
            let corrected = async || match submits {
                true => f.submit_as(&superseding, key).await.unwrap(),
                false => f.replace_as(&command, key).await.unwrap(),
            };
            let accepted = corrected().await;
            assert_accepted(&accepted);
            assert_eq!(corrected().await, again(&accepted));
            // Discovery resumes after the first receipt already observed above.
            assert_eq!(f.claimed().await, [accepted.operation_id()]);
            assert_eq!(commits(&f).await, 2);
            // Existing keys bypass moving-state preflight and still verify their exact marker.
            assert_eq!(f.submit().await.unwrap(), again(&first));
        });
    }
}

#[test]
fn replays_accepted_submit_and_replacement_after_later_boundary_advancement_without_fresh_validation() {
    local(async {
        let f = fixture().await;
        let first = f.submit().await.unwrap();
        let command = replacement(receipt(&first));
        let second = f.replace_as(&command, "replace").await.unwrap();
        let advanced = f.replace_as(&replacement(receipt(&second)), "advance").await;
        advanced.unwrap();
        f.spies.clear();
        assert_eq!(f.submit().await.unwrap(), again(&first));
        let replayed = f.replace_as(&command, "replace").await.unwrap();
        assert_eq!(replayed, again(&second));
        assert_eq!(f.spies.submit.validate_fresh.calls(), 0);
        assert_eq!(f.spies.replace.validate_fresh.calls(), 0);
        assert_eq!(f.spies.claim_writes(), 0);
        assert_eq!(commits(&f).await, 3);
    });
}

#[test]
fn retains_key_conflicts_without_allowing_fresh_validation_to_reinterpret_accepted_intent() {
    local(async {
        let f = fixture().await;
        let first = f.submit().await.unwrap();
        f.spies.clear();
        let before = f.claim(first.operation_id()).await;
        let mut different = f.command.clone();
        different.target.expected_revision = "also-stale".to_owned();
        different.payload = text("DIFFERENT");
        refused(f.submit_as(&different, "submit").await, ErrorCode::RetryConflict);
        assert_eq!(f.spies.submit.validate_fresh.calls(), 0);
        assert_eq!(f.claim(first.operation_id()).await, before);
        assert_eq!(commits(&f).await, 1);
        assert_eq!(f.submit().await.unwrap(), again(&first));
    });
}

#[test]
fn refuses_fresh_validation_outside_its_run_fence_before_acquiring_ownership_or_publishing_a_claim() {
    local(async {
        let f = fixture().await;
        let unfenced = f.claims.execute(
            f.service.submit_operation.clone(),
            to_value(&f.command),
            RetryOptions::keyed("submit"),
            f.authority.clone(),
        );
        refused(unfenced.await, ErrorCode::RunState);
        assert_eq!(f.spies.submit.validate_fresh.calls(), 1);
        assert_eq!(f.spies.acquire.calls(), 0);
        assert_eq!(f.spies.claim_writes(), 0);
        assert_eq!(f.claimed().await, Vec::<String>::new());
        assert_eq!(commits(&f).await, 0);
        assert_accepted(&f.submit().await.unwrap());
    });
}

#[test]
fn rechecks_authority_after_fresh_validation_and_leaves_a_refused_key_available() {
    local(async {
        let f = fixture().await;
        let person = Revocable::new(&f);
        let revoking = person.clone();
        f.spies.submit.validate_fresh.after_next(async move |()| {
            revoking.revoked.set(Some("revoked during validation"));
            Ok(())
        });
        let refusal = refused(person.submit(&f).await, ErrorCode::RunState);
        assert_eq!(refusal.message(), "revoked during validation");
        assert_eq!(f.claimed().await, Vec::<String>::new());
        assert_eq!(f.spies.submit.prepare.calls(), 0);
        assert_eq!(commits(&f).await, 0);
        person.revoked.set(None);
        assert_accepted(&person.submit(&f).await.unwrap());
    });
}

#[test]
fn also_validates_a_new_unkeyed_intent_before_creating_its_claim() {
    local(async {
        let f = fixture().await;
        let submit = async |command: &RevisionCommand| {
            let authority = f.authority.clone();
            f.service.submit(command, RetryOptions::default(), authority).await
        };
        let mut outdated = f.command.clone();
        outdated.target.expected_revision = "stale".to_owned();
        refused(submit(&outdated).await, ErrorCode::RevisionStale);
        assert_eq!(f.claimed().await, Vec::<String>::new());
        let accepted = submit(&f.command).await.unwrap();
        assert_accepted(&accepted);
        assert_eq!(f.claimed().await, [accepted.operation_id()]);
        assert_eq!(commits(&f).await, 1);
    });
}

#[test]
fn serializes_independent_runtimes_racing_one_key_without_adding_a_second_commit() {
    local(async {
        let f = fixture().await;
        // The registered operation belongs to the journal of its own runtime: each contender has the
        // same pairing of service and runtime, as trusted production composition requires.
        let competitor = Party::over(&path_of(&f.dir), Composition::Fenced);
        let results = tokio::join!(f.submit(), competitor.submit_as(&f.command, "submit"));
        for result in [results.0, results.1] {
            match result {
                Ok(answer) => drop(receipt(&answer).clone()),
                refusal => drop(refused(refusal, ErrorCode::RunLeased)),
            }
        }
        let first = f.submit().await.unwrap();
        let second = competitor.submit_as(&f.command, "submit").await.unwrap();
        assert_eq!(second, first);
        assert_eq!(commits(&f).await, 1);
    });
}

#[test]
fn fences_an_actual_child_writer_racing_its_parent_for_the_same_key_and_replays_one_accepted_revision() {
    local(async {
        let f = fixture().await;
        let (entered_claim, enter_claim) = Promise::with_resolver();
        let (publishing, publish_claim) = Promise::with_resolver();
        let (releasing, release_lease) = Promise::with_resolver();
        let assert_retry_fence = f.runtime.assert_retry_fence();
        f.spies.claim.before_next(async move |()| {
            assert_retry_fence("run")?;
            enter_claim.resolve(());
            publishing.await;
            Ok(())
        });
        f.spies.release.before_next(async move |_| {
            // Keep the winning writer's real lease until the competing process observes it.
            releasing.await;
            Ok(())
        });
        let submitting = f.clone();
        let parent = Promise::spawn(async move { submitting.submit().await });
        reached(entered_claim).await;
        let mut child = child::start(&f, "writer");
        child.wait("contending").await;
        // Both submit calls are active: the parent has ownership, the child is acquiring it.
        publish_claim.resolve(());
        let refusal = json!({ "first": { "state": "refused", "code": "RUN_LEASED" }, "claimCalls": 0 });
        assert_eq!(child.wait("submitted").await, refusal);
        release_lease.resolve(());
        let accepted = parent.await.unwrap();
        assert_accepted(&accepted);
        child.release("submitted").await;
        assert_eq!(child.wait("retried").await, to_value(&again(&accepted)));
        assert_eq!(f.submit().await.unwrap(), again(&accepted));
        assert_eq!(f.claimed().await, [accepted.operation_id()]);
        assert_eq!(commits(&f).await, 1);
        assert_eq!(f.spies.submit.prepare.calls(), 1);
        assert_eq!(f.spies.submit.validate_fresh.calls(), 1);
        assert!(child.closed().await.success());
    });
}

#[test]
fn observes_a_writer_owned_transaction_in_another_process_before_claiming_a_key() {
    local(async {
        let f = fixture().await;
        let mut child = child::start(&f, "reader");
        child.wait("held").await;
        assert!(f.lease().await.is_some());
        refused(f.submit().await, ErrorCode::RunLeased);
        assert_eq!(f.spies.claim.calls(), 0);
        assert_eq!(f.claimed().await, Vec::<String>::new());
        child.release("held").await;
        assert!(child.closed().await.success());
        let first = f.submit().await.unwrap();
        assert_accepted(&first);
        assert_eq!(f.submit().await.unwrap(), again(&first));
        assert_eq!(commits(&f).await, 1);
    });
}

#[test]
fn allows_a_writer_while_another_process_holds_an_observational_transaction() {
    local(async {
        let f = fixture().await;
        let mut child = child::start(&f, "observer");
        child.wait("ready").await;
        assert_eq!(f.lease().await, None);
        let first = f.submit().await.unwrap();
        assert_accepted(&first);
        child.release("ready").await;
        assert!(child.closed().await.success());
        assert_eq!(f.submit().await.unwrap(), again(&first));
        assert_eq!(commits(&f).await, 1);
    });
}
