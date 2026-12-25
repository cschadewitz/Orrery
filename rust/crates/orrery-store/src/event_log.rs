//! Where a journal that checks its events keeps them: the memory journal and the view journal share
//! it. An event is built for the `seq` its check saw, and [`EventLog::append`] refuses any other.

use std::cell::RefCell;

use indexmap::IndexMap;
use orrery_base::{Json, Logger, OrreryError, Result};
use std::rc::Rc;

use crate::files;
use crate::jsonl_log::{Appended, DurableUniqueAppend, JsonlLogDir, Parser, Sequenced};

/// How many times an append checks again after losing its sequence number to another writer.
pub(crate) const APPEND_ATTEMPTS: usize = 8;

/// Losing the sequence number to another writer between the check and the write.
struct SequenceMoved;

pub(crate) fn sequence_moved() -> OrreryError {
    OrreryError::plain("the sequence moved").attach(SequenceMoved)
}

/// The answer, or `None` when another writer took the sequence number first.
pub(crate) fn unless_moved<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.attached::<SequenceMoved>().is_some() => Ok(None),
        Err(error) => Err(error),
    }
}

/// One log of events per key.
#[allow(async_fn_in_trait, reason = "one thread runs it all")]
pub trait EventLog<E> {
    /// Persist `build(seq)` as the next event of `key`.
    async fn append(&self, key: &str, build: impl FnOnce(i64) -> Result<E>) -> Result<E>;
    /// Durably persist `build(expected_seq)` as the next event of `key`, unless an event `existing`
    /// matches is already there: then sync and return that one. A log that moved past
    /// `expected_seq` fails with [`sequence_moved`].
    async fn append_unique(
        &self,
        key: &str,
        expected_seq: i64,
        existing: impl Fn(&E) -> bool,
        build: impl FnOnce(i64) -> Result<E>,
    ) -> Result<Appended<E>>;
    async fn read(&self, key: &str) -> Result<Vec<E>>;
    /// Replace every event of `key` with `transform(events)`, one for one at the same `seq`,
    /// atomically against appends; `None` leaves the log untouched. `transform` may run twice.
    async fn rewrite(&self, key: &str, transform: impl FnMut(Vec<E>) -> Result<Option<Vec<E>>>) -> Result<()>;
    async fn keys(&self) -> Result<Vec<String>>;
}

/// Keeps its own copy of every event and hands out copies, as [`EventFiles`] does by serializing.
pub struct EventsInMemory<E>(RefCell<IndexMap<String, Vec<E>>>);

impl<E> Default for EventsInMemory<E> {
    fn default() -> Self {
        EventsInMemory(RefCell::default())
    }
}

impl<E: Clone> EventsInMemory<E> {
    fn events(&self, key: &str) -> Vec<E> {
        self.0.borrow().get(key).cloned().unwrap_or_default()
    }

    fn next_seq(&self, key: &str) -> i64 {
        self.0.borrow().get(key).map_or(0, |events| events.len() as i64)
    }
}

impl<E: Clone> EventLog<E> for EventsInMemory<E> {
    async fn append(&self, key: &str, build: impl FnOnce(i64) -> Result<E>) -> Result<E> {
        let event = build(self.next_seq(key))?;
        let mut logs = self.0.borrow_mut();
        logs.entry(key.to_owned()).or_default().push(event.clone());
        Ok(event)
    }

    async fn append_unique(
        &self,
        key: &str,
        expected_seq: i64,
        existing: impl Fn(&E) -> bool,
        build: impl FnOnce(i64) -> Result<E>,
    ) -> Result<Appended<E>> {
        if let Some(record) = self.events(key).into_iter().find(existing) {
            return Ok(Appended { record, fresh: false });
        }
        if self.next_seq(key) != expected_seq {
            return Err(sequence_moved());
        }
        let record = self.append(key, build).await?;
        Ok(Appended { record, fresh: true })
    }

    async fn read(&self, key: &str) -> Result<Vec<E>> {
        Ok(self.events(key))
    }

    async fn rewrite(&self, key: &str, mut transform: impl FnMut(Vec<E>) -> Result<Option<Vec<E>>>) -> Result<()> {
        if let Some(replaced) = transform(self.events(key))? {
            self.0.borrow_mut().insert(key.to_owned(), replaced);
        }
        Ok(())
    }

    async fn keys(&self) -> Result<Vec<String>> {
        Ok(self.0.borrow().keys().cloned().collect())
    }
}

/// `<dir>/<key>.jsonl`, one JSON event per line. Only a write makes the directory.
pub struct EventFiles<E> {
    logs: JsonlLogDir,
    parser: Parser<E>,
    /// What a unique append says of a line that is not an event, given the key.
    unreadable: fn(&str) -> OrreryError,
    /// Whether a `dir` that is not a directory reads as one that is not there.
    only_a_directory: bool,
}

impl<E> EventFiles<E> {
    pub(crate) fn new(
        dir: String,
        logger: Option<Rc<dyn Logger>>,
        parser: Parser<E>,
        unreadable: fn(&str) -> OrreryError,
    ) -> Self {
        EventFiles {
            logs: JsonlLogDir::logged(dir, logger),
            parser,
            unreadable,
            only_a_directory: false,
        }
    }

    /// Reads nothing where anything but a directory is in its place; a write still fails there.
    pub(crate) fn only_a_directory(self) -> Self {
        EventFiles {
            only_a_directory: true,
            ..self
        }
    }

    async fn is_there(&self) -> Result<bool> {
        if !self.only_a_directory {
            return Ok(true);
        }
        Ok(files::stat(self.logs.dir())
            .await?
            .is_some_and(|info| info.is_directory()))
    }
}

impl<E: Sequenced> EventLog<E> for EventFiles<E> {
    async fn append(&self, key: &str, build: impl FnOnce(i64) -> Result<E>) -> Result<E> {
        self.logs.append(key, build).await
    }

    /// The durable append reads every complete line under the log's lock, finishes a marker a lost
    /// acknowledgement left behind, and syncs the file and its directories before answering.
    async fn append_unique(
        &self,
        key: &str,
        expected_seq: i64,
        existing: impl Fn(&E) -> bool,
        build: impl FnOnce(i64) -> Result<E>,
    ) -> Result<Appended<E>> {
        let find_existing = async |raw: Json| {
            let event = (self.parser)(raw).map_err(|_| (self.unreadable)(key))?;
            Ok(existing(&event).then_some(event))
        };
        let options = DurableUniqueAppend {
            expected_seq,
            stale: Some(Box::new(sequence_moved)),
            find_existing,
            build: async |seq| build(seq),
        };
        self.logs.append_durable_unique(key, options).await
    }

    async fn read(&self, key: &str) -> Result<Vec<E>> {
        if !self.is_there().await? {
            return Ok(Vec::new());
        }
        self.logs.read(key, self.parser).await
    }

    async fn rewrite(&self, key: &str, mut transform: impl FnMut(Vec<E>) -> Result<Option<Vec<E>>>) -> Result<()> {
        if self.is_there().await? {
            self.logs.rewrite(key, self.parser, &mut transform).await?;
        } else {
            // Nothing was ever written: the transform still runs, so a purge of no view is refused
            // as one.
            transform(Vec::new())?;
        }
        Ok(())
    }

    async fn keys(&self) -> Result<Vec<String>> {
        if !self.is_there().await? {
            return Ok(Vec::new());
        }
        self.logs.keys().await
    }
}
