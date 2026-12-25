//! Protected intake payloads (#450, feedback triggers #1852): content-addressed, encrypted and
//! verified, bounded, and written before the journal record that names them. The kill-point cases
//! run one scan in a real child process that kills itself at each boundary (payload, record,
//! checkpoint), then rerun the same scan in a fresh store handle, as a restarted daemon would.
//!
//! The child is this test program itself, started on `scan_writer` below with its directory and
//! boundary in the environment.

use std::process::{Command, Stdio};
use std::rc::Rc;

use orrery_base::{ErrorCode, json};
use orrery_js::json as js;
use orrery_model::{
    FeedbackActor, FeedbackActorType, FeedbackEvent, FeedbackEventKind, FeedbackEventSource, FeedbackEventState,
    FeedbackEventSubject, FeedbackProvider, FeedbackReviewState,
};
use orrery_store::{
    FeedbackPayload, FeedbackPayloadIssueComment, FeedbackPayloadReview, FeedbackPayloadReviewComment,
    INTAKE_PAYLOAD_DIR, INTAKE_PAYLOAD_MAX_BYTES, InMemoryDurableInbox, InMemoryIntakePayloadStore, InboxIntakeJournal,
    IntakeCheckpoint, IntakeCheckpointPrs, IntakeEntry, IntakeJournal, IntakeObservation, IntakePayloadStore,
    IntakeQuery, IntakeScan, IntakeWriteOptions, JsonlDurableInboxOptions, ProtectedIntakePayloadStore,
    StoredIntakePayload, document_version, feedback_content_digest, intake_record_schema, jsonl_intake_journal,
    observe_with_payload,
};
use orrery_sys::protected_file::write_private_json;
use pretty_assertions::assert_eq;

use crate::refusal::assert_refused;
use crate::support::{TempDir, names_in, read, write};

const REPO: i64 = 2_000;
const DIR: &str = "ORRERY_TEST_INTAKE_DIR";
const STOP: &str = "ORRERY_TEST_INTAKE_STOP";

// ------------------------------------------------------------- the scan (fixtures/intake-scan.ts)

fn review(native_id: i64, body: &str) -> FeedbackPayload {
    in_state(native_id, FeedbackReviewState::ChangesRequested, body)
}

fn in_state(native_id: i64, state: FeedbackReviewState, body: &str) -> FeedbackPayload {
    FeedbackPayload::Review(FeedbackPayloadReview {
        native_id,
        state,
        body: body.to_owned(),
    })
}

/// The scan that `scan_writer` journals, shared with the tests that judge what it left.
fn scan() -> [(IntakeObservation, FeedbackPayload); 2] {
    let (asked, commented) = (FeedbackReviewState::ChangesRequested, FeedbackReviewState::Commented);
    [(501, asked, "fix it"), (502, commented, "and this")]
        .map(|(id, state, body)| (observation(id, state), in_state(id, state, body)))
}

fn observation(native_id: i64, state: FeedbackReviewState) -> IntakeObservation {
    IntakeObservation {
        review_state: Some(state),
        ..IntakeObservation::new(
            source(REPO),
            FeedbackEventSubject {
                pr_number: 7,
                pr_node_id: "PR_7".to_owned(),
            },
            FeedbackEventKind::Review,
            native_id,
            FeedbackActor {
                id: 101,
                login: "reviewer".to_owned(),
                r#type: FeedbackActorType::User,
            },
            "c".repeat(40),
            String::new(),
            FeedbackEventState::Accepted,
        )
    }
}

fn source(repository_id: i64) -> FeedbackEventSource {
    FeedbackEventSource {
        provider: FeedbackProvider::Github,
        binding_id: "b1".to_owned(),
        repository_id,
    }
}

fn checkpoint() -> IntakeScan {
    IntakeScan {
        repository_id: REPO,
        binding_id: "b1".to_owned(),
        completed_at: "2026-12-10T00:00:00.000Z".to_owned(),
        prs: vec![IntakeCheckpointPrs {
            number: 7,
            head_sha: "c".repeat(40),
        }],
    }
}

// ------------------------------------------------------------- every store

/// Run `test` on both stores.
async fn each(test: impl AsyncFn(&dyn IntakePayloadStore)) {
    test(&InMemoryIntakePayloadStore::default()).await;
    let dir = TempDir::new();
    test(&ProtectedIntakePayloadStore::new(dir.path())).await;
}

fn memory_journal() -> InboxIntakeJournal {
    InboxIntakeJournal::new(Rc::new(InMemoryDurableInbox::new(intake_record_schema, None)))
}

fn any() -> IntakeWriteOptions {
    IntakeWriteOptions::default()
}

/// The journal event a stored payload belongs to, as a reader would hold it.
fn owner_of(payload: &FeedbackPayload, stored: &StoredIntakePayload) -> FeedbackEvent {
    let (kind, review_state, review_id) = match payload {
        FeedbackPayload::Review(review) => (FeedbackEventKind::Review, Some(review.state), None),
        FeedbackPayload::ReviewComment(comment) => (FeedbackEventKind::ReviewComment, None, comment.review_id),
        FeedbackPayload::IssueComment(_) => (FeedbackEventKind::IssueComment, None, None),
    };
    let described = observation(payload.native_id(), FeedbackReviewState::Commented);
    FeedbackEvent {
        event_id: "iev_1".to_owned(),
        source: described.source,
        subject: described.subject,
        kind,
        native_id: described.native_id,
        review_id,
        review_state,
        actor: described.actor,
        observed_at: "2026-12-10T00:00:00.000Z".to_owned(),
        observation_seq: 0,
        head_sha: described.head_sha,
        content_digest: stored.content_digest.clone(),
        payload_ref: Some(stored.payload_ref.clone()),
        state: described.state,
        reason: None,
    }
}

#[tokio::test(flavor = "local")]
async fn names_a_payload_by_its_content_digest_writes_it_once_and_reads_it_back() {
    each(async |store| {
        let payload = review(501, "please fix");
        let first = store.put(REPO, &payload).await.unwrap();
        assert_eq!(first.content_digest, feedback_content_digest(&payload));
        assert_eq!(
            first.payload_ref,
            format!("github-{REPO}/{}", &first.content_digest[7..])
        );
        assert!(first.fresh);
        let again = store.put(REPO, &payload).await.unwrap();
        let stored = StoredIntakePayload {
            fresh: false,
            ..first.clone()
        };
        assert_eq!(again, stored);
        let read = store.get(&owner_of(&payload, &first)).await.unwrap();
        assert_eq!(read, Some(payload.clone()));
        let zeros = "0".repeat(64);
        let absent = StoredIntakePayload {
            payload_ref: format!("github-{REPO}/{zeros}"),
            content_digest: format!("sha256:{zeros}"),
            fresh: false,
        };
        assert_eq!(store.get(&owner_of(&payload, &absent)).await.unwrap(), None);
        for payload_ref in ["../../etc/passwd", "github-0/", &format!("github-0/{zeros}")] {
            let elsewhere = FeedbackEvent {
                payload_ref: Some(payload_ref.to_owned()),
                ..owner_of(&payload, &first)
            };
            let refused = store.get(&elsewhere).await;
            let error = assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "payload-ref" }));
            assert_eq!(error.message(), "not an intake payload reference");
        }
    })
    .await;
}

fn inline(native_id: i64, review_id: Option<i64>) -> FeedbackPayload {
    FeedbackPayload::ReviewComment(FeedbackPayloadReviewComment {
        review_id,
        line: Some(1),
        ..FeedbackPayloadReviewComment::new(native_id, "a.ts".to_owned(), "x".to_owned())
    })
}

#[tokio::test(flavor = "local")]
async fn reads_a_payload_only_for_the_event_it_belongs_to_checked_before_anything_is_opened() {
    each(async |store| {
        let payload = review(501, "please fix");
        let stored = store.put(REPO, &payload).await.unwrap();
        let other = store.put(REPO, &review(502, "something else")).await.unwrap();
        let elsewhere = store.put(3_000, &payload).await.unwrap();
        let refused = async |event: FeedbackEvent, reason: &str| {
            let refused = store.get(&event).await;
            assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": reason }));
        };
        let owner = || owner_of(&payload, &stored);
        let at = |payload_ref: &str| FeedbackEvent {
            payload_ref: Some(payload_ref.to_owned()),
            ..owner()
        };
        // A reference to another repository's copy of the very same content: refused by the event's repository.
        refused(at(&elsewhere.payload_ref), "payload-ref").await;
        // The event's repository is another one than the reference names.
        let from_another = FeedbackEvent {
            source: source(3_000),
            ..owner()
        };
        refused(from_another, "payload-ref").await;
        // A reference to another payload than the event's recorded digest.
        refused(at(&other.payload_ref), "payload-ref").await;
        let of_another = FeedbackEvent {
            content_digest: other.content_digest,
            ..owner()
        };
        refused(of_another, "payload-ref").await;
        let without = FeedbackEvent {
            payload_ref: None,
            ..owner()
        };
        refused(without, "payload-ref").await;
        // A consistent reference, but the event is another one than the feedback stored under it.
        let another_review = FeedbackEvent {
            native_id: 999,
            ..owner()
        };
        refused(another_review, "payload-mismatch").await;
        let another_state = FeedbackEvent {
            review_state: Some(FeedbackReviewState::Commented),
            ..owner()
        };
        refused(another_state, "payload-mismatch").await;
        let another_kind = FeedbackEvent {
            kind: FeedbackEventKind::IssueComment,
            review_state: None,
            ..owner()
        };
        refused(another_kind, "payload-mismatch").await;

        let inline = inline(7, Some(501));
        let inline_stored = store.put(REPO, &inline).await.unwrap();
        let inline_owner = owner_of(&inline, &inline_stored);
        assert_eq!(store.get(&inline_owner).await.unwrap(), Some(inline.clone()));
        let of_another_review = FeedbackEvent {
            review_id: Some(502),
            ..inline_owner
        };
        refused(of_another_review, "payload-mismatch").await;
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_a_payload_over_the_bound_or_one_that_is_not_feedback_before_writing_anything() {
    each(async |store| {
        let too_large = review(501, &"x".repeat(INTAKE_PAYLOAD_MAX_BYTES));
        let refused = store.put(REPO, &too_large).await;
        let details = json!({ "reason": "payload-too-large", "max": 65_536 });
        assert_refused(refused, ErrorCode::InboxInvalid, details);
        let no_id = review(0, "please fix");
        let no_path =
            FeedbackPayload::ReviewComment(FeedbackPayloadReviewComment::new(1, String::new(), "x".to_owned()));
        let too_long = FeedbackPayload::IssueComment(FeedbackPayloadIssueComment {
            native_id: 1,
            body: "x".repeat(65_537),
        });
        for payload in [no_id, no_path, too_long] {
            let refused = store.put(REPO, &payload).await;
            assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "payload" }));
        }
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn journals_the_payload_first_then_the_record_naming_it() {
    each(async |store| {
        let [(first, payload), (_, second)] = scan();
        let journal = memory_journal();
        let observed = observe_with_payload(&journal, store, first.clone(), &payload, any()).await;
        let event = observed.unwrap().event;
        assert_eq!(event.content_digest, feedback_content_digest(&payload));
        assert_eq!(store.get(&event).await.unwrap(), Some(payload));
        let refused = observe_with_payload(&journal, store, first, &second, any()).await;
        assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "payload" }));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_at_the_write_a_payload_whose_review_state_or_parent_review_is_not_the_observations() {
    each(async |store| {
        let journal = memory_journal();
        let [(first, _), _] = scan();
        // Same kind and id, another state: the observation would say CHANGES_REQUESTED over COMMENTED text.
        let commented = in_state(501, FeedbackReviewState::Commented, "fix it");
        let refused = observe_with_payload(&journal, store, first.clone(), &commented, any()).await;
        assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "payload" }));
        let comment = IntakeObservation {
            kind: FeedbackEventKind::ReviewComment,
            native_id: 9,
            review_state: None,
            review_id: Some(501),
            ..first
        };
        for review_id in [Some(502), None] {
            let of_another = inline(9, review_id);
            let refused = observe_with_payload(&journal, store, comment.clone(), &of_another, any()).await;
            assert_refused(refused, ErrorCode::InboxInvalid, json!({ "reason": "payload" }));
        }
        assert_eq!(events(&journal).await, []);
        let own = observe_with_payload(&journal, store, comment, &inline(9, Some(501)), any()).await;
        assert!(own.unwrap().fresh);
    })
    .await;
}

/// The digests that name the files are the ones the TypeScript store computes.
#[test]
fn a_content_digest_is_the_one_the_typescript_store_gives() {
    let [(_, first), _] = scan();
    assert_eq!(
        feedback_content_digest(&first),
        "sha256:634214375864fb401831cfb43115eb1f839b1419fb12cc450186a09fc2e3161e"
    );
    assert_eq!(
        feedback_content_digest(&inline(7, None)),
        "sha256:0f6ba0e7d745e78307eea83f6044c3b0b95f30eecaad087563818ec595f93c60"
    );
}

// ------------------------------------------------------------- on disk

#[tokio::test(flavor = "local")]
async fn keeps_no_reviewer_text_in_plain_sight_and_refuses_a_payload_that_does_not_match_its_name() {
    let dir = TempDir::new();
    let store = ProtectedIntakePayloadStore::new(dir.path());
    let payload = review(501, "a secret-looking sentence");
    let stored = store.put(REPO, &payload).await.unwrap();
    let source = dir.join(&format!("{INTAKE_PAYLOAD_DIR}/github-{REPO}"));
    let names = names_in(&source);
    let records: Vec<_> = names.iter().filter(|name| name.ends_with(".json")).collect();
    assert_eq!(records, [&format!("{}.json", &stored.content_digest[7..])]);
    let file = format!("{source}/{}", records[0]);
    assert!(!read(&file).contains("secret-looking"));
    // Another payload's record under this name: authenticated by the name, so it is refused.
    let other = store.put(REPO, &review(502, "something else")).await.unwrap();
    write(&file, read(&format!("{source}/{}.json", &other.content_digest[7..])));
    assert!(store.get(&owner_of(&payload, &stored)).await.is_err());
}

/// As a later version could write: authentic, named by its digest, and not what this one knows.
#[tokio::test(flavor = "local")]
async fn refuses_a_stored_payload_with_a_field_the_schema_does_not_know() {
    let dir = TempDir::new();
    let store = ProtectedIntakePayloadStore::new(dir.path());
    let payload = review(501, "please fix");
    let stored = store.put(REPO, &payload).await.unwrap();
    let mut later = js::to_value(&payload);
    later["emphasis"] = json!("strong");
    let digest = document_version(&later);
    let source = dir.join(&format!("{INTAKE_PAYLOAD_DIR}/github-{REPO}"));
    write_private_json(&source, &format!("{digest}.json"), &later)
        .await
        .unwrap();
    let event = FeedbackEvent {
        content_digest: format!("sha256:{digest}"),
        payload_ref: Some(format!("github-{REPO}/{digest}")),
        ..owner_of(&payload, &stored)
    };
    let refused = store.get(&event).await;
    assert_refused(
        refused,
        ErrorCode::InboxInvalid,
        json!({ "reason": "payload-mismatch" }),
    );
}

// ------------------------------------------------------------- kill points (fixtures/intake-scan-writer.ts)

struct Handles {
    journal: InboxIntakeJournal,
    payloads: ProtectedIntakePayloadStore,
}

/// Fresh handles on the store: what a process that starts has.
fn open(dir: &str) -> Handles {
    Handles {
        journal: jsonl_intake_journal(dir, JsonlDurableInboxOptions::default()),
        payloads: ProtectedIntakePayloadStore::new(dir),
    }
}

async fn events(journal: &InboxIntakeJournal) -> Vec<IntakeEntry> {
    journal.events(REPO, IntakeQuery::default()).await.unwrap()
}

/// One intake scan: two reviews (payload, then record, each), then the scan's checkpoint. `stop`
/// names the boundary where the process kills itself; a kill runs no destructor, so the store holds
/// exactly what a crash there leaves.
async fn run_scan(dir: &str, stop: &str) -> Vec<bool> {
    let die_at = |at: &str| {
        if stop == at {
            std::process::abort();
        }
    };
    let Handles { journal, payloads } = open(dir);
    let mut fresh = vec![];
    for (observation, payload) in scan() {
        if stop == "after-payload" {
            payloads.put(REPO, &payload).await.unwrap();
        }
        die_at("after-payload");
        let observed = observe_with_payload(&journal, &payloads, observation, &payload, any()).await;
        fresh.push(observed.unwrap().fresh);
    }
    die_at("after-record");
    let last = journal.checkpoint(REPO).await.unwrap();
    let generation = last.map_or(0, |last| last.generation);
    let written = journal.write_checkpoint(checkpoint(), generation, any()).await;
    written.unwrap();
    die_at("after-checkpoint");
    fresh
}

#[tokio::test(flavor = "local")]
async fn scan_writer() {
    if let (Ok(dir), Ok(stop)) = (std::env::var(DIR), std::env::var(STOP)) {
        run_scan(&dir, &stop).await;
    }
}

/// Run the scan in its own process. Whether it was killed.
fn scan_in_child(dir: &TempDir, stop: &str) -> bool {
    let writer = format!("{}::scan_writer", module_path!().split_once("::").unwrap().1);
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &writer])
        .env(DIR, dir.path())
        .env(STOP, stop)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    // A test that failed exits with 101.
    assert_ne!(status.code(), Some(101), "{status}");
    !status.success()
}

/// What every boundary must leave: no checkpoint without both records, and every record's payload readable.
async fn consistent(dir: &TempDir) -> (usize, Option<IntakeCheckpoint>) {
    let Handles { journal, payloads } = open(dir.path());
    let events = events(&journal).await;
    let checkpoint = journal.checkpoint(REPO).await.unwrap();
    if checkpoint.is_some() {
        let ids: Vec<i64> = events.iter().map(|e| e.event.native_id).collect();
        assert_eq!(ids, [501, 502]);
    }
    for IntakeEntry { event, .. } in &events {
        assert!(payloads.get(event).await.unwrap().is_some());
    }
    (events.len(), checkpoint)
}

#[tokio::test(flavor = "local")]
async fn killed_after_the_payload_an_orphan_payload_no_record_no_checkpoint_the_rescan_journals_both() {
    let dir = TempDir::new();
    assert!(scan_in_child(&dir, "after-payload"));
    assert_eq!(consistent(&dir).await, (0, None));
    let orphans = names_in(&dir.join(&format!("{INTAKE_PAYLOAD_DIR}/github-{REPO}")));
    assert_eq!(orphans.iter().filter(|name| name.ends_with(".json")).count(), 1);
    assert_eq!(run_scan(dir.path(), "none").await, [true, true]);
    let entries = events(&open(dir.path()).journal).await;
    let seqs: Vec<i64> = entries.iter().map(|e| e.event.observation_seq).collect();
    assert_eq!(seqs, [0, 1]);
    assert_eq!(consistent(&dir).await.1.unwrap().generation, 1);
}

#[tokio::test(flavor = "local")]
async fn killed_after_the_records_both_records_no_checkpoint_the_rescan_adds_nothing_but_the_checkpoint() {
    let dir = TempDir::new();
    assert!(scan_in_child(&dir, "after-record"));
    assert_eq!(consistent(&dir).await, (2, None));
    assert_eq!(run_scan(dir.path(), "none").await, [false, false]);
    let (records, checkpoint) = consistent(&dir).await;
    assert_eq!((records, checkpoint.unwrap().generation), (2, 1));
}

#[tokio::test(flavor = "local")]
async fn killed_after_the_checkpoint_everything_the_rescan_reads_the_same_and_adds_nothing() {
    let dir = TempDir::new();
    assert!(scan_in_child(&dir, "after-checkpoint"));
    let left = consistent(&dir).await;
    assert_eq!(left.1.as_ref().unwrap().generation, 1);
    assert_eq!(run_scan(dir.path(), "none").await, [false, false]);
    assert_eq!(consistent(&dir).await, left);
}

#[tokio::test(flavor = "local")]
async fn without_a_crash_the_scan_completes_in_the_child() {
    let dir = TempDir::new();
    assert!(!scan_in_child(&dir, "none"));
    assert_eq!(consistent(&dir).await.1.unwrap().generation, 1);
}

#[test]
fn a_payload_keeps_a_null_review_and_line_and_leaves_out_an_absent_reply() {
    let comment = FeedbackPayloadReviewComment::new(7, "a.ts".to_owned(), "x".to_owned());
    let text = js::stringify(&FeedbackPayload::ReviewComment(comment));
    assert_eq!(
        text,
        r#"{"kind":"review_comment","nativeId":7,"reviewId":null,"path":"a.ts","line":null,"body":"x"}"#
    );
}
