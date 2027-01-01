//! What was worked out from a run's log, kept for as long as that log does not change (#2683).
//!
//! A list over every run asks the same few things of each run's log, and most runs ended long ago.
//! Reading them again each time costs several small file reads a run, its private records included,
//! so the list grew slower with every run ever made. Here a run whose log is unchanged costs one look
//! at the file.
//!
//! Only what the store answered for the run is held, and only in this process. A store that cannot
//! tell whether a log changed is read every time.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::Result;
use tokio::sync::OnceCell;

use crate::event_store::EventStore;

/// Well above a large store: past it the oldest entries go first, and are worked out again.
const MAX_HELD: usize = 100_000;

struct Entry<T> {
    revision: String,
    /// Empty until the first read is done. Others that ask meanwhile wait for it, and a read that
    /// failed leaves it empty for the next.
    value: OnceCell<T>,
}

pub struct RunMemo<T> {
    held: RefCell<IndexMap<String, Rc<Entry<T>>>>,
    max: usize,
}

impl<T> Default for RunMemo<T> {
    fn default() -> Self {
        RunMemo::holding(MAX_HELD)
    }
}

impl<T> RunMemo<T> {
    pub fn holding(max: usize) -> Self {
        RunMemo {
            held: RefCell::default(),
            max,
        }
    }
}

impl<T: Clone> RunMemo<T> {
    /// What `read` answers for the run, or what it answered when the log was last this long.
    pub async fn get<F>(&self, events: &dyn EventStore, run_id: &str, read: impl FnOnce() -> F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        // Taken before the read: an append in between makes the entry one that is read again.
        let Some(revision) = events.revision(run_id).await? else {
            return read().await;
        };
        let entry = self.entry(run_id, revision);
        Ok(entry.value.get_or_try_init(read).await?.clone())
    }

    fn entry(&self, run_id: &str, revision: String) -> Rc<Entry<T>> {
        let mut held = self.held.borrow_mut();
        if let Some(entry) = held.get(run_id).filter(|entry| entry.revision == revision) {
            return entry.clone();
        }
        let entry = Rc::new(Entry {
            revision,
            value: OnceCell::new(),
        });
        let changed = held.insert(run_id.to_owned(), entry.clone()).is_some();
        if !changed && held.len() > self.max {
            held.swap_remove_index(0);
        }
        entry
    }
}
