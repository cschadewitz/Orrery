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

use futures_util::future::join_all;
use indexmap::IndexMap;
use orrery_base::Result;
use tokio::sync::OnceCell;

use crate::event_store::EventStore;

/// How many runs are looked at at once. Most of the wait is for small files.
const AT_ONCE: usize = 16;

/// What `look` answers for each run, in the order of `run_ids`, but for the runs it has nothing for. It
/// fails as a look at one run after another would, with the first run that cannot be looked at, once those
/// begun with it are done.
pub async fn of_each_run<T>(run_ids: Vec<String>, look: impl AsyncFn(String) -> Result<Option<T>>) -> Result<Vec<T>> {
    let mut answers = Vec::new();
    for run_ids in run_ids.chunks(AT_ONCE) {
        for looked in join_all(run_ids.iter().map(|run_id| look(run_id.clone()))).await {
            answers.extend(looked?);
        }
    }
    Ok(answers)
}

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
        self.at(run_id, revision, read).await
    }

    /// The same for who asked for the log's revision a moment ago, before reading anything of it.
    pub async fn at<F>(&self, run_id: &str, revision: String, read: impl FnOnce() -> F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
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
