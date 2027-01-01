//! The scheduler: given a plan snapshot, decide which work items may be handed to agents now, which
//! are waiting (and on what), which are held for risk, and which can never run, plus a priority order
//! with human-readable reasons.
//!
//! Pure and deterministic. Dependencies are evaluated *live* against the current work items and
//! decisions, so the schedule never trusts a stale `Dependency.status` (the PlanService persists
//! status transitions afterwards).

use std::collections::{HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};
use orrery_js::{date, number, string};
use orrery_model::planning::{estimate_weight, priority_rank};
use orrery_model::{
    DEPENDENCY_START_PHASE, Decision, DecisionStatus, Dependency, DependencyStatus, DependencyTarget, DependencyType,
    Plan, PriorityWeights, RISK_LEVELS, Risk, RiskLevel, RiskMatrixConfig, SchedulingPolicy, SchedulingPolicyWeights,
    SchedulingStrategy, WorkItem, WorkItemPriority, WorkItemStatus,
};
use serde::{Deserialize, Serialize};

use super::graph::{
    DependencyGraph, PathInfo, build_dependency_graph, critical_path, drop_cycle_closing_edges, find_cycles,
    longest_downstream_paths, topological_waves, transitive_downstream, without_edges,
};
use super::risk::{
    ExposureLevel, RiskExposure, RiskSummary, RisksByLevel, ScoredRisk, item_risk_exposure, level_rank,
    risks_mitigated_by, summarize_risks,
};

pub fn strategy_weights(strategy: SchedulingStrategy) -> PriorityWeights {
    match strategy {
        SchedulingStrategy::CriticalPath => PriorityWeights::default(),
        SchedulingStrategy::RiskFirst => PriorityWeights {
            critical_path: 1.0,
            dependents: 1.0,
            risk: 3.0,
            mitigation: 3.0,
            priority: 1.5,
            age: 0.5,
        },
        SchedulingStrategy::MostDependents => PriorityWeights {
            critical_path: 1.0,
            dependents: 3.0,
            risk: 1.0,
            mitigation: 1.0,
            priority: 1.5,
            age: 0.5,
        },
        SchedulingStrategy::Fifo => PriorityWeights {
            critical_path: 0.0,
            dependents: 0.0,
            risk: 0.0,
            mitigation: 0.0,
            priority: 1.0,
            age: 3.0,
        },
    }
}

/// Work item ids gated by a decision: the `from` side of every `blocks` dependency on it that still
/// expresses an ordering (open or satisfied; waived and failed ones no longer gate). This is the
/// only source of truth; `Decision` carries no copy.
pub fn decision_blocks(decision_id: &str, dependencies: &[Dependency]) -> Vec<String> {
    decision_blocks_in(
        decision_id,
        dependencies,
        &[DependencyStatus::Open, DependencyStatus::Satisfied],
    )
}

/// [`decision_blocks`] for the dependencies in one of `statuses`.
pub fn decision_blocks_in(
    decision_id: &str,
    dependencies: &[Dependency],
    statuses: &[DependencyStatus],
) -> Vec<String> {
    let gated: IndexSet<&String> = dependencies
        .iter()
        .filter(|d| blocks_decision(d, decision_id) && statuses.contains(&d.status))
        .map(|d| &d.from)
        .collect();
    gated.into_iter().cloned().collect()
}

fn blocks_decision(d: &Dependency, decision_id: &str) -> bool {
    d.r#type == DependencyType::Blocks
        && matches!(&d.target, DependencyTarget::Decision(target) if target.decision_id == decision_id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DependencyState {
    Satisfied,
    Waiting,
    Failed,
    Waived,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyEvaluation {
    pub state: DependencyState,
    /// One line a human can read: "waiting for auth-api to produce spec".
    pub detail: String,
}

fn is_settled(status: WorkItemStatus) -> bool {
    matches!(
        status,
        WorkItemStatus::Done | WorkItemStatus::Failed | WorkItemStatus::Cancelled
    )
}

/// Share of an upstream estimate that elapses before a stage-level dependent (`other@spec`) can
/// start. Such edges exist to let work overlap, so the critical path charges them half the upstream
/// weight instead of all of it; a plain edge waits for the whole item.
pub const STAGE_EDGE_LAG: f64 = 0.5;
/// Share of a dependent's own estimate that runs before a later required phase (`other#build`). The
/// dependent starts alongside the upstream item and only that phase waits for it, so the critical
/// path overlaps this much of the dependent with the upstream. The schedule does not know where the
/// phase sits in the dependent's workflow, so this is a heuristic like `STAGE_EDGE_LAG`.
pub const LATER_PHASE_LEAD: f64 = 0.5;
/// Share of an estimate the critical path still charges for an item that is already underway (in
/// progress, or dispatched per `ScheduleInput::running`). The schedule has no per-item measure of
/// elapsed work, so a started item counts as half done.
pub const IN_PROGRESS_REMAINING: f64 = 0.5;

/// `LATER_PHASE_LEAD` as a share of what the critical path charges the dependent. An item already
/// underway is assumed `1 - IN_PROGRESS_REMAINING` done, and that work came out of its pre-phase
/// part first, so only what is left of that part can still overlap.
fn later_phase_lead(underway: bool) -> f64 {
    if underway {
        (LATER_PHASE_LEAD - (1.0 - IN_PROGRESS_REMAINING)).max(0.0) / IN_PROGRESS_REMAINING
    } else {
        LATER_PHASE_LEAD
    }
}

pub fn evaluate_dependency<'a>(
    d: &Dependency,
    item: impl Fn(&str) -> Option<&'a WorkItem>,
    decision: impl Fn(&str) -> Option<&'a Decision>,
) -> DependencyEvaluation {
    let evaluation = |state, detail| DependencyEvaluation { state, detail };
    let satisfied = |detail| evaluation(DependencyState::Satisfied, detail);
    let failed = |detail| evaluation(DependencyState::Failed, detail);
    let waiting = |detail| evaluation(DependencyState::Waiting, detail);
    let said = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    if d.status == DependencyStatus::Waived {
        let why = said(&d.resolution).map_or(String::new(), |why| format!(": {why}"));
        return evaluation(DependencyState::Waived, format!("waived{why}"));
    }
    if d.status == DependencyStatus::Satisfied {
        return satisfied(d.resolution.clone().unwrap_or_else(|| "satisfied".to_owned()));
    }
    match &d.target {
        DependencyTarget::WorkItem(target) => {
            let Some(up) = item(&target.work_item_id) else {
                return failed(format!("upstream work item {} is not in the plan", target.work_item_id));
            };
            if up.status == WorkItemStatus::Done {
                return satisfied(format!("{} is done", up.slug));
            }
            let stage = target.stage.as_ref().filter(|stage| !stage.is_empty());
            if let Some(stage) = stage
                && up.produced.get(stage).is_some_and(|artifact| !artifact.is_empty())
            {
                return satisfied(format!("{} produced {stage}", up.slug));
            }
            if matches!(
                up.status,
                WorkItemStatus::Failed | WorkItemStatus::Cancelled | WorkItemStatus::Blocked
            ) {
                return failed(format!("{} is {}", up.slug, up.status));
            }
            waiting(match stage {
                Some(stage) => format!("waiting for {} to produce {stage}", up.slug),
                None => format!("waiting for {} to be done (currently {})", up.slug, up.status),
            })
        }
        DependencyTarget::Decision(target) => {
            let Some(dec) = decision(&target.decision_id) else {
                return failed(format!("decision {} is not in the plan", target.decision_id));
            };
            match dec.status {
                DecisionStatus::Decided => satisfied(format!(
                    "decision {} = {}",
                    dec.key,
                    dec.chosen.as_deref().unwrap_or("?")
                )),
                DecisionStatus::Superseded => failed(format!("decision {} was superseded", dec.key)),
                DecisionStatus::Deferred => waiting(format!("waiting for decision {} (deferred)", dec.key)),
                DecisionStatus::Open => waiting(format!("waiting for decision {}", dec.key)),
            }
        }
        DependencyTarget::External(target) => {
            if d.status == DependencyStatus::Failed {
                return failed(
                    d.resolution
                        .clone()
                        .unwrap_or_else(|| format!("external dependency {} failed", target.key)),
                );
            }
            let what = said(&target.description).map_or(String::new(), |what| format!(" ({what})"));
            waiting(format!("waiting for external '{}'{what}", target.key))
        }
    }
}

/// What each priority factor counts for one item, 0 to 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriorityFactors {
    pub critical_path: f64,
    pub dependents: f64,
    pub risk: f64,
    pub mitigation: f64,
    pub priority: f64,
    pub age: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemPriority {
    pub score: f64,
    pub factors: PriorityFactors,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledItem {
    pub work_item_id: String,
    pub slug: String,
    pub priority: ItemPriority,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingOn {
    pub dependency_id: String,
    pub detail: String,
    pub required_by: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingItem {
    pub work_item_id: String,
    pub slug: String,
    pub waiting_on: Vec<WaitingOn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldItem {
    pub work_item_id: String,
    pub slug: String,
    pub level: ExposureLevel,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnschedulableItem {
    pub work_item_id: String,
    pub slug: String,
    pub reason: String,
    pub dependency_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettledItems {
    pub done: Vec<String>,
    pub failed: Vec<String>,
    pub cancelled: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CriticalPath {
    pub work_item_ids: Vec<String>,
    pub length: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoredDependency {
    pub dependency_id: String,
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDecision {
    pub decision_id: String,
    pub key: String,
    pub title: String,
    pub blocks: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub computed_at: String,
    pub strategy: SchedulingStrategy,
    pub policy: SchedulingPolicy,
    /// Dispatchable now, best first.
    pub ready: Vec<ScheduledItem>,
    pub running: Vec<String>,
    pub waiting: Vec<WaitingItem>,
    pub held: Vec<HeldItem>,
    pub unschedulable: Vec<UnschedulableItem>,
    pub settled: SettledItems,
    /// Topological layers over every unsettled item (plan view, not dispatch order).
    pub waves: Vec<Vec<String>>,
    /// Heaviest remaining chain (settled items excluded); `length` is in estimate units.
    pub critical_path: CriticalPath,
    /// Cycles among `blocks` edges, each in edge order; every item in one is unschedulable.
    pub cycles: Vec<Vec<String>>,
    /// `soft` edges left out of the ordering view because they pointed back into a cycle.
    pub ignored_soft_dependencies: Vec<IgnoredDependency>,
    pub risk: RiskSummary,
    pub exposure: IndexMap<String, RiskExposure>,
    pub open_decisions: Vec<OpenDecision>,
    pub priorities: IndexMap<String, ItemPriority>,
    pub dependency_states: IndexMap<String, DependencyEvaluation>,
}

/// Policy fields that replace a plan's own for one call (a node's `concurrency`, say).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SchedulingPolicyOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<SchedulingStrategy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weights: Option<SchedulingPolicyWeights>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_appetite: Option<RiskLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold_above_appetite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigate_first: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order_soft_dependencies: Option<bool>,
}

impl SchedulingPolicyOverrides {
    /// `{ ...policy, ...overrides }`: `weights` are replaced as a whole.
    pub fn over(&self, policy: &SchedulingPolicy) -> SchedulingPolicy {
        SchedulingPolicy {
            strategy: self.strategy.unwrap_or(policy.strategy),
            weights: self.weights.clone().or_else(|| policy.weights.clone()),
            concurrency: self.concurrency.unwrap_or(policy.concurrency),
            risk_appetite: self.risk_appetite.unwrap_or(policy.risk_appetite),
            hold_above_appetite: self.hold_above_appetite.unwrap_or(policy.hold_above_appetite),
            mitigate_first: self.mitigate_first.unwrap_or(policy.mitigate_first),
            order_soft_dependencies: self.order_soft_dependencies.unwrap_or(policy.order_soft_dependencies),
        }
    }
}

pub struct ScheduleInput<'a> {
    pub plan: &'a Plan,
    pub items: &'a [WorkItem],
    pub dependencies: &'a [Dependency],
    pub risks: &'a [Risk],
    pub decisions: &'a [Decision],
    pub now: &'a str,
    /// Per-call policy overrides (e.g. a node's `concurrency`).
    pub policy: Option<&'a SchedulingPolicyOverrides>,
    /// Limit *dispatch* candidates (ready/waiting/held) to these items; the graph still spans the whole plan.
    pub in_scope: Option<&'a dyn Fn(&WorkItem) -> bool>,
    /// Items currently executing (in addition to those with status in-progress).
    pub running: &'a [String],
}

pub fn resolve_policy(
    plan: &Plan,
    overrides: Option<&SchedulingPolicyOverrides>,
) -> (SchedulingPolicy, PriorityWeights) {
    let mut policy = overrides.map_or_else(|| plan.policy.clone(), |overrides| overrides.over(&plan.policy));
    let mut weights = strategy_weights(policy.strategy);
    if let Some(own) = &mut policy.weights {
        // As the policy's schema does it: one weight given fills in the others with their defaults, which
        // are those of `critical-path`, whatever the strategy is.
        let defaults = PriorityWeights::default();
        weights = PriorityWeights {
            critical_path: *own.critical_path.get_or_insert(defaults.critical_path),
            dependents: *own.dependents.get_or_insert(defaults.dependents),
            risk: *own.risk.get_or_insert(defaults.risk),
            mitigation: *own.mitigation.get_or_insert(defaults.mitigation),
            priority: *own.priority.get_or_insert(defaults.priority),
            age: *own.age.get_or_insert(defaults.age),
        };
    }
    (policy, weights)
}

pub fn compute_schedule(input: &ScheduleInput<'_>) -> Schedule {
    let (policy, weights) = resolve_policy(input.plan, input.policy);
    let matrix = &input.plan.risk_matrix;
    let items_by_id: HashMap<&str, &WorkItem> = input.items.iter().map(|i| (i.id.as_str(), i)).collect();
    let decisions_by_id: HashMap<&str, &Decision> = input.decisions.iter().map(|d| (d.id.as_str(), d)).collect();
    let slug_of = |id: &str| items_by_id.get(id).map_or(id, |item| item.slug.as_str()).to_owned();
    let running: IndexSet<String> = input
        .items
        .iter()
        .filter(|item| item.status == WorkItemStatus::InProgress)
        .map(|item| &item.id)
        .chain(input.running)
        .cloned()
        .collect();

    // The graph spans the *remaining* work: settled items are neither nodes nor edges, so an edge to
    // a done item simply disappears, waves show what is left and the critical path length is the
    // remaining estimate (an item already underway counts `IN_PROGRESS_REMAINING` of its estimate).
    let candidates: Vec<&WorkItem> = input.items.iter().filter(|item| !is_settled(item.status)).collect();
    let item_ids: Vec<String> = candidates.iter().map(|item| item.id.clone()).collect();
    // Only `blocks` edges can make work impossible, so cycle detection runs on them alone: a `soft`
    // edge never blocks (see `DependencyType`), and a soft back-reference must not strand the items
    // it points at.
    let blocking_graph = build_dependency_graph(&item_ids, input.dependencies, &[DependencyType::Blocks]);
    let cycles = find_cycles(&blocking_graph);
    // Ordering view for waves / critical path / dependent counts: `soft` edges join in when the
    // policy says so, minus the ones that would close a cycle (they are hints, so they yield).
    let (graph, dropped) = if policy.order_soft_dependencies {
        let whole = build_dependency_graph(
            &item_ids,
            input.dependencies,
            &[DependencyType::Blocks, DependencyType::Soft],
        );
        let relaxed = drop_cycle_closing_edges(whole, &[DependencyType::Soft]);
        (relaxed.graph, relaxed.dropped)
    } else {
        (blocking_graph, Vec::new())
    };
    // Dependency evaluation, once.
    let mut dependency_states: IndexMap<String, DependencyEvaluation> = IndexMap::new();
    let mut deps_by_item: HashMap<&str, Vec<&Dependency>> = HashMap::new();
    for d in input.dependencies {
        let evaluation = evaluate_dependency(
            d,
            |id| items_by_id.get(id).copied(),
            |id| decisions_by_id.get(id).copied(),
        );
        dependency_states.insert(d.id.clone(), evaluation);
        deps_by_item.entry(&d.from).or_default().push(d);
    }
    let state_of = |d: &Dependency| dependency_states[&d.id].state;

    // The critical path counts only constraints still ahead: an edge whose dependency is already
    // satisfied (a produced stage, a manually satisfied dependency) no longer delays its dependent, so
    // it must not carry its upstream's own waiting into the dependent's chain. Waves and readiness
    // keep the full ordering view.
    let path_graph = without_edges(&graph, |edge| {
        dependency_states[&edge.dependency_id].state == DependencyState::Satisfied
    });
    let paths = longest_downstream_paths(
        &path_graph,
        |id| {
            let weight = estimate_weight(items_by_id.get(id).and_then(|item| item.estimate.as_deref()));
            weight
                * if running.contains(id) {
                    IN_PROGRESS_REMAINING
                } else {
                    1.0
                }
        },
        |edge| if edge.stage.is_some() { STAGE_EDGE_LAG } else { 1.0 },
        |edge| match edge.required_by {
            Some(_) => later_phase_lead(running.contains(&edge.from)),
            None => 0.0,
        },
    );
    let heaviest = critical_path(&paths);
    let waves = topological_waves(&graph).waves;

    let exposure: IndexMap<String, RiskExposure> = input
        .items
        .iter()
        .map(|item| (item.id.clone(), item_risk_exposure(&item.id, input.risks, matrix)))
        .collect();

    // Priorities for every unsettled item (so explanations exist for waiting items too).
    let priorities = compute_priorities(&Candidates {
        items: &candidates,
        graph: &graph,
        paths: &paths,
        critical_path: &heaviest,
        exposure: &exposure,
        risks: input.risks,
        matrix,
        weights: &weights,
        policy: &policy,
        now: input.now,
        slug_of: &slug_of,
    });

    let mut ready: Vec<ScheduledItem> = Vec::new();
    let mut waiting: Vec<WaitingItem> = Vec::new();
    let mut held: Vec<HeldItem> = Vec::new();
    let mut unschedulable: Vec<UnschedulableItem> = Vec::new();
    let mut settled = SettledItems::default();

    for item in input.items {
        match item.status {
            WorkItemStatus::Done => settled.done.push(item.id.clone()),
            WorkItemStatus::Failed => settled.failed.push(item.id.clone()),
            WorkItemStatus::Cancelled => settled.cancelled.push(item.id.clone()),
            _ => {}
        }
        if is_settled(item.status)
            || running.contains(&item.id)
            || input.in_scope.is_some_and(|in_scope| !in_scope(item))
        {
            continue;
        }
        if let Some(cycle) = cycles.iter().find(|cycle| cycle.contains(&item.id)) {
            // Members come in edge order; repeat the head so the ring reads as one.
            let ring: Vec<String> = cycle.iter().chain(cycle.first()).map(|id| slug_of(id)).collect();
            unschedulable.push(UnschedulableItem {
                work_item_id: item.id.clone(),
                slug: item.slug.clone(),
                reason: format!("dependency cycle: {}", ring.join(" -> ")),
                dependency_ids: Vec::new(),
            });
            continue;
        }
        let blocking: Vec<&Dependency> = deps_by_item
            .get(item.id.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|d| d.r#type == DependencyType::Blocks)
            .collect();
        let failed: Vec<&&Dependency> = blocking
            .iter()
            .filter(|d| state_of(d) == DependencyState::Failed)
            .collect();
        if !failed.is_empty() {
            let details: Vec<&str> = failed
                .iter()
                .map(|d| dependency_states[&d.id].detail.as_str())
                .collect();
            unschedulable.push(UnschedulableItem {
                work_item_id: item.id.clone(),
                slug: item.slug.clone(),
                reason: details.join("; "),
                dependency_ids: failed.iter().map(|d| d.id.clone()).collect(),
            });
            continue;
        }
        let waits = |at_start: bool| {
            blocking.iter().filter(move |d| {
                (d.required_by == DEPENDENCY_START_PHASE) == at_start && state_of(d) == DependencyState::Waiting
            })
        };
        let mut waiting_on: Vec<WaitingOn> = waits(true)
            .map(|d| WaitingOn {
                dependency_id: d.id.clone(),
                detail: dependency_states[&d.id].detail.clone(),
                required_by: d.required_by.clone(),
            })
            .collect();
        // A later-phase dependency (`other#build`) lets the item start early, but only once the
        // upstream item is itself underway; otherwise the item would just occupy a slot waiting.
        for d in waits(false) {
            let DependencyTarget::WorkItem(target) = &d.target else {
                continue;
            };
            let upstream = items_by_id.get(target.work_item_id.as_str());
            if upstream.is_some_and(|item| has_started(item, &running)) {
                continue;
            }
            waiting_on.push(WaitingOn {
                dependency_id: d.id.clone(),
                detail: format!(
                    "waiting for {} to start (needed by {})",
                    upstream.map_or("upstream", |item| item.slug.as_str()),
                    d.required_by
                ),
                required_by: d.required_by.clone(),
            });
        }
        if !waiting_on.is_empty() {
            waiting.push(WaitingItem {
                work_item_id: item.id.clone(),
                slug: item.slug.clone(),
                waiting_on,
            });
            continue;
        }
        let exposed = &exposure[&item.id];
        if policy.hold_above_appetite && exposed.level > policy.risk_appetite.into() {
            let many = exposed.risks.len() > 1;
            held.push(HeldItem {
                work_item_id: item.id.clone(),
                slug: item.slug.clone(),
                level: exposed.level,
                reason: format!(
                    "open {} risk{} {} exceed{} the plan's appetite ({}); accept or mitigate first",
                    exposed.level.as_str(),
                    if many { "s" } else { "" },
                    keys(&exposed.risks),
                    if many { "" } else { "s" },
                    policy.risk_appetite
                ),
            });
            continue;
        }
        ready.push(ScheduledItem {
            work_item_id: item.id.clone(),
            slug: item.slug.clone(),
            priority: priorities[&item.id].clone(),
        });
    }
    ready.sort_by(|a, b| {
        b.priority
            .score
            .total_cmp(&a.priority.score)
            .then_with(|| string::locale_compare(&a.slug, &b.slug))
    });

    // `blocks` follows the live dependency states like everything else: an unsettled item whose
    // `blocks` dependency on the decision is still waiting (not a persisted `status`).
    let open_decisions = input
        .decisions
        .iter()
        .filter(|d| matches!(d.status, DecisionStatus::Open | DecisionStatus::Deferred))
        .map(|decision| OpenDecision {
            decision_id: decision.id.clone(),
            key: decision.key.clone(),
            title: decision.title.clone(),
            blocks: input
                .dependencies
                .iter()
                .filter(|d| blocks_decision(d, &decision.id) && state_of(d) == DependencyState::Waiting)
                .filter(|d| {
                    items_by_id
                        .get(d.from.as_str())
                        .is_some_and(|item| !is_settled(item.status))
                })
                .map(|d| d.from.clone())
                .collect(),
        })
        .collect();

    Schedule {
        computed_at: input.now.to_owned(),
        strategy: policy.strategy,
        policy,
        ready,
        running: running.into_iter().collect(),
        waiting,
        held,
        unschedulable,
        settled,
        waves,
        critical_path: CriticalPath {
            work_item_ids: heaviest.path,
            length: heaviest.length,
        },
        cycles,
        ignored_soft_dependencies: dropped
            .into_iter()
            .map(|edge| IgnoredDependency {
                dependency_id: edge.dependency_id,
                from: edge.from,
                to: edge.to,
            })
            .collect(),
        risk: summarize_risks(input.risks, matrix, 5),
        exposure,
        open_decisions,
        priorities,
        dependency_states,
    }
}

fn has_started(item: &WorkItem, running: &IndexSet<String>) -> bool {
    matches!(item.status, WorkItemStatus::InProgress | WorkItemStatus::Done)
        || running.contains(&item.id)
        || !item.produced.is_empty()
}

fn keys(risks: &[ScoredRisk]) -> String {
    let keys: Vec<&str> = risks.iter().map(|risk| risk.key.as_str()).collect();
    keys.join(", ")
}

struct Candidates<'a> {
    items: &'a [&'a WorkItem],
    graph: &'a DependencyGraph,
    paths: &'a IndexMap<String, PathInfo>,
    critical_path: &'a PathInfo,
    exposure: &'a IndexMap<String, RiskExposure>,
    risks: &'a [Risk],
    matrix: &'a RiskMatrixConfig,
    weights: &'a PriorityWeights,
    policy: &'a SchedulingPolicy,
    now: &'a str,
    slug_of: &'a dyn Fn(&str) -> String,
}

fn compute_priorities(input: &Candidates<'_>) -> IndexMap<String, ItemPriority> {
    struct Raw<'a> {
        item: &'a WorkItem,
        dependents: IndexSet<String>,
        mitigates: Vec<ScoredRisk>,
        path: f64,
        risk: f64,
        mitigation: f64,
        priority: f64,
        age: f64,
    }
    // A time that cannot be read counts as none given.
    let parse = |time: &str| date::parse(time).filter(|ms| *ms != 0).map(|ms| ms as f64);
    let now = parse(input.now).unwrap_or(0.0);
    let on_critical_path: HashSet<&String> = input.critical_path.path.iter().collect();
    let raw: Vec<Raw<'_>> = input
        .items
        .iter()
        .map(|item| {
            let mitigates = if input.policy.mitigate_first {
                risks_mitigated_by(&item.id, input.risks, input.matrix)
            } else {
                Vec::new()
            };
            Raw {
                item,
                dependents: transitive_downstream(input.graph, &item.id),
                path: input.paths.get(&item.id).map_or(0.0, |path| path.length),
                risk: input.exposure.get(&item.id).map_or(0, |exposure| exposure.score) as f64,
                // Level-weighted so that mitigating even a `low` risk counts for something (0.25 .. 1);
                // the "mitigates ..." reason below only appears when this factor is non-zero.
                mitigation: mitigates
                    .iter()
                    .map(|risk| level_rank(risk.level))
                    .max()
                    .map_or(0.0, |rank| (rank + 1) as f64 / RISK_LEVELS.len() as f64),
                mitigates,
                priority: priority_rank(item.priority) as f64 / 3.0,
                age: (now - parse(&item.created_at).unwrap_or(now)).max(0.0),
            }
        })
        .collect();
    let max = |f: fn(&Raw<'_>) -> f64| raw.iter().map(f).fold(1e-9, f64::max);
    let max_path = max(|r| r.path);
    let max_dependents = max(|r| r.dependents.len() as f64);
    let max_risk = max(|r| r.risk);
    let max_age = max(|r| r.age);
    let round = |n: f64| number::round(n * 1000.0) / 1000.0;
    let mut out = IndexMap::new();
    for r in &raw {
        let factors = PriorityFactors {
            critical_path: r.path / max_path,
            dependents: r.dependents.len() as f64 / max_dependents,
            risk: r.risk / max_risk,
            mitigation: r.mitigation,
            priority: r.priority,
            age: r.age / max_age,
        };
        let weights = input.weights;
        // Added up in this order: another one rounds differently.
        let score = [
            factors.critical_path * weights.critical_path,
            factors.dependents * weights.dependents,
            factors.risk * weights.risk,
            factors.mitigation * weights.mitigation,
            factors.priority * weights.priority,
            factors.age * weights.age,
        ]
        .into_iter()
        .fold(0.0, |sum, part| sum + part);
        let mut reasons = Vec::new();
        if !r.dependents.is_empty() {
            let slugs: Vec<String> = r.dependents.iter().map(|id| (input.slug_of)(id)).collect();
            reasons.push(format!(
                "unblocks {} item{} ({})",
                slugs.len(),
                if slugs.len() > 1 { "s" } else { "" },
                slugs.join(", ")
            ));
        }
        // Membership in `schedule.critical_path` itself, so the reason, `explain_work_item` and the
        // reported path never disagree (ties, or a chain that is not the heaviest from this item).
        if on_critical_path.contains(&r.item.id) {
            reasons.push(format!(
                "on the critical path (length {})",
                number::to_string(input.critical_path.length)
            ));
        }
        if let Some(exposed) = input
            .exposure
            .get(&r.item.id)
            .filter(|exposed| exposed.level != ExposureLevel::None)
        {
            reasons.push(format!(
                "exposed to {} risk: {}",
                exposed.level.as_str(),
                keys(&exposed.risks)
            ));
        }
        if !r.mitigates.is_empty() {
            let risks: Vec<String> = r
                .mitigates
                .iter()
                .map(|risk| format!("{} ({})", risk.key, risk.level))
                .collect();
            reasons.push(format!("mitigates {}", risks.join(", ")));
        }
        if r.item.priority != WorkItemPriority::Normal {
            reasons.push(format!("priority {}", r.item.priority));
        }
        out.insert(
            r.item.id.clone(),
            ItemPriority {
                score: round(score),
                factors: PriorityFactors {
                    critical_path: round(factors.critical_path),
                    dependents: round(factors.dependents),
                    risk: round(factors.risk),
                    mitigation: round(factors.mitigation),
                    priority: round(factors.priority),
                    age: round(factors.age),
                },
                reasons,
            },
        );
    }
    out
}

/// Human-readable lines about one item's place in the schedule (`plan explain`, prompts).
pub fn explain_work_item(schedule: &Schedule, items: &[WorkItem], work_item_id: &str) -> Vec<String> {
    let find = |id: &str| items.iter().find(|item| item.id == id);
    let Some(item) = find(work_item_id) else {
        return vec![format!("work item {work_item_id} is not in the plan")];
    };
    let priority = if item.priority == WorkItemPriority::Normal {
        String::new()
    } else {
        format!(" (priority {})", item.priority)
    };
    let mut lines = vec![format!("{}: {}{priority}", item.slug, item.status)];
    if let Some(at) = schedule.ready.iter().position(|r| r.work_item_id == work_item_id) {
        lines.push(format!(
            "ready - position {} of {} (score {})",
            at + 1,
            schedule.ready.len(),
            number::to_string(schedule.ready[at].priority.score)
        ));
    }
    if let Some(waiting) = schedule.waiting.iter().find(|w| w.work_item_id == work_item_id) {
        lines.extend(waiting.waiting_on.iter().map(|w| format!("waiting: {}", w.detail)));
    }
    if let Some(held) = schedule.held.iter().find(|h| h.work_item_id == work_item_id) {
        lines.push(format!("held: {}", held.reason));
    }
    if let Some(bad) = schedule.unschedulable.iter().find(|u| u.work_item_id == work_item_id) {
        lines.push(format!("cannot run: {}", bad.reason));
    }
    if schedule.running.iter().any(|id| id == work_item_id) {
        lines.push("running".to_owned());
    }
    if let Some(priority) = schedule.priorities.get(work_item_id) {
        lines.extend(priority.reasons.iter().map(|reason| format!("why: {reason}")));
    }
    let path = &schedule.critical_path.work_item_ids;
    if path.iter().any(|id| id == work_item_id) {
        let slugs: Vec<&str> = path
            .iter()
            .map(|id| find(id).map_or(id.as_str(), |item| item.slug.as_str()))
            .collect();
        lines.push(format!("critical path: {}", slugs.join(" -> ")));
    }
    if let Some(wave) = schedule
        .waves
        .iter()
        .position(|wave| wave.iter().any(|id| id == work_item_id))
    {
        lines.push(format!("wave {} of {}", wave + 1, schedule.waves.len()));
    }
    lines
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactReady {
    pub slug: String,
    pub score: f64,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactWaiting {
    pub slug: String,
    pub on: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactHeld {
    pub slug: String,
    pub level: ExposureLevel,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactUnschedulable {
    pub slug: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactTopRisk {
    pub key: String,
    pub level: RiskLevel,
    pub score: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactRisk {
    pub open: i64,
    pub highest_level: ExposureLevel,
    pub by_level: RisksByLevel,
    pub top: Vec<CompactTopRisk>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactOpenDecision {
    pub key: String,
    pub title: String,
    pub blocks: Vec<String>,
}

/// Slug-based, JSON-friendly view for run vars, prompts, gates and the command line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactSchedule {
    pub computed_at: String,
    pub strategy: SchedulingStrategy,
    pub ready: Vec<CompactReady>,
    pub running: Vec<String>,
    pub waiting: Vec<CompactWaiting>,
    pub held: Vec<CompactHeld>,
    pub unschedulable: Vec<CompactUnschedulable>,
    pub done: Vec<String>,
    pub failed: Vec<String>,
    pub waves: Vec<Vec<String>>,
    pub critical_path: Vec<String>,
    pub critical_path_length: f64,
    pub cycles: Vec<Vec<String>>,
    pub risk: CompactRisk,
    pub open_decisions: Vec<CompactOpenDecision>,
}

pub fn compact_schedule(schedule: &Schedule, items: &[WorkItem]) -> CompactSchedule {
    let by_id: HashMap<&str, &str> = items
        .iter()
        .map(|item| (item.id.as_str(), item.slug.as_str()))
        .collect();
    let slugs = |ids: &Vec<String>| -> Vec<String> {
        ids.iter()
            .map(|id| by_id.get(id.as_str()).copied().unwrap_or(id).to_owned())
            .collect()
    };
    CompactSchedule {
        computed_at: schedule.computed_at.clone(),
        strategy: schedule.strategy,
        ready: schedule
            .ready
            .iter()
            .map(|r| CompactReady {
                slug: r.slug.clone(),
                score: r.priority.score,
                reasons: r.priority.reasons.clone(),
            })
            .collect(),
        running: slugs(&schedule.running),
        waiting: schedule
            .waiting
            .iter()
            .map(|w| CompactWaiting {
                slug: w.slug.clone(),
                on: w.waiting_on.iter().map(|on| on.detail.clone()).collect(),
            })
            .collect(),
        held: schedule
            .held
            .iter()
            .map(|h| CompactHeld {
                slug: h.slug.clone(),
                level: h.level,
                reason: h.reason.clone(),
            })
            .collect(),
        unschedulable: schedule
            .unschedulable
            .iter()
            .map(|u| CompactUnschedulable {
                slug: u.slug.clone(),
                reason: u.reason.clone(),
            })
            .collect(),
        done: slugs(&schedule.settled.done),
        failed: slugs(&schedule.settled.failed),
        waves: schedule.waves.iter().map(slugs).collect(),
        critical_path: slugs(&schedule.critical_path.work_item_ids),
        critical_path_length: schedule.critical_path.length,
        cycles: schedule.cycles.iter().map(slugs).collect(),
        risk: CompactRisk {
            open: schedule.risk.open,
            highest_level: schedule.risk.highest_level,
            by_level: schedule.risk.by_level,
            top: schedule
                .risk
                .top
                .iter()
                .map(|risk| CompactTopRisk {
                    key: risk.key.clone(),
                    level: risk.level,
                    score: risk.score,
                })
                .collect(),
        },
        open_decisions: schedule
            .open_decisions
            .iter()
            .map(|d| CompactOpenDecision {
                key: d.key.clone(),
                title: d.title.clone(),
                blocks: slugs(&d.blocks),
            })
            .collect(),
    }
}
