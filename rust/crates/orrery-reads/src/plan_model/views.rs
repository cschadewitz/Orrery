//! One plan object as the protocol shows it.

use std::collections::HashMap;

use orrery_core::plan::{
    DecisionMatrixInput, DependencyState, ExposureLevel, Schedule, ScoredRisk, decision_blocks,
    evaluate_decision_matrix, is_open_risk, item_risk_exposure, score_risk, validate_decision_matrix,
};
use orrery_model::{
    Decision, DecisionDecidedBy, DecisionMatrixResult, Dependency, DependencyStatus, DependencyTarget, Plan, Risk,
    RiskMatrixConfig, WorkItem,
};
use orrery_protocol::generated::plan::*;

use crate::read_model::filled;

/// Items or decisions by their id.
pub(super) type ById<'a, T> = HashMap<&'a str, &'a T>;

pub(super) fn items_by_id(items: &[WorkItem]) -> ById<'_, WorkItem> {
    items.iter().map(|item| (item.id.as_str(), item)).collect()
}

pub(super) fn decisions_by_id(decisions: &[Decision]) -> ById<'_, Decision> {
    decisions
        .iter()
        .map(|decision| (decision.id.as_str(), decision))
        .collect()
}

/// Where the scheduler put each item, as one lookup. Every item lands in exactly one bucket.
pub(super) fn classify<'a>(schedule: &'a Schedule, items: &'a [WorkItem]) -> HashMap<&'a str, ItemClassification> {
    use ItemClassification as Class;
    let settled = &schedule.settled;
    let mut out = HashMap::new();
    let mut put = |class: Class, ids: &mut dyn Iterator<Item = &'a String>| {
        out.extend(ids.map(|id| (id.as_str(), class)));
    };
    put(Class::Ready, &mut schedule.ready.iter().map(|item| &item.work_item_id));
    put(Class::Running, &mut schedule.running.iter());
    put(
        Class::Waiting,
        &mut schedule.waiting.iter().map(|item| &item.work_item_id),
    );
    put(Class::Held, &mut schedule.held.iter().map(|item| &item.work_item_id));
    put(
        Class::Unschedulable,
        &mut schedule.unschedulable.iter().map(|item| &item.work_item_id),
    );
    put(Class::Done, &mut settled.done.iter());
    put(Class::Failed, &mut settled.failed.iter());
    // A cancelled item is `failed` on the wire: the seven classes are what a person filters by,
    // and both mean the item will not be delivered. Its own `status` still says `cancelled`.
    put(Class::Failed, &mut settled.cancelled.iter());
    // Nothing should fall through - `compute_schedule` buckets every item it is given - but an
    // item the schedule does not know is better reported as unschedulable than dropped from a
    // list a person is counting.
    for item in items {
        out.entry(&item.id).or_insert(Class::Unschedulable);
    }
    out
}

pub(super) fn matrix_view(matrix: &RiskMatrixConfig) -> RiskMatrixView {
    RiskMatrixView {
        scale: matrix.scale,
        thresholds: matrix.thresholds.clone(),
    }
}

/// The level by its name in another of the protocol's lists of levels.
macro_rules! level {
    ($level:expr, $list:ident) => {
        match $level {
            ExposureLevel::None => $list::None,
            ExposureLevel::Low => $list::Low,
            ExposureLevel::Medium => $list::Medium,
            ExposureLevel::High => $list::High,
            ExposureLevel::Critical => $list::Critical,
        }
    };
}

pub(super) fn held_level(level: ExposureLevel) -> ScheduleViewHeldLevel {
    level!(level, ScheduleViewHeldLevel)
}

pub(super) fn highest_level(level: ExposureLevel) -> ScheduleViewRiskHighestLevel {
    level!(level, ScheduleViewRiskHighestLevel)
}

pub(super) fn exposure_view(work_item_id: &str, schedule: &Schedule, plan: &Plan, risks: &[Risk]) -> RiskExposureView {
    // `compute_schedule` exposes every item it was given, settled ones included; the fallback is
    // for an item the schedule never saw, and it is the same arithmetic.
    let exposure = schedule.exposure.get(work_item_id).cloned();
    let exposure = exposure.unwrap_or_else(|| item_risk_exposure(work_item_id, risks, &plan.risk_matrix));
    RiskExposureView {
        score: exposure.score as f64,
        level: level!(exposure.level, RiskExposureViewLevel),
        risks: exposure.risks.into_iter().map(scored_view).collect(),
    }
}

fn scored_view(risk: ScoredRisk) -> ScoredRiskView {
    ScoredRiskView {
        id: risk.id,
        key: risk.key,
        title: risk.title,
        status: risk.status,
        score: risk.score as f64,
        level: risk.level,
    }
}

/// A work item as another object links to it. Unknown ids keep the id as the slug.
fn refs(ids: &[String], by_id: &ById<'_, WorkItem>) -> Vec<ItemRef> {
    ids.iter()
        .map(|id| ItemRef {
            id: id.clone(),
            slug: by_id.get(id.as_str()).map_or(id, |item| &item.slug).clone(),
        })
        .collect()
}

pub(super) fn risk_view(risk: &Risk, plan: &Plan, by_id: &ById<'_, WorkItem>) -> RiskView {
    let scored = score_risk(risk, &plan.risk_matrix);
    RiskView {
        id: risk.id.clone(),
        key: risk.key.clone(),
        title: risk.title.clone(),
        description: risk.description.clone(),
        category: risk.category,
        likelihood: risk.likelihood,
        impact: risk.impact,
        score: scored.score as f64,
        level: scored.level,
        status: risk.status,
        open: is_open_risk(risk),
        mitigation: filled(risk.mitigation.as_ref()),
        contingency: filled(risk.contingency.as_ref()),
        owner: filled(risk.owner.as_ref()),
        triggers: risk.triggers.clone(),
        affects: refs(&risk.affects, by_id),
        mitigated_by: refs(&risk.mitigated_by, by_id),
        created_at: risk.created_at.clone(),
        updated_at: risk.updated_at.clone(),
        closed_at: filled(risk.closed_at.as_ref()),
    }
}

/// The matrix's answer for a decision that has none stored, as a preview (#173).
///
/// A decision only gets a stored `result` when somebody evaluates or decides it, so an open
/// decision fresh from a decomposition has criteria, weights and scores and no ranking — and a
/// client drawing the matrix would have to re-implement `evaluate_decision_matrix` to show a
/// recommendation. This computes it on read, writes nothing, and says so with
/// `result_is_preview`. A matrix `core` refuses to evaluate (a missing score, no options) has no
/// preview rather than an error: the read is about the decision, not about its arithmetic.
fn preview_result(decision: &Decision, now: &str) -> Option<DecisionMatrixResult> {
    let matrix = DecisionMatrixInput {
        criteria: &decision.criteria,
        options: &decision.options,
        scale: decision.scale,
    };
    if decision.result.is_some() || !validate_decision_matrix(matrix).is_empty() {
        return None;
    }
    evaluate_decision_matrix(matrix, now).ok()
}

pub(super) fn decision_view(
    decision: &Decision,
    dependencies: &[Dependency],
    by_id: &ById<'_, WorkItem>,
    now: &str,
) -> DecisionView {
    let preview = preview_result(decision, now);
    DecisionView {
        id: decision.id.clone(),
        key: decision.key.clone(),
        title: decision.title.clone(),
        question: decision.question.clone(),
        context: filled(decision.context.as_ref()),
        status: decision.status,
        criteria: decision.criteria.clone(),
        options: decision.options.clone(),
        scale: decision.scale,
        result_is_preview: preview.is_some().then_some(true),
        result: preview.or_else(|| decision.result.clone()),
        chosen: filled(decision.chosen.as_ref()),
        decided_by: decision.decided_by.map(|by| match by {
            DecisionDecidedBy::Matrix => DecisionViewDecidedBy::Matrix,
            DecisionDecidedBy::Agent => DecisionViewDecidedBy::Agent,
            DecisionDecidedBy::Human => DecisionViewDecidedBy::Human,
        }),
        rationale: filled(decision.rationale.as_ref()),
        consequences: decision.consequences.clone(),
        supersedes: filled(decision.supersedes.as_ref()),
        due_by: filled(decision.due_by.as_ref()),
        // The dependencies are the only record of what a decision gates; `Decision` keeps none.
        blocks: refs(&decision_blocks(&decision.id, dependencies), by_id),
        created_at: decision.created_at.clone(),
        updated_at: decision.updated_at.clone(),
        decided_at: filled(decision.decided_at.as_ref()),
    }
}

fn target_view(
    target: &DependencyTarget,
    by_id: &ById<'_, WorkItem>,
    decisions: &ById<'_, Decision>,
) -> DependencyTargetView {
    match target {
        DependencyTarget::WorkItem(target) => DependencyTargetViewWorkItem {
            work_item_id: target.work_item_id.clone(),
            slug: by_id.get(target.work_item_id.as_str()).map(|item| item.slug.clone()),
            stage: filled(target.stage.as_ref()),
        }
        .into(),
        DependencyTarget::Decision(target) => DependencyTargetViewDecision {
            decision_id: target.decision_id.clone(),
            key: decisions
                .get(target.decision_id.as_str())
                .map(|decision| decision.key.clone()),
        }
        .into(),
        DependencyTarget::External(target) => DependencyTargetViewExternal {
            key: target.key.clone(),
            description: filled(target.description.as_ref()),
        }
        .into(),
    }
}

pub(super) fn dependency_view(
    dependency: &Dependency,
    schedule: &Schedule,
    by_id: &ById<'_, WorkItem>,
    decisions: &ById<'_, Decision>,
) -> DependencyView {
    use DependencyViewEvaluationState as State;
    // The schedule evaluated every dependency in the plan once; the stored `status` is what was
    // last written, which can lag it until `reconcile` runs. Both travel, live one first.
    let evaluation = match schedule.dependency_states.get(&dependency.id) {
        Some(live) => DependencyViewEvaluation {
            state: match live.state {
                DependencyState::Satisfied => State::Satisfied,
                DependencyState::Waiting => State::Waiting,
                DependencyState::Failed => State::Failed,
                DependencyState::Waived => State::Waived,
            },
            detail: live.detail.clone(),
        },
        None => DependencyViewEvaluation {
            state: match dependency.status {
                DependencyStatus::Open => State::Waiting,
                DependencyStatus::Satisfied => State::Satisfied,
                DependencyStatus::Failed => State::Failed,
                DependencyStatus::Waived => State::Waived,
            },
            detail: match &dependency.resolution {
                Some(resolution) => resolution.clone(),
                None => dependency.status.to_string(),
            },
        },
    };
    DependencyView {
        id: dependency.id.clone(),
        from: dependency.from.clone(),
        from_slug: by_id.get(dependency.from.as_str()).map(|item| item.slug.clone()),
        target: target_view(&dependency.target, by_id, decisions),
        r#type: dependency.r#type,
        required_by: dependency.required_by.clone(),
        status: dependency.status,
        evaluation,
        rationale: filled(dependency.rationale.as_ref()),
        resolution: filled(dependency.resolution.as_ref()),
        resolved_at: filled(dependency.resolved_at.as_ref()),
        created_at: dependency.created_at.clone(),
        updated_at: dependency.updated_at.clone(),
    }
}
