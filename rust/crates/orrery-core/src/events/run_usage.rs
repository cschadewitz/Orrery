//! What a run's agents say they have spent (#1820) and the tokens they say they used (#345), summed
//! from the run's own log.
//!
//! Both figures of a `usage_update` are the agent's running totals for its session, so a session
//! counts once, at the highest total it reported (the rule memory consolidation's cap uses, #1402:
//! Claude Code can end a crashed turn with a zeroed one). Two things keep the sums honest:
//!
//! - **What cannot be counted is said, never taken as zero.** `sessions` counts the sessions that
//!   took a turn; each sum has its own `counted`, because an agent can report tokens and no cost.
//! - **A fork does not count its source twice.** An agent starts a forked session from the totals
//!   saved in the history it branched, so the source's totals *at the fork point* are taken off. Where
//!   the log does not settle them, the fork is left out of `counted` rather than guessed.
//!
//! Child runs have logs of their own and are not in the sums.

use std::collections::{HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};
use orrery_model::{
    AgentSessionOpened, AgentSessionOpenedForkPoint, OrreryEvent, OrreryEventPayload as Payload, OrreryEventType,
};

/// The events a fold reads.
pub const USAGE_EVENT_TYPES: [OrreryEventType; 3] = [
    OrreryEventType::AgentSessionOpened,
    OrreryEventType::AgentTurnStarted,
    OrreryEventType::AgentUpdate,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunTokens {
    /// Cached input included.
    pub input: i64,
    pub cached_input: i64,
    /// Of the counted sessions that said, and whose own part of it is known. `None` when there is none.
    pub cache_write: Option<i64>,
    pub output: i64,
    /// Sessions whose tokens are in the sum.
    pub counted: i64,
    /// Those of them that said their own totals leave work out.
    pub partial: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunSpend {
    /// By currency.
    pub costs: IndexMap<String, f64>,
    /// Sessions that took a turn.
    pub sessions: i64,
    /// Those whose cost is in the sum.
    pub counted: i64,
    /// `None` when no session's tokens can be counted.
    pub tokens: Option<RunTokens>,
}

/// What one session has spent itself so far. A figure that is not known is `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionSpend {
    /// By currency.
    pub cost: Option<IndexMap<String, f64>>,
    pub tokens: Option<SessionTokens>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionTokens {
    /// Cached input included.
    pub input: i64,
    pub cached_input: i64,
    pub cache_write: Option<i64>,
    pub output: i64,
}

/// Running totals by unit: a currency, or a kind of token.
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

/// What a fork's count started from: nothing, or its source's totals at the fork point.
#[derive(Clone, Copy, PartialEq)]
enum ForkStart {
    Zero,
    Source,
    Unknown,
}

/// The part of a fork's total in a unit that is its source's.
#[derive(Clone, Copy, PartialEq)]
enum Inherited {
    Amount(f64),
    /// Leaves the session out.
    Unknown,
    /// Leaves only that unit of it out.
    UnknownUnit,
}

#[derive(Default)]
struct SessionTotals {
    /// A turn has started and nothing has been reported since.
    owing: bool,
    /// The highest total reported, by unit.
    totals: Totals,
    /// Where each step that used the session began and, so far, ended.
    steps: HashMap<String, (Mark, Mark)>,
    fork: Option<Fork>,
    /// For totals counted together, what the fork's first real report showed. It is settled once.
    start: Option<ForkStart>,
    inherited: HashMap<String, Inherited>,
}

impl SessionTotals {
    fn mark(&self) -> Mark {
        Mark {
            totals: self.totals.clone(),
            complete: !self.owing,
        }
    }
}

/// How the units of a fork are judged.
#[derive(Clone, Copy, PartialEq)]
enum Units {
    /// Currencies: each at its own first report.
    Apart,
    /// Kinds of token: a fork carried all of its source's or none, so the first report settles it for
    /// a kind that is reported only later too.
    Together,
}

/// One kind of figure over a run's sessions.
struct TotalsFold {
    units: Units,
    sessions: HashMap<String, SessionTotals>,
}

impl TotalsFold {
    fn new(units: Units) -> Self {
        TotalsFold {
            units,
            sessions: HashMap::new(),
        }
    }

    fn open(&mut self, opened: &AgentSessionOpened) {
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

    fn turn(&mut self, session_id: &str, step_run_id: &str) {
        let session = self.session(session_id);
        let before = session.mark();
        session.owing = true;
        let now = session.mark();
        session
            .steps
            .entry(step_run_id.to_owned())
            .and_modify(|(_, end)| *end = now.clone())
            .or_insert((before, now));
    }

    fn report(&mut self, session_id: &str, step_run_id: &str, reported: &Totals) {
        let units = self.units;
        let session = self.session(session_id);
        // A zeroed report says nothing about what was inherited: the first real one does.
        if let Some(fork) = &session.fork
            && reported.values().any(|amount| *amount > 0.0)
        {
            let fresh: Totals = reported
                .iter()
                .filter(|(unit, _)| !session.inherited.contains_key(*unit))
                .map(|(unit, amount)| (unit.clone(), *amount))
                .collect();
            let start = match units {
                Units::Together => *session.start.get_or_insert_with(|| fork_start(fork, reported)),
                Units::Apart => fork_start(fork, &fresh),
            };
            for (unit, amount) in fresh {
                let part = match units {
                    Units::Together => inherited_together(fork, start, &unit, amount),
                    Units::Apart => inherited_part(fork, start, &unit),
                };
                session.inherited.insert(unit, part);
            }
        }
        for (unit, amount) in reported {
            let total = session.totals.entry(unit.clone()).or_insert(0.0);
            *total = total.max(*amount);
        }
        session.owing = false;
        let now = session.mark();
        if let Some((_, end)) = session.steps.get_mut(step_run_id) {
            *end = now;
        }
    }

    /// What the session spent itself, or `None` when that is not known.
    fn own(&self, session_id: &str) -> Option<Totals> {
        let session = self.sessions.get(session_id)?;
        if session.totals.is_empty() || session.inherited.values().any(|part| *part == Inherited::Unknown) {
            return None;
        }
        let own = session.totals.iter().filter_map(|(unit, total)| {
            let inherited = match session.inherited.get(unit) {
                None => 0.0,
                Some(Inherited::Amount(amount)) => amount.min(*total),
                Some(_) => return None,
            };
            Some((unit.clone(), total - inherited))
        });
        Some(own.collect())
    }

    fn session(&mut self, id: &str) -> &mut SessionTotals {
        self.sessions.entry(id.to_owned()).or_default()
    }
}

fn at(totals: &Totals, unit: &str) -> f64 {
    totals.get(unit).copied().unwrap_or(0.0)
}

/// What a fork's count started from, told from its first report of these units.
fn fork_start(fork: &Fork, first: &Totals) -> ForkStart {
    let Some(source) = fork.at.as_ref().filter(|at| at.complete) else {
        return ForkStart::Unknown;
    };
    // Below what it would have carried, in any unit: it started a count of its own.
    if first.iter().any(|(unit, amount)| *amount < at(&source.totals, unit)) {
        return ForkStart::Zero;
    }
    // The source spent more after the fork point, and this is past that too: which of the two
    // totals the history had saved cannot be told from the numbers.
    let went_on = first
        .keys()
        .any(|unit| at(&fork.latest, unit) > at(&source.totals, unit));
    if went_on && first.iter().all(|(unit, amount)| *amount >= at(&fork.latest, unit)) {
        return ForkStart::Unknown;
    }
    ForkStart::Source
}

/// The part of a fork's total in a unit that is its source's.
fn inherited_part(fork: &Fork, start: ForkStart, unit: &str) -> Inherited {
    match start {
        ForkStart::Unknown => Inherited::Unknown,
        ForkStart::Zero => Inherited::Amount(0.0),
        ForkStart::Source => Inherited::Amount(fork.at.as_ref().map_or(0.0, |source| at(&source.totals, unit))),
    }
}

/// The same for units counted together, where one can be missing from a report. A fork that carried its
/// source's totals has an unknown part of a unit its source had not reported by then, or that it
/// reports below what it carried. The units already settled do not change.
fn inherited_together(fork: &Fork, start: ForkStart, unit: &str, amount: f64) -> Inherited {
    let part = inherited_part(fork, start, unit);
    let (ForkStart::Source, Inherited::Amount(carried)) = (start, part) else {
        return part;
    };
    let unsaid = fork
        .at
        .as_ref()
        .is_some_and(|source| !source.totals.is_empty() && !source.totals.contains_key(unit));
    if unsaid || amount < carried {
        Inherited::UnknownUnit
    } else {
        part
    }
}

fn token_kinds(totals: &Totals) -> SessionTokens {
    let kind = |name: &str| totals.get(name).map(|count| *count as i64);
    SessionTokens {
        input: kind("input").unwrap_or(0),
        cached_input: kind("cachedInput").unwrap_or(0),
        cache_write: kind("cacheWrite"),
        output: kind("output").unwrap_or(0),
    }
}

pub struct RunUsageFold {
    /// Every session that took a turn or reported something, in the log's order.
    sessions: IndexSet<String>,
    partial: HashSet<String>,
    cost: TotalsFold,
    tokens: TotalsFold,
}

impl Default for RunUsageFold {
    fn default() -> Self {
        RunUsageFold {
            sessions: IndexSet::new(),
            partial: HashSet::new(),
            cost: TotalsFold::new(Units::Apart),
            tokens: TotalsFold::new(Units::Together),
        }
    }
}

impl RunUsageFold {
    pub fn add(&mut self, event: &OrreryEvent) {
        match &event.payload {
            Payload::AgentSessionOpened(opened) => {
                self.cost.open(opened);
                self.tokens.open(opened);
            }
            Payload::AgentTurnStarted(turn) => {
                self.sessions.insert(turn.session_id.clone());
                self.cost.turn(&turn.session_id, &turn.step_run_id);
                self.tokens.turn(&turn.session_id, &turn.step_run_id);
            }
            Payload::AgentUpdate(update) => {
                let (session_id, step_run_id) = (&update.session_id, &update.step_run_id);
                let (cost, tokens) = (&update.update.cost, &update.update.tokens);
                if cost.is_some() || tokens.is_some() {
                    self.sessions.insert(session_id.clone());
                }
                if let Some(cost) = cost {
                    let reported = Totals::from([(cost.currency.clone(), cost.amount)]);
                    self.cost.report(session_id, step_run_id, &reported);
                }
                if let Some(tokens) = tokens {
                    let kinds = [
                        ("input", Some(tokens.input)),
                        ("cachedInput", Some(tokens.cached_input)),
                        ("cacheWrite", tokens.cache_write),
                        ("output", Some(tokens.output)),
                    ];
                    let reported = kinds
                        .into_iter()
                        .filter_map(|(kind, count)| Some((kind.to_owned(), count? as f64)))
                        .collect();
                    self.tokens.report(session_id, step_run_id, &reported);
                    if tokens.partial {
                        self.partial.insert(session_id.clone());
                    }
                }
            }
            _ => {}
        }
    }

    pub fn spend(&self) -> RunSpend {
        let (costs, spent) = self.sum(&self.cost);
        let (tokens, used) = self.sum(&self.tokens);
        RunSpend {
            costs,
            sessions: self.sessions.len() as i64,
            counted: spent.len() as i64,
            tokens: (!used.is_empty()).then(|| {
                let kinds = token_kinds(&tokens);
                RunTokens {
                    input: kinds.input,
                    cached_input: kinds.cached_input,
                    cache_write: kinds.cache_write,
                    output: kinds.output,
                    counted: used.len() as i64,
                    partial: used.iter().filter(|id| self.partial.contains(**id)).count() as i64,
                }
            }),
        }
    }

    pub fn session(&self, session_id: &str) -> SessionSpend {
        SessionSpend {
            cost: self.cost.own(session_id),
            tokens: self.tokens.own(session_id).map(|own| token_kinds(&own)),
        }
    }

    fn sum(&self, fold: &TotalsFold) -> (Totals, Vec<&String>) {
        let mut totals = Totals::new();
        let mut counted = Vec::new();
        for id in &self.sessions {
            let Some(own) = fold.own(id) else { continue };
            counted.push(id);
            for (unit, amount) in own {
                *totals.entry(unit).or_insert(0.0) += amount;
            }
        }
        (totals, counted)
    }
}
