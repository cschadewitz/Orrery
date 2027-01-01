//! The lane fence and the comment tag key (#2152). In TypeScript these are tested with the pipeline
//! (packages/cli/test/feedback-pipeline-2152.test.ts).

use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join;
use orrery_base::{ErrorCode, Result, json};
use orrery_store::{
    ConditionalWriteResult, DocumentPage, DocumentQuery, DocumentStore, FEEDBACK_EFFECT_KEY_FILE,
    InMemoryDocumentStore, StoredFeedbackFence, VersionedDocument, VersionedDocumentStore, feedback_effect_key,
    next_feedback_fence, stored_feedback_fence_schema,
};
use pretty_assertions::assert_eq;

use crate::refusal::assert_refused;
use crate::support::{TempDir, names_in, write};

#[tokio::test(flavor = "local")]
async fn takes_one_more_than_the_last_fence_each_time() {
    let store = Rc::new(InMemoryDocumentStore::new());
    for fence in 1..4 {
        assert_eq!(next_feedback_fence(&*store).await.unwrap(), fence);
    }
    assert_eq!(
        store.get("dispatch").await.unwrap(),
        Some(StoredFeedbackFence { fence: 3 })
    );
}

/// Another holder takes a fence between the read and the write.
struct Raced(Rc<dyn VersionedDocumentStore<StoredFeedbackFence>>);

#[async_trait(?Send)]
impl DocumentStore<StoredFeedbackFence> for Raced {
    async fn get(&self, id: &str) -> Result<Option<StoredFeedbackFence>> {
        self.0.get(id).await
    }

    async fn put(&self, doc: StoredFeedbackFence) -> Result<()> {
        self.0.put(doc).await
    }

    async fn put_many(&self, docs: Vec<StoredFeedbackFence>) -> Result<()> {
        self.0.put_many(docs).await
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.0.delete(id).await
    }

    async fn list(&self) -> Result<Vec<StoredFeedbackFence>> {
        self.0.list().await
    }
}

#[async_trait(?Send)]
impl VersionedDocumentStore<StoredFeedbackFence> for Raced {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<StoredFeedbackFence>>> {
        let read = self.0.get_versioned(id).await;
        next_feedback_fence(&*self.0).await?;
        read
    }

    async fn put_if_version(
        &self,
        doc: StoredFeedbackFence,
        expected: Option<&str>,
    ) -> Result<ConditionalWriteResult<StoredFeedbackFence>> {
        self.0.put_if_version(doc, expected).await
    }

    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<ConditionalWriteResult<StoredFeedbackFence>> {
        self.0.delete_if_version(id, expected).await
    }

    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<StoredFeedbackFence>> {
        self.0.query(query).await
    }
}

#[tokio::test(flavor = "local")]
async fn takes_nothing_when_another_holder_moved_the_fence() {
    let store = Rc::new(InMemoryDocumentStore::new());
    let refused = next_feedback_fence(&Raced(store.clone())).await;
    let error = assert_refused(refused, ErrorCode::RevisionStale, json!({ "reason": "moved" }));
    assert_eq!(error.message(), "the feedback lane fence moved while it was taken");
    assert_eq!(
        store.get("dispatch").await.unwrap(),
        Some(StoredFeedbackFence { fence: 1 })
    );
}

#[test]
fn a_stored_fence_is_a_positive_whole_number() {
    let stored = |fence| stored_feedback_fence_schema(json!({ "id": "dispatch", "fence": fence }));
    assert_eq!(stored(7).unwrap(), StoredFeedbackFence { fence: 7 });
    assert!(stored(0).is_err());
}

#[tokio::test(flavor = "local")]
async fn keeps_one_comment_tag_key_owner_only_and_refuses_a_damaged_one() {
    let root = TempDir::new();
    let dir = root.join("auth");
    let key = feedback_effect_key(&dir).await.unwrap();
    assert_ne!(key, [0; 32]);
    assert_eq!(feedback_effect_key(&dir).await.unwrap(), key);
    let race = root.join("race");
    let (a, b) = join(feedback_effect_key(&race), feedback_effect_key(&race)).await;
    assert_eq!(a.unwrap(), b.unwrap());
    assert_eq!(names_in(&race), [FEEDBACK_EFFECT_KEY_FILE]);
    let file = root.join("auth/feedback-effect-key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &str| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&file), mode(&dir)), (0o600, 0o700));
    }
    write(&file, "short");
    let refused = feedback_effect_key(&dir).await;
    let error = assert_refused(refused, ErrorCode::ConfigInvalid, json!({}));
    assert_eq!(error.message(), "feedback-effect-key is not a 32-byte key");
}
