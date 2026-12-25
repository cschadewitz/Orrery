//! What a run's agents say they have spent (#1820), summed from the run's own log. The fold is
//! packages/core/src/events/run-usage.ts, its reader packages/daemon/src/run-usage.ts.
//!
//! A `usage_update`'s cost is the agent's running total for its session, an estimate, so a
//! session counts once, at the highest total it reported (the rule memory consolidation's cap
//! uses, #1402: Claude Code can end a crashed turn with a zeroed one). Two things keep the sum honest:
//!
//! - **What cannot be counted is said, never taken as zero.** `sessions` counts the sessions that
//!   took a turn, `counted` those whose cost is in the sum.
//! - **A fork does not count its source twice.** Claude Code starts a forked session from the total
//!   saved in the history it branched, so the source's total *at the fork point* is taken off. Where
//!   the log does not settle that total, the fork is left out of `counted` rather than guessed.
//!
//! [`RunUsageReader`] keeps each run's fold and reads only what was logged since, up to the
//! snapshot's watermark, and never an update that carries no cost. Child runs have logs of
//! their own and are not in the sum.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{LocalBoxFuture, Result};
use orrery_model::{AgentSessionOpenedForkPoint, OrreryEvent, OrreryEventPayload as Payload, OrreryEventType};
use orrery_protocol::RunUsageView;
use orrery_protocol::generated::runs::RunUsageViewCosts;
use orrery_store::EventRange;
use tokio::sync::Mutex;

const USAGE_EVENT_TYPES: [OrreryEventType; 3] = [
    OrreryEventType::AgentSessionOpened,
    OrreryEventType::AgentTurnStarted,
    OrreryEventType::AgentUpdate,
];

/// Usage events of one run that are counted, from the start of its log. A snapshot that has more
/// has no usage view, not a partial one, however many reads its fold was built over.
pub const USAGE_READ_LIMIT: usize = 10_000;
/// Runs whose fold is kept, least recently read dropped first.
const KEPT_RUNS: usize = 256;

type Totals = IndexMap<String, f64>;

/// A session's running totals at one place in the log.
#[derive(Clone)]
struct Mark {
    totals: Totals,
    /// Every turn before it had reported, so `totals` is all the session had spent.
    complete: bool,
}

/// What a fork may have inherited, when it branched some history.
struct Fork {
    at: Option<Mark>,
    latest: Totals,
}

#[derive(Clone, Copy, PartialEq)]
enum Inherited {
    Amount(f64),
    Unknown,
}

#[derive(Default)]
struct SessionSpend {
    /// Took a turn, so it had something to report.
    turned: bool,
    /// A turn has started and no cost has been reported since.
    owing: bool,
    /// The highest total reported, by currency.
    totals: Totals,
    /// Where each step that used the session began and, so far, ended.
    steps: HashMap<String, (Mark, Mark)>,
    fork: Option<Fork>,
    /// Per currency, the part of the totals that is its source's; `Unknown` leaves the session out.
    inherited: HashMap<String, Inherited>,
}

impl SessionSpend {
    fn mark(&self) -> Mark {
        Mark {
            totals: self.totals.clone(),
            complete: !self.owing,
        }
    }
}

#[derive(Default)]
pub struct RunUsageFold {
    sessions: IndexMap<String, SessionSpend>,
}

impl RunUsageFold {
    pub fn add(&mut self, event: &OrreryEvent) {
        match &event.payload {
            Payload::AgentSessionOpened(opened) => {
                let Some(fork) = opened.fork.as_ref().filter(|fork| !fork.empty) else {
                    return;
                };
                let source = self.sessions.get(&fork.from_session_id);
                let step = source.and_then(|source| source.steps.get(&fork.from_step_run_id));
                let at = step.zip(fork.point).map(|((start, end), point)| match point {
                    AgentSessionOpenedForkPoint::Start => start.clone(),
                    AgentSessionOpenedForkPoint::End => end.clone(),
                });
                let latest = source.map(|source| source.totals.clone()).unwrap_or_default();
                self.session(&opened.session_id).fork = Some(Fork { at, latest });
            }
            Payload::AgentTurnStarted(turn) => {
                let spend = self.session(&turn.session_id);
                let before = spend.mark();
                spend.turned = true;
                spend.owing = true;
                let now = spend.mark();
                spend
                    .steps
                    .entry(turn.step_run_id.clone())
                    .and_modify(|(_, end)| *end = now.clone())
                    .or_insert((before, now));
            }
            Payload::AgentUpdate(update) => {
                let Some(cost) = &update.update.cost else { return };
                let spend = self.session(&update.session_id);
                // A zeroed report says nothing about what was inherited: the first real one does.
                if let Some(fork) = &spend.fork
                    && cost.amount > 0.0
                    && !spend.inherited.contains_key(&cost.currency)
                {
                    let inherited = inherited_of(fork, &cost.currency, cost.amount);
                    spend.inherited.insert(cost.currency.clone(), inherited);
                }
                let total = spend.totals.entry(cost.currency.clone()).or_insert(0.0);
                *total = total.max(cost.amount);
                spend.owing = false;
                let now = spend.mark();
                if let Some((_, end)) = spend.steps.get_mut(&update.step_run_id) {
                    *end = now;
                }
            }
            _ => {}
        }
    }

    pub fn view(&self, child_runs: i64) -> RunUsageView {
        let mut costs = Totals::new();
        let mut sessions = 0;
        let mut counted = 0;
        for spend in self.sessions.values() {
            if !spend.turned && spend.totals.is_empty() {
                continue;
            }
            sessions += 1;
            if spend.totals.is_empty() || spend.inherited.values().any(|part| *part == Inherited::Unknown) {
                continue;
            }
            counted += 1;
            for (currency, total) in &spend.totals {
                let inherited = match spend.inherited.get(currency) {
                    Some(Inherited::Amount(amount)) => amount.min(*total),
                    _ => 0.0,
                };
                let sum = costs.entry(currency.clone()).or_insert(0.0);
                *sum = *sum + total - inherited;
            }
        }
        RunUsageView {
            costs: costs
                .into_iter()
                .map(|(currency, amount)| RunUsageViewCosts { currency, amount })
                .collect(),
            sessions,
            counted,
            child_runs,
        }
    }

    fn session(&mut self, id: &str) -> &mut SessionSpend {
        self.sessions.entry(id.to_owned()).or_default()
    }
}

/// How much of a fork's first reported total is its source's.
fn inherited_of(fork: &Fork, currency: &str, first: f64) -> Inherited {
    let Some(at) = fork.at.as_ref().filter(|at| at.complete) else {
        return Inherited::Unknown;
    };
    let at_fork = at.totals.get(currency).copied().unwrap_or(0.0);
    // Below what it would have carried: it started a count of its own.
    if first < at_fork {
        return Inherited::Amount(0.0);
    }
    // The source spent more after the fork point, and this is past that too: which of the two
    // totals the history had saved cannot be told from the number.
    let latest = fork.latest.get(currency).copied().unwrap_or(0.0);
    if latest > at_fork && first >= latest {
        return Inherited::Unknown;
    }
    Inherited::Amount(at_fork)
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
                cost_updates_only: true,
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
        Ok(Some(run.borrow().fold.view(child_runs)))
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
