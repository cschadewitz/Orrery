//! From packages/engine/test/revision-input-journal.test.ts: the actual append-only projection,
//! including replay from authenticated protected execution storage.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::input::{
    BoundaryStatus, RevisionBoundary, RevisionCommit, RevisionDecision, RevisionJournal, RevisionRecord, Stale,
    with_run,
};
use orrery_admission::revision::journal::{RevisionJournalEntry, RevisionLog, RunRevisionJournal};
use orrery_base::{ErrorCode, OrreryError, Result, Work, json};
use orrery_js::json::{from_value, to_value};
use orrery_model::MutationActor;
use orrery_model::revision_input::{RevisionPayload, RevisionState};
use orrery_store::{ExecutionStore, FileExecutionStore};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

fn stale() -> Stale {
    Rc::new(|| OrreryError::new(ErrorCode::RunState, "stale"))
}

struct Log {
    store: RefCell<Rc<FileExecutionStore>>,
    length: Cell<usize>,
}

#[async_trait(?Send)]
impl RevisionLog for Log {
    /// Sequential storage fixture; production supplies the run lease.
    async fn with_run(&self, _: &str, work: Work<'_>) -> Result<()> {
        work().await
    }

    async fn read(&self, _: &str) -> Result<Vec<RevisionJournalEntry>> {
        let store = self.store.borrow().clone();
        let mut entries = Vec::new();
        for n in 0..self.length.get() {
            let entry = store.get_generation(&format!("fixture-{n}")).await?;
            entries.push(from_value(entry.expect("an entry")).unwrap());
        }
        Ok(entries)
    }

    async fn append(&self, _: &str, entry: RevisionJournalEntry) -> Result<()> {
        let store = self.store.borrow().clone();
        let id = format!("fixture-{}", self.length.get());
        store.put_generation(&id, to_value(&entry)).await?;
        self.length.set(self.length.get() + 1);
        Ok(())
    }

    async fn status(&self, _: &str, boundary: &RevisionBoundary) -> Result<BoundaryStatus> {
        Ok(boundary.status)
    }
}

#[test]
fn replays_original_payload_supersession_and_gate_decision_from_protected_records_after_restart() {
    local(async {
        let dir = TempWorkspace::new();
        let store = || RefCell::new(Rc::new(FileExecutionStore::new(dir.path().to_str().unwrap())));
        let log = Rc::new(Log {
            store: store(),
            length: Cell::new(0),
        });
        let boundary: RevisionBoundary = from_value(json!({
            "target": { "runId": "r", "stepRunId": "s", "requestId": "q", "destinationId": "d", "expectedRevision": "v0" },
            "capability": {
                "actionId": "changes",
                "destinationNodeId": "agent",
                "composition": "replace-revision-slot",
                "payload": { "kind": "text", "maxBytes": 100 },
            },
            "destinationDescription": "Agent",
            "attemptId": "a",
            "generationId": "g",
            "workflowRevision": "w",
            "status": "waiting",
        }))
        .unwrap();
        let entry = RevisionJournalEntry::Boundary {
            boundary: boundary.clone(),
        };
        log.append("r", entry).await.unwrap();
        let record: RevisionRecord = from_value(json!({
            "receipt": {
                "revisionId": "one",
                "target": to_value(&boundary.target),
                "attemptId": "a",
                "currentRevisionId": "one",
                "expectedRevision": "v1",
                "state": "pending",
            },
            "payload": { "kind": "text", "text": "PRIVATE-CORRECTION-CONTENT" },
            "delivery": "unclaimed",
            "capability": to_value(&boundary.capability),
            "provenance": {
                "actor": { "principalId": "human" },
                "workspaceId": "workspace",
                "operationId": "op1",
                "source": "human-revision",
                "recordedAt": "now",
            },
        }))
        .unwrap();
        let first: &dyn RevisionJournal = &RunRevisionJournal::new(log.clone(), stale());
        with_run(first, "r", async |tx| {
            tx.commit(RevisionCommit {
                operation_id: "op1".into(),
                record: record.clone(),
                supersedes_revision_id: None,
                decision: Some(RevisionDecision {
                    request_id: "q".into(),
                    step_run_id: "s".into(),
                    answer: "changes".into(),
                    actor: MutationActor {
                        principal_id: "human".into(),
                        credential_id: None,
                        via: None,
                    },
                }),
            })
            .await
        })
        .await
        .unwrap();

        log.store.swap(&store());
        let restarted: &dyn RevisionJournal = &RunRevisionJournal::new(log.clone(), stale());
        with_run(restarted, "r", async |tx| {
            let answered = tx.boundary("d").await?.unwrap();
            assert_eq!(answered.status, BoundaryStatus::Answered);
            assert_eq!(answered.current_revision_id.as_deref(), Some("one"));
            assert_eq!(tx.committed("op1").await?.as_ref(), Some(&record.receipt));
            assert_eq!(tx.record("one").await?.as_ref(), Some(&record));
            let mut replacement = record.clone();
            replacement.receipt.revision_id = "two".into();
            replacement.receipt.current_revision_id = "two".into();
            replacement.receipt.expected_revision = "v2".into();
            replacement.receipt.target.expected_revision = "v1".into();
            replacement.payload = RevisionPayload::Text {
                text: "REPLACEMENT-PRIVATE".into(),
            };
            tx.commit(RevisionCommit {
                operation_id: "op2".into(),
                record: replacement,
                supersedes_revision_id: Some("one".into()),
                decision: None,
            })
            .await
        })
        .await
        .unwrap();

        let again: &dyn RevisionJournal = &RunRevisionJournal::new(log.clone(), stale());
        with_run(again, "r", async |tx| {
            let one = tx.record("one").await?.unwrap();
            assert_eq!(one.payload, record.payload);
            assert_eq!(one.receipt.state, RevisionState::Superseded);
            let two = tx.record("two").await?.unwrap();
            assert_eq!(two.receipt.state, RevisionState::Pending);
            Ok(())
        })
        .await
        .unwrap();

        let files: Vec<_> = std::fs::read_dir(dir.path().join("private-execution"))
            .unwrap()
            .map(|file| file.unwrap().path())
            .collect();
        assert!(files.len() >= 3, "{files:?}");
        for file in files {
            let content = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
            assert!(!content.contains("PRIVATE-CORRECTION-CONTENT"), "{file:?}");
            assert!(!content.contains("REPLACEMENT-PRIVATE"), "{file:?}");
        }
        let decided = |entry: &RevisionJournalEntry| matches!(entry, RevisionJournalEntry::Commit { change } if change.decision.is_some());
        let entries = log.read("r").await.unwrap();
        assert_eq!(entries.iter().filter(|entry| decided(entry)).count(), 1);
    });
}
