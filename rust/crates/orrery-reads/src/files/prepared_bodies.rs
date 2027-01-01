//! Bodies made ready to send, held for the next piece (#2534).
//!
//! A 256 MiB file is 256 calls, and reading, hashing and redacting it for each would take minutes. So
//! a prepared body is kept in memory for a short while. What it was prepared from is its `revision`,
//! and a caller always brings the revision as it is now: a body prepared from anything else is not
//! found, and is dropped as soon as the current one is ready. This holds bytes and decides nothing:
//! who may have them is settled on every call, before it is asked.
//!
//! At most `max_bytes` are held, the least recently used going first, and all of them go after
//! `idle_ms` without a call. One body is prepared at a time, so a burst of calls for large files adds
//! one of them to that and not all. Two files that do not fit together are prepared again each time
//! a caller turns from one to the other.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexMap;
use orrery_base::{Result, Timeout};
use orrery_protocol::{FILE_MAX_BYTES, FileOmitted, FileOmittedReason};
use tokio::sync::Mutex;

/// How many are held at most, whatever their size: an omitted one is held too, and has no bytes.
const MAX_ENTRIES: usize = 256;

/// What a file is sent as.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Body {
    pub bytes: Arc<Vec<u8>>,
    pub content_hash: String,
    pub media_type: String,
    /// Set, as `stored` is (which file held the bytes), where the read that found the bytes found it.
    pub name: Option<String>,
    pub stored: Option<String>,
    pub redacted: bool,
}

/// What a file is sent as, or why it is not.
#[derive(Clone, Debug, PartialEq)]
pub enum Prepared {
    Body(Body),
    Omitted(FileOmitted),
}

impl Prepared {
    fn size(&self) -> usize {
        match self {
            Prepared::Body(body) => body.bytes.len(),
            Prepared::Omitted(_) => 0,
        }
    }
}

struct Entry {
    revision: String,
    prepared: Prepared,
}

/// In the order they were last used, oldest first.
#[derive(Default)]
struct Held {
    entries: IndexMap<String, Entry>,
    bytes: usize,
}

impl Held {
    fn drop(&mut self, key: &str) {
        if let Some(entry) = self.entries.shift_remove(key) {
            self.bytes -= entry.prepared.size();
        }
    }
}

pub struct PreparedBodies {
    max_bytes: usize,
    idle_ms: u64,
    held: Rc<RefCell<Held>>,
    turn: Mutex<()>,
    idle: RefCell<Option<Timeout>>,
}

impl Default for PreparedBodies {
    fn default() -> Self {
        Self::new(FILE_MAX_BYTES as usize, 60_000)
    }
}

impl PreparedBodies {
    pub fn new(max_bytes: usize, idle_ms: u64) -> Self {
        PreparedBodies {
            max_bytes,
            idle_ms,
            held: Rc::default(),
            turn: Mutex::new(()),
            idle: RefCell::default(),
        }
    }

    pub fn held_bytes(&self) -> usize {
        self.held.borrow().bytes
    }

    /// The body of `key` at `revision`: the one held, else the one `prepare` makes.
    pub async fn get(
        &self,
        key: &str,
        revision: &str,
        prepare: impl AsyncFnOnce() -> Result<Prepared>,
    ) -> Result<Prepared> {
        if let Some(held) = self.r#use(key, revision) {
            return Ok(held);
        }
        let _turn = self.turn.lock().await;
        // Another call may have prepared it while this one waited its turn.
        if let Some(ready) = self.r#use(key, revision) {
            return Ok(ready);
        }
        let prepared = prepare().await?;
        self.hold(key, revision, &prepared);
        Ok(prepared)
    }

    fn r#use(&self, key: &str, revision: &str) -> Option<Prepared> {
        let prepared = {
            let mut held = self.held.borrow_mut();
            let place = held.entries.get_index_of(key)?;
            if held.entries[place].revision != revision {
                return None;
            }
            let newest = held.entries.len() - 1;
            held.entries.move_index(place, newest);
            held.entries[newest].prepared.clone()
        };
        self.wait();
        Some(prepared)
    }

    fn hold(&self, key: &str, revision: &str, prepared: &Prepared) {
        {
            let mut held = self.held.borrow_mut();
            held.drop(key);
            // Bytes that are gone may come back (a restored store), so that is asked again each time.
            if matches!(prepared, Prepared::Omitted(omitted) if omitted.reason == FileOmittedReason::Gone) {
                return;
            }
            let size = prepared.size();
            if size > self.max_bytes {
                return;
            }
            let entry = Entry {
                revision: revision.to_owned(),
                prepared: prepared.clone(),
            };
            held.entries.insert(key.to_owned(), entry);
            held.bytes += size;
            while held.bytes > self.max_bytes || held.entries.len() > MAX_ENTRIES {
                let oldest = held.entries.shift_remove_index(0);
                held.bytes -= oldest.map_or(0, |(_, entry)| entry.prepared.size());
            }
        }
        self.wait();
    }

    /// Let go of the body of `key`: what it was prepared from is no longer there.
    pub fn forget(&self, key: &str) {
        self.held.borrow_mut().drop(key);
    }

    fn wait(&self) {
        let held = self.held.clone();
        let idle = Timeout::new(self.idle_ms, move || drop(held.take()));
        self.idle.replace(Some(idle));
    }
}
