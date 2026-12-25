//! Document collections in SQLite (#339): one row per document in the shared `documents` table.
//!
//! Every write is one immediate transaction, so a `put_many` is all-or-nothing to every reader (in this
//! process or another) and a compare-and-swap's check and write cannot be separated. A document's
//! version is the same content hash the other backends use ([`document_version`] of the document as it
//! parses back from JSON), computed on read, so nothing extra is stored and a version means the same
//! thing whichever backend produced it.

use std::marker::PhantomData;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, OrreryError, Result, finish};
use orrery_js::json as js;
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_js::string::{self, to_utf8};
use orrery_schema::Parse;
use orrery_store::{
    ConditionalWriteResult, Document, DocumentPage, DocumentQuery, DocumentStore, DocumentVersion, VersionedDocument,
    VersionedDocumentStore, document_version, page_documents,
};
use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};

use super::database::{SqliteDatabase, column, execute};
use super::parse_body;

/// The id as fixed-width UTF-16 code units, so byte order is code-unit order.
pub fn sort_key(id: &str) -> String {
    string::units(id).iter().map(|unit| format!("{unit:04x}")).collect()
}

fn is_field(name: &str) -> bool {
    let mut letters = name.bytes();
    let starts = |byte: u8| byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$';
    letters.next().is_some_and(starts) && letters.all(|byte| starts(byte) || byte.is_ascii_digit())
}

/// Store a document's JSON, which its collection's schema has accepted. Shared with import.
pub(super) fn put_document(db: &Connection, collection: &str, id: &str, body: &str) -> Result<()> {
    let sql = "INSERT INTO documents (collection, id, sort_key, body) VALUES (?, ?, ?, ?) \
               ON CONFLICT (collection, id) DO UPDATE SET body = excluded.body";
    execute(db, sql, params![collection, to_utf8(id), sort_key(id), body])
}

pub(super) fn bump_collection(db: &Connection, collection: &str) -> Result<()> {
    let sql = "INSERT INTO collection_versions (collection, counter) VALUES (?, 1) \
               ON CONFLICT (collection) DO UPDATE SET counter = counter + 1";
    execute(db, sql, [collection])
}

/// The synchronous operations on one collection, usable inside a transaction. The store's async methods
/// wrap these in [`SqliteDatabase::read`] and [`SqliteDatabase::write`]; a unit of work calls them
/// directly in its commit transaction.
pub struct SqliteCollection<T> {
    pub db: SqliteDatabase,
    pub name: &'static str,
    documents: PhantomData<fn() -> T>,
}

impl<T> Clone for SqliteCollection<T> {
    fn clone(&self) -> Self {
        SqliteCollection {
            db: self.db.clone(),
            ..*self
        }
    }
}

impl<T: Document + Parse> SqliteCollection<T> {
    pub fn new(db: SqliteDatabase, name: &'static str) -> Self {
        SqliteCollection {
            db,
            name,
            documents: PhantomData,
        }
    }

    /// What a reader of the stored JSON would compute.
    pub fn version_of(&self, doc: &T) -> Result<DocumentVersion> {
        Ok(document_version(&T::parse(&js::to_value(doc))?))
    }

    pub fn get_sync(&self, db: &Connection, id: &str) -> Result<Option<T>> {
        let sql = "SELECT body FROM documents WHERE collection = ? AND id = ?";
        let body = column::<String>(db, sql, params![self.name, to_utf8(id)])?.pop();
        body.map(|body| parse_body(&body)).transpose()
    }

    pub fn versioned_sync(&self, db: &Connection, id: &str) -> Result<Option<VersionedDocument<T>>> {
        let Some(doc) = self.get_sync(db, id)? else {
            return Ok(None);
        };
        let version = self.version_of(&doc)?;
        Ok(Some(VersionedDocument { doc, version }))
    }

    /// Store `doc` as JSON. It must parse back through the collection's schema: a document every later
    /// read would fail on is refused here, inside the transaction, rather than committed.
    pub fn put_sync(&self, db: &Connection, doc: &T) -> Result<()> {
        let body = js::stringify(doc);
        parse_body::<T>(&body)?;
        put_document(db, self.name, doc.id(), &body)
    }

    pub fn delete_sync(&self, db: &Connection, id: &str) -> Result<()> {
        let sql = "DELETE FROM documents WHERE collection = ? AND id = ?";
        execute(db, sql, params![self.name, to_utf8(id)])
    }

    /// Every committed write bumps this; a unit of work compares it to see writes it missed.
    pub fn bump_sync(&self, db: &Connection) -> Result<()> {
        bump_collection(db, self.name)
    }

    pub fn counter_sync(&self, db: &Connection) -> Result<i64> {
        let sql = "SELECT counter FROM collection_versions WHERE collection = ?";
        Ok(column(db, sql, [self.name])?.pop().unwrap_or(0))
    }

    pub fn list_sync(&self, db: &Connection) -> Result<Vec<T>> {
        let sql = "SELECT body FROM documents WHERE collection = ? ORDER BY rowid";
        let bodies = column::<String>(db, sql, [self.name])?;
        bodies.iter().map(|body| parse_body(body)).collect()
    }

    /// A typed query in SQL: equality on top-level fields through `json_type` and `json_extract`, so
    /// `true` matches only JSON `true` and `null` only a present JSON `null`, as they do in
    /// [`page_documents`]. A field name that is not a plain identifier falls back to filtering in
    /// process; the answer is the same either way.
    pub fn query_sync(&self, db: &Connection, query: &DocumentQuery) -> Result<DocumentPage<T>> {
        if let Some(limit) = query.limit
            && !(1..=MAX_SAFE_INTEGER).contains(&limit)
        {
            let message = format!("document query limit must be a positive integer, got {limit}");
            return Err(OrreryError::plain(message));
        }
        let mut clauses = vec!["collection = ?".to_owned()];
        let mut params = vec![Value::from(self.name.to_owned())];
        if let Some(after) = &query.after {
            clauses.push("sort_key > ?".to_owned());
            params.push(sort_key(after).into());
        }
        for (name, value) in &query.r#where {
            let path = format!("'$.{name}'");
            let clause = match value {
                Json::Null => format!("json_type(body, {path}) = 'null'"),
                Json::Bool(flag) => format!("json_type(body, {path}) = '{flag}'"),
                Json::Number(number) => {
                    params.push(match number.as_i64() {
                        Some(whole) => whole.into(),
                        None => number.as_f64().into(),
                    });
                    format!("json_type(body, {path}) IN ('integer', 'real') AND json_extract(body, {path}) = ?")
                }
                Json::String(text) => {
                    params.push(to_utf8(text).into_owned().into());
                    format!("json_type(body, {path}) = 'text' AND json_extract(body, {path}) = ?")
                }
                Json::Array(_) | Json::Object(_) => return page_documents(self.list_sync(db)?, query),
            };
            if !is_field(name) {
                return page_documents(self.list_sync(db)?, query);
            }
            clauses.push(clause);
        }
        let mut sql = format!(
            "SELECT body FROM documents WHERE {} ORDER BY sort_key",
            clauses.join(" AND ")
        );
        if let Some(limit) = query.limit {
            sql += " LIMIT ?";
            params.push((limit + 1).into());
        }
        let bodies = column::<String>(db, &sql, params_from_iter(params))?;
        let limit = query.limit.and_then(|limit| usize::try_from(limit).ok());
        let more = limit.is_some_and(|limit| bodies.len() > limit);
        let page = bodies.iter().take(limit.unwrap_or(usize::MAX));
        let items = page.map(|body| parse_body(body)).collect::<Result<Vec<T>>>()?;
        let last = items.last().filter(|_| more);
        let next = last.map(|doc| doc.id().to_owned());
        Ok(DocumentPage { items, next })
    }

    /// The compare-and-swap decision, inside the caller's write transaction.
    pub fn put_if_version_sync(
        &self,
        db: &Connection,
        doc: &T,
        expected: Option<&str>,
    ) -> Result<ConditionalWriteResult<T>> {
        let current = self.versioned_sync(db, doc.id())?;
        if current.as_ref().map(|current| &*current.version) != expected {
            return Ok(ConditionalWriteResult::Conflict { current });
        }
        self.put_sync(db, doc)?;
        self.bump_sync(db)?;
        Ok(ConditionalWriteResult::Written(Some(self.version_of(doc)?)))
    }

    pub fn delete_if_version_sync(
        &self,
        db: &Connection,
        id: &str,
        expected: &str,
    ) -> Result<ConditionalWriteResult<T>> {
        let current = self.versioned_sync(db, id)?;
        if current.as_ref().map(|current| &*current.version) != Some(expected) {
            return Ok(ConditionalWriteResult::Conflict { current });
        }
        self.delete_sync(db, id)?;
        self.bump_sync(db)?;
        Ok(ConditionalWriteResult::Written(None))
    }
}

pub struct SqliteDocumentStore<T> {
    pub collection: SqliteCollection<T>,
}

impl<T> Clone for SqliteDocumentStore<T> {
    fn clone(&self) -> Self {
        SqliteDocumentStore {
            collection: self.collection.clone(),
        }
    }
}

impl<T: Document + Parse> SqliteDocumentStore<T> {
    pub fn new(db: SqliteDatabase, name: &'static str) -> Self {
        SqliteDocumentStore {
            collection: SqliteCollection::new(db, name),
        }
    }

    async fn read<R>(&self, body: impl Fn(&SqliteCollection<T>, &Connection) -> Result<R>) -> Result<R> {
        let collection = &self.collection;
        collection.db.read(|db| body(collection, db)).await
    }

    async fn write<R: 'static>(
        &self,
        body: impl Fn(&SqliteCollection<T>, &Connection) -> Result<R> + 'static,
    ) -> Result<R> {
        let collection = self.collection.clone();
        finish(async move { collection.db.write(|db| body(&collection, db)).await }).await
    }
}

#[async_trait(?Send)]
impl<T: Document + Parse> DocumentStore<T> for SqliteDocumentStore<T> {
    fn versioned(&self) -> Option<Rc<dyn VersionedDocumentStore<T>>> {
        Some(Rc::new(self.clone()))
    }

    async fn get(&self, id: &str) -> Result<Option<T>> {
        self.read(|collection, db| collection.get_sync(db, id)).await
    }

    async fn put(&self, doc: T) -> Result<()> {
        self.put_many(vec![doc]).await
    }

    async fn put_many(&self, docs: Vec<T>) -> Result<()> {
        if docs.is_empty() {
            return Ok(());
        }
        self.write(move |collection, db| {
            for doc in &docs {
                collection.put_sync(db, doc)?;
            }
            collection.bump_sync(db)
        })
        .await
    }

    async fn delete(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.write(move |collection, db| {
            collection.delete_sync(db, &id)?;
            collection.bump_sync(db)
        })
        .await
    }

    async fn list(&self) -> Result<Vec<T>> {
        self.read(|collection, db| collection.list_sync(db)).await
    }
}

#[async_trait(?Send)]
impl<T: Document + Parse> VersionedDocumentStore<T> for SqliteDocumentStore<T> {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<T>>> {
        self.read(|collection, db| collection.versioned_sync(db, id)).await
    }

    async fn put_if_version(&self, doc: T, expected: Option<&str>) -> Result<ConditionalWriteResult<T>> {
        let expected = expected.map(str::to_owned);
        self.write(move |collection, db| collection.put_if_version_sync(db, &doc, expected.as_deref()))
            .await
    }

    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<ConditionalWriteResult<T>> {
        let (id, expected) = (id.to_owned(), expected.to_owned());
        self.write(move |collection, db| collection.delete_if_version_sync(db, &id, &expected))
            .await
    }

    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<T>> {
        self.read(|collection, db| collection.query_sync(db, &query)).await
    }
}
