//! What a request's consolidations have spent, and what they may still spend.

use std::collections::{HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, Json, Result};
use orrery_model::{OrreryEvent, OrreryEventPayload, OrreryEventType, RunCreated};
use orrery_store::{EventRange, EventStore};

use super::{MEMORY_CONSOLIDATION_VAR, MemoryConsolidationSettings};

/// What a request's consolidations have spent so far (`consolidation_spend`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ConsolidationSpend {
    /// US dollars: what the agents reported, and for a session that reported nothing, its whole cap.
    pub spent_usd: f64,
    /// The consolidation runs started for the request.
    pub attempts: usize,
    /// Agent sessions that took a turn and reported no spend, each counted at its whole cap.
    pub unreported: usize,
}

/// The first event of run `run_id`, when it is the run's creation.
pub(super) async fn creation(events: &dyn EventStore, run_id: &str) -> Result<Option<(String, RunCreated)>> {
    let first = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    let read = events.read_range(run_id, first).await?;
    Ok(read.into_iter().next().and_then(|event| match event.payload {
        OrreryEventPayload::RunCreated(created) => Some((event.at, created)),
        _ => None,
    }))
}

/// What a consolidation run Orrery started itself (a root with no actor and no origin) was launched
/// with; `None` for any other run.
pub(super) fn launched_with(created: &RunCreated) -> Option<&Json> {
    let by_orrery = created.parent_run_id.is_none() && created.actor.is_none() && created.origin.is_none();
    created.vars.get(MEMORY_CONSOLIDATION_VAR).filter(|_| by_orrery)
}

/// The most each agent session of a run reported, in US dollars.
#[derive(Default)]
struct Sessions(IndexMap<String, Option<f64>>);

impl Sessions {
    fn raise(&mut self, session_id: &str, amount: f64) {
        if !amount.is_finite() || amount < 0.0 {
            return;
        }
        let most = self.0.entry(session_id.to_owned()).or_default();
        *most = Some(most.map_or(amount, |before| before.max(amount)));
    }
}

fn reported(read: &[OrreryEvent], held: &HashSet<String>) -> Sessions {
    let mut sessions = Sessions::default();
    let mut of_step: HashMap<&str, IndexSet<&str>> = HashMap::new();
    for event in read {
        match &event.payload {
            OrreryEventPayload::AgentTurnStarted(turn) => {
                if held.contains(&turn.step_run_id) {
                    continue;
                }
                sessions.0.entry(turn.session_id.clone()).or_default();
                of_step.entry(&turn.step_run_id).or_default().insert(&turn.session_id);
            }
            OrreryEventPayload::AgentUpdate(sent) => {
                if let Some(cost) = &sent.update.cost
                    && cost.currency == "USD"
                    && sessions.0.contains_key(&sent.session_id)
                {
                    sessions.raise(&sent.session_id, cost.amount);
                }
            }
            OrreryEventPayload::StepFailed(failed) if failed.error.code == ErrorCode::AgentCapReached.as_str() => {
                let cost = failed.error.details.as_ref().and_then(|details| details.get("costUsd"));
                let Some(cost) = cost.and_then(Json::as_f64) else {
                    continue;
                };
                for session_id in of_step.get(&*failed.step_run_id).into_iter().flatten() {
                    sessions.raise(session_id, cost);
                }
            }
            _ => {}
        }
    }
    sessions
}

/// What the consolidations of request `request_id` have spent, from their record: every root run
/// Orrery started for it (no actor, no origin, its launch var naming the request), whatever
/// workflow it ran, so changing `memory.consolidate.workflow` does not forget earlier attempts; and
/// every run below one. Each agent session that took a turn
/// counts the most it reported (the last `usage_update` cost Claude Code sent, or the spend a cap
/// failure recorded): an estimate, and the call that crosses a cap is spent. A session that took
/// a turn and reported nothing counts as the whole cap its run was started with
/// (`consolidation.maxBudgetUsd`), or as `uncapped_usd` for a run started without one, so it is
/// never counted as free. A run that never got to an agent turn spent nothing. Sessions of the
/// steps in `held` are left out: those steps hold a reservation, which the caller counts instead.
pub async fn consolidation_spend(
    events: &dyn EventStore,
    request_id: &str,
    uncapped_usd: f64,
    held: &HashSet<String>,
) -> Result<ConsolidationSpend> {
    let mut roots: IndexMap<String, Option<f64>> = IndexMap::new();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for run_id in events.list_runs().await? {
        let Some((_, created)) = creation(events, &run_id).await? else {
            continue;
        };
        if let Some(parent) = &created.parent_run_id {
            children.entry(parent.clone()).or_default().push(run_id);
            continue;
        }
        let Some(launch) = launched_with(&created) else {
            continue;
        };
        if launch.get("requestId").and_then(Json::as_str) != Some(request_id) {
            continue;
        }
        let granted = launch.get("maxBudgetUsd").and_then(Json::as_f64);
        roots.insert(run_id, granted.filter(|granted| granted.is_finite() && *granted > 0.0));
    }
    let mut spend = ConsolidationSpend {
        attempts: roots.len(),
        ..ConsolidationSpend::default()
    };
    for (root, granted) in roots {
        let mut tree = IndexSet::from([root]);
        let mut at = 0;
        while let Some(run_id) = tree.get_index(at) {
            let below = children.get(run_id).cloned().unwrap_or_default();
            tree.extend(below);
            at += 1;
        }
        for run_id in tree {
            let types = [
                OrreryEventType::AgentTurnStarted,
                OrreryEventType::AgentUpdate,
                OrreryEventType::StepFailed,
            ];
            let read = events.read_types(&run_id, &types).await?;
            for amount in reported(&read, held).0.into_values() {
                if amount.is_none() {
                    spend.unreported += 1;
                }
                spend.spent_usd += amount.or(granted).unwrap_or(uncapped_usd);
            }
        }
    }
    Ok(spend)
}

/// What request `request_id`'s consolidation may still spend under `settings`, in US dollars (never
/// below zero), or `None` when no cap is set: the cap less what the record says was spent and
/// less what running steps hold reserved (`reserved`: step run id -> dollars).
pub async fn consolidation_budget_left(
    events: &dyn EventStore,
    settings: &MemoryConsolidationSettings,
    request_id: &str,
    reserved: &IndexMap<String, f64>,
) -> Result<Option<f64>> {
    let Some(cap) = settings.max_budget_usd else {
        return Ok(None);
    };
    // `reserved` is one snapshot for both: a step released while the record is read stays counted,
    // once, by its reservation, and its sessions stay out of the record's sum.
    let holding = reserved.keys().cloned().collect();
    let spent = consolidation_spend(events, request_id, cap, &holding).await?.spent_usd;
    let held: f64 = reserved.values().sum();
    Ok(Some((cap - spent - held).max(0.0)))
}
