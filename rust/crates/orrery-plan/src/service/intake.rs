//! What the plan takes in from artifacts and runs.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LocalBoxFuture, Result, finish};
use orrery_core::plan::{PlanSignals, SignalArtifact, extract_plan_signals};
use orrery_js::json::{json, to_value};
use orrery_model::planning::parse_dependency_ref;
use orrery_model::{
    Artifact, Decision, Dependency, PlanEventSignalsRejected, PlanEventWorkItemUpdated, PlanOrigin, PlanOriginKind,
    Risk, Run, RunState,
};
use orrery_run::run_context::WorkItemProjectionSink;
use orrery_store::Stores;

use super::{PlanService, filled, patch, system_origin_of};
use crate::work_items::{ProjectedWorkItem, project_work_item_for_run, project_work_items};

/// What a plugin reads from an artifact beside the default rules. The TypeScript calls the plugin's function
/// directly, and one that throws fails the artifact's intake. Here a plugin runs in the plugin host, another
/// process, so its answer is awaited; an error fails the intake as a throw does.
pub type SignalExtractor = Rc<dyn Fn(&Artifact) -> LocalBoxFuture<'static, Result<Option<PlanSignals>>>>;

/// Where an artifact comes from, for [`PlanService::ingest_artifact`].
#[derive(Clone, Debug, Default)]
pub struct SignalSource {
    pub plan_id: String,
    pub work_item_id: Option<String>,
    pub run_id: Option<String>,
}

/// What an artifact's signals did to the plan, and the ones that the plan refused.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IngestedSignals {
    pub risks: Vec<Risk>,
    pub decisions: Vec<Decision>,
    pub dependencies: Vec<Dependency>,
    pub issues: Vec<String>,
}

fn artifact_origin(artifact: &Artifact, run_id: Option<&str>) -> PlanOrigin {
    let mut origin = PlanOrigin::new(PlanOriginKind::Artifact);
    origin.artifact_id = Some(artifact.id.clone());
    origin.run_id = run_id.filter(|id| !id.is_empty()).map(str::to_owned);
    origin
}

impl PlanService {
    /// Apply the planning signals an artifact carries: risks (attached to the producing work item unless they
    /// name others), decisions (decided when the artifact says `chosen`), and dependencies discovered
    /// mid-flight.
    pub async fn ingest_artifact(&self, artifact: &Artifact, source: SignalSource) -> Result<IngestedSignals> {
        let (this, artifact, plan_id) = (self.clone(), artifact.clone(), source.plan_id.clone());
        self.with_plan(&plan_id, async move {
            this.ingest_artifact_locked(&artifact, &source).await
        })
        .await
    }

    async fn ingest_artifact_locked(&self, artifact: &Artifact, source: &SignalSource) -> Result<IngestedSignals> {
        let plan_id = source.plan_id.as_str();
        // Retry failures from an earlier pass. A failure during this intake keeps the marker for replay,
        // including when decision evaluation persisted before failing.
        let retry_reconcile = self.0.pending_reconciliations.borrow().contains(plan_id);
        let signals = self.signals_of(artifact).await?;
        let origin = artifact_origin(artifact, source.run_id.as_deref());
        let work_item_id = filled(&source.work_item_id);
        let mut out = IngestedSignals {
            issues: signals.issues,
            ..IngestedSignals::default()
        };
        let mut changed = false;
        // Each signal is applied on its own: a rejected one (an unknown `chosen`, say) is reported, not allowed
        // to drop the signals behind it.
        for risk in &signals.risks {
            let own = work_item_id.filter(|_| risk.affects.is_empty());
            let affects = own.map_or(&[][..], std::slice::from_ref);
            let raw = to_value(risk);
            match self
                .upsert_risk_locked(plan_id, &raw, &origin, None, affects, &mut changed)
                .await
            {
                Ok(risk) => out.risks.push(risk),
                Err(error) => out.issues.push(format!("risk '{}': {}", risk.key, error.message())),
            }
        }
        for decision in &signals.decisions {
            let raw = to_value(decision);
            match self.upsert_decision_locked(plan_id, &raw, &origin, &mut changed).await {
                Ok(decision) => out.decisions.push(decision),
                Err(error) => out
                    .issues
                    .push(format!("decision '{}': {}", decision.key, error.message())),
            }
        }
        if let Some(id) = work_item_id
            && let Some(from) = self.stores().work_items.get(id).await?
            && from.plan_id.as_deref() == Some(plan_id)
        {
            for reference in &signals.dependencies {
                let added = match parse_dependency_ref(reference) {
                    Ok(parsed) => {
                        self.add_dependency_from_ref(plan_id, &from, parsed, &origin, None, &mut out.issues)
                            .await
                    }
                    Err(error) => Err(error),
                };
                match added {
                    Ok(dependency) => out.dependencies.extend(dependency),
                    Err(error) => out.issues.push(error.message().to_owned()),
                }
            }
        }
        if changed || !out.dependencies.is_empty() || retry_reconcile {
            self.reconcile_locked(plan_id, &origin).await?;
        }
        if !out.issues.is_empty() {
            self.logger().warn(
                "plan signals with issues",
                json!({ "artifact": artifact.id, "issues": out.issues }),
            );
            let mut rejected = PlanEventSignalsRejected::new(artifact.id.clone(), out.issues.clone());
            rejected.run_id = filled(&source.run_id).cloned();
            self.journal(plan_id, &origin, rejected).await?;
        }
        Ok(out)
    }

    /// What the default rules and then each extractor read from `artifact`.
    async fn signals_of(&self, artifact: &Artifact) -> Result<PlanSignals> {
        let shown = SignalArtifact {
            kind: &artifact.kind,
            name: &artifact.name,
            data: &artifact.data,
        };
        let mut signals = extract_plan_signals(shown, &[]);
        let extractors = self.0.extractors.borrow().clone();
        for extract in extractors {
            let Some(part) = extract(artifact).await? else {
                continue;
            };
            signals.risks.extend(part.risks);
            signals.decisions.extend(part.decisions);
            signals.dependencies.extend(part.dependencies);
            signals.issues.extend(part.issues);
        }
        Ok(signals)
    }

    // ----------------------------------------------------- orchestrator hooks

    /// Called by the orchestrator right after `artifact.recorded`. Never fails; returns the signals the plan
    /// refused, for the run to surface.
    ///
    /// The whole intake runs under the plan lock, so sibling child runs recording artifacts at the same time
    /// take turns rather than interleaving their list-then-put updates.
    pub async fn on_artifact_recorded(&self, run: &Run, artifact: &Artifact) -> Vec<String> {
        let (this, run, artifact) = (self.clone(), run.clone(), artifact.clone());
        finish(async move {
            let id = artifact.id.clone();
            this.take_in(&run, artifact).await.unwrap_or_else(|error| {
                let message = error.message();
                this.logger().error(
                    "plan: artifact intake failed",
                    json!({ "artifact": id, "error": message }),
                );
                vec![format!("plan intake failed: {message}")]
            })
        })
        .await
    }

    async fn take_in(&self, run: &Run, artifact: Artifact) -> Result<Vec<String>> {
        let Some(plan) = self.plan_for_run(run).await? else {
            return Ok(Vec::new());
        };
        let this = self.clone();
        let source = SignalSource {
            plan_id: plan.id.clone(),
            work_item_id: run.work_item_id.clone(),
            run_id: Some(run.id.clone()),
        };
        self.with_plan(&plan.id, async move {
            let origin = artifact_origin(&artifact, source.run_id.as_deref());
            if let Some(item) = filled(&source.work_item_id) {
                this.record_produced_locked(item, &artifact, &origin).await?;
            }
            Ok(this.ingest_artifact_locked(&artifact, &source).await?.issues)
        })
        .await
    }

    /// Called by the orchestrator when a run reaches a terminal state. Never fails.
    ///
    /// The status itself is *not* written here. A run dispatched by a container step is projected from its
    /// parent's log the moment the parent records `child.finished` (`RunContext.sync_work_items`); this only
    /// projects the item run that no parent is driving, through the very same mapping, and then re-evaluates
    /// the plan.
    pub async fn on_run_finished(&self, run: &Run) {
        let (this, run) = (self.clone(), run.clone());
        finish(async move {
            if let Err(error) = this.finished(&run).await {
                this.logger().error(
                    "plan: run completion intake failed",
                    json!({ "run": run.id, "error": error.message() }),
                );
            }
        })
        .await;
    }

    async fn finished(&self, run: &Run) -> Result<()> {
        let Some(item_id) = filled(&run.work_item_id).cloned() else {
            return Ok(());
        };
        let item = self.stores().work_items.get(&item_id).await?;
        let Some(plan_id) = item.and_then(|item| item.plan_id).filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let (this, run, id) = (self.clone(), run.clone(), plan_id.clone());
        self.with_plan(&plan_id, async move {
            // Re-read under the lock: a sibling's intake may have moved the item on.
            let item = this.stores().work_items.get(&item_id).await?;
            let is_ours = item.is_some_and(|item| {
                item.plan_id.as_ref() == Some(&id) && filled(&item.run_id).is_none_or(|owner| *owner == run.id)
            });
            if !is_ours {
                return Ok(());
            }
            if filled(&run.parent_run_id).is_none() {
                let changes = project_work_item_for_run(this.stores(), &run, &this.clock().iso_now()).await?;
                this.projected(&changes, Some(&run.id), Some(&id)).await;
            }
            this.reconcile_locked(&id, &system_origin_of(Some(&run.id))).await?;
            Ok(())
        })
        .await
    }

    /// Called after the run-log projection has mirrored a status onto the work items' documents. The
    /// projection owns `status` and `runId`; the plan side only records what it did, so the journal (`orrery
    /// plan journal`) can never fall behind the read model (`orrery plan show`), not even if the process dies
    /// mid-dispatch. Never fails.
    pub async fn on_work_items_projected(&self, changes: &[ProjectedWorkItem], run_id: Option<&str>) {
        let (this, changes, run_id) = (self.clone(), changes.to_vec(), run_id.map(str::to_owned));
        finish(async move { this.projected(&changes, run_id.as_deref(), None).await }).await;
    }

    /// `held` is the plan whose turn the caller already has.
    async fn projected(&self, changes: &[ProjectedWorkItem], run_id: Option<&str>, held: Option<&str>) {
        if let Err(error) = self.journal_projection(changes, run_id, held).await {
            let mut fields = json!({});
            if let Some(run_id) = run_id.filter(|id| !id.is_empty()) {
                fields["run"] = run_id.into();
            }
            fields["error"] = error.message().into();
            self.logger().error("plan: work-item projection intake failed", fields);
        }
    }

    async fn journal_projection(
        &self,
        changes: &[ProjectedWorkItem],
        run_id: Option<&str>,
        held: Option<&str>,
    ) -> Result<()> {
        let origin = system_origin_of(run_id);
        let mut plans: indexmap::IndexSet<&String> = indexmap::IndexSet::new();
        for change in changes {
            let Some(plan_id) = filled(&change.work_item.plan_id) else {
                continue;
            };
            plans.insert(plan_id);
            let mut fields = patch(&change.changes);
            fields.insert("from".to_owned(), to_value(&change.previous));
            let updated = PlanEventWorkItemUpdated {
                work_item_id: change.work_item.id.clone(),
                changes: fields,
            };
            self.journal(plan_id, &origin, updated).await?;
        }
        // A finished item can satisfy what its dependants were waiting for.
        for plan_id in plans {
            if held == Some(plan_id) {
                self.reconcile_locked(plan_id, &origin).await?;
            } else {
                self.reconcile(plan_id, &origin).await?;
            }
        }
        Ok(())
    }
}

/// `projectWorkItems` followed by `plan.onWorkItemsProjected`, as `RunContext.syncWorkItems` does it.
#[async_trait(?Send)]
impl WorkItemProjectionSink for PlanService {
    async fn project(&self, stores: &Stores, state: &RunState, now: &str, run_id: &str) -> Result<()> {
        let (this, stores, state) = (self.clone(), stores.clone(), state.clone());
        let (now, run_id) = (now.to_owned(), run_id.to_owned());
        finish(async move {
            let changes = project_work_items(&stores, &state, &now).await?;
            if !changes.is_empty() {
                this.projected(&changes, Some(&run_id), None).await;
            }
            Ok(())
        })
        .await
    }
}
