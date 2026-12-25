//! Work items: registering a decomposition, and the fields that the plan side writes.

use indexmap::IndexMap;
use orrery_base::Result;
use orrery_core::ids::IdPrefix;
use orrery_js::json::Value;
use orrery_model::planning::parse_dependency_ref;
use orrery_model::{
    Artifact, DEPENDENCY_START_PHASE, Decision, DecisionInput, DecompositionItem, Dependency, DependencyTarget,
    DependencyTargetDecision, DependencyTargetWorkItem, DependencyType, PlanEventDependencyBound,
    PlanEventDispatchDeferred, PlanEventWorkItemAdded, PlanEventWorkItemUpdated, PlanOrigin, Risk, WorkItem,
    WorkItemStatus,
};
use orrery_schema::Parse as _;
use serde::Serialize;

use super::dependencies::{DependencyMeta, is_open_external, reference};
use super::{PlanService, filled, invalid, patch};

/// What a decomposition adds to a plan, as agents write it: the schemas fill in what is left out.
#[derive(Clone, Debug, Default)]
pub struct RegisterInput {
    pub request_id: String,
    pub items: Vec<Value>,
    pub risks: Vec<Value>,
    pub decisions: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RegisterResult {
    pub items: Vec<WorkItem>,
    pub dependencies: Vec<Dependency>,
    pub risks: Vec<Risk>,
    pub decisions: Vec<Decision>,
    pub warnings: Vec<String>,
}

/// The fields of a work item that the plan side changes.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub produced: Option<IndexMap<String, String>>,
    /// `Some(None)` clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deferred_reason: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<WorkItemStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

/// Finds an item by its slug before the store is asked.
pub(super) type ResolveSlug<'a> = &'a dyn Fn(&str) -> Option<WorkItem>;

impl PlanService {
    pub async fn find_item(&self, plan_id: &str, slug_or_id: &str) -> Result<Option<WorkItem>> {
        let work_items = &self.stores().work_items;
        let in_plan = |item: &WorkItem| item.plan_id.as_deref() == Some(plan_id);
        if let Some(item) = work_items.get(slug_or_id).await?.filter(in_plan) {
            return Ok(Some(item));
        }
        let mut items = work_items.list().await?.into_iter();
        Ok(items.find(|item| in_plan(item) && item.slug == slug_or_id))
    }

    pub async fn require_item(&self, plan_id: &str, slug_or_id: &str) -> Result<WorkItem> {
        self.find_item(plan_id, slug_or_id)
            .await?
            .ok_or_else(|| invalid(format!("work item '{slug_or_id}' is not in plan {plan_id}")))
    }

    /// Register a decomposition in the plan: work items, their dependencies (resolved across the whole plan,
    /// so a request may depend on another request's items), and any risks and decisions the decomposition
    /// declares. Slugs are unique per plan; a clash with an earlier request gets a suffix.
    pub async fn register_work_items(
        &self,
        plan_id: &str,
        input: RegisterInput,
        origin: &PlanOrigin,
    ) -> Result<RegisterResult> {
        let plan = self.require_plan(plan_id).await?;
        let (this, id, origin) = (self.clone(), plan.id.clone(), origin.clone());
        self.with_plan(&id, async move {
            this.register_work_items_locked(&plan.id, &plan.key, &input, &origin)
                .await
        })
        .await
    }

    async fn register_work_items_locked(
        &self,
        plan_id: &str,
        plan_key: &str,
        input: &RegisterInput,
        origin: &PlanOrigin,
    ) -> Result<RegisterResult> {
        let mut warnings = Vec::new();
        let mut existing = self.stores().work_items.list().await?;
        existing.retain(|item| item.plan_id.as_deref() == Some(plan_id));
        let in_plan: IndexMap<String, WorkItem> = existing.into_iter().map(|item| (item.slug.clone(), item)).collect();
        let now = self.clock().iso_now();

        // 1. Items.
        let parsed: Vec<DecompositionItem> = input
            .items
            .iter()
            .map(DecompositionItem::parse)
            .collect::<Result<_, _>>()?;
        // The slug an item was written with, and where its work item is in `created`.
        let mut batch: IndexMap<&str, usize> = IndexMap::new();
        let mut created: Vec<WorkItem> = Vec::new();
        for item in &parsed {
            let mut slug = item.slug.clone();
            let mut n = 2;
            while in_plan.contains_key(&slug) || created.iter().any(|other| other.slug == slug) {
                slug = format!("{}-{n}", item.slug);
                n += 1;
            }
            if slug != item.slug {
                warnings.push(format!(
                    "slug '{}' already exists in plan '{plan_key}'; registered as '{slug}'",
                    item.slug
                ));
            }
            batch.insert(&item.slug, created.len());
            created.push(WorkItem {
                plan_id: Some(plan_id.to_owned()),
                ..self.work_item_of(item, slug, &input.request_id, &now)
            });
        }
        for item in &parsed {
            let Some(parent) = filled(&item.parent) else {
                continue;
            };
            let known = batch.get(parent.as_str()).map(|at| &created[*at]);
            match known.or_else(|| in_plan.get(parent)).map(|parent| parent.id.clone()) {
                Some(id) => created[batch[item.slug.as_str()]].parent_id = Some(id),
                None => warnings.push(format!("work item '{}' names unknown parent '{parent}'", item.slug)),
            }
        }
        for item in &created {
            self.stores().work_items.put(item.clone()).await?;
            let added = PlanEventWorkItemAdded {
                work_item: item.clone(),
            };
            self.journal(plan_id, origin, added).await?;
        }
        let resolve_slug = |slug: &str| -> Option<WorkItem> {
            let in_batch = batch.get(slug).map(|at| &created[*at]);
            in_batch
                .or_else(|| in_plan.get(slug))
                .or_else(|| created.iter().find(|item| item.slug == slug))
                .cloned()
        };

        // 2. Risks declared by the decomposition (+ per-item `risks` keys).
        let mut risks: Vec<Risk> = Vec::new();
        let mut item_risks: IndexMap<&str, Vec<String>> = IndexMap::new();
        for item in &parsed {
            for key in &item.risks {
                let id = created[batch[item.slug.as_str()]].id.clone();
                item_risks.entry(key).or_default().push(id);
            }
        }
        for raw in &input.risks {
            let affects = raw["key"].as_str().and_then(|key| item_risks.get(key));
            let affects = affects.map_or(&[][..], Vec::as_slice);
            risks.push(
                self.upsert_risk_locked(plan_id, raw, origin, Some(&resolve_slug), affects, &mut false)
                    .await?,
            );
        }
        for (key, ids) in &item_risks {
            if risks.iter().any(|risk| risk.key == *key) {
                continue;
            }
            match self.risk_by_key(plan_id, key).await? {
                Some(known) => {
                    let raw = orrery_js::json::json!({ "key": key, "title": known.title });
                    risks.push(
                        self.upsert_risk_locked(plan_id, &raw, origin, Some(&resolve_slug), ids, &mut false)
                            .await?,
                    );
                }
                None => warnings.push(format!("work item(s) reference unknown risk '{key}'")),
            }
        }

        // 3. Decisions declared by the decomposition; `blocks` become decision dependencies.
        let mut decisions: Vec<Decision> = Vec::new();
        for raw in &input.decisions {
            decisions.push(self.upsert_decision_locked(plan_id, raw, origin, &mut false).await?);
        }
        let mut dependencies: Vec<Dependency> = Vec::new();
        for raw in &input.decisions {
            let declared = DecisionInput::parse(raw)?;
            let Some(decision) = decisions.iter().find(|decision| decision.key == declared.key) else {
                continue;
            };
            for slug in &declared.blocks {
                let Some(item) = resolve_slug(slug) else {
                    warnings.push(format!("decision '{}' blocks unknown work item '{slug}'", declared.key));
                    continue;
                };
                let target = DependencyTarget::Decision(DependencyTargetDecision {
                    decision_id: decision.id.clone(),
                });
                let added = self
                    .add_dependency_record(plan_id, &item.id, target, decision_first(&declared.key), origin)
                    .await?;
                dependencies.extend(added);
            }
        }

        // 4. Dependencies from `dependsOn`, resolved batch-first, then plan-wide.
        for item in &parsed {
            let from = &created[batch[item.slug.as_str()]];
            for stored in &item.depends_on {
                let parsed = match parse_dependency_ref(&reference(stored)) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        warnings.push(format!("work item '{}': {}", item.slug, error.message()));
                        continue;
                    }
                };
                let added = self
                    .add_dependency_from_ref(plan_id, from, parsed, origin, Some(&resolve_slug), &mut warnings)
                    .await?;
                dependencies.extend(added);
            }
        }

        // 5. Bind earlier `external` placeholders whose key matches a newly registered slug.
        let mut placeholders = self.stores().plan.dependencies.list().await?;
        placeholders.retain(|dependency| dependency.plan_id == plan_id && is_open_external(dependency));
        for placeholder in placeholders {
            let DependencyTarget::External(target) = &placeholder.target else {
                continue;
            };
            let bound = created.iter().find(|item| item.slug == target.key);
            let bound = bound.or_else(|| batch.get(target.key.as_str()).map(|at| &created[*at]));
            let Some(bound) = bound.filter(|bound| bound.id != placeholder.from) else {
                continue;
            };
            let stage = target.description.as_ref().and_then(|text| text.strip_prefix("stage:"));
            let mut upstream = DependencyTargetWorkItem::new(bound.id.clone());
            upstream.stage = stage.map(str::to_owned);
            let next = Dependency {
                target: DependencyTarget::WorkItem(upstream),
                updated_at: now.clone(),
                ..placeholder
            };
            let event = PlanEventDependencyBound {
                dependency_id: next.id.clone(),
                work_item_id: bound.id.clone(),
            };
            self.stores().plan.dependencies.put(next).await?;
            self.journal(plan_id, origin, event).await?;
        }

        self.link_request_locked(plan_id, &input.request_id, origin).await?;
        self.reconcile_locked(plan_id, origin).await?;
        Ok(RegisterResult {
            items: created,
            dependencies,
            risks,
            decisions,
            warnings,
        })
    }

    /// A new work item for one entry of a decomposition.
    fn work_item_of(&self, item: &DecompositionItem, slug: String, request_id: &str, now: &str) -> WorkItem {
        new_work_item(item, self.new_id(IdPrefix::WorkItem), slug, request_id, now)
    }

    pub async fn update_work_item(
        &self,
        work_item_id: &str,
        changes: WorkItemChanges,
        origin: &PlanOrigin,
    ) -> Result<WorkItem> {
        let current = self.stores().work_items.get(work_item_id).await?;
        let current = current.ok_or_else(|| invalid(format!("work item {work_item_id} not found")))?;
        let (this, id, origin) = (self.clone(), work_item_id.to_owned(), origin.clone());
        let work = async move { this.update_work_item_locked(&id, &changes, &origin).await };
        match filled(&current.plan_id) {
            Some(plan_id) => self.with_plan(plan_id, work).await,
            None => orrery_base::finish(work).await,
        }
    }

    pub(super) async fn update_work_item_locked(
        &self,
        work_item_id: &str,
        changes: &WorkItemChanges,
        origin: &PlanOrigin,
    ) -> Result<WorkItem> {
        let current = self.stores().work_items.get(work_item_id).await?;
        let mut item = current.ok_or_else(|| invalid(format!("work item {work_item_id} not found")))?;
        item.updated_at = self.clock().iso_now();
        if let Some(produced) = &changes.produced {
            item.produced.clone_from(produced);
        }
        if let Some(reason) = &changes.deferred_reason {
            item.deferred_reason.clone_from(reason);
        }
        if let Some(status) = changes.status {
            item.status = status;
        }
        if let Some(run_id) = &changes.run_id {
            item.run_id = Some(run_id.clone());
        }
        self.stores().work_items.put(item.clone()).await?;
        if let Some(plan_id) = filled(&item.plan_id) {
            let updated = PlanEventWorkItemUpdated {
                work_item_id: work_item_id.to_owned(),
                changes: patch(changes),
            };
            self.journal(plan_id, origin, updated).await?;
        }
        Ok(item)
    }

    /// Record that the scheduler cannot offer an item right now: the reason goes on the document *and* into
    /// the journal, in one place, so a dispatch summary can never describe a deferral the journal does not
    /// hold. Idempotent.
    ///
    /// Under plan dispatch `blocked` is the one status the plan side owns: an item the scheduler refuses to
    /// start never gets a run branch, so the run-log projection has nothing to say about it. The guard makes
    /// that explicit: a status the projection wrote is never overwritten here.
    pub async fn defer_work_item(
        &self,
        work_item_id: &str,
        reason: &str,
        blocked: bool,
        origin: &PlanOrigin,
    ) -> Result<()> {
        let Some(current) = self.stores().work_items.get(work_item_id).await? else {
            return Ok(());
        };
        let Some(plan_id) = filled(&current.plan_id).cloned() else {
            return Ok(());
        };
        let is_blocked = current.status == WorkItemStatus::Blocked;
        let block = blocked && (is_blocked || current.status == WorkItemStatus::Pending);
        if current.deferred_reason.as_deref() == Some(reason) && (!block || is_blocked) {
            return Ok(());
        }
        let changes = WorkItemChanges {
            deferred_reason: Some(Some(reason.to_owned())),
            status: block.then_some(WorkItemStatus::Blocked),
            ..WorkItemChanges::default()
        };
        let deferred = PlanEventDispatchDeferred {
            work_item_id: work_item_id.to_owned(),
            reason: reason.to_owned(),
        };
        let (this, origin) = (self.clone(), origin.clone());
        orrery_base::finish(async move {
            this.update_work_item(&deferred.work_item_id, changes, &origin).await?;
            this.journal(&plan_id, &origin, deferred).await
        })
        .await?;
        Ok(())
    }

    /// The item is being offered again: drop the reason an earlier deferral left on it.
    pub async fn clear_deferral(&self, work_item_id: &str, origin: &PlanOrigin) -> Result<()> {
        let current = self.stores().work_items.get(work_item_id).await?;
        if current.is_some_and(|item| item.deferred_reason.is_some()) {
            let changes = WorkItemChanges {
                deferred_reason: Some(None),
                ..WorkItemChanges::default()
            };
            self.update_work_item(work_item_id, changes, origin).await?;
        }
        Ok(())
    }

    /// Remember that the item produced an artifact kind (drives stage-level dependencies), then reconcile.
    pub async fn record_produced(&self, work_item_id: &str, artifact: &Artifact, origin: &PlanOrigin) -> Result<()> {
        let item = self.stores().work_items.get(work_item_id).await?;
        let Some(plan_id) = item.and_then(|item| item.plan_id).filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let (this, id) = (self.clone(), work_item_id.to_owned());
        let (artifact, origin) = (artifact.clone(), origin.clone());
        self.with_plan(&plan_id, async move {
            this.record_produced_locked(&id, &artifact, &origin).await
        })
        .await
    }

    pub(super) async fn record_produced_locked(
        &self,
        work_item_id: &str,
        artifact: &Artifact,
        origin: &PlanOrigin,
    ) -> Result<()> {
        let Some(current) = self.stores().work_items.get(work_item_id).await? else {
            return Ok(());
        };
        let Some(plan_id) = filled(&current.plan_id) else {
            return Ok(());
        };
        let mut produced = current.produced.clone();
        produced.insert(artifact.kind.clone(), artifact.id.clone());
        if artifact.name != artifact.kind {
            produced.insert(artifact.name.clone(), artifact.id.clone());
        }
        let changes = WorkItemChanges {
            produced: Some(produced),
            ..WorkItemChanges::default()
        };
        self.update_work_item_locked(work_item_id, &changes, origin).await?;
        self.reconcile_locked(plan_id, origin).await?;
        Ok(())
    }
}

/// How an item that a decision blocks depends on it.
pub(super) fn decision_first(key: &str) -> DependencyMeta {
    DependencyMeta {
        r#type: DependencyType::Blocks,
        required_by: DEPENDENCY_START_PHASE.to_owned(),
        rationale: Some(format!("decision {key} must be made first")),
    }
}

/// The work item that one entry of a decomposition describes, not in a plan yet.
pub(crate) fn new_work_item(
    item: &DecompositionItem,
    id: String,
    slug: String,
    request_id: &str,
    now: &str,
) -> WorkItem {
    let mut out = WorkItem::new(
        id,
        request_id.to_owned(),
        slug,
        item.title.clone(),
        now.to_owned(),
        now.to_owned(),
    );
    out.description.clone_from(&item.description);
    out.kind = item.kind;
    out.acceptance_criteria.clone_from(&item.acceptance_criteria);
    out.depends_on.clone_from(&item.depends_on);
    out.priority = item.priority;
    out.workflow_id = filled(&item.workflow).cloned();
    out.repo = filled(&item.repo).cloned();
    out.estimate = filled(&item.estimate).cloned();
    out
}
