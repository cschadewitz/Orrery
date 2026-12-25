//! Decisions of a plan: opening, evaluating and reopening them.

use orrery_base::Result;
use orrery_core::ids::{IdPrefix, keyed_id};
use orrery_core::plan::{DecisionMatrixInput, evaluate_decision_matrix};
use orrery_js::json::{Exotic, Value, json, to_value};
use orrery_model::{
    Decision, DecisionDecidedBy, DecisionInput, DecisionMatrixResult, DecisionStatus, DependencyStatus,
    DependencyTarget, DependencyTargetDecision, PlanEventDecisionOpened, PlanEventDecisionResolved,
    PlanEventDecisionResolvedDecidedBy, PlanEventDecisionUpdated, PlanOrigin, PlanOriginKind,
};
use orrery_schema::Parse as _;

use super::items::decision_first;
use super::{PlanService, filled, invalid, patch};

/// How a decision is to be made. With nothing given the matrix decides.
#[derive(Clone, Debug, Default)]
pub struct DecisionChoice {
    pub chosen: Option<String>,
    pub decided_by: Option<DecisionDecidedBy>,
    pub rationale: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedDecision {
    pub decision: Decision,
    pub result: Option<DecisionMatrixResult>,
    pub choice: String,
}

impl PlanService {
    pub(super) async fn decision_by_key(&self, plan_id: &str, key: &str) -> Result<Option<Decision>> {
        let mut decisions = self.stores().plan.decisions.list().await?.into_iter();
        Ok(decisions.find(|decision| decision.plan_id == plan_id && decision.key == key))
    }

    async fn decision(&self, plan_id: &str, key_or_id: &str) -> Result<Option<Decision>> {
        match self.stores().plan.decisions.get(key_or_id).await? {
            Some(decision) => Ok(Some(decision)),
            None => self.decision_by_key(plan_id, key_or_id).await,
        }
    }

    async fn decision_updated(
        &self,
        plan_id: &str,
        decision_id: &str,
        changes: Value,
        origin: &PlanOrigin,
    ) -> Result<()> {
        let updated = PlanEventDecisionUpdated {
            decision_id: decision_id.to_owned(),
            changes: patch(&changes),
        };
        self.journal(plan_id, origin, updated).await?;
        Ok(())
    }

    /// Create or update a decision by key, from what an author wrote. A valid `chosen` decides it immediately.
    pub async fn upsert_decision(&self, plan_id: &str, raw: &Value, origin: &PlanOrigin) -> Result<Decision> {
        let (this, id, raw, origin) = (self.clone(), plan_id.to_owned(), raw.clone(), origin.clone());
        self.with_plan(plan_id, async move {
            this.upsert_decision_locked(&id, &raw, &origin, &mut false).await
        })
        .await
    }

    /// `changed` as for [`PlanService::upsert_risk_locked`].
    pub(super) async fn upsert_decision_locked(
        &self,
        plan_id: &str,
        raw: &Value,
        origin: &PlanOrigin,
        changed: &mut bool,
    ) -> Result<Decision> {
        let input = DecisionInput::parse(raw)?;
        let scale_given = raw
            .get("scale")
            .is_some_and(|scale| Exotic::of(scale) != Some(Exotic::Undefined));
        let now = self.clock().iso_now();
        let decision = match self.decision_by_key(plan_id, &input.key).await? {
            None => {
                let mut decision = Decision::new(
                    keyed_id(IdPrefix::Decision, &[plan_id, &input.key]),
                    plan_id.to_owned(),
                    input.key.clone(),
                    input.title.clone(),
                    origin.clone(),
                    now.clone(),
                    now,
                );
                decision.question = input.question;
                decision.criteria = input.criteria;
                decision.options = input.options;
                decision.scale = input.scale;
                decision.consequences = input.consequences;
                decision.context = filled(&input.context).cloned();
                decision.due_by = filled(&input.due_by).cloned();
                self.stores().plan.decisions.put(decision.clone()).await?;
                *changed = true;
                let opened = PlanEventDecisionOpened {
                    decision: decision.clone(),
                };
                self.journal(plan_id, origin, opened).await?;
                decision
            }
            Some(decision) if decision.status == DecisionStatus::Decided => decision,
            Some(mut decision) => {
                let mut changes = json!({});
                let mut matrix_changed = false;
                if input.title != decision.title && input.title != input.key {
                    changes["title"] = to_value(&input.title);
                    decision.title = input.title;
                }
                if !input.question.is_empty() && input.question != decision.question {
                    changes["question"] = to_value(&input.question);
                    decision.question = input.question;
                }
                if filled(&input.context).is_some() && input.context != decision.context {
                    changes["context"] = to_value(&input.context);
                    decision.context = input.context;
                }
                if !input.criteria.is_empty() && input.criteria != decision.criteria {
                    changes["criteria"] = to_value(&input.criteria);
                    decision.criteria = input.criteria;
                    matrix_changed = true;
                }
                if !input.options.is_empty() && input.options != decision.options {
                    changes["options"] = to_value(&input.options);
                    decision.options = input.options;
                    matrix_changed = true;
                }
                if !input.consequences.is_empty() && input.consequences != decision.consequences {
                    changes["consequences"] = to_value(&input.consequences);
                    decision.consequences = input.consequences;
                }
                if input.scale != decision.scale && scale_given {
                    changes["scale"] = input.scale.into();
                    decision.scale = input.scale;
                    matrix_changed = true;
                }
                if changes != json!({}) {
                    decision.updated_at = now;
                    if matrix_changed && decision.result.take().is_some() {
                        changes["result"] = Value::Null;
                        changes["resultInvalidated"] = "matrix inputs changed".into();
                    }
                    self.stores().plan.decisions.put(decision.clone()).await?;
                    *changed = true;
                    self.decision_updated(plan_id, &decision.id, changes, origin).await?;
                }
                decision
            }
        };
        // Slugs in `blocks` become dependencies when the caller registers items; here we only handle
        // already-known items.
        for slug in &input.blocks {
            let Some(item) = self.find_item(plan_id, slug).await? else {
                continue;
            };
            let target = DependencyTarget::Decision(DependencyTargetDecision {
                decision_id: decision.id.clone(),
            });
            let added = self
                .add_dependency_record(plan_id, &item.id, target, decision_first(&decision.key), origin)
                .await?;
            *changed |= added.is_some();
        }
        if let Some(chosen) = filled(&input.chosen)
            && decision.status != DecisionStatus::Decided
        {
            let choice = DecisionChoice {
                chosen: Some(chosen.clone()),
                decided_by: Some(match origin.kind {
                    PlanOriginKind::Human => DecisionDecidedBy::Human,
                    _ => DecisionDecidedBy::Agent,
                }),
                rationale: input.rationale,
            };
            let decided = self
                .evaluate_decision_locked(plan_id, &decision.id, &choice, origin)
                .await?;
            *changed = true;
            return Ok(decided.decision);
        }
        Ok(decision)
    }

    /// Run the matrix (when criteria and options exist) and decide. An explicit `chosen` wins when it names a
    /// known option; otherwise the top-ranked option is chosen. Dependencies on the decision are reconciled
    /// afterwards.
    ///
    /// Idempotent for a decision already `decided` the same way: nothing is journalled or reconciled again (a
    /// new `rationale` is still recorded). Only an explicit human action can re-decide. Automated evaluation
    /// preserves an existing resolution until a human reopens it.
    pub async fn evaluate_decision(
        &self,
        plan_id: &str,
        key_or_id: &str,
        choice: DecisionChoice,
        origin: &PlanOrigin,
    ) -> Result<EvaluatedDecision> {
        let (this, id) = (self.clone(), plan_id.to_owned());
        let (key_or_id, origin) = (key_or_id.to_owned(), origin.clone());
        self.with_plan(plan_id, async move {
            this.evaluate_decision_locked(&id, &key_or_id, &choice, &origin).await
        })
        .await
    }

    async fn evaluate_decision_locked(
        &self,
        plan_id: &str,
        key_or_id: &str,
        how: &DecisionChoice,
        origin: &PlanOrigin,
    ) -> Result<EvaluatedDecision> {
        let current = self.decision(plan_id, key_or_id).await?;
        let current = current
            .filter(|decision| decision.plan_id == plan_id)
            .ok_or_else(|| invalid(format!("decision '{key_or_id}' not found in plan {plan_id}")))?;
        let decided = filled(&current.chosen).filter(|_| current.status == DecisionStatus::Decided);
        if let Some(choice) = decided
            && origin.kind != PlanOriginKind::Human
        {
            return Ok(EvaluatedDecision {
                choice: choice.clone(),
                result: current.result.clone(),
                decision: current,
            });
        }
        let now = self.clock().iso_now();
        let result = if current.criteria.is_empty() || current.options.is_empty() {
            None
        } else {
            let matrix = DecisionMatrixInput {
                criteria: &current.criteria,
                options: &current.options,
                scale: current.scale,
            };
            Some(evaluate_decision_matrix(matrix, &now)?)
        };
        let is_option = |key: &String| current.options.iter().any(|option| option.key == *key);
        let asked = filled(&how.chosen);
        let explicit = asked.filter(|key| current.options.is_empty() || is_option(key));
        let recommended = result.as_ref().map(|result| &result.recommended);
        let choice = explicit.or(recommended).filter(|choice| !choice.is_empty()).cloned();
        let Some(choice) = choice else {
            let keys: Vec<_> = current.options.iter().map(|option| option.key.as_str()).collect();
            let refused = asked.map_or(String::new(), |asked| {
                format!(" ('{asked}' is not one of {})", keys.join(", "))
            });
            return Err(invalid(format!(
                "decision '{}' has no options to choose from{refused}",
                current.key
            )));
        };
        let rationale = filled(&how.rationale).cloned();
        if decided == Some(&choice) {
            // Already decided this way. The usual route here is the decide loop: the agent's `decision-matrix`
            // artifact carried a valid `chosen`, so intake at `artifact.recorded` decided it, and the
            // `custom:decision-matrix` node that follows submits the same choice (#79). One `decision.resolved`
            // per resolution, one reconcile, not two.
            let mut decision = current;
            if let Some(rationale) = rationale.filter(|text| Some(text) != decision.rationale.as_ref()) {
                decision.rationale = Some(rationale.clone());
                decision.updated_at = now;
                self.stores().plan.decisions.put(decision.clone()).await?;
                self.decision_updated(plan_id, &decision.id, json!({ "rationale": rationale }), origin)
                    .await?;
            }
            return Ok(EvaluatedDecision {
                result: decision.result.clone().or(result),
                decision,
                choice,
            });
        }
        let decided_by = match explicit {
            Some(_) => how.decided_by.unwrap_or(DecisionDecidedBy::Agent),
            None => DecisionDecidedBy::Matrix,
        };
        let mut decision = current;
        decision.status = DecisionStatus::Decided;
        decision.chosen = Some(choice.clone());
        decision.decided_by = Some(decided_by);
        decision.updated_at.clone_from(&now);
        decision.decided_at = Some(now);
        if result.is_some() {
            decision.result.clone_from(&result);
        }
        if rationale.is_some() {
            decision.rationale.clone_from(&rationale);
        }
        self.stores().plan.decisions.put(decision.clone()).await?;
        // Persistence makes dependency work outstanding even if journalling fails before reconcile is entered.
        // Only a successful pass clears this marker under the lock.
        self.0.pending_reconciliations.borrow_mut().insert(plan_id.to_owned());
        let resolved = PlanEventDecisionResolved {
            decision_id: decision.id.clone(),
            chosen: choice.clone(),
            decided_by: match decided_by {
                DecisionDecidedBy::Matrix => PlanEventDecisionResolvedDecidedBy::Matrix,
                DecisionDecidedBy::Agent => PlanEventDecisionResolvedDecidedBy::Agent,
                DecisionDecidedBy::Human => PlanEventDecisionResolvedDecidedBy::Human,
            },
            rationale,
        };
        self.journal(plan_id, origin, resolved).await?;
        self.reconcile_locked(plan_id, origin).await?;
        Ok(EvaluatedDecision {
            decision,
            result,
            choice,
        })
    }

    pub async fn reopen_decision(&self, plan_id: &str, key_or_id: &str, origin: &PlanOrigin) -> Result<Decision> {
        let (this, id) = (self.clone(), plan_id.to_owned());
        let (key_or_id, origin) = (key_or_id.to_owned(), origin.clone());
        self.with_plan(plan_id, async move {
            this.reopen_decision_locked(&id, &key_or_id, &origin).await
        })
        .await
    }

    async fn reopen_decision_locked(&self, plan_id: &str, key_or_id: &str, origin: &PlanOrigin) -> Result<Decision> {
        let current = self.decision(plan_id, key_or_id).await?;
        let mut decision = current.ok_or_else(|| invalid(format!("decision '{key_or_id}' not found")))?;
        decision.status = DecisionStatus::Open;
        decision.updated_at = self.clock().iso_now();
        decision.chosen = None;
        decision.decided_at = None;
        decision.decided_by = None;
        decision.result = None;
        self.stores().plan.decisions.put(decision.clone()).await?;
        let changes = json!({ "status": "open", "result": null, "resultInvalidated": "decision reopened" });
        self.decision_updated(plan_id, &decision.id, changes, origin).await?;
        for dependency in self.stores().plan.dependencies.list().await? {
            let on_this = matches!(&dependency.target, DependencyTarget::Decision(on) if on.decision_id == decision.id);
            if dependency.plan_id == plan_id
                && on_this
                && matches!(
                    dependency.status,
                    DependencyStatus::Satisfied | DependencyStatus::Failed
                )
            {
                self.resolve_dependency_locked(&dependency.id, DependencyStatus::Open, None, origin)
                    .await?;
            }
        }
        Ok(decision)
    }
}
