//! The durable inbox backends that the conformance suites run on. A SQLite store keeps its inboxes
//! in the same files as the file store.

use std::cell::OnceCell;
use std::rc::Rc;

use orrery_base::FakeClock;
use orrery_store::{DurableInbox, InMemoryDurableInbox, JsonlDurableInbox, JsonlDurableInboxOptions, Parser};
use serde::Serialize;

use crate::support::{TempDir, write};

/// One empty store root with one collection of inboxes, opened as often as a test needs.
pub struct InboxRoot<T> {
    pub clock: FakeClock,
    pub dir: Option<TempDir>,
    name: &'static str,
    schema: Parser<T>,
    memory: OnceCell<Rc<dyn DurableInbox<T>>>,
}

impl<T: Serialize + 'static> InboxRoot<T> {
    fn new(dir: Option<TempDir>, name: &'static str, schema: Parser<T>) -> Self {
        InboxRoot {
            clock: FakeClock::new(),
            dir,
            name,
            schema,
            memory: OnceCell::new(),
        }
    }

    pub fn memory(name: &'static str, schema: Parser<T>) -> Self {
        Self::new(None, name, schema)
    }

    pub fn file(name: &'static str, schema: Parser<T>) -> Self {
        Self::new(Some(TempDir::new()), name, schema)
    }

    /// A new handle each call, with nothing shared in memory, so two stand in for two processes;
    /// or the one in-process handle of the memory backend.
    pub fn inbox(&self) -> Rc<dyn DurableInbox<T>> {
        let clock = Rc::new(self.clock.clone());
        match &self.dir {
            Some(dir) => {
                let options = JsonlDurableInboxOptions {
                    clock: Some(clock),
                    ..Default::default()
                };
                Rc::new(JsonlDurableInbox::new(dir.join(self.name), self.schema, options))
            }
            None => {
                let memory = || Rc::new(InMemoryDurableInbox::new(self.schema, Some(clock))) as Rc<dyn DurableInbox<T>>;
                self.memory.get_or_init(memory).clone()
            }
        }
    }

    /// The log of inbox `id`.
    pub fn path(&self, id: &str) -> String {
        self.dir.as_ref().unwrap().join(&format!("{}/{id}.jsonl", self.name))
    }

    /// Write inbox `id`'s log as another writer left it.
    pub fn seed(&self, id: &str, content: &str) {
        std::fs::create_dir_all(self.dir.as_ref().unwrap().join(self.name)).unwrap();
        write(&self.path(id), content);
    }
}
