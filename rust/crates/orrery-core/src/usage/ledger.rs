//! The usage ledger's rules (#345): which reading of a turn stands, and what a window of turns adds up
//! to. Pure; the journal is `orrery_store::usage_ledger_store`.

use std::cmp::Ordering;

use indexmap::IndexMap;
use orrery_js::{date, string};
use orrery_model::{UsageCost, UsageEntry, UsageRecord, UsageTokens};

/// What a new reading of a turn is recorded as.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageRevision {
    pub revision: i64,
    pub entry: UsageEntry,
}

/// The first thing two readings of one turn disagree about that is set when it starts, so that no later
/// reading changes it; `None` when nothing.
pub fn usage_turn_conflict(held: &UsageEntry, next: &UsageEntry) -> Option<&'static str> {
    let fields = [
        ("id", held.id == next.id),
        ("at", held.at == next.at),
        ("runId", held.run_id == next.run_id),
        ("workflowId", held.workflow_id == next.workflow_id),
        ("stepRunId", held.step_run_id == next.step_run_id),
        ("nodeId", held.node_id == next.node_id),
        ("sessionId", held.session_id == next.session_id),
        ("agentId", held.agent_id == next.agent_id),
        ("hostId", held.host_id == next.host_id),
        ("project", held.project == next.project),
    ];
    fields.into_iter().find(|(_, same)| !same).map(|(field, _)| field)
}

/// What to record after `held` when a turn is read as `next`; `None` when `held` stands. The same figures
/// read further on keep their revision: that is no correction, but a reading that is older than this one
/// must not replace it.
pub fn usage_revision(held: Option<&UsageRecord>, next: &UsageEntry) -> Option<UsageRevision> {
    let Some(held) = held else {
        return Some(UsageRevision {
            revision: 1,
            entry: next.clone(),
        });
    };
    // An older reading of the log, from a process that fell behind.
    if next.through_seq < held.entry.through_seq {
        return None;
    }
    let mut entry = next.clone();
    // What the provider charged stands over any estimate read again later.
    if matches!(held.entry.cost, UsageCost::Actual(_)) && !matches!(next.cost, UsageCost::Actual(_)) {
        entry.cost = held.entry.cost.clone();
    }
    let same = UsageEntry {
        through_seq: held.entry.through_seq,
        ..entry.clone()
    } == held.entry;
    let revision = held.revision + i64::from(!same);
    (!same || entry.through_seq > held.entry.through_seq).then_some(UsageRevision { revision, entry })
}

/// The entries that stand after `records`, a journal in order.
pub fn current_usage(records: impl IntoIterator<Item = UsageRecord>) -> IndexMap<String, UsageRecord> {
    let mut current: IndexMap<String, UsageRecord> = IndexMap::new();
    for record in records {
        let held = current.get(&record.entry.id);
        if held.is_none_or(|held| record.revision >= held.revision) {
            current.insert(record.entry.id.clone(), record);
        }
    }
    current
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageGroup {
    Agent,
    Model,
    Project,
    Account,
    Workflow,
    Step,
}

impl UsageGroup {
    fn key(self, entry: &UsageEntry) -> Option<String> {
        match self {
            UsageGroup::Agent => Some(entry.agent_id.clone()),
            UsageGroup::Model => entry.model.clone(),
            UsageGroup::Project => Some(entry.project.clone()),
            UsageGroup::Account => entry.account.clone(),
            UsageGroup::Workflow => Some(entry.workflow_id.clone()),
            UsageGroup::Step => {
                let node = entry.node_id.as_ref()?;
                Some(format!("{}/{node}", entry.workflow_id))
            }
        }
    }
}

/// By currency, in the order first seen.
pub type UsageAmounts = IndexMap<String, f64>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageTokenTotals {
    pub input: i64,
    pub cached_input: i64,
    /// Of the turns that said. `None` when none did.
    pub cache_write: Option<i64>,
    pub output: i64,
    /// Turns whose tokens are in the sums.
    pub reported: i64,
    /// Those of them that are a lower bound.
    pub partial: i64,
    /// Turns whose tokens are in a later turn's figure, which another window or group may hold.
    pub carried: i64,
    /// Turns whose tokens are not known. They are in no sum.
    pub unknown: i64,
}

/// What providers charged, and what was only estimated: never added together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageCostTotals {
    pub actual: UsageAmounts,
    pub estimated: UsageAmounts,
    pub actual_turns: i64,
    pub estimated_turns: i64,
    /// As for tokens.
    pub carried: i64,
    pub unknown: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageTotals {
    /// Agent turns in the window.
    pub turns: i64,
    pub tokens: UsageTokenTotals,
    pub cost: UsageCostTotals,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageGroupTotals {
    /// What the group is of; `None` for the turns that do not say.
    pub key: Option<String>,
    pub totals: UsageTotals,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageWindow {
    /// Turns that started at or after this.
    pub from: Option<String>,
    /// And before this.
    pub to: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageSummary {
    pub total: UsageTotals,
    pub groups: Vec<UsageGroupTotals>,
}

/// Whether the turn is in the window: `from` is in it, `to` is not, so adjoining windows share no turn.
pub fn in_usage_window(entry: &UsageEntry, window: &UsageWindow) -> bool {
    let at = date::parse(&entry.at);
    // A time that is none compares with nothing, as `NaN` does.
    let against = |bound: &str| at.zip(date::parse(bound)).map(|(at, bound)| at.cmp(&bound));
    let started = window
        .from
        .as_deref()
        .is_none_or(|from| against(from).is_some_and(Ordering::is_ge));
    started
        && window
            .to
            .as_deref()
            .is_none_or(|to| against(to).is_some_and(Ordering::is_lt))
}

/// Sum the entries of a window. A turn carried into a later one is in that one's figure, so it is
/// neither summed nor unknown but counted as `carried`: if a window ends between the two, or they are of
/// two groups, the spending is in the later one's.
pub fn summarize_usage<'a>(
    entries: impl IntoIterator<Item = &'a UsageEntry>,
    window: &UsageWindow,
    by: Option<UsageGroup>,
) -> UsageSummary {
    let mut total = UsageTotals::default();
    let mut groups: IndexMap<Option<String>, UsageTotals> = IndexMap::new();
    for entry in entries {
        if !in_usage_window(entry, window) {
            continue;
        }
        total.add(entry);
        if let Some(by) = by {
            groups.entry(by.key(entry)).or_default().add(entry);
        }
    }
    groups.sort_by(|a, _, b, _| match (a, b) {
        (Some(a), Some(b)) => string::compare(a, b),
        (a, b) => b.is_some().cmp(&a.is_some()),
    });
    let groups = groups.into_iter().map(|(key, totals)| UsageGroupTotals { key, totals });
    UsageSummary {
        total,
        groups: groups.collect(),
    }
}

impl UsageTotals {
    fn add(&mut self, entry: &UsageEntry) {
        self.turns += 1;
        let sum = &mut self.tokens;
        match &entry.tokens {
            UsageTokens::Reported(tokens) => {
                sum.reported += 1;
                sum.partial += i64::from(tokens.partial);
                sum.input += tokens.input;
                sum.cached_input += tokens.cached_input;
                if let Some(written) = tokens.cache_write {
                    *sum.cache_write.get_or_insert(0) += written;
                }
                sum.output += tokens.output;
            }
            UsageTokens::Unknown(_) => sum.unknown += 1,
            UsageTokens::Carried(_) => sum.carried += 1,
        }
        let sum = &mut self.cost;
        let (turns, amounts, costs) = match &entry.cost {
            UsageCost::Actual(cost) => (&mut sum.actual_turns, &mut sum.actual, &cost.costs),
            UsageCost::Estimated(cost) => (&mut sum.estimated_turns, &mut sum.estimated, &cost.costs),
            UsageCost::Unknown(_) => {
                sum.unknown += 1;
                return;
            }
            UsageCost::Carried(_) => {
                sum.carried += 1;
                return;
            }
        };
        *turns += 1;
        for cost in costs {
            *amounts.entry(cost.currency.clone()).or_insert(0.0) += cost.amount;
        }
    }
}
