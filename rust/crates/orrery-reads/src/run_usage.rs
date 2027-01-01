//! A run's usage view (#1820): what its agents say they have spent and used, by core's [`RunUsageFold`].
//!
//! [`RunUsageReader`] keeps each run's fold and reads only what was logged since, up to the
//! snapshot's watermark, and never an update that carries no usage. Child runs have logs of
//! their own and are not in the sum.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{LocalBoxFuture, Result};
use orrery_core::events::{RunSpend, RunUsageFold, USAGE_EVENT_TYPES};
use orrery_model::OrreryEvent;
use orrery_protocol::generated::runs::RunUsageViewCosts;
use orrery_protocol::{RunTokensView, RunUsageView};
use orrery_store::EventRange;
use tokio::sync::Mutex;

/// Usage events of one run that are counted, from the start of its log. A snapshot that has more
/// has no usage view, not a partial one, however many reads its fold was built over.
pub const USAGE_READ_LIMIT: usize = 10_000;
/// Runs whose fold is kept, least recently read dropped first.
const KEPT_RUNS: usize = 256;

fn view(spend: RunSpend, child_runs: i64) -> RunUsageView {
    let costs = spend.costs.into_iter();
    RunUsageView {
        costs: costs
            .map(|(currency, amount)| RunUsageViewCosts { currency, amount })
            .collect(),
        sessions: spend.sessions,
        counted: spend.counted,
        child_runs,
        tokens: spend.tokens.map(|tokens| RunTokensView {
            input: tokens.input,
            cached_input: tokens.cached_input,
            cache_write: tokens.cache_write,
            output: tokens.output,
            counted: tokens.counted,
            partial: tokens.partial,
        }),
    }
}

struct Kept {
    fold: RunUsageFold,
    /// The last sequence number folded, `-1` before any.
    seq: i64,
    /// Usage events folded, held to the limit.
    count: usize,
    /// The first event past the limit, once found: a snapshot from there on has no usage view.
    excluded: Option<i64>,
}

impl Default for Kept {
    fn default() -> Self {
        Kept {
            fold: RunUsageFold::default(),
            seq: -1,
            count: 0,
            excluded: None,
        }
    }
}

/// The one read the reader makes: `EventStore::read_range`.
pub type ReadRange = Box<dyn Fn(String, EventRange) -> LocalBoxFuture<'static, Result<Vec<OrreryEvent>>>>;

pub struct RunUsageReader {
    read_range: ReadRange,
    limit: usize,
    kept: RefCell<IndexMap<String, Rc<RefCell<Kept>>>>,
    /// One for each run being read: reads of one run take turns over its fold.
    turns: RefCell<HashMap<String, Rc<Mutex<()>>>>,
}

impl RunUsageReader {
    pub fn new(read_range: ReadRange) -> Self {
        Self::with_limit(read_range, USAGE_READ_LIMIT)
    }

    pub fn with_limit(read_range: ReadRange, limit: usize) -> Self {
        RunUsageReader {
            read_range,
            limit,
            kept: RefCell::default(),
            turns: RefCell::default(),
        }
    }

    /// What was reported up to and including `last_seq`, or `None` past the limit.
    pub async fn read(&self, run_id: &str, last_seq: i64, child_runs: i64) -> Result<Option<RunUsageView>> {
        let turn = Turn::new(self, run_id);
        let _held = turn.lock.lock().await;
        self.read_next(run_id, last_seq, child_runs).await
    }

    async fn read_next(&self, run_id: &str, last_seq: i64, child_runs: i64) -> Result<Option<RunUsageView>> {
        let known = self.kept.borrow().get(run_id).cloned();
        // A snapshot older than the fold is answered by a fold of its own, which is not kept.
        let behind = known.as_ref().is_some_and(|run| last_seq < run.borrow().seq);
        let run = known.filter(|_| !behind).unwrap_or_default();
        if !behind {
            let mut kept = self.kept.borrow_mut();
            kept.shift_remove(run_id);
            kept.insert(run_id.to_owned(), run.clone());
            if kept.len() > KEPT_RUNS {
                kept.shift_remove_index(0);
            }
        }
        let (seq, count, excluded) = {
            let run = run.borrow();
            (run.seq, run.count, run.excluded)
        };
        if excluded.is_some_and(|excluded| last_seq >= excluded) {
            return Ok(None);
        }
        if last_seq > seq {
            let limit = self.limit - count + 1;
            let query = || EventRange {
                types: Some(
                    USAGE_EVENT_TYPES
                        .iter()
                        .map(|r#type| r#type.as_str().to_owned())
                        .collect(),
                ),
                usage_updates_only: true,
                limit: Some(limit as i64),
                ..EventRange::default()
            };
            let since = EventRange {
                since: Some(seq),
                before: Some(last_seq + 1),
                ..query()
            };
            let mut events = (self.read_range)(run_id.to_owned(), since).await?;
            let mut excluded = None;
            if events.len() == limit {
                // That was the newest of them. Read the oldest instead, once per kept run: the last one
                // is the first past the limit, and every snapshot before it still has its figure.
                let after = EventRange {
                    after: Some(seq),
                    ..query()
                };
                events = (self.read_range)(run_id.to_owned(), after).await?;
                excluded = events.pop().map(|event| event.seq);
            }
            let mut run = run.borrow_mut();
            for event in &events {
                run.fold.add(event);
            }
            run.count += events.len();
            run.seq = excluded.map_or(last_seq, |excluded| excluded - 1);
            if excluded.is_some() {
                run.excluded = excluded;
                return Ok(None);
            }
        }
        Ok(Some(view(run.borrow().fold.spend(), child_runs)))
    }
}

/// A place in the queue of one run's reads. The queue goes when its last reader does.
struct Turn<'a> {
    reader: &'a RunUsageReader,
    run_id: &'a str,
    lock: Rc<Mutex<()>>,
}

impl<'a> Turn<'a> {
    fn new(reader: &'a RunUsageReader, run_id: &'a str) -> Self {
        let lock = reader.turns.borrow_mut().entry(run_id.to_owned()).or_default().clone();
        Turn { reader, run_id, lock }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        // The map's and this one's.
        if Rc::strong_count(&self.lock) == 2 {
            self.reader.turns.borrow_mut().remove(self.run_id);
        }
    }
}
