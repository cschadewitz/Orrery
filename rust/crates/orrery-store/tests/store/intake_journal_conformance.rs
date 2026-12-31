//! Conformance for the intake journal (`intake_journal`; #450, feedback triggers #1852): unique
//! observations by `(repositoryId, kind, nativeId, contentDigest)`, the observation sequence,
//! tombstones, checkpoints after the records they cover, consumer cursors and fencing, run against
//! every backend. Two journal handles on one durable root stand in for two processes.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_base::{Clock as _, ErrorCode, OrreryError, Result, json};
use orrery_model::{
    FeedbackActor, FeedbackActorType, FeedbackEventKind, FeedbackEventSource, FeedbackEventState, FeedbackEventSubject,
    FeedbackProvider, FeedbackReasonCode, FeedbackReviewState,
};
use orrery_store::{
    DurableInbox, INTAKE_JOURNAL_DIR, InboxAdvanced, InboxAppend, InboxAppended, InboxFence, InboxFenceOptions,
    InboxGuard, InboxIntakeJournal, InboxItem, InboxItemQuery, InboxRecord, InboxSettleOptions, InboxState,
    InboxWriteOptions, IntakeAdoption, IntakeBaseline, IntakeBaselineView, IntakeBaselined, IntakeCheckpointPrs,
    IntakeEntry, IntakeEventIdentity, IntakeJournal, IntakeObservation, IntakeObserved, IntakeQuery, IntakeRecord,
    IntakeScan, IntakeTombstone, IntakeWriteOptions, intake_event_id, intake_record_schema,
};
use pretty_assertions::assert_eq;

use crate::inboxes::InboxRoot;
use crate::refusal::assert_refused;
use crate::support::{names_in, read, write};

type Root = InboxRoot<IntakeRecord>;

const REPO: i64 = 2_000;

fn on_file() -> Root {
    Root::file(INTAKE_JOURNAL_DIR, intake_record_schema)
}

/// Run `test` on every backend.
async fn each(test: impl AsyncFn(&Root)) {
    test(&Root::memory(INTAKE_JOURNAL_DIR, intake_record_schema)).await;
    test(&on_file()).await;
}

fn journal(b: &Root) -> InboxIntakeJournal {
    InboxIntakeJournal::new(b.inbox())
}

fn sha() -> String {
    "a".repeat(40)
}

fn digest(n: i64) -> String {
    format!("sha256:{n:064x}")
}

fn source(binding_id: &str) -> FeedbackEventSource {
    FeedbackEventSource {
        provider: FeedbackProvider::Github,
        binding_id: binding_id.to_owned(),
        repository_id: REPO,
    }
}

fn actor(id: i64, login: &str) -> FeedbackActor {
    FeedbackActor {
        id,
        login: login.to_owned(),
        r#type: FeedbackActorType::User,
    }
}

/// A review observation; `n` varies its content digest.
fn review(native_id: i64, n: i64) -> IntakeObservation {
    IntakeObservation {
        source: source("b1"),
        subject: FeedbackEventSubject {
            pr_number: 7,
            pr_node_id: "PR_7".to_owned(),
        },
        kind: FeedbackEventKind::Review,
        native_id,
        review_id: None,
        review_state: Some(FeedbackReviewState::ChangesRequested),
        actor: actor(101, "reviewer"),
        head_sha: sha(),
        content_digest: digest(n),
        payload_ref: Some(format!("payload-{native_id}-{n}")),
        state: FeedbackEventState::Accepted,
        reason: None,
    }
}

fn baselined(native_id: i64) -> IntakeObservation {
    IntakeObservation {
        state: FeedbackEventState::Baseline,
        ..review(native_id, 1)
    }
}

/// The first review by the binding `b2`, content `n`, as its own baseline.
fn of_other_binding(n: i64) -> IntakeObservation {
    IntakeObservation {
        source: source("b2"),
        state: FeedbackEventState::Baseline,
        ..review(1, n)
    }
}

/// Review 1 of `b1`, deleted at the provider.
fn gone() -> IntakeTombstone {
    IntakeTombstone {
        repository_id: REPO,
        binding_id: "b1".to_owned(),
        kind: FeedbackEventKind::Review,
        native_id: 1,
        reason: FeedbackReasonCode::EventDeleted,
    }
}

fn scan(b: &Root, prs: &[(i64, &str)]) -> IntakeScan {
    let prs = prs.iter().map(|(number, sha)| IntakeCheckpointPrs {
        number: *number,
        head_sha: sha.repeat(40),
    });
    IntakeScan {
        repository_id: REPO,
        binding_id: "b1".to_owned(),
        completed_at: b.clock.iso_now(),
        prs: prs.collect(),
    }
}

fn baseline(b: &Root, max_pr_number: i64, pr_numbers: &[i64]) -> IntakeBaseline {
    IntakeBaseline {
        repository_id: REPO,
        binding_id: "b1".to_owned(),
        max_pr_number,
        pr_numbers: pr_numbers.to_vec(),
        completed_at: b.clock.iso_now(),
    }
}

fn adoption(pr_number: i64) -> IntakeAdoption {
    IntakeAdoption {
        repository_id: REPO,
        binding_id: "b1".to_owned(),
        pr_number,
    }
}

fn any() -> IntakeWriteOptions {
    IntakeWriteOptions::default()
}

fn at(seq: i64) -> IntakeWriteOptions {
    IntakeWriteOptions {
        expected_seq: Some(seq),
        ..any()
    }
}

fn under(fence: &InboxFence) -> IntakeWriteOptions {
    IntakeWriteOptions {
        fence: Some(fence.clone()),
        ..any()
    }
}

fn guard(verdict: fn() -> Result<()>) -> InboxGuard {
    Rc::new(move || Box::pin(async move { verdict() }))
}

fn lease_lost() -> Result<()> {
    Err(OrreryError::plain("lease lost"))
}

async fn observe(b: &Root, observation: IntakeObservation) -> IntakeObserved {
    journal(b).observe(observation, any()).await.unwrap()
}

async fn events(b: &Root) -> Vec<IntakeEntry> {
    journal(b).events(REPO, IntakeQuery::default()).await.unwrap()
}

async fn native_ids(b: &Root) -> Vec<i64> {
    events(b).await.iter().map(|entry| entry.event.native_id).collect()
}

/// Each observation of review 1: its state and content.
async fn history(b: &Root, binding_id: Option<&str>) -> Vec<(FeedbackEventState, String)> {
    let kind = FeedbackEventKind::Review;
    let history = journal(b).history(REPO, kind, 1, binding_id).await.unwrap();
    history.into_iter().map(|e| (e.state, e.content_digest)).collect()
}

async fn next_seq(b: &Root) -> i64 {
    journal(b).state(REPO).await.unwrap().next_seq
}

/// `observations` and `generation` of the source.
async fn counts(b: &Root) -> (i64, i64) {
    let state = journal(b).state(REPO).await.unwrap();
    (state.observations, state.generation)
}

#[tokio::test(flavor = "local")]
async fn records_an_observation_once_a_replay_returns_it_another_digest_is_a_new_observation_of_the_event() {
    each(async |b| {
        let first = observe(b, review(1, 1)).await;
        assert!(first.fresh);
        let id = intake_event_id(IntakeEventIdentity {
            repository_id: REPO,
            binding_id: "b1",
            kind: FeedbackEventKind::Review,
            native_id: 1,
            content_digest: &digest(1),
            tombstone: false,
        });
        assert_eq!(first.event.event_id, id);
        assert_eq!(first.event.observation_seq, 0);
        assert_eq!(first.event.observed_at, b.clock.iso_now());
        assert_eq!(first.event.state, FeedbackEventState::Accepted);
        // A rescan sees it again, with another head and from another handle: nothing is written.
        let moved = IntakeObservation {
            head_sha: "b".repeat(40),
            ..review(1, 1)
        };
        let again = observe(b, moved).await;
        assert_eq!((again.fresh, &again.event), (false, &first.event));
        let edit = observe(b, review(1, 2)).await;
        assert!(edit.fresh);
        assert_eq!(
            (edit.event.observation_seq, &edit.event.content_digest),
            (1, &digest(2))
        );
        assert_ne!(edit.event.event_id, first.event.event_id);
        let accepted = FeedbackEventState::Accepted;
        assert_eq!(history(b, None).await, [(accepted, digest(1)), (accepted, digest(2))]);
        let seqs: Vec<i64> = events(b).await.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [0, 1]);
    })
    .await;
}

#[test]
fn an_event_id_is_the_one_the_typescript_store_gives() {
    let identity = IntakeEventIdentity {
        repository_id: REPO,
        binding_id: "b1",
        kind: FeedbackEventKind::Review,
        native_id: 1,
        content_digest: &digest(1),
        tombstone: false,
    };
    assert_eq!(intake_event_id(identity), "iev_631e035bb83820d521ea26934b6fffcc");
    let gone = IntakeEventIdentity {
        tombstone: true,
        ..identity
    };
    assert_eq!(intake_event_id(gone), "iev_8be9cdbb82a713e5294de81c3099f54d");
}

#[tokio::test(flavor = "local")]
async fn keeps_each_bindings_observations_of_one_repository_apart() {
    each(async |b| {
        let mine = observe(b, review(1, 1)).await;
        let theirs = observe(b, of_other_binding(1)).await;
        // The same provider item and content: a new observation for the other binding, its own state.
        assert!(theirs.fresh);
        assert_ne!(theirs.event.event_id, mine.event.event_id);
        let (accepted, baseline) = (FeedbackEventState::Accepted, FeedbackEventState::Baseline);
        assert_eq!(history(b, Some("b1")).await, [(accepted, digest(1))]);
        assert_eq!(history(b, Some("b2")).await, [(baseline, digest(1))]);
        // A tombstone is one binding's: the other still observes the event.
        journal(b).tombstone(gone(), any()).await.unwrap();
        assert!(observe(b, of_other_binding(2)).await.fresh);
        let refused = journal(b).observe(review(1, 2), any()).await;
        assert_refused(refused, ErrorCode::RetryConflict, json!({}));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_the_same_identity_with_another_subject_or_actor_and_an_envelope_the_schema_refuses() {
    each(async |b| {
        observe(b, review(1, 1)).await;
        let by_another = IntakeObservation {
            actor: actor(999, "x"),
            ..review(1, 1)
        };
        let conflict = journal(b).observe(by_another, any()).await;
        assert_refused(conflict, ErrorCode::RetryConflict, json!({ "reason": "key-conflict" }));
        let on_another = IntakeObservation {
            subject: FeedbackEventSubject {
                pr_number: 8,
                pr_node_id: "PR_8".to_owned(),
            },
            ..review(1, 1)
        };
        let conflict = journal(b).observe(on_another, any()).await;
        assert_refused(conflict, ErrorCode::RetryConflict, json!({}));
        // An accepted event needs its payload; a review needs its state; only three states are written.
        let no_payload = IntakeObservation {
            payload_ref: None,
            ..review(2, 1)
        };
        let refused = journal(b).observe(no_payload, any()).await;
        let details = json!({ "reason": "observation", "issues": ["payloadRef"] });
        assert_refused(refused, ErrorCode::InboxInvalid, details);
        let no_state = IntakeObservation {
            review_state: None,
            ..review(3, 1)
        };
        let refused = journal(b).observe(no_state, any()).await;
        assert_refused(refused, ErrorCode::InboxInvalid, json!({ "issues": ["reviewState"] }));
        let tombstoned = IntakeObservation {
            state: FeedbackEventState::Tombstoned,
            reason: Some(FeedbackReasonCode::EventDeleted),
            ..review(4, 1)
        };
        let refused = journal(b).observe(tombstoned, any()).await;
        let error = assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "state" }));
        assert_eq!(
            error.message(),
            "an observation is written as baseline, accepted or suppressed, not tombstoned"
        );
        assert_eq!(events(b).await.len(), 1);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn lets_exactly_one_of_concurrent_identical_observations_write_across_handles() {
    each(async |b| {
        let results = join_all((0..6).map(|_| observe(b, review(1, 1)))).await;
        assert_eq!(results.iter().filter(|r| r.fresh).count(), 1);
        assert_eq!(events(b).await.len(), 1);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn numbers_observations_gap_free_across_handles_and_concurrent_writers() {
    each(async |b| {
        join_all((0..8).map(|i| observe(b, review(10 + i, 1)))).await;
        let events = events(b).await;
        let seqs: Vec<i64> = events.iter().map(|e| e.event.observation_seq).collect();
        assert_eq!(seqs, [0, 1, 2, 3, 4, 5, 6, 7]);
        let mut ids: Vec<i64> = events.iter().map(|e| e.event.native_id).collect();
        ids.sort_unstable();
        assert_eq!(ids, [10, 11, 12, 13, 14, 15, 16, 17]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn tombstones_the_last_observation_of_a_deleted_event_keeps_its_identity_and_observes_nothing_after() {
    each(async |b| {
        assert_eq!(journal(b).tombstone(gone(), any()).await.unwrap(), None);
        observe(b, review(1, 2)).await;
        let tombstone = journal(b).tombstone(gone(), any()).await.unwrap().unwrap();
        assert!(tombstone.fresh);
        assert_eq!(tombstone.event.state, FeedbackEventState::Tombstoned);
        assert_eq!(tombstone.event.reason, Some(FeedbackReasonCode::EventDeleted));
        assert_eq!(tombstone.event.content_digest, digest(2));
        assert_eq!(tombstone.event.payload_ref, None);
        let replay = journal(b).tombstone(gone(), any()).await.unwrap().unwrap();
        assert!(!replay.fresh);
        let refused = journal(b).observe(review(1, 3), any()).await;
        let error = assert_refused(refused, ErrorCode::RetryConflict, json!({ "reason": "tombstoned" }));
        assert_eq!(error.message(), "intake 2000: review 1 is tombstoned");
        // The observation the tombstone ended is still there; a replay of it is still a no-op.
        assert!(!observe(b, review(1, 2)).await.fresh);
        let (accepted, tombstoned) = (FeedbackEventState::Accepted, FeedbackEventState::Tombstoned);
        assert_eq!(history(b, None).await, [(accepted, digest(2)), (tombstoned, digest(2))]);
    })
    .await;
}

/// An inbox where another writer records `edit` right after the first read of the log.
struct Interleaved {
    inbox: Rc<dyn DurableInbox<IntakeRecord>>,
    editor: InboxIntakeJournal,
    edit: RefCell<Option<IntakeObservation>>,
}

#[async_trait(?Send)]
impl DurableInbox<IntakeRecord> for Interleaved {
    async fn append(
        &self,
        inbox_id: &str,
        input: InboxAppend<IntakeRecord>,
        options: InboxWriteOptions,
    ) -> Result<InboxAppended<IntakeRecord>> {
        self.inbox.append(inbox_id, input, options).await
    }

    async fn advance(
        &self,
        inbox_id: &str,
        consumer: &str,
        after: i64,
        options: InboxWriteOptions,
    ) -> Result<InboxAdvanced> {
        self.inbox.advance(inbox_id, consumer, after, options).await
    }

    async fn acquire_fence(&self, inbox_id: &str, holder: &str, options: InboxFenceOptions) -> Result<InboxFence> {
        self.inbox.acquire_fence(inbox_id, holder, options).await
    }

    async fn settle_tail(
        &self,
        inbox_id: &str,
        options: InboxSettleOptions,
    ) -> Result<Option<InboxRecord<IntakeRecord>>> {
        self.inbox.settle_tail(inbox_id, options).await
    }

    async fn get(&self, inbox_id: &str, key: &str) -> Result<Option<InboxItem<IntakeRecord>>> {
        self.inbox.get(inbox_id, key).await
    }

    async fn items(&self, inbox_id: &str, query: InboxItemQuery) -> Result<Vec<InboxItem<IntakeRecord>>> {
        self.inbox.items(inbox_id, query).await
    }

    async fn pending(
        &self,
        inbox_id: &str,
        consumer: &str,
        query: InboxItemQuery,
    ) -> Result<Vec<InboxItem<IntakeRecord>>> {
        self.inbox.pending(inbox_id, consumer, query).await
    }

    async fn state(&self, inbox_id: &str) -> Result<InboxState> {
        self.inbox.state(inbox_id).await
    }

    async fn read(&self, inbox_id: &str) -> Result<Vec<InboxRecord<IntakeRecord>>> {
        let records = self.inbox.read(inbox_id).await?;
        let edit = self.edit.take();
        if let Some(edit) = edit {
            self.editor.observe(edit, any()).await?;
        }
        Ok(records)
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.inbox.list().await
    }
}

#[tokio::test(flavor = "local")]
async fn tombstones_the_observation_in_the_log_it_appends_to_even_when_an_edit_lands_mid_write() {
    each(async |b| {
        observe(b, review(1, 1)).await;
        // The tombstoning handle reads the log; before it appends, another writer records an edit.
        let hooked = Rc::new(Interleaved {
            inbox: b.inbox(),
            editor: journal(b),
            edit: RefCell::new(Some(review(1, 2))),
        });
        let tombstone = InboxIntakeJournal::new(hooked.clone()).tombstone(gone(), any()).await;
        assert_eq!(*hooked.edit.borrow(), None);
        // The tombstone stands for the edit, the last observation before it in the log.
        let event = tombstone.unwrap().unwrap().event;
        assert_eq!(event.state, FeedbackEventState::Tombstoned);
        assert_eq!((event.content_digest, event.observation_seq), (digest(2), 2));
        assert_eq!(
            history(b, None).await,
            [
                (FeedbackEventState::Accepted, digest(1)),
                (FeedbackEventState::Accepted, digest(2)),
                (FeedbackEventState::Tombstoned, digest(2)),
            ]
        );
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn writes_at_the_callers_own_revision_or_not_at_all_and_never_retries_it() {
    each(async |b| {
        let journal = journal(b);
        observe(b, review(1, 1)).await;
        let read = next_seq(b).await;
        // Another writer moves the log after the caller's read.
        observe(b, review(2, 1)).await;
        let stale = || json!({ "reason": "moved" });
        let refused = journal.observe(review(3, 1), at(read)).await;
        assert_refused(refused, ErrorCode::RevisionStale, stale());
        let refused = journal.tombstone(gone(), at(read)).await;
        assert_refused(refused, ErrorCode::RevisionStale, stale());
        let refused = journal.write_checkpoint(scan(b, &[]), 0, at(read)).await;
        assert_refused(refused, ErrorCode::RevisionStale, stale());
        assert_eq!(counts(b).await, (2, 0));
        assert_eq!(next_seq(b).await, read + 1);
        let refused = journal.observe(review(3, 1), at(-1)).await;
        assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "seq" }));
        // At the current revision each write goes through.
        let now = next_seq(b).await;
        assert!(journal.observe(review(3, 1), at(now)).await.unwrap().fresh);
        assert!(journal.tombstone(gone(), at(now + 1)).await.unwrap().unwrap().fresh);
        let checkpoint = journal.write_checkpoint(scan(b, &[]), 0, at(now + 2)).await.unwrap();
        assert_eq!(checkpoint.generation, 1);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn writes_checkpoints_after_the_records_they_cover_one_generation_at_a_time() {
    each(async |b| {
        assert_eq!(journal(b).checkpoint(REPO).await.unwrap(), None);
        observe(b, review(1, 1)).await;
        let on_seven = scan(b, &[(7, "a")]);
        let one = journal(b).write_checkpoint(on_seven.clone(), 0, any()).await.unwrap();
        assert_eq!(one.generation, 1);
        // A replay of the same checkpoint returns it; a writer that read generation 0 again cannot write 1.
        let replay = journal(b).write_checkpoint(on_seven.clone(), 0, any()).await.unwrap();
        assert_eq!(replay, one);
        let refused = journal(b).write_checkpoint(scan(b, &[]), 0, any()).await;
        assert_refused(refused, ErrorCode::RetryConflict, json!({}));
        let refused = journal(b).write_checkpoint(on_seven, 5, any()).await;
        let details = json!({ "reason": "checkpoint-moved", "generation": 1, "expectedGeneration": 5 });
        assert_refused(refused, ErrorCode::RetryConflict, details);
        observe(b, review(2, 1)).await;
        journal(b).write_checkpoint(scan(b, &[]), 1, any()).await.unwrap();
        let last = journal(b).checkpoint(REPO).await.unwrap().unwrap();
        assert_eq!((last.generation, last.prs), (2, vec![]));
        assert_eq!(counts(b).await, (2, 2));
        // Checkpoints are never observations, and consumers never see them.
        assert_eq!(native_ids(b).await, [1, 2]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn appends_nothing_for_a_scan_that_read_what_the_last_checkpoint_says_and_still_checks_the_writer() {
    each(async |b| {
        let journal = journal(b);
        let both = scan(b, &[(7, "a"), (8, "a")]);
        let mine = journal.acquire_fence(REPO, "daemon-a", None).await.unwrap();
        let one = journal.write_checkpoint(both.clone(), 0, under(&mine)).await.unwrap();
        let seq = next_seq(b).await;
        // Later scans of the same heads, in any order: the stored checkpoint, and not one more record.
        let later = IntakeScan {
            completed_at: "2027-01-01T00:00:00.000Z".to_owned(),
            ..scan(b, &[(8, "a"), (7, "a")])
        };
        for _ in 0..3 {
            let again = journal.write_checkpoint(later.clone(), 1, under(&mine)).await.unwrap();
            assert_eq!(again, one);
        }
        assert_eq!((counts(b).await.1, next_seq(b).await), (1, seq));
        // It is authorized like a write: the fence, then the guard.
        let guarded = IntakeWriteOptions {
            guard: Some(guard(lease_lost)),
            ..under(&mine)
        };
        let refused = journal.write_checkpoint(later.clone(), 1, guarded).await;
        assert_eq!(refused.unwrap_err().message(), "lease lost");
        let theirs = journal.acquire_fence(REPO, "daemon-b", None).await.unwrap();
        let refused = journal.write_checkpoint(later, 1, under(&mine)).await;
        assert_refused(refused, ErrorCode::RevisionStale, json!({}));
        // A moved head, a pull request gone, and another binding are each a checkpoint of their own.
        let gone = scan(b, &[(7, "a")]);
        let by_another = IntakeScan {
            binding_id: "b2".to_owned(),
            ..gone.clone()
        };
        // Back to heads an earlier checkpoint had is a change from the last one.
        let scans = [scan(b, &[(7, "a"), (8, "b")]), gone, by_another, both.clone()];
        for (generation, scan) in (1..).zip(scans) {
            let next = journal
                .write_checkpoint(scan, generation, under(&theirs))
                .await
                .unwrap();
            assert_eq!(next.generation, generation + 1);
        }
        // A writer that read an older generation is refused, whatever it read.
        let refused = journal.write_checkpoint(both, 1, under(&theirs)).await;
        assert_refused(refused, ErrorCode::RetryConflict, json!({}));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn lets_exactly_one_of_two_writers_that_read_the_same_generation_write_the_next_checkpoint() {
    each(async |b| {
        let write = async |number| {
            let scan = scan(b, &[(number, "a")]);
            journal(b).write_checkpoint(scan, 0, any()).await
        };
        let results = join_all([1, 2, 3].map(write)).await;
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(counts(b).await.1, 1);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn writes_a_bindings_baseline_once_after_its_observations_and_adopts_only_below_its_number() {
    each(async |b| {
        let journal = journal(b);
        assert_eq!(journal.baseline(REPO, "b1").await.unwrap(), None);
        let refused = journal.adopt(adoption(3), any()).await;
        assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "no-baseline" }));
        observe(b, baselined(1)).await;
        let input = baseline(b, 9, &[7, 5, 7]);
        let first = journal.write_baseline(input.clone(), any()).await.unwrap();
        assert!(first.fresh);
        assert_eq!(first.baseline, baseline(b, 9, &[5, 7]));
        // Taken again on resume: the same baseline, whenever it finished, is a replay.
        let later = IntakeBaseline {
            completed_at: "1970-01-01T00:00:00.000Z".to_owned(),
            ..input
        };
        let again = journal.write_baseline(later, any()).await.unwrap();
        assert_eq!((again.fresh, &again.baseline), (false, &first.baseline));
        let refused = journal.write_baseline(baseline(b, 10, &[7, 5, 7]), any()).await;
        assert_refused(refused, ErrorCode::RetryConflict, json!({}));
        assert!(journal.adopt(adoption(3), any()).await.unwrap());
        assert!(!journal.adopt(adoption(3), any()).await.unwrap());
        for pr_number in [7, 10] {
            let refused = journal.adopt(adoption(pr_number), any()).await;
            let details = json!({ "reason": "not-adoptable", "prNumber": pr_number });
            assert_refused(refused, ErrorCode::InboxInvalid, details);
        }
        let view = journal.baseline(REPO, "b1").await.unwrap().unwrap();
        let adopted = vec![3];
        let baseline = first.baseline;
        assert_eq!(view, IntakeBaselineView { baseline, adopted });
        // Another binding of the repository has none; baselines are neither observations nor checkpoints.
        assert_eq!(journal.baseline(REPO, "b2").await.unwrap(), None);
        assert_eq!(counts(b).await, (1, 0));
        assert_eq!(events(b).await.len(), 1);
    })
    .await;
}

async fn pending(b: &Root, consumer: &str) -> Vec<IntakeEntry> {
    journal(b).pending(REPO, consumer, None).await.unwrap()
}

#[tokio::test(flavor = "local")]
async fn gives_each_consumer_its_own_cursor_over_observations_only() {
    each(async |b| {
        let journal = journal(b);
        observe(b, review(1, 1)).await;
        journal.write_checkpoint(scan(b, &[]), 0, any()).await.unwrap();
        observe(b, review(2, 1)).await;
        let router_first = pending(b, "router").await;
        let ids: Vec<i64> = router_first.iter().map(|e| e.event.native_id).collect();
        assert_eq!(ids, [1, 2]);
        let limited = journal.pending(REPO, "router", Some(1)).await.unwrap();
        assert_eq!(limited, router_first[..1]);
        let seq = router_first[0].seq;
        journal.advance(REPO, "router", seq, any()).await.unwrap();
        assert_eq!(pending(b, "router").await, router_first[1..]);
        assert_eq!(pending(b, "coordinator").await, router_first);
        let refused = journal.advance(REPO, "router", -1, any()).await;
        assert_refused(refused, ErrorCode::InboxInvalid, json!({}));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_every_write_from_a_holder_whose_fence_is_no_longer_current() {
    each(async |b| {
        let journal = journal(b);
        let first = journal.acquire_fence(REPO, "daemon-a", None).await.unwrap();
        journal.observe(review(1, 1), under(&first)).await.unwrap();
        let second = journal.acquire_fence(REPO, "daemon-b", None).await.unwrap();
        let refused = journal.observe(review(2, 1), under(&first)).await;
        assert_refused(refused, ErrorCode::RevisionStale, json!({ "reason": "fence-stale" }));
        let refused = journal.observe(review(2, 1), any()).await;
        assert_refused(refused, ErrorCode::RevisionStale, json!({}));
        let refused = journal.write_checkpoint(scan(b, &[]), 0, under(&first)).await;
        assert_refused(refused, ErrorCode::RevisionStale, json!({}));
        let refused = journal.advance(REPO, "router", 0, under(&first)).await;
        assert_refused(refused, ErrorCode::RevisionStale, json!({}));
        assert!(journal.observe(review(2, 1), under(&second)).await.unwrap().fresh);
    })
    .await;
}

// Another writer wrote its whole record and lost the newline (and its acknowledgement). The
// inbox refuses to append behind it (`tail-unsettled`); the journal settles it under the
// caller's own fence and guard and decides the write again against it.
fn log(b: &Root) -> String {
    b.path(&format!("github-{REPO}"))
}

fn unsettled_tail(b: &Root) {
    let text = read(&log(b));
    write(&log(b), text.strip_suffix('\n').unwrap());
}

#[tokio::test(flavor = "local")]
async fn settles_another_writers_unterminated_baseline_then_replays_it_and_adopts_behind_it() {
    let b = &on_file();
    let input = baseline(b, 9, &[5]);
    observe(b, baselined(1)).await;
    let first = journal(b).write_baseline(input.clone(), any()).await.unwrap().baseline;
    unsettled_tail(b);
    // Not committed: readers do not see it yet.
    assert_eq!(journal(b).baseline(REPO, "b1").await.unwrap(), None);
    let replay = journal(b).write_baseline(input, any()).await.unwrap();
    let baseline = first.clone();
    assert_eq!(replay, IntakeBaselined { baseline, fresh: false });
    // Another writer's unterminated observation: an adoption settles it and is appended after it.
    observe(b, baselined(2)).await;
    unsettled_tail(b);
    assert!(journal(b).adopt(adoption(3), any()).await.unwrap());
    let view = IntakeBaselineView {
        baseline: first,
        adopted: vec![3],
    };
    assert_eq!(journal(b).baseline(REPO, "b1").await.unwrap(), Some(view));
    assert_eq!(events(b).await.len(), 2);
}

#[tokio::test(flavor = "local")]
async fn settles_another_writers_unterminated_observation_then_replays_or_writes_behind_it() {
    let b = &on_file();
    observe(b, review(1, 1)).await;
    observe(b, review(2, 1)).await;
    unsettled_tail(b);
    // Not committed: readers do not see it yet.
    assert_eq!(events(b).await.len(), 1);
    assert!(!observe(b, review(2, 1)).await.fresh);
    assert!(read(&log(b)).ends_with('\n'));
    assert_eq!(events(b).await.len(), 2);

    unsettled_tail(b);
    assert!(observe(b, review(3, 1)).await.fresh);
    assert_eq!(native_ids(b).await, [1, 2, 3]);

    unsettled_tail(b);
    journal(b).advance(REPO, "router", 0, any()).await.unwrap();
    assert_eq!(pending(b, "router").await.len(), 2);
}

#[tokio::test(flavor = "local")]
async fn at_the_callers_revision_settles_the_unterminated_tail_and_then_refuses_as_moved() {
    let b = &on_file();
    let fence = journal(b).acquire_fence(REPO, "daemon-a", None).await.unwrap();
    journal(b).observe(review(1, 1), under(&fence)).await.unwrap();
    let read = next_seq(b).await;
    journal(b).observe(review(2, 1), under(&fence)).await.unwrap();
    unsettled_tail(b);
    assert_eq!(next_seq(b).await, read);
    let options = IntakeWriteOptions {
        expected_seq: Some(read),
        ..under(&fence)
    };
    let refused = journal(b).write_checkpoint(scan(b, &[]), 0, options).await;
    assert_refused(refused, ErrorCode::RevisionStale, json!({ "reason": "moved" }));
    // Settled under the caller's fence; the checkpoint was not written.
    assert_eq!(counts(b).await, (2, 0));
    assert_eq!(next_seq(b).await, read + 1);
}

#[tokio::test(flavor = "local")]
async fn settles_an_unterminated_tail_only_under_the_current_fence_or_a_takeover_guard() {
    let b = &on_file();
    let first = journal(b).acquire_fence(REPO, "daemon-a", None).await.unwrap();
    journal(b).observe(review(1, 1), under(&first)).await.unwrap();
    journal(b).observe(review(2, 1), under(&first)).await.unwrap();
    unsettled_tail(b);
    // A new holder with no guard cannot publish the old holder's tail, so it cannot take over.
    let refused = journal(b).acquire_fence(REPO, "daemon-b", None).await;
    assert_refused(refused, ErrorCode::RevisionStale, json!({ "reason": "fence-required" }));
    // A guard that refuses settles nothing.
    let refused = journal(b)
        .acquire_fence(REPO, "daemon-b", Some(guard(lease_lost)))
        .await;
    assert_eq!(refused.unwrap_err().message(), "lease lost");
    assert_eq!(events(b).await.len(), 1);
    // A takeover guard that passes settles the tail, then fences the old holder out.
    let takeover = Some(guard(|| Ok(())));
    let second = journal(b).acquire_fence(REPO, "daemon-b", takeover).await.unwrap();
    assert_eq!(events(b).await.len(), 2);
    let refused = journal(b).observe(review(3, 1), under(&first)).await;
    assert_refused(refused, ErrorCode::RevisionStale, json!({ "reason": "fence-stale" }));
    let fresh = journal(b).observe(review(3, 1), under(&second)).await.unwrap().fresh;
    assert!(fresh);
    assert_eq!(native_ids(b).await, [1, 2, 3]);
}

#[tokio::test(flavor = "local")]
async fn keeps_sources_apart_and_lists_them() {
    each(async |b| {
        observe(b, review(1, 1)).await;
        let elsewhere = IntakeObservation {
            source: FeedbackEventSource {
                repository_id: 3_000,
                ..source("b2")
            },
            ..review(1, 1)
        };
        observe(b, elsewhere).await;
        assert_eq!(journal(b).sources().await.unwrap(), [REPO, 3_000]);
        let theirs = journal(b).events(3_000, IntakeQuery::default()).await.unwrap();
        assert_eq!(theirs.len(), 1);
        assert_eq!(theirs[0].event.observation_seq, 0);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn survives_a_reopen_and_keeps_one_file_per_source_under_intake() {
    let b = &on_file();
    observe(b, review(1, 1)).await;
    journal(b).write_checkpoint(scan(b, &[]), 0, any()).await.unwrap();
    assert_eq!(events(b).await.len(), 1);
    let checkpoint = journal(b).checkpoint(REPO).await.unwrap().unwrap();
    assert_eq!(checkpoint.generation, 1);
    let dir = b.dir.as_ref().unwrap().join(INTAKE_JOURNAL_DIR);
    assert_eq!(names_in(&dir), ["github-2000.jsonl"]);
}

#[tokio::test(flavor = "local")]
async fn never_writes_on_a_read_path() {
    each(async |b| {
        let journal = journal(b);
        observe(b, review(1, 1)).await;
        let before = journal.state(REPO).await.unwrap();
        events(b).await;
        pending(b, "router").await;
        history(b, None).await;
        journal.checkpoint(REPO).await.unwrap();
        journal.baseline(REPO, "b1").await.unwrap();
        journal.events(9_999, IntakeQuery::default()).await.unwrap();
        journal.checkpoint(9_999).await.unwrap();
        assert_eq!(journal.state(REPO).await.unwrap(), before);
        assert_eq!(journal.sources().await.unwrap(), [REPO]);
    })
    .await;
}
