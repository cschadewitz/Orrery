//! One collection of versioned documents in memory, until the store's own is ported.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::Result;
use orrery_store::{
    ConditionalWriteResult, Document, DocumentPage, DocumentQuery, DocumentStore, VersionedDocument,
    VersionedDocumentStore, document_version, page_documents,
};

pub struct MemoryDocuments<T>(RefCell<IndexMap<String, T>>);

impl<T: Document> MemoryDocuments<T> {
    pub fn collection() -> Rc<dyn VersionedDocumentStore<T>> {
        Rc::new(MemoryDocuments(RefCell::default()))
    }

    fn stored(&self, id: &str) -> Option<VersionedDocument<T>> {
        let doc = self.0.borrow().get(id)?.clone();
        let version = document_version(&doc);
        Some(VersionedDocument { doc, version })
    }

    /// What is stored now, when it is not at `expected`.
    fn conflict(&self, id: &str, expected: Option<&str>) -> Option<ConditionalWriteResult<T>> {
        let current = self.stored(id);
        let version = current.as_ref().map(|current| current.version.as_str());
        (version != expected).then_some(ConditionalWriteResult::Conflict { current })
    }
}

#[async_trait(?Send)]
impl<T: Document> DocumentStore<T> for MemoryDocuments<T> {
    async fn get(&self, id: &str) -> Result<Option<T>> {
        Ok(self.0.borrow().get(id).cloned())
    }

    async fn put(&self, doc: T) -> Result<()> {
        self.0.borrow_mut().insert(doc.id().to_owned(), doc);
        Ok(())
    }

    async fn put_many(&self, docs: Vec<T>) -> Result<()> {
        for doc in docs {
            self.put(doc).await?;
        }
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.0.borrow_mut().shift_remove(id);
        Ok(())
    }

    async fn list(&self) -> Result<Vec<T>> {
        Ok(self.0.borrow().values().cloned().collect())
    }
}

#[async_trait(?Send)]
impl<T: Document> VersionedDocumentStore<T> for MemoryDocuments<T> {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<T>>> {
        Ok(self.stored(id))
    }

    async fn put_if_version(&self, doc: T, expected: Option<&str>) -> Result<ConditionalWriteResult<T>> {
        if let Some(conflict) = self.conflict(doc.id(), expected) {
            return Ok(conflict);
        }
        let version = document_version(&doc);
        self.put(doc).await?;
        Ok(ConditionalWriteResult::Written(Some(version)))
    }

    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<ConditionalWriteResult<T>> {
        if let Some(conflict) = self.conflict(id, Some(expected)) {
            return Ok(conflict);
        }
        self.delete(id).await?;
        Ok(ConditionalWriteResult::Written(None))
    }

    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<T>> {
        page_documents(self.list().await?, &query)
    }
}
