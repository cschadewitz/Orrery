//! What the tests of the reconciler and of the poller share: a journal and a payload store in
//! memory, and the reads they check.

use std::rc::Rc;

use orrery_base::iso_from_ms;
use orrery_model::{FeedbackEvent, FeedbackEventKind, FeedbackEventState};
use orrery_store::{
    InMemoryDurableInbox, InboxIntakeJournal, IntakeBaseline, IntakeJournal, IntakeQuery, IntakeWriteOptions,
    intake_record_schema,
};

pub const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
pub const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccc";

pub fn memory_journal() -> Rc<InboxIntakeJournal> {
    let inbox = InMemoryDurableInbox::new(intake_record_schema, None);
    Rc::new(InboxIntakeJournal::new(Rc::new(inbox)))
}

pub fn any() -> IntakeWriteOptions {
    IntakeWriteOptions::default()
}

pub async fn events(journal: &dyn IntakeJournal, repository_id: i64) -> Vec<FeedbackEvent> {
    let entries = journal.events(repository_id, IntakeQuery::default()).await.unwrap();
    entries.into_iter().map(|entry| entry.event).collect()
}

pub async fn states(journal: &dyn IntakeJournal, repository_id: i64) -> Vec<FeedbackEventState> {
    let events = events(journal, repository_id).await;
    events.into_iter().map(|event| event.state).collect()
}

/// The states one review went through, for one binding or for all.
pub async fn review_states(
    journal: &dyn IntakeJournal,
    repository_id: i64,
    review_id: i64,
    binding_id: Option<&str>,
) -> Vec<FeedbackEventState> {
    let history = journal.history(repository_id, FeedbackEventKind::Review, review_id, binding_id);
    history.await.unwrap().into_iter().map(|event| event.state).collect()
}

/// The baseline of a binding enrolled when the repository had no pull request: everything after is new.
pub async fn enroll_empty(journal: &dyn IntakeJournal, repository_id: i64, binding_id: &str, now: i64) {
    let baseline = IntakeBaseline {
        repository_id,
        binding_id: binding_id.to_owned(),
        max_pr_number: 0,
        pr_numbers: vec![],
        completed_at: iso_from_ms(now),
    };
    journal.write_baseline(baseline, any()).await.unwrap();
}
