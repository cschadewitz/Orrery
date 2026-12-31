//! The store conformance suite (#338) against the backends of this crate: memory and file.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, FakeClock, Json, Result, json};
use orrery_store::{
    ArtifactIndex, Document as _, DocumentQuery, DocumentStore, FILE_STORE_CAPABILITIES, FileArtifactIndex,
    InMemoryDocumentStore, JsonFileDocumentStore, MEMORY_STORE_CAPABILITIES, StoreCapabilityMatrix, Stores,
    as_versioned_document_store, file_stores, memory_stores, query_documents,
};
use pretty_assertions::assert_eq;

use crate::conformance::{Backend, Doc};
use crate::support::{TempDir, assert_code, parse, typed};

struct Memory {
    clock: FakeClock,
    stores: OnceCell<Stores>,
    docs: InMemoryDocumentStore<Doc>,
}

impl Backend for Memory {
    const CAPABILITIES: StoreCapabilityMatrix = MEMORY_STORE_CAPABILITIES;

    fn create() -> Self {
        Memory {
            clock: FakeClock::new(),
            stores: OnceCell::new(),
            docs: InMemoryDocumentStore::new(),
        }
    }

    fn clock(&self) -> &FakeClock {
        &self.clock
    }

    fn stores(&self) -> Stores {
        let open = || memory_stores(Some(Rc::new(self.clock.clone())));
        self.stores.get_or_init(open).clone()
    }

    fn docs(&self) -> Rc<dyn DocumentStore<Doc>> {
        Rc::new(self.docs.clone())
    }

    fn artifact_index(&self) -> Option<Rc<dyn ArtifactIndex>> {
        None
    }

    fn dir(&self) -> Option<&str> {
        None
    }
}

struct Files {
    clock: FakeClock,
    dir: TempDir,
}

impl Backend for Files {
    const CAPABILITIES: StoreCapabilityMatrix = FILE_STORE_CAPABILITIES;

    fn create() -> Self {
        Files {
            clock: FakeClock::new(),
            dir: TempDir::new(),
        }
    }

    fn clock(&self) -> &FakeClock {
        &self.clock
    }

    fn stores(&self) -> Stores {
        file_stores(self.dir.path(), Some(Rc::new(self.clock.clone())), None).unwrap()
    }

    fn docs(&self) -> Rc<dyn DocumentStore<Doc>> {
        Rc::new(JsonFileDocumentStore::new(self.dir.join("docs.json"), parse))
    }

    fn artifact_index(&self) -> Option<Rc<dyn ArtifactIndex>> {
        Some(Rc::new(FileArtifactIndex::new(self.dir.path(), None)))
    }

    fn dir(&self) -> Option<&str> {
        Some(self.dir.path())
    }
}

mod memory {
    conformance_tests!(crate::store_conformance::Memory);
}

mod file {
    conformance_tests!(crate::store_conformance::Files);
}

/// A plain `DocumentStore` (no versioning), which the adapters must still serve.
#[derive(Default)]
struct Plain(std::cell::RefCell<BTreeMap<String, Doc>>);

#[async_trait(?Send)]
impl DocumentStore<Doc> for Plain {
    async fn get(&self, id: &str) -> Result<Option<Doc>> {
        Ok(self.0.borrow().get(id).cloned())
    }

    async fn put(&self, doc: Doc) -> Result<()> {
        self.put_many(vec![doc]).await
    }

    async fn put_many(&self, docs: Vec<Doc>) -> Result<()> {
        let docs = docs.into_iter().map(|doc| (doc.id().to_owned(), doc));
        self.0.borrow_mut().extend(docs);
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.0.borrow_mut().remove(id);
        Ok(())
    }

    async fn list(&self) -> Result<Vec<Doc>> {
        Ok(self.0.borrow().values().rev().cloned().collect())
    }
}

#[tokio::test(flavor = "local")]
async fn a_plain_store_gets_the_same_query_answers_through_the_adapter_as_a_native_one() {
    let docs: Vec<Doc> = ["c", "a", "b", "d"]
        .iter()
        .enumerate()
        .map(|(i, id)| typed(json!({ "id": id, "owner": if i % 2 == 1 { "x" } else { "y" }, "n": 0, "tags": [] })))
        .collect();
    let (plain, native) = (Plain::default(), InMemoryDocumentStore::new());
    plain.put_many(docs.clone()).await.unwrap();
    native.put_many(docs).await.unwrap();
    let query = |limit, after: Option<&str>, r#where: Vec<(&'static str, Json)>| DocumentQuery {
        r#where,
        limit,
        after: after.map(str::to_owned),
    };
    for query in [
        query(None, None, vec![]),
        query(Some(2), None, vec![]),
        query(Some(2), Some("b"), vec![]),
        query(None, None, vec![("owner", json!("x"))]),
    ] {
        let answer = query_documents(&plain, query.clone()).await.unwrap();
        assert_eq!(answer, query_documents(&native, query).await.unwrap());
    }
}

#[test]
fn a_plain_store_is_refused_versioned_access_rather_than_given_a_racy_emulation() {
    let versioned = as_versioned_document_store(Rc::new(Plain::default()));
    let error = assert_code(versioned.map(|_| ()), ErrorCode::NotSupported);
    assert_eq!(
        error.details(),
        json!({ "capability": "document.versioned" }).as_object()
    );
}
