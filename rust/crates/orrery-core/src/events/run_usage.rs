//! What a run's agents say they have spent (#1820), summed from the run's own log.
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
//! Child runs have logs of their own and are not in the sum.

use std::collections::HashMap;

use indexmap::IndexMap;
use orrery_model::{AgentSessionOpenedForkPoint, OrreryEvent, OrreryEventPayload as Payload, OrreryEventType};

/// The events a fold reads.
pub const USAGE_EVENT_TYPES: [OrreryEventType; 3] = [
    OrreryEventType::AgentSessionOpened,
    OrreryEventType::AgentTurnStarted,
    OrreryEventType::AgentUpdate,
];

/// What a run's agents reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunSpend {
    /// By currency, in the order they were first seen.
    pub costs: IndexMap<String, f64>,
    /// Sessions that took a turn.
    pub sessions: i64,
    /// Those whose cost is in the sum.
    pub counted: i64,
}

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

    pub fn spend(&self) -> RunSpend {
        let mut sum = RunSpend::default();
        for spend in self.sessions.values() {
            if !spend.turned && spend.totals.is_empty() {
                continue;
            }
            sum.sessions += 1;
            if spend.totals.is_empty() || spend.inherited.values().any(|part| *part == Inherited::Unknown) {
                continue;
            }
            sum.counted += 1;
            for (currency, total) in &spend.totals {
                let inherited = match spend.inherited.get(currency) {
                    Some(Inherited::Amount(amount)) => amount.min(*total),
                    _ => 0.0,
                };
                let cost = sum.costs.entry(currency.clone()).or_insert(0.0);
                *cost = *cost + total - inherited;
            }
        }
        sum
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
