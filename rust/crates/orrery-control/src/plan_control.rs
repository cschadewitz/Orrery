//! The plan's writing methods, from packages/daemon/src/plan-control.ts.
//!
//! They sit apart from [`crate::control`] because they are a different kind of write. A run control takes
//! the run's single-writer lease, drives an interpreter and answers when the run parks; a plan write is one
//! [`PlanService`] call under that service's own per-plan lock, and it journals. Nothing here starts,
//! resumes or touches a run.
//!
//! **Who did it is recorded.** Every mutation takes a `PlanOrigin`, and the origin these use is
//! `{ kind: "human", actor }` with `actor` defaulting to `"daemon"`, the same shape `orrery plan` uses with
//! `actor: "cli"`. The journal is the audit trail, and "a human, through the daemon" is the honest entry:
//! these methods only ever run because a person pressed something. The wire carries no per-connection
//! identity (`hello.client` is a string for logs), so the embedder sets `actor`.
//!
//! `claims.release` is about a work item but is a run control (`CONTROL_METHODS`), so
//! [`crate::control::ControlModel`] answers it (#169, #88).

use std::rc::Rc;

use orrery_base::{Clock, ErrorCode, OrreryError, Result, json};
use orrery_model::{Decision, DecisionDecidedBy, DependencyStatus, DependencyTarget, PlanOrigin, PlanOriginKind};
use orrery_plan::{DecisionChoice, PlanService, RiskChanges};
use orrery_protocol::generated::plan_control::{
    DecisionsDecideParams, DecisionsDecideResult, DecisionsReopenParams, DecisionsReopenResult,
    DependenciesWaiveParams, DependenciesWaiveResult, RisksUpdateParams, RisksUpdateResult,
};
use orrery_reads::plan_model::PlanModel;
use orrery_run::orchestrator::OrchestratorControl;

pub struct PlanControlModelOptions {
    pub plan: PlanService,
    pub orchestrator: Rc<dyn OrchestratorControl>,
    /// The plan projection the results are rendered from: one set of shapes, not two.
    pub plans: Rc<PlanModel>,
    /// Recorded as `PlanOrigin.actor` on every journal entry these methods write. Defaults to `"daemon"`;
    /// an embedder that does know who is connected passes that instead.
    pub actor: Option<String>,
    /// Defaults to the plan service's own.
    pub clock: Option<Rc<dyn Clock>>,
}

pub struct PlanControlModel {
    svc: PlanService,
    orc: Rc<dyn OrchestratorControl>,
    plans: Rc<PlanModel>,
    origin: PlanOrigin,
    clock: Rc<dyn Clock>,
}

fn invalid(message: String, details: orrery_base::Json) -> OrreryError {
    OrreryError::new(ErrorCode::PlanInvalid, message).with_details(details)
}

impl PlanControlModel {
    pub fn new(options: PlanControlModelOptions) -> Self {
        PlanControlModel {
            clock: options.clock.unwrap_or_else(|| options.plan.clock().clone()),
            svc: options.plan,
            orc: options.orchestrator,
            plans: options.plans,
            origin: PlanOrigin {
                actor: Some(options.actor.unwrap_or_else(|| "daemon".to_owned())),
                ..PlanOrigin::new(PlanOriginKind::Human)
            },
        }
    }

    /// `dependencies.waive`: a person saying this edge no longer has to hold.
    ///
    /// The plan is checked before the dependency is, so waiving an id that belongs to another plan is
    /// refused rather than silently honoured: the `planId` on the params is what a client scoped its
    /// screen to.
    pub async fn waive_dependency(&self, params: &DependenciesWaiveParams) -> Result<DependenciesWaiveResult> {
        let plan = self.svc.require_plan(&params.plan_id).await?;
        let id = &params.dependency_id;
        let current = self.orc.stores().plan.dependencies.get(id).await?;
        if current.is_none_or(|current| current.plan_id != plan.id) {
            return Err(invalid(
                format!("dependency '{id}' is not in plan {}", plan.key),
                json!({ "planId": plan.id, "dependencyId": id }),
            ));
        }
        let rationale = params.rationale.as_deref().unwrap_or("waived via the daemon");
        let dependency = self
            .svc
            .resolve_dependency(id, DependencyStatus::Waived, Some(rationale), &self.origin)
            .await?;
        Ok(DependenciesWaiveResult {
            dependency: self.plans.dependency_view_of(&plan.id, &dependency).await?,
            as_of: self.clock.iso_now(),
        })
    }

    /// `decisions.decide`: record a choice a person made, and reconcile what it unblocks.
    ///
    /// `decidedBy: "human"` and not `"agent"`: this call only happens because somebody pressed something,
    /// and the matrix's own recommendation travels back beside the choice so a client can show that the two
    /// differ without the daemon deciding what that means.
    ///
    /// Re-deciding a decision the same way is idempotent in [`PlanService`] and journals nothing. Deciding
    /// one that is already decided *differently* overrides it, which is what a person asking for it means;
    /// `decisions.reopen` is the separate act for clearing a choice without replacing it (#104).
    pub async fn decide(&self, params: &DecisionsDecideParams) -> Result<DecisionsDecideResult> {
        let plan = self.svc.require_plan(&params.plan_id).await?;
        // The service falls back to the matrix's recommendation when `chosen` is not one of the options,
        // which is right for an agent submitting a matrix artifact and wrong for a person pressing a
        // button: the answer would be a decision they did not make. So a bad option is refused here,
        // before anything is journalled.
        let decision = self.require_decision(&plan.id, &params.key).await?;
        let keys: Vec<&str> = decision.options.iter().map(|option| option.key.as_str()).collect();
        if !keys.is_empty() && !keys.contains(&params.option.as_str()) {
            return Err(invalid(
                format!(
                    "'{}' is not an option of decision '{}': {}",
                    params.option,
                    decision.key,
                    keys.join(", ")
                ),
                json!({ "planId": plan.id, "decisionId": decision.id, "options": keys }),
            ));
        }
        let choice = DecisionChoice {
            chosen: Some(params.option.clone()),
            decided_by: Some(DecisionDecidedBy::Human),
            rationale: params.rationale.clone().filter(|rationale| !rationale.is_empty()),
        };
        let decided = self
            .svc
            .evaluate_decision(&plan.id, &params.key, choice, &self.origin)
            .await?;
        Ok(DecisionsDecideResult {
            decision: self.plans.decision_view_of(&plan.id, &decided.decision).await?,
            choice: decided.choice,
            recommended: decided.result.map(|result| result.recommended),
            as_of: self.clock.iso_now(),
        })
    }

    /// A decision of this plan, by key or id: the same lookup [`PlanService`] does internally.
    async fn require_decision(&self, plan_id: &str, key_or_id: &str) -> Result<Decision> {
        let decisions = &self.orc.stores().plan.decisions;
        let found = match decisions.get(key_or_id).await? {
            Some(decision) => Some(decision),
            None => {
                let listed = decisions.list().await?.into_iter();
                let mut named = listed.filter(|decision| decision.plan_id == plan_id && decision.key == key_or_id);
                named.next()
            }
        };
        found.filter(|decision| decision.plan_id == plan_id).ok_or_else(|| {
            invalid(
                format!("decision '{key_or_id}' not found in plan {plan_id}"),
                json!({ "planId": plan_id }),
            )
        })
    }

    /// `decisions.reopen`: clear a choice, and with it every dependency the choice satisfied.
    ///
    /// The reopened dependencies are named in the result because they are the consequence: items that were
    /// dispatchable a moment ago are not any more, and a client that showed only "the decision is open
    /// again" would have hidden the half that matters.
    pub async fn reopen(&self, params: &DecisionsReopenParams) -> Result<DecisionsReopenResult> {
        let plan = self.svc.require_plan(&params.plan_id).await?;
        // Read before the reopen, because this is exactly what `reopen_decision` sets back to `open`.
        let before = self.svc.snapshot(&plan.id).await?;
        let decision = self.svc.reopen_decision(&plan.id, &params.key, &self.origin).await?;
        let satisfied = before.dependencies.into_iter().filter(|dependency| {
            dependency.status == DependencyStatus::Satisfied
                && matches!(&dependency.target, DependencyTarget::Decision(target) if target.decision_id == decision.id)
        });
        Ok(DecisionsReopenResult {
            reopened_dependency_ids: satisfied.map(|dependency| dependency.id).collect(),
            decision: self.plans.decision_view_of(&plan.id, &decision).await?,
            as_of: self.clock.iso_now(),
        })
    }

    /// `risks.update`: move a risk along its lifecycle. Accepting one releases what it held.
    pub async fn update_risk(&self, params: &RisksUpdateParams) -> Result<RisksUpdateResult> {
        let plan = self.svc.require_plan(&params.plan_id).await?;
        let changes = RiskChanges {
            status: Some(params.status),
            ..RiskChanges::default()
        };
        let risk = self
            .svc
            .update_risk(&plan.id, &params.key, changes, &self.origin)
            .await?;
        Ok(RisksUpdateResult {
            risk: self.plans.risk_view_of(&plan.id, &risk).await?,
            as_of: self.clock.iso_now(),
        })
    }
}
