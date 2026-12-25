//! Dependencies between work items, decisions and things outside the plan.

use std::collections::HashMap;

use orrery_base::Result;
use orrery_core::ids::{IdPrefix, keyed_id};
use orrery_core::plan::{DependencyState, evaluate_dependency};
use orrery_js::json::{json, stringify};
use orrery_model::planning::{DependencyTargetKind, ParsedDependencyRef, parse_dependency_ref};
use orrery_model::{
    Decision, Dependency, DependencyRef, DependencyStatus, DependencyTarget, DependencyTargetDecision,
    DependencyTargetExternal, DependencyTargetWorkItem, DependencyType, PlanEventDependencyAdded,
    PlanEventDependencyResolved, PlanEventDependencyResolvedStatus, PlanOrigin, StoredDependencyRef, WorkItem,
};

use serde::Serialize;

use super::items::ResolveSlug;
use super::{PlanService, PlanSnapshot, filled, invalid};

/// How one of an item's dependencies stands right now.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DependencyStanding {
    pub dependency: Dependency,
    pub state: DependencyState,
    /// One line a human can read: "waiting for auth-api to produce spec".
    pub detail: String,
}

/// The dependencies that a pass of [`PlanService::reconcile`] settled.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reconciled {
    pub satisfied: Vec<String>,
    pub failed: Vec<String>,
}

pub(super) struct DependencyMeta {
    pub r#type: DependencyType,
    pub required_by: String,
    pub rationale: Option<String>,
}

pub(super) fn is_open_external(dependency: &Dependency) -> bool {
    dependency.status == DependencyStatus::Open && matches!(dependency.target, DependencyTarget::External(_))
}

/// A reference as a document keeps it, to be read by the grammar.
pub(crate) fn reference(stored: &StoredDependencyRef) -> DependencyRef {
    match stored {
        StoredDependencyRef::String(text) => DependencyRef::String(text.clone()),
        StoredDependencyRef::DependencyRefObject(object) => DependencyRef::DependencyRefObject(object.clone()),
    }
}

/// `evaluate_dependency` for one plan as it is now.
struct Lookup<'a> {
    items: HashMap<&'a str, &'a WorkItem>,
    decisions: HashMap<&'a str, &'a Decision>,
}

impl<'a> Lookup<'a> {
    fn new(snapshot: &'a PlanSnapshot) -> Self {
        Lookup {
            items: snapshot.items.iter().map(|item| (item.id.as_str(), item)).collect(),
            decisions: snapshot
                .decisions
                .iter()
                .map(|decision| (decision.id.as_str(), decision))
                .collect(),
        }
    }

    fn standing(&self, dependency: &Dependency) -> DependencyStanding {
        let live = evaluate_dependency(
            dependency,
            |id| self.items.get(id).copied(),
            |id| self.decisions.get(id).copied(),
        );
        DependencyStanding {
            dependency: dependency.clone(),
            state: live.state,
            detail: live.detail,
        }
    }
}

impl PlanService {
    pub async fn add_dependency(
        &self,
        plan_id: &str,
        from_slug_or_id: &str,
        reference: &DependencyRef,
        origin: &PlanOrigin,
    ) -> Result<Dependency> {
        let (this, id, from) = (self.clone(), plan_id.to_owned(), from_slug_or_id.to_owned());
        let (reference, origin) = (reference.clone(), origin.clone());
        self.with_plan(plan_id, async move {
            this.add_dependency_locked(&id, &from, &reference, &origin).await
        })
        .await
    }

    async fn add_dependency_locked(
        &self,
        plan_id: &str,
        from_slug_or_id: &str,
        reference: &DependencyRef,
        origin: &PlanOrigin,
    ) -> Result<Dependency> {
        let from = self.require_item(plan_id, from_slug_or_id).await?;
        let parsed = parse_dependency_ref(reference).map_err(|error| invalid(error.message().to_owned()))?;
        let mut warnings = Vec::new();
        let added = self
            .add_dependency_from_ref(plan_id, &from, parsed, origin, None, &mut warnings)
            .await?;
        let Some(dependency) = added else {
            return Err(invalid(match warnings.is_empty() {
                true => "dependency already exists".to_owned(),
                false => warnings.join("; "),
            }));
        };
        if !warnings.is_empty() {
            self.logger()
                .warn("dependency added with warnings", json!({ "warnings": warnings }));
        }
        self.reconcile_locked(plan_id, origin).await?;
        Ok(dependency)
    }

    pub async fn resolve_dependency(
        &self,
        dependency_id: &str,
        status: DependencyStatus,
        resolution: Option<&str>,
        origin: &PlanOrigin,
    ) -> Result<Dependency> {
        let dependency = self.stores().plan.dependencies.get(dependency_id).await?;
        let dependency = dependency.ok_or_else(|| not_found(dependency_id))?;
        let (this, id) = (self.clone(), dependency_id.to_owned());
        let (resolution, origin) = (resolution.map(str::to_owned), origin.clone());
        self.with_plan(&dependency.plan_id, async move {
            this.resolve_dependency_locked(&id, status, resolution.as_deref(), &origin)
                .await
        })
        .await
    }

    pub(super) async fn resolve_dependency_locked(
        &self,
        dependency_id: &str,
        status: DependencyStatus,
        resolution: Option<&str>,
        origin: &PlanOrigin,
    ) -> Result<Dependency> {
        let current = self.stores().plan.dependencies.get(dependency_id).await?;
        let mut next = current.ok_or_else(|| not_found(dependency_id))?;
        let now = self.clock().iso_now();
        let resolution = resolution.filter(|text| !text.is_empty()).map(str::to_owned);
        next.status = status;
        next.updated_at.clone_from(&now);
        if status == DependencyStatus::Open {
            next.resolved_at = None;
            next.resolution = None;
        } else {
            next.resolved_at = Some(now);
            if resolution.is_some() {
                next.resolution.clone_from(&resolution);
            }
        }
        self.stores().plan.dependencies.put(next.clone()).await?;
        let resolved = PlanEventDependencyResolved {
            dependency_id: dependency_id.to_owned(),
            status: match status {
                DependencyStatus::Open => PlanEventDependencyResolvedStatus::Open,
                DependencyStatus::Satisfied => PlanEventDependencyResolvedStatus::Satisfied,
                DependencyStatus::Failed => PlanEventDependencyResolvedStatus::Failed,
                DependencyStatus::Waived => PlanEventDependencyResolvedStatus::Waived,
            },
            resolution,
        };
        self.journal(&next.plan_id, origin, resolved).await?;
        Ok(next)
    }

    /// Live evaluation of one item's dependencies (used by `custom:plan-await`).
    pub async fn evaluate_dependencies_of(
        &self,
        work_item_id: &str,
        phase: Option<&str>,
    ) -> Result<Vec<DependencyStanding>> {
        let item = self.stores().work_items.get(work_item_id).await?;
        let Some(plan_id) = item.and_then(|item| item.plan_id).filter(|id| !id.is_empty()) else {
            return Ok(Vec::new());
        };
        let snapshot = self.snapshot(&plan_id).await?;
        let lookup = Lookup::new(&snapshot);
        let of_item = snapshot.dependencies.iter().filter(|dependency| {
            dependency.from == work_item_id && phase.is_none_or(|phase| dependency.required_by == phase)
        });
        Ok(of_item.map(|dependency| lookup.standing(dependency)).collect())
    }

    /// Persist live dependency transitions (open to satisfied or failed) so the journal records *when* each
    /// dependency cleared. Idempotent.
    pub async fn reconcile(&self, plan_id: &str, origin: &PlanOrigin) -> Result<Reconciled> {
        let (this, id, origin) = (self.clone(), plan_id.to_owned(), origin.clone());
        self.with_plan(plan_id, async move { this.reconcile_locked(&id, &origin).await })
            .await
    }

    pub(super) async fn reconcile_locked(&self, plan_id: &str, origin: &PlanOrigin) -> Result<Reconciled> {
        #[cfg(test)]
        self.0.probes.reconcile();
        let result = self.reconcile_pass(plan_id, origin).await;
        let mut pending = self.0.pending_reconciliations.borrow_mut();
        match &result {
            Ok(_) => pending.remove(plan_id),
            Err(_) => pending.insert(plan_id.to_owned()),
        };
        result
    }

    async fn reconcile_pass(&self, plan_id: &str, origin: &PlanOrigin) -> Result<Reconciled> {
        let snapshot = self.snapshot(plan_id).await?;
        let lookup = Lookup::new(&snapshot);
        let mut out = Reconciled::default();
        for dependency in &snapshot.dependencies {
            if matches!(
                dependency.status,
                DependencyStatus::Satisfied | DependencyStatus::Waived
            ) {
                continue;
            }
            let live = lookup.standing(dependency);
            let (status, settled) = match live.state {
                DependencyState::Satisfied => (DependencyStatus::Satisfied, &mut out.satisfied),
                DependencyState::Failed if dependency.status != DependencyStatus::Failed => {
                    (DependencyStatus::Failed, &mut out.failed)
                }
                _ => continue,
            };
            self.resolve_dependency_locked(&dependency.id, status, Some(&live.detail), origin)
                .await?;
            settled.push(dependency.id.clone());
        }
        Ok(out)
    }

    pub(super) async fn add_dependency_from_ref(
        &self,
        plan_id: &str,
        from: &WorkItem,
        reference: ParsedDependencyRef,
        origin: &PlanOrigin,
        resolve_slug: Option<ResolveSlug<'_>>,
        warnings: &mut Vec<String>,
    ) -> Result<Option<Dependency>> {
        let ParsedDependencyRef {
            target_kind,
            key,
            stage,
            r#type,
            required_by,
            rationale,
        } = reference;
        let target = match target_kind {
            DependencyTargetKind::WorkItem => {
                let upstream = match resolve_slug.and_then(|resolve| resolve(&key)) {
                    Some(item) => Some(item),
                    None => self.find_item(plan_id, &key).await?,
                };
                match upstream {
                    None => {
                        warnings.push(format!(
                            "work item '{}' depends on '{key}', which is not in the plan yet; recorded as an external \
                             dependency until it is registered",
                            from.slug
                        ));
                        DependencyTarget::External(DependencyTargetExternal {
                            key,
                            description: filled(&stage).map(|stage| format!("stage:{stage}")),
                        })
                    }
                    Some(upstream) if upstream.id == from.id => {
                        warnings.push(format!("work item '{}' cannot depend on itself", from.slug));
                        return Ok(None);
                    }
                    Some(upstream) => DependencyTarget::WorkItem(DependencyTargetWorkItem {
                        work_item_id: upstream.id,
                        stage: filled(&stage).cloned(),
                    }),
                }
            }
            DependencyTargetKind::Decision => {
                let decision = match self.decision_by_key(plan_id, &key).await? {
                    Some(decision) => decision,
                    None => {
                        let placeholder = json!({
                            "key": key,
                            "title": key,
                            "question": format!("Decision '{key}' referenced by {}", from.slug),
                        });
                        let decision = self
                            .upsert_decision_locked(plan_id, &placeholder, origin, &mut false)
                            .await?;
                        warnings.push(format!(
                            "work item '{}' depends on decision '{key}', which was opened as a placeholder",
                            from.slug
                        ));
                        decision
                    }
                };
                DependencyTarget::Decision(DependencyTargetDecision {
                    decision_id: decision.id,
                })
            }
            DependencyTargetKind::External => {
                DependencyTarget::External(DependencyTargetExternal { key, description: None })
            }
        };
        let meta = DependencyMeta {
            r#type,
            required_by,
            rationale,
        };
        self.add_dependency_record(plan_id, &from.id, target, meta, origin)
            .await
    }

    pub(super) async fn add_dependency_record(
        &self,
        plan_id: &str,
        from: &str,
        target: DependencyTarget,
        meta: DependencyMeta,
        origin: &PlanOrigin,
    ) -> Result<Option<Dependency>> {
        let known = self.stores().plan.dependencies.list().await?;
        if known.iter().any(|dependency| {
            dependency.plan_id == plan_id
                && dependency.from == from
                && dependency.r#type == meta.r#type
                && dependency.required_by == meta.required_by
                && dependency.target == target
        }) {
            return Ok(None);
        }
        let now = self.clock().iso_now();
        let parts = [
            plan_id,
            from,
            meta.r#type.as_str(),
            &meta.required_by,
            &stringify(&target),
        ];
        let id = keyed_id(IdPrefix::Dependency, &parts);
        let mut dependency = Dependency::new(
            id,
            plan_id.to_owned(),
            from.to_owned(),
            target,
            origin.clone(),
            now.clone(),
            now,
        );
        dependency.r#type = meta.r#type;
        dependency.required_by = meta.required_by;
        dependency.rationale = filled(&meta.rationale).cloned();
        self.stores().plan.dependencies.put(dependency.clone()).await?;
        let added = PlanEventDependencyAdded {
            dependency: dependency.clone(),
        };
        self.journal(plan_id, origin, added).await?;
        Ok(Some(dependency))
    }
}

fn not_found(dependency_id: &str) -> orrery_base::OrreryError {
    invalid(format!("dependency {dependency_id} not found"))
}
