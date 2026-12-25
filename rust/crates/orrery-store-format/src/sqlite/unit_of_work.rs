//! A metadata unit of work on SQLite (#339): several collections commit together or not at all.
//!
//! SQLite is called synchronously and the work is not synchronous, so the transaction cannot stay open
//! while the work awaits: every other operation on the connection would run inside it, and work that
//! awaited anything slow would hold the database's single write lock for that long. The unit of work is
//! optimistic instead:
//!
//! - the work's writes are staged in memory and its reads see them on top of committed state;
//! - every committed version it read is recorded (a document's version, or "absent"), and every
//!   collection it listed or queried has its write counter recorded;
//! - at the end, one immediate transaction checks that nothing it read has changed and applies every
//!   staged write. Anything changed is `REVISION_STALE` with `details.unitOfWork`, nothing is written,
//!   and the caller may run the work again on fresh state.
//!
//! Work that fails writes nothing. That is serializable for what the work read: a commit is refused
//! rather than applied over a write the work never saw.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, finish, json};
use orrery_model::{Decision, Dependency, Plan, Request, Risk, WorkItem};
use orrery_schema::Parse;
use orrery_store::{
    ConditionalWriteResult, Document, DocumentPage, DocumentQuery, DocumentStore, DocumentVersion, MetadataCollections,
    MetadataWork, UnitOfWork, VersionedDocument, VersionedDocumentStore, page_documents,
};
use rusqlite::Connection;

use super::database::SqliteDatabase;
use super::documents::SqliteCollection;

enum Staged<T> {
    Put(T),
    Delete,
}

/// What the work saw of one collection.
#[derive(Default)]
struct Seen {
    /// Each document read, with its version or `None` for "absent".
    reads: IndexMap<String, Option<DocumentVersion>>,
    /// The write counter when the collection was first listed or queried.
    counter: Option<i64>,
}

struct View<T> {
    collection: SqliteCollection<T>,
    /// Staged writes by id, in the order they were last made.
    staged: RefCell<IndexMap<String, Staged<T>>>,
    seen: RefCell<Seen>,
    /// Shared by the unit's collections: the work is over.
    done: Rc<Cell<bool>>,
}

/// One collection of a unit at its commit.
trait Commit {
    fn writes(&self) -> bool;
    /// Fails when a document the work read is not as it was read.
    fn check_reads(&self, db: &Connection) -> Result<()>;
    /// Fails when a collection the work listed has been written to since.
    fn check_scan(&self, db: &Connection) -> Result<()>;
    fn apply(&self, db: &Connection) -> Result<()>;
}

fn stale(details: orrery_base::Json) -> OrreryError {
    let message = "metadata read by this unit of work changed before it committed";
    OrreryError::new(ErrorCode::RevisionStale, message).with_details(details)
}

impl<T: Document + Parse> Commit for View<T> {
    fn writes(&self) -> bool {
        !self.staged.borrow().is_empty()
    }

    fn check_reads(&self, db: &Connection) -> Result<()> {
        for (id, version) in &self.seen.borrow().reads {
            let now = self.collection.versioned_sync(db, id)?.map(|now| now.version);
            if now != *version {
                return Err(stale(
                    json!({ "unitOfWork": true, "collection": self.collection.name, "id": id }),
                ));
            }
        }
        Ok(())
    }

    fn check_scan(&self, db: &Connection) -> Result<()> {
        let counter = self.seen.borrow().counter;
        if counter.is_some() && counter != Some(self.collection.counter_sync(db)?) {
            return Err(stale(json!({ "unitOfWork": true, "collection": self.collection.name })));
        }
        Ok(())
    }

    fn apply(&self, db: &Connection) -> Result<()> {
        for (id, staged) in &*self.staged.borrow() {
            match staged {
                Staged::Put(doc) => self.collection.put_sync(db, doc)?,
                Staged::Delete => self.collection.delete_sync(db, id)?,
            }
        }
        self.collection.bump_sync(db)
    }
}

struct StagedCollection<T>(Rc<View<T>>);

impl<T: Document + Parse> StagedCollection<T> {
    fn live(&self) -> Result<()> {
        if self.0.done.get() {
            let message = "this unit of work has already finished";
            return Err(OrreryError::new(ErrorCode::StoreWrite, message));
        }
        Ok(())
    }

    /// The committed document, recording what was seen.
    async fn committed(&self, id: &str) -> Result<Option<VersionedDocument<T>>> {
        let collection = &self.0.collection;
        let current = collection.db.read(|db| collection.versioned_sync(db, id)).await?;
        let version = current.as_ref().map(|current| current.version.clone());
        let mut seen = self.0.seen.borrow_mut();
        seen.reads.entry(id.to_owned()).or_insert(version);
        Ok(current)
    }

    async fn current(&self, id: &str) -> Result<Option<VersionedDocument<T>>> {
        let staged = match self.0.staged.borrow().get(id) {
            Some(Staged::Put(doc)) => Some(Some(doc.clone())),
            Some(Staged::Delete) => Some(None),
            None => None,
        };
        // Read even when staged, so the commit notices a concurrent change to the committed row.
        let committed = self.committed(id).await?;
        let Some(staged) = staged else { return Ok(committed) };
        let Some(doc) = staged else { return Ok(None) };
        let version = self.0.collection.version_of(&doc)?;
        Ok(Some(VersionedDocument { doc, version }))
    }

    async fn all(&self) -> Result<Vec<T>> {
        let collection = &self.0.collection;
        let read = |db: &Connection| Ok((collection.list_sync(db)?, collection.counter_sync(db)?));
        let (rows, counter) = collection.db.read(read).await?;
        self.0.seen.borrow_mut().counter.get_or_insert(counter);
        let mut docs: IndexMap<_, _> = rows.into_iter().map(|doc| (doc.id().to_owned(), doc)).collect();
        for (id, staged) in &*self.0.staged.borrow() {
            match staged {
                Staged::Put(doc) => docs.insert(id.clone(), doc.clone()),
                Staged::Delete => docs.shift_remove(id),
            };
        }
        Ok(docs.into_values().collect())
    }

    fn stage(&self, id: String, write: Staged<T>) {
        let mut staged = self.0.staged.borrow_mut();
        staged.shift_remove(&id);
        staged.insert(id, write);
    }
}

#[async_trait(?Send)]
impl<T: Document + Parse> DocumentStore<T> for StagedCollection<T> {
    fn versioned(&self) -> Option<Rc<dyn VersionedDocumentStore<T>>> {
        Some(Rc::new(StagedCollection(self.0.clone())))
    }

    async fn get(&self, id: &str) -> Result<Option<T>> {
        Ok(self.get_versioned(id).await?.map(|current| current.doc))
    }

    async fn put(&self, doc: T) -> Result<()> {
        self.put_many(vec![doc]).await
    }

    async fn put_many(&self, docs: Vec<T>) -> Result<()> {
        self.live()?;
        for doc in docs {
            self.stage(doc.id().to_owned(), Staged::Put(doc));
        }
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.live()?;
        self.stage(id.to_owned(), Staged::Delete);
        Ok(())
    }

    async fn list(&self) -> Result<Vec<T>> {
        self.live()?;
        self.all().await
    }
}

#[async_trait(?Send)]
impl<T: Document + Parse> VersionedDocumentStore<T> for StagedCollection<T> {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<T>>> {
        self.live()?;
        self.current(id).await
    }

    async fn put_if_version(&self, doc: T, expected: Option<&str>) -> Result<ConditionalWriteResult<T>> {
        self.live()?;
        let current = self.current(doc.id()).await?;
        if current.as_ref().map(|current| &*current.version) != expected {
            return Ok(ConditionalWriteResult::Conflict { current });
        }
        let version = self.0.collection.version_of(&doc)?;
        self.stage(doc.id().to_owned(), Staged::Put(doc));
        Ok(ConditionalWriteResult::Written(Some(version)))
    }

    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<ConditionalWriteResult<T>> {
        self.live()?;
        let current = self.current(id).await?;
        if current.as_ref().map(|current| &*current.version) != Some(expected) {
            return Ok(ConditionalWriteResult::Conflict { current });
        }
        self.stage(id.to_owned(), Staged::Delete);
        Ok(ConditionalWriteResult::Written(None))
    }

    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<T>> {
        self.live()?;
        page_documents(self.all().await?, &query)
    }
}

/// `sqliteUnitOfWork(db, collections)`
pub struct SqliteUnitOfWork {
    pub db: SqliteDatabase,
    pub requests: SqliteCollection<Request>,
    pub work_items: SqliteCollection<WorkItem>,
    pub plans: SqliteCollection<Plan>,
    pub dependencies: SqliteCollection<Dependency>,
    pub risks: SqliteCollection<Risk>,
    pub decisions: SqliteCollection<Decision>,
}

/// The collections of one run of a unit of work.
#[derive(Default)]
struct Transaction {
    views: Vec<Rc<dyn Commit>>,
    done: Rc<Cell<bool>>,
}

impl Transaction {
    fn view<T: Document + Parse>(&mut self, collection: &SqliteCollection<T>) -> Rc<dyn DocumentStore<T>> {
        let view = Rc::new(View {
            collection: collection.clone(),
            staged: RefCell::default(),
            seen: RefCell::default(),
            done: self.done.clone(),
        });
        self.views.push(view.clone());
        Rc::new(StagedCollection(view))
    }

    /// Write what is staged, unless another writer changed something that was read.
    async fn commit(&self, db: &SqliteDatabase) -> Result<()> {
        db.write(|db| {
            self.views.iter().try_for_each(|view| view.check_reads(db))?;
            self.views.iter().try_for_each(|view| view.check_scan(db))?;
            let mut written = self.views.iter().filter(|view| view.writes());
            written.try_for_each(|view| view.apply(db))
        })
        .await
    }
}

/// Ends the work's access to its collections, however the work ends.
struct Finished(Rc<Cell<bool>>);

impl Drop for Finished {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

#[async_trait(?Send)]
impl UnitOfWork for SqliteUnitOfWork {
    async fn run(&self, work: MetadataWork<'_>) -> Result<()> {
        let mut tx = Transaction::default();
        let collections = MetadataCollections {
            requests: tx.view(&self.requests),
            work_items: tx.view(&self.work_items),
            plans: tx.view(&self.plans),
            dependencies: tx.view(&self.dependencies),
            risks: tx.view(&self.risks),
            decisions: tx.view(&self.decisions),
        };
        let finished = Finished(tx.done.clone());
        work(collections).await?;
        drop(finished);
        if !tx.views.iter().any(|view| view.writes()) {
            return Ok(());
        }
        let db = self.db.clone();
        finish(async move { tx.commit(&db).await }).await
    }
}

#[cfg(test)]
mod tests {
    use orrery_base::Json;
    use orrery_schema::ZodError;
    use orrery_testkit::local;
    use pretty_assertions::assert_eq;
    use serde::{Deserialize, Serialize};

    use super::super::database::SqliteOptions;
    use super::super::documents::{SqliteDocumentStore, bump_collection, put_document};
    use super::*;

    thread_local! {
        /// Runs the next time a stored [`Probe`] is read, once.
        static BETWEEN_READS: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct Probe {
        id: String,
    }

    impl Probe {
        fn new(id: &str) -> Self {
            Probe { id: id.to_owned() }
        }
    }

    impl Document for Probe {
        fn id(&self) -> &str {
            &self.id
        }
    }

    impl Parse for Probe {
        fn parse(value: &Json) -> Result<Self, ZodError> {
            if let Some(run) = BETWEEN_READS.take() {
                run();
            }
            Ok(Probe::new(value["id"].as_str().unwrap()))
        }
    }

    /// From sqlite-store.test.ts: "a list sees rows and the write counter in one snapshot, even when
    /// another connection commits between them".
    #[test]
    fn a_list_sees_rows_and_the_write_counter_in_one_snapshot_even_when_another_commits_between_them() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("metadata.sqlite");
        let db = SqliteDatabase::new(file.to_str().unwrap(), SqliteOptions::default()).unwrap();
        let store = SqliteDocumentStore::<Probe>::new(db.clone(), "probes");
        let other = Connection::open(file).unwrap();
        local(async {
            store.put(Probe::new("first")).await.unwrap();
            let mut tx = Transaction::default();
            let probes = tx.view(&store.collection);
            // Another process commits a document right after this connection has read the rows and
            // before it reads the counter: the two reads must still describe one state.
            BETWEEN_READS.set(Some(Box::new(move || {
                other.execute_batch("BEGIN IMMEDIATE").unwrap();
                put_document(&other, "probes", "other", r#"{"id":"other"}"#).unwrap();
                bump_collection(&other, "probes").unwrap();
                other.execute_batch("COMMIT").unwrap();
            })));
            assert_eq!(probes.list().await.unwrap(), [Probe::new("first")]);
            assert!(BETWEEN_READS.take().is_none());
            probes.put(Probe::new("staged")).await.unwrap();
            assert!(tx.commit(&db).await.unwrap_err().is(ErrorCode::RevisionStale));
            assert_eq!(store.list().await.unwrap(), [Probe::new("first"), Probe::new("other")]);
        });
        db.close();
    }
}
