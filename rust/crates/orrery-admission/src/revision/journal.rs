//! The revision journal over a run's protected event log, from packages/engine/src/revision-input.ts:
//! no second payload store or key lifecycle.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Result, Work};
use orrery_model::revision_input::{RevisionReceipt, RevisionState};
use serde::{Deserialize, Serialize};

use super::input::{
    BoundaryStatus, RevisionBoundary, RevisionCommit, RevisionHandoffState, RevisionJournal, RevisionRecord,
    RevisionTransaction, RevisionWork, Stale,
};

/// The payload of one protected revision journal event. Append-only history is the authority,
/// projections are disposable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase")]
#[expect(clippy::large_enum_variant, reason = "a run has a handful of these")]
pub enum RevisionJournalEntry {
    Boundary {
        boundary: RevisionBoundary,
    },
    Commit {
        change: RevisionCommit,
    },
    Transition {
        record: RevisionRecord,
        expected_revision: String,
    },
}

#[async_trait(?Send)]
pub trait RevisionLog {
    /// Must retain/recheck the runtime's actual lease. The adapter is shared with cancellation
    /// and interpreter writes.
    async fn with_run(&self, run_id: &str, work: Work<'_>) -> Result<()>;
    async fn read(&self, run_id: &str) -> Result<Vec<RevisionJournalEntry>>;
    /// Protected payload and public allowlisted marker; a commit marker also projects the
    /// change's decision as the gate answer.
    async fn append(&self, run_id: &str, entry: RevisionJournalEntry) -> Result<()>;
    /// Current authoritative cancellation/target movement, including ordinary gate answers.
    async fn status(&self, run_id: &str, boundary: &RevisionBoundary) -> Result<BoundaryStatus>;
}

pub struct RunRevisionJournal {
    log: Rc<dyn RevisionLog>,
    stale: Stale,
}

impl RunRevisionJournal {
    pub fn new(log: Rc<dyn RevisionLog>, stale: Stale) -> Self {
        RunRevisionJournal { log, stale }
    }
}

#[async_trait(?Send)]
impl RevisionJournal for RunRevisionJournal {
    async fn with_run(&self, run_id: &str, work: RevisionWork<'_>) -> Result<()> {
        let run = async move {
            let mut projection = Projection::default();
            for entry in self.log.read(run_id).await? {
                projection.apply(run_id, &entry).map_err(|Refused| (self.stale)())?;
            }
            let transaction = Transaction {
                run_id: run_id.to_owned(),
                log: self.log.clone(),
                stale: self.stale.clone(),
                projection: RefCell::new(projection),
            };
            work(Rc::new(transaction)).await
        };
        self.log.with_run(run_id, Box::new(|| Box::pin(run))).await
    }
}

/// An entry that does not follow from the ones before it.
struct Refused;

#[derive(Default)]
struct Projection {
    boundaries: HashMap<String, RevisionBoundary>,
    records: HashMap<String, RevisionRecord>,
    operations: HashMap<String, RevisionReceipt>,
}

impl Projection {
    fn apply(&mut self, run_id: &str, entry: &RevisionJournalEntry) -> Result<(), Refused> {
        let record = match entry {
            RevisionJournalEntry::Boundary { boundary } => {
                let id = &boundary.target.destination_id;
                if self.boundaries.contains_key(id) {
                    return Err(Refused);
                }
                self.boundaries.insert(id.clone(), boundary.clone());
                return Ok(());
            }
            RevisionJournalEntry::Commit { change } => &change.record,
            RevisionJournalEntry::Transition { record, .. } => record,
        };
        let receipt = &record.receipt;
        let boundary = self
            .boundaries
            .get_mut(&receipt.target.destination_id)
            .filter(|boundary| receipt.target.run_id == run_id && receipt.attempt_id == boundary.attempt_id)
            .ok_or(Refused)?;
        match entry {
            RevisionJournalEntry::Boundary { .. } => {}
            RevisionJournalEntry::Commit { change } => {
                if self.operations.contains_key(&change.operation_id)
                    || self.records.contains_key(&receipt.revision_id)
                    || boundary.target.expected_revision != receipt.target.expected_revision
                {
                    return Err(Refused);
                }
                if let Some(superseded) = &change.supersedes_revision_id {
                    let previous = self.records.get_mut(superseded).ok_or(Refused)?;
                    if boundary.current_revision_id.as_ref() != Some(superseded)
                        || previous.delivery != RevisionHandoffState::Unclaimed
                        || previous.receipt.state != RevisionState::Pending
                        || change.decision.is_some()
                    {
                        return Err(Refused);
                    }
                    previous.receipt.state = RevisionState::Superseded;
                    previous.receipt.current_revision_id = receipt.revision_id.clone();
                    previous.receipt.expected_revision = receipt.expected_revision.clone();
                } else {
                    let decided = change.decision.as_ref().is_some_and(|decision| {
                        decision.request_id == boundary.target.request_id
                            && decision.step_run_id == boundary.target.step_run_id
                            && decision.answer == boundary.capability.action_id
                    });
                    if boundary.current_revision_id.is_some() || boundary.status != BoundaryStatus::Waiting || !decided
                    {
                        return Err(Refused);
                    }
                    boundary.status = BoundaryStatus::Answered;
                }
                self.operations.insert(change.operation_id.clone(), receipt.clone());
            }
            RevisionJournalEntry::Transition { expected_revision, .. } => {
                let current = self.records.get(&receipt.revision_id);
                if current.is_none_or(|current| current.receipt.expected_revision != *expected_revision) {
                    return Err(Refused);
                }
            }
        }
        boundary.current_revision_id = Some(receipt.revision_id.clone());
        boundary.target.expected_revision = receipt.expected_revision.clone();
        self.records.insert(receipt.revision_id.clone(), record.clone());
        Ok(())
    }
}

struct Transaction {
    run_id: String,
    log: Rc<dyn RevisionLog>,
    stale: Stale,
    projection: RefCell<Projection>,
}

impl Transaction {
    async fn append(&self, entry: RevisionJournalEntry) -> Result<()> {
        // Validate the projection first. On a failed append this transaction is abandoned;
        // every next caller replays the actual durable log, including response-loss commits.
        let applied = self.projection.borrow_mut().apply(&self.run_id, &entry);
        applied.map_err(|Refused| (self.stale)())?;
        self.log.append(&self.run_id, entry).await
    }
}

#[async_trait(?Send)]
impl RevisionTransaction for Transaction {
    async fn boundary(&self, destination_id: &str) -> Result<Option<RevisionBoundary>> {
        let boundary = self.projection.borrow().boundaries.get(destination_id).cloned();
        let Some(mut boundary) = boundary else {
            return Ok(None);
        };
        boundary.status = self.log.status(&self.run_id, &boundary).await?;
        Ok(Some(boundary))
    }

    async fn record(&self, revision_id: &str) -> Result<Option<RevisionRecord>> {
        Ok(self.projection.borrow().records.get(revision_id).cloned())
    }

    async fn committed(&self, operation_id: &str) -> Result<Option<RevisionReceipt>> {
        Ok(self.projection.borrow().operations.get(operation_id).cloned())
    }

    async fn commit(&self, change: RevisionCommit) -> Result<()> {
        self.append(RevisionJournalEntry::Commit { change }).await
    }

    async fn transition(&self, record: RevisionRecord, expected_revision: &str) -> Result<()> {
        let expected_revision = expected_revision.to_owned();
        self.append(RevisionJournalEntry::Transition {
            record,
            expected_revision,
        })
        .await
    }
}
