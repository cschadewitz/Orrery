//! The store conformance suite (#338) against the SQLite backend (#339), as store-conformance.test.ts
//! runs it. Every handle is a connection of its own, so two of them contend the way two processes do.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{FakeClock, Json};
use orrery_schema::{Parse, ZodError};
use orrery_store::{ArtifactIndex, DocumentStore, SQLITE_STORE_CAPABILITIES, StoreCapabilityMatrix, Stores};
use orrery_store_format::sqlite::artifacts::SqliteArtifactIndex;
use orrery_store_format::sqlite::database::{SqliteDatabase, SqliteOptions};
use orrery_store_format::sqlite::documents::SqliteDocumentStore;
use orrery_store_format::sqlite::stores::{SQLITE_METADATA_FILE, SqliteStoresOptions, sqlite_stores};

use crate::conformance::{Backend, Doc};
use crate::support::{TempStore, typed};

struct Sqlite {
    clock: FakeClock,
    /// What closes each handle there is.
    open: RefCell<Vec<Box<dyn Fn()>>>,
    store: TempStore,
}

impl Sqlite {
    fn database(&self) -> SqliteDatabase {
        let file = self.store.at(SQLITE_METADATA_FILE);
        let db = SqliteDatabase::new(&file, SqliteOptions::default()).unwrap();
        let open = db.clone();
        self.open.borrow_mut().push(Box::new(move || open.close()));
        db
    }
}

impl Drop for Sqlite {
    fn drop(&mut self) {
        for close in self.open.take() {
            close();
        }
    }
}

impl Parse for Doc {
    fn parse(value: &Json) -> Result<Self, ZodError> {
        Ok(typed(value.clone()))
    }
}

impl Backend for Sqlite {
    const CAPABILITIES: StoreCapabilityMatrix = SQLITE_STORE_CAPABILITIES;

    fn create() -> Self {
        Sqlite {
            clock: FakeClock::new(),
            open: RefCell::default(),
            store: TempStore::made(),
        }
    }

    fn clock(&self) -> &FakeClock {
        &self.clock
    }

    fn stores(&self) -> Stores {
        let options = SqliteStoresOptions {
            clock: Some(Rc::new(self.clock.clone())),
            ..SqliteStoresOptions::default()
        };
        let stores = sqlite_stores(&self.store.dir, options).unwrap();
        let close = stores.close.clone().unwrap();
        self.open.borrow_mut().push(Box::new(move || close()));
        stores
    }

    fn docs(&self) -> Rc<dyn DocumentStore<Doc>> {
        Rc::new(SqliteDocumentStore::new(self.database(), "docs"))
    }

    fn artifact_index(&self) -> Option<Rc<dyn ArtifactIndex>> {
        Some(Rc::new(SqliteArtifactIndex::new(&self.store.dir, self.database())))
    }

    fn dir(&self) -> Option<&str> {
        Some(&self.store.dir)
    }
}

conformance_tests!(crate::sqlite_conformance::Sqlite);
