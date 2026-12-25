//! The plan read model: a `PlanService` and its stores in, the display shapes of
//! `orrery_protocol`'s `plan` module out. From packages/daemon/src/plan-model.ts. The method table is a
//! thin wrapper over it, exactly as it is over the run reads.
//!
//! Two things happen here that no client should have to do for itself.
//!
//! **One schedule per call.** `compute_schedule` is a pure function of the whole plan - items,
//! dependencies, risks, decisions - and almost everything a plan screen shows is a projection
//! of it: which bucket an item is in, why it is there, what order the ready ones go in, which
//! dependency is live rather than merely stored. So every method builds a `PlanPass`, which
//! reads the snapshot once and computes the schedule once (lazily - `journal.list` needs
//! neither), and nothing here calls `PlanService::schedule` or `PlanService::explain`,
//! because those take a snapshot of their own and `explain` takes two.
//!
//! **The explanation is not re-derived.** `schedule.explain` answers with `explain_item`'s lines, which
//! `PlanService::explain` gives `orrery plan explain` too. The wire and the terminal say the same words
//! about the same item.
//!
//! Nothing here writes. `PlanService` journals every mutation, so a read that quietly
//! reconciled a stale dependency status would append to the audit trail on a `GET`; the live
//! evaluation travels on the view beside the stored status instead (`DependencyView`).

mod views;

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{Clock, ErrorCode, OrreryError, Result};
use orrery_core::plan::{Schedule, ScheduleInput, compact_schedule, compute_schedule, plan_event_summary};
use orrery_js::json::{from_value, to_value};
use orrery_js::string::{locale_compare, trim};
use orrery_model::{Decision, Dependency, Plan, PlanEvent, Risk, RiskLevel, WorkItem, WorkItemStatus};
use orrery_plan::{PlanService, PlanSnapshot, explain_item};
use orrery_protocol::generated::plan::*;
use orrery_run::orchestrator::OrchestratorControl;

use crate::read_model::{filled, page};
use views::{
    classify, decision_view, decisions_by_id, dependency_view, exposure_view, held_level, highest_level, items_by_id,
    matrix_view, risk_view,
};

/// The order `items.list` returns in, and the order the counts are reported in.
const CLASSIFICATION_ORDER: &[ItemClassification] = &[
    ItemClassification::Ready,
    ItemClassification::Running,
    ItemClassification::Waiting,
    ItemClassification::Held,
    ItemClassification::Unschedulable,
    ItemClassification::Done,
    ItemClassification::Failed,
];

/// One call's plan: the snapshot read once and the schedule computed once from it. Nothing outlives the
/// call, so no read here serves a plan it cached earlier - the same rule the run reads' `Pass` follows,
/// for the same reason.
struct PlanPass<'a> {
    svc: &'a PlanService,
    as_of: String,
    snapshot: OnceCell<PlanSnapshot>,
    schedule: OnceCell<Schedule>,
}

impl<'a> PlanPass<'a> {
    fn new(svc: &'a PlanService, as_of: String) -> Self {
        PlanPass {
            svc,
            as_of,
            snapshot: OnceCell::new(),
            schedule: OnceCell::new(),
        }
    }

    async fn snapshot(&self, plan_id: &str) -> Result<&PlanSnapshot> {
        if let Some(snapshot) = self.snapshot.get() {
            return Ok(snapshot);
        }
        let snapshot = self.svc.snapshot(plan_id).await?;
        Ok(self.snapshot.get_or_init(|| snapshot))
    }

    /// The snapshot, and the schedule computed from it. Never journalled.
    async fn schedule(&self, plan_id: &str) -> Result<(&PlanSnapshot, &Schedule)> {
        let snapshot = self.snapshot(plan_id).await?;
        let schedule = self.schedule.get_or_init(|| {
            compute_schedule(&ScheduleInput {
                plan: &snapshot.plan,
                items: &snapshot.items,
                dependencies: &snapshot.dependencies,
                risks: &snapshot.risks,
                decisions: &snapshot.decisions,
                now: &self.as_of,
                policy: None,
                in_scope: None,
                running: &[],
            })
        });
        Ok((snapshot, schedule))
    }
}

/// The one line `orrery plan journal` prints in its last column, for the entry types that have
/// one. A timeline row renders this; a client that wants more reads `payload`, which travels
/// as the journal recorded it.
pub fn journal_summary(entry: &PlanEvent, slug: impl Fn(&str) -> String) -> String {
    plan_event_summary(entry.event_type().as_str(), &to_value(&entry.payload), slug)
}

/// Whether a filter lets `value` through. An empty list filters nothing.
fn allows<T: PartialEq>(filter: &Option<Vec<T>>, value: &T) -> bool {
    filter
        .as_ref()
        .is_none_or(|filter| filter.is_empty() || filter.contains(value))
}

#[derive(Clone)]
pub struct PlanModel {
    svc: PlanService,
    /// For the claim index: which run holds which item. The plan itself does not know.
    orc: Rc<dyn OrchestratorControl>,
    clock: Rc<dyn Clock>,
}

impl PlanModel {
    /// `clock` defaults to the plan service's own, so a test can pin every `asOf`.
    pub fn new(plan: PlanService, orc: Rc<dyn OrchestratorControl>, clock: Option<Rc<dyn Clock>>) -> Self {
        let clock = clock.unwrap_or_else(|| plan.clock().clone());
        PlanModel { svc: plan, orc, clock }
    }

    fn pass(&self) -> PlanPass<'_> {
        PlanPass::new(&self.svc, self.clock.iso_now())
    }

    /// The plan service, for the control model beside this one.
    pub fn service(&self) -> &PlanService {
        &self.svc
    }

    /// `plans.list`: every plan in the store with its counts. One schedule per plan, which is
    /// what `counts` costs; a store holds a handful of plans, not a run's worth.
    ///
    /// `allowed` says which plans the caller may see (#366), given a plan's id and key. It is applied
    /// before any plan's view is built.
    pub async fn plans_list(&self, allowed: Option<&dyn Fn(&str, &str) -> bool>) -> Result<PlansListResult> {
        let as_of = self.clock.iso_now();
        let mut plans = self.svc.list_plans().await?;
        // A plan the caller may not see costs it nothing: no snapshot, no schedule, no failure.
        plans.retain(|plan| allowed.is_none_or(|allowed| allowed(&plan.id, &plan.key)));
        plans.sort_by(|a, b| locale_compare(&a.created_at, &b.created_at).then_with(|| locale_compare(&a.id, &b.id)));
        let mut views = Vec::with_capacity(plans.len());
        for plan in plans {
            views.push(
                self.plan_view(&plan.id, &PlanPass::new(&self.svc, as_of.clone()))
                    .await?,
            );
        }
        Ok(PlansListResult { plans: views, as_of })
    }

    /// `plan.get`: one plan's header and counts. Not the snapshot - that is five paged calls.
    pub async fn plan_get(&self, params: &PlanGetParams) -> Result<PlanGetResult> {
        let pass = self.pass();
        Ok(PlanGetResult {
            plan: self.plan_view(&params.plan_id, &pass).await?,
            as_of: pass.as_of,
        })
    }

    /// `items.list`: the schedule table. Rows come back in schedule order - ready first and best
    /// first - so a client that renders them as given is showing the order the dispatcher would
    /// actually take, and filtering never reorders.
    pub async fn items_list(&self, params: &ItemsListParams) -> Result<ItemsListResult> {
        let pass = self.pass();
        let (snapshot, schedule) = pass.schedule(&params.plan_id).await?;
        // One directory read per call.
        let claims: HashMap<String, String> = (self.orc.stores().claims.list().await?.into_iter())
            .map(|claim| (claim.work_item_id, claim.run_id))
            .collect();
        let classes = classify(schedule, &snapshot.items);
        let ready_at: HashMap<&str, usize> = (schedule.ready.iter().enumerate())
            .map(|(at, item)| (item.work_item_id.as_str(), at))
            .collect();
        let text = params.text.as_deref().map(|text| trim(text).to_lowercase());

        let shown = |item: &&WorkItem| {
            let holds =
                |text: &str| item.slug.to_lowercase().contains(text) || item.title.to_lowercase().contains(text);
            allows(&params.status, &item.status)
                && allows(&params.classification, &classes[item.id.as_str()])
                && filled(params.request_id.as_ref()).is_none_or(|request| item.request_id == request)
                && text.as_deref().is_none_or(holds)
        };
        let mut rows: Vec<&WorkItem> = snapshot.items.iter().filter(shown).collect();
        rows.sort_by(|a, b| {
            let place = |item: &WorkItem| {
                let class = classes[item.id.as_str()];
                let class = CLASSIFICATION_ORDER.iter().position(|other| *other == class);
                (class, ready_at.get(item.id.as_str()).copied().unwrap_or(0))
            };
            place(a)
                .cmp(&place(b))
                .then_with(|| locale_compare(&a.created_at, &b.created_at))
                .then_with(|| locale_compare(&a.id, &b.id))
        });
        let items = page(&rows, params.offset, params.limit)
            .iter()
            .map(|item| {
                let class = classes[item.id.as_str()];
                item_view(item, class, schedule, snapshot, claims.get(&item.id))
            })
            .collect();
        Ok(ItemsListResult {
            items,
            total: rows.len() as i64,
            as_of: pass.as_of.clone(),
        })
    }

    /// `schedule.get`: the compact schedule, with the work-item id on every bucket entry.
    pub async fn schedule_get(&self, params: &ScheduleGetParams) -> Result<ScheduleGetResult> {
        let pass = self.pass();
        let (snapshot, schedule) = pass.schedule(&params.plan_id).await?;
        let compact = compact_schedule(schedule, &snapshot.items);
        let by_level = compact.risk.by_level;
        let view = ScheduleView {
            plan_id: snapshot.plan.id.clone(),
            computed_at: compact.computed_at,
            strategy: compact.strategy,
            ready: (schedule.ready.iter())
                .map(|item| ScheduleViewReady {
                    work_item_id: item.work_item_id.clone(),
                    slug: item.slug.clone(),
                    score: item.priority.score,
                    reasons: item.priority.reasons.clone(),
                })
                .collect(),
            running: compact.running,
            waiting: (schedule.waiting.iter())
                .map(|item| ScheduleViewWaiting {
                    work_item_id: item.work_item_id.clone(),
                    slug: item.slug.clone(),
                    on: item.waiting_on.iter().map(|on| on.detail.clone()).collect(),
                })
                .collect(),
            held: (schedule.held.iter())
                .map(|item| ScheduleViewHeld {
                    work_item_id: item.work_item_id.clone(),
                    slug: item.slug.clone(),
                    level: held_level(item.level),
                    reason: item.reason.clone(),
                })
                .collect(),
            unschedulable: (schedule.unschedulable.iter())
                .map(|item| ScheduleViewUnschedulable {
                    work_item_id: item.work_item_id.clone(),
                    slug: item.slug.clone(),
                    reason: item.reason.clone(),
                })
                .collect(),
            done: compact.done,
            failed: compact.failed,
            waves: compact.waves,
            critical_path: compact.critical_path,
            critical_path_length: compact.critical_path_length,
            cycles: compact.cycles,
            risk: ScheduleViewRisk {
                open: compact.risk.open,
                highest_level: highest_level(compact.risk.highest_level),
                by_level: [
                    (RiskLevel::Low, by_level.low),
                    (RiskLevel::Medium, by_level.medium),
                    (RiskLevel::High, by_level.high),
                    (RiskLevel::Critical, by_level.critical),
                ]
                .into_iter()
                .collect(),
                top: (compact.risk.top.into_iter())
                    .map(|risk| ScheduleViewRiskTop {
                        key: risk.key,
                        level: risk.level,
                        score: risk.score as f64,
                    })
                    .collect(),
            },
            open_decisions: (compact.open_decisions.into_iter())
                .map(|decision| ScheduleViewOpenDecisions {
                    key: decision.key,
                    title: decision.title,
                    blocks: decision.blocks,
                })
                .collect(),
            as_of: pass.as_of.clone(),
        };
        Ok(ScheduleGetResult {
            schedule: view,
            as_of: pass.as_of.clone(),
        })
    }

    /// `schedule.explain`: `core`'s own account of one item, word for word.
    ///
    /// This is `PlanService::explain` over a snapshot and a schedule that were already read for
    /// this call, rather than the two snapshots that method takes.
    ///
    /// `run_visible` says whether the caller may see a run; without it, every run (#366).
    pub async fn schedule_explain(
        &self,
        params: &ScheduleExplainParams,
        run_visible: Option<&orrery_auth::method::PlanRunVisible>,
    ) -> Result<ScheduleExplainResult> {
        let pass = self.pass();
        let item = self.svc.require_item(&params.plan_id, &params.work_item_id).await?;
        let (snapshot, schedule) = pass.schedule(&params.plan_id).await?;
        let mut lines = explain_item(schedule, snapshot, &item.id);
        // What the item's run is waiting on is that run's to tell: a caller who cannot see the run
        // (#366) gets the plan's lines without it.
        if let Some(run_id) = filled(item.run_id.as_ref())
            && item.status == WorkItemStatus::InProgress
            && match run_visible {
                Some(visible) => visible(&run_id).await?,
                None => true,
            }
        {
            lines.extend(self.svc.agent_slot_waits(&run_id).await);
        }
        Ok(ScheduleExplainResult {
            lines,
            as_of: pass.as_of.clone(),
        })
    }

    /// `dependencies.list`: the edges, each with the scheduler's live evaluation beside its status.
    pub async fn dependencies_list(&self, params: &DependenciesListParams) -> Result<DependenciesListResult> {
        let pass = self.pass();
        let (snapshot, schedule) = pass.schedule(&params.plan_id).await?;
        let by_id = items_by_id(&snapshot.items);
        let decisions = decisions_by_id(&snapshot.decisions);
        let from = self.item_id(&params.plan_id, &params.work_item_id).await?;
        let dependencies = (snapshot.dependencies.iter())
            .filter(|edge| from.as_ref().is_none_or(|from| edge.from == *from) && allows(&params.status, &edge.status))
            .map(|edge| dependency_view(edge, schedule, &by_id, &decisions))
            .collect();
        Ok(DependenciesListResult {
            dependencies,
            as_of: pass.as_of.clone(),
        })
    }

    /// `risks.list`: the register, highest score first, with the matrix it is scored against.
    pub async fn risks_list(&self, params: &RisksListParams) -> Result<RisksListResult> {
        let pass = self.pass();
        let snapshot = pass.snapshot(&params.plan_id).await?;
        let by_id = items_by_id(&snapshot.items);
        let affecting = self.item_id(&params.plan_id, &params.work_item_id).await?;
        let mut risks: Vec<RiskView> = (snapshot.risks.iter())
            .filter(|risk| {
                allows(&params.status, &risk.status) && affecting.as_ref().is_none_or(|id| risk.affects.contains(id))
            })
            .map(|risk| risk_view(risk, &snapshot.plan, &by_id))
            .collect();
        risks.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| locale_compare(&a.key, &b.key)));
        Ok(RisksListResult {
            risks,
            matrix: matrix_view(&snapshot.plan.risk_matrix),
            appetite: snapshot.plan.policy.risk_appetite,
            as_of: pass.as_of.clone(),
        })
    }

    /// `decisions.list`: the decisions, each with the work items it gates.
    pub async fn decisions_list(&self, params: &DecisionsListParams) -> Result<DecisionsListResult> {
        let pass = self.pass();
        let snapshot = pass.snapshot(&params.plan_id).await?;
        let by_id = items_by_id(&snapshot.items);
        let decisions = (snapshot.decisions.iter())
            .filter(|decision| allows(&params.status, &decision.status))
            .map(|decision| decision_view(decision, &snapshot.dependencies, &by_id, &pass.as_of))
            .collect();
        Ok(DecisionsListResult {
            decisions,
            as_of: pass.as_of.clone(),
        })
    }

    /// `journal.list`: one page of the audit trail, with `runs.events`'s cursor semantics.
    ///
    /// The store reads the journal whole and this cuts it in memory. `runs.events` no longer does
    /// (#208 gave the event store a ranged read), so this is now the last of the two and it says
    /// so rather than pointing at a sibling that has moved on: `JsonlLogDir` has no index by
    /// sequence number, and a plan's journal is orders of magnitude shorter than a run's log, so
    /// the range seam #208 built for one has not been worth building for the other yet.
    pub async fn journal_list(&self, params: &JournalListParams) -> Result<JournalListResult> {
        let as_of = self.clock.iso_now();
        let plan = self.svc.require_plan(&params.plan_id).await?;
        let mut entries = self.svc.journal_of(&plan.id).await?;
        let last_seq = entries.last().map_or(0, |entry| entry.seq);
        // An unknown type matches nothing rather than failing: a newer client may ask for an
        // entry type this daemon's engine does not write.
        if let Some(types) = params.types.as_ref().filter(|types| !types.is_empty()) {
            entries.retain(|entry| types.iter().any(|name| name == entry.event_type().as_str()));
        }

        let limit = usize::try_from(params.limit).unwrap_or(0);
        let has_more;
        if let Some(before) = params.before {
            entries.retain(|entry| entry.seq < before);
            has_more = entries.len() > limit;
            entries.drain(..entries.len().saturating_sub(limit));
        } else {
            entries.retain(|entry| params.after.is_none_or(|after| entry.seq > after));
            has_more = entries.len() > limit;
            entries.truncate(limit);
        }

        // Slugs for the summaries. The page is a handful of entries; the item list is the plan's.
        let items = self.items_of(&plan.id).await?;
        let by_id = items_by_id(&items);
        let slug = |id: &str| by_id.get(id).map_or(id, |item| &item.slug).to_owned();
        let next_cursor = entries.last().map(|entry| entry.seq);
        let prev_cursor = entries.first().map(|entry| entry.seq);
        let entries = (entries.into_iter())
            .map(|entry| {
                Ok(PlanJournalEntryView {
                    summary: journal_summary(&entry, slug),
                    r#type: entry.event_type().to_string(),
                    payload: from_value(to_value(&entry.payload)).map_err(OrreryError::foreign)?,
                    id: entry.id,
                    seq: entry.seq,
                    plan_id: entry.plan_id,
                    at: entry.at,
                    origin: entry.origin,
                })
            })
            .collect::<Result<_>>()?;
        Ok(JournalListResult {
            entries,
            next_cursor,
            prev_cursor,
            has_more,
            last_seq,
            as_of,
        })
    }

    // ------------------------------------------------------------------ pieces

    /// One risk, as `risks.update` answers with it. Shared with the control model.
    pub async fn risk_view_of(&self, plan_id: &str, risk: &Risk) -> Result<RiskView> {
        let plan = self.svc.require_plan(plan_id).await?;
        let items = self.items_of(plan_id).await?;
        Ok(risk_view(risk, &plan, &items_by_id(&items)))
    }

    /// One decision, with what it gates. Shared with the control model.
    pub async fn decision_view_of(&self, plan_id: &str, decision: &Decision) -> Result<DecisionView> {
        let snapshot = self.svc.snapshot(plan_id).await?;
        let by_id = items_by_id(&snapshot.items);
        Ok(decision_view(
            decision,
            &snapshot.dependencies,
            &by_id,
            &self.clock.iso_now(),
        ))
    }

    /// One dependency, with the evaluation recomputed against the plan as it now stands.
    pub async fn dependency_view_of(&self, plan_id: &str, dependency: &Dependency) -> Result<DependencyView> {
        let pass = self.pass();
        let (snapshot, schedule) = pass.schedule(plan_id).await?;
        let decisions = decisions_by_id(&snapshot.decisions);
        Ok(dependency_view(
            dependency,
            schedule,
            &items_by_id(&snapshot.items),
            &decisions,
        ))
    }

    async fn items_of(&self, plan_id: &str) -> Result<Vec<WorkItem>> {
        let mut items = self.orc.stores().work_items.list().await?;
        items.retain(|item| item.plan_id.as_deref() == Some(plan_id));
        Ok(items)
    }

    /// The id of the item that a filter names by its id or slug.
    async fn item_id(&self, plan_id: &str, slug_or_id: &Option<String>) -> Result<Option<String>> {
        Ok(match filled(slug_or_id.as_ref()) {
            Some(item) => Some(self.svc.require_item(plan_id, &item).await?.id),
            None => None,
        })
    }

    async fn plan_view(&self, plan_id: &str, pass: &PlanPass<'_>) -> Result<PlanView> {
        let plan: Plan = self.svc.require_plan(plan_id).await?;
        let (snapshot, schedule) = pass.schedule(&plan.id).await?;
        let mut counts: indexmap::IndexMap<_, i64> = CLASSIFICATION_ORDER.iter().map(|class| (*class, 0)).collect();
        for class in classify(schedule, &snapshot.items).into_values() {
            counts[&class] += 1;
        }
        Ok(PlanView {
            id: plan.id,
            key: plan.key,
            title: plan.name,
            description: plan.description,
            status: plan.status,
            request_ids: plan.request_ids,
            counts,
            risk_matrix: matrix_view(&plan.risk_matrix),
            policy: PlanViewPolicy {
                strategy: plan.policy.strategy,
                concurrency: plan.policy.concurrency,
                risk_appetite: plan.policy.risk_appetite,
            },
            created_at: plan.created_at,
            updated_at: plan.updated_at,
        })
    }
}

fn item_view(
    item: &WorkItem,
    classification: ItemClassification,
    schedule: &Schedule,
    snapshot: &PlanSnapshot,
    claimed_by: Option<&String>,
) -> PlanItemView {
    PlanItemView {
        id: item.id.clone(),
        slug: item.slug.clone(),
        title: item.title.clone(),
        status: item.status.to_string(),
        request_id: item.request_id.clone(),
        kind: item.kind.to_string(),
        priority_band: item.priority,
        classification,
        priority: schedule.priorities.get(&item.id).map(|priority| ItemPriorityView {
            score: priority.score,
            reasons: priority.reasons.clone(),
        }),
        risk: exposure_view(&item.id, schedule, &snapshot.plan, &snapshot.risks),
        claim: filled(claimed_by).map(|run_id| PlanItemViewClaim { run_id }),
        run_id: filled(item.run_id.as_ref()),
        deferred_reason: filled(item.deferred_reason.as_ref()),
        created_at: item.created_at.clone(),
        updated_at: item.updated_at.clone(),
    }
}

/// The refusal a daemon with no plan service gives, if an embedder built its own table.
pub fn no_plan_service() -> OrreryError {
    OrreryError::new(
        ErrorCode::NotSupported,
        "this daemon serves no plan: it answers the run methods only",
    )
}
