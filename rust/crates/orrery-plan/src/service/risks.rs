//! The risk register of a plan.

use orrery_base::Result;
use orrery_core::ids::{IdPrefix, keyed_id};
use orrery_core::plan::{default_risk_rating, risk_rating_issue};
use orrery_js::json::{Value, json};
use orrery_model::{PlanEventRiskRaised, PlanEventRiskUpdated, PlanOrigin, Risk, RiskInput, RiskStatus};
use orrery_schema::Parse as _;
use serde::Serialize;

use super::items::ResolveSlug;
use super::{PlanService, filled, invalid, patch};

/// The fields of a risk that change after it was raised.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub likelihood: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contingency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<RiskStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affects: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mitigated_by: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triggers: Option<Vec<String>>,
}

impl RiskChanges {
    fn apply(&self, risk: &mut Risk) {
        fn set<T: Clone>(field: &mut T, change: &Option<T>) {
            if let Some(change) = change {
                field.clone_from(change);
            }
        }
        fn set_optional<T: Clone>(field: &mut Option<T>, change: &Option<T>) {
            if change.is_some() {
                field.clone_from(change);
            }
        }
        set(&mut risk.title, &self.title);
        set(&mut risk.description, &self.description);
        set(&mut risk.likelihood, &self.likelihood);
        set(&mut risk.impact, &self.impact);
        set_optional(&mut risk.mitigation, &self.mitigation);
        set_optional(&mut risk.contingency, &self.contingency);
        set_optional(&mut risk.owner, &self.owner);
        set(&mut risk.status, &self.status);
        set(&mut risk.affects, &self.affects);
        set(&mut risk.mitigated_by, &self.mitigated_by);
        set(&mut risk.triggers, &self.triggers);
    }
}

fn is_closed(status: RiskStatus) -> bool {
    matches!(
        status,
        RiskStatus::Mitigated | RiskStatus::Accepted | RiskStatus::Closed
    )
}

/// `[...new Set([...first, ...second])]`
fn union(first: &[String], second: &[String]) -> Vec<String> {
    let all: indexmap::IndexSet<&String> = first.iter().chain(second).collect();
    all.into_iter().cloned().collect()
}

impl PlanService {
    pub(super) async fn risk_by_key(&self, plan_id: &str, key: &str) -> Result<Option<Risk>> {
        let mut risks = self.stores().plan.risks.list().await?.into_iter();
        Ok(risks.find(|risk| risk.plan_id == plan_id && risk.key == key))
    }

    /// Create or update a risk by key, from what an author wrote. Slugs in `affects` and `mitigatedBy` are
    /// resolved to work item ids.
    pub async fn upsert_risk(&self, plan_id: &str, raw: &Value, origin: &PlanOrigin) -> Result<Risk> {
        let (this, id, raw, origin) = (self.clone(), plan_id.to_owned(), raw.clone(), origin.clone());
        self.with_plan(plan_id, async move {
            this.upsert_risk_locked(&id, &raw, &origin, None, &[], &mut false).await
        })
        .await
    }

    /// `changed` is set as soon as something is written, so that a mutation is known of even if a later step
    /// refuses the rest.
    pub(super) async fn upsert_risk_locked(
        &self,
        plan_id: &str,
        raw: &Value,
        origin: &PlanOrigin,
        resolve_slug: Option<ResolveSlug<'_>>,
        extra_affects: &[String],
        changed: &mut bool,
    ) -> Result<Risk> {
        let input = RiskInput::parse(raw)?;
        let matrix = self.require_plan(plan_id).await?.risk_matrix;
        // Ratings the author left out sit in the middle of the plan's grid; the ones given must fit it, or the
        // score means nothing on this matrix.
        let likelihood = input.likelihood.unwrap_or_else(|| default_risk_rating(&matrix));
        let impact = input.impact.unwrap_or_else(|| default_risk_rating(&matrix));
        if let Some(issue) = risk_rating_issue(likelihood, impact, &matrix) {
            return Err(invalid(format!("risk '{}': {issue}", input.key)));
        }
        let affects = self
            .risk_items(plan_id, &input.key, &input.affects, resolve_slug)
            .await?;
        let affects = union(&affects, extra_affects);
        let mitigated_by = self
            .risk_items(plan_id, &input.key, &input.mitigated_by, resolve_slug)
            .await?;
        let now = self.clock().iso_now();
        let Some(current) = self.risk_by_key(plan_id, &input.key).await? else {
            let mut risk = Risk::new(
                // Keyed, not random: a concurrent creator of the same risk writes the same record instead of a
                // duplicate, even from outside the plan lock.
                keyed_id(IdPrefix::Risk, &[plan_id, &input.key]),
                plan_id.to_owned(),
                input.key,
                input.title,
                likelihood,
                impact,
                origin.clone(),
                now.clone(),
                now,
            );
            risk.description = input.description;
            risk.category = input.category;
            risk.status = input.status.unwrap_or(RiskStatus::Open);
            risk.triggers = input.triggers;
            risk.affects = affects;
            risk.mitigated_by = mitigated_by;
            risk.mitigation = filled(&input.mitigation).cloned();
            risk.contingency = filled(&input.contingency).cloned();
            risk.owner = filled(&input.owner).cloned();
            self.stores().plan.risks.put(risk.clone()).await?;
            *changed = true;
            self.journal(plan_id, origin, PlanEventRiskRaised { risk: risk.clone() })
                .await?;
            return Ok(risk);
        };
        let affects = union(&current.affects, &affects);
        let mitigated_by = union(&current.mitigated_by, &mitigated_by);
        let triggers = union(&current.triggers, &input.triggers);
        let text = |given: &Option<String>, now: &Option<String>| {
            filled(given).filter(|text| Some(*text) != now.as_ref()).cloned()
        };
        let changes = RiskChanges {
            mitigation: text(&input.mitigation, &current.mitigation),
            contingency: text(&input.contingency, &current.contingency),
            owner: text(&input.owner, &current.owner),
            likelihood: input.likelihood.filter(|value| *value != current.likelihood),
            impact: input.impact.filter(|value| *value != current.impact),
            status: input.status.filter(|status| *status != current.status),
            title: Some(input.title).filter(|title| *title != current.title && *title != input.key),
            description: Some(input.description).filter(|text| !text.is_empty() && *text != current.description),
            affects: Some(affects).filter(|ids| ids.len() != current.affects.len()),
            mitigated_by: Some(mitigated_by).filter(|ids| ids.len() != current.mitigated_by.len()),
            triggers: Some(triggers).filter(|texts| texts.len() != current.triggers.len()),
        };
        if changes == RiskChanges::default() {
            return Ok(current);
        }
        let risk = self.update_risk_locked(plan_id, &current.id, &changes, origin).await?;
        *changed = true;
        Ok(risk)
    }

    /// The ids of the work items that a risk names by slug.
    async fn risk_items(
        &self,
        plan_id: &str,
        risk: &str,
        slugs: &[String],
        resolve_slug: Option<ResolveSlug<'_>>,
    ) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for slug in slugs {
            let item = match resolve_slug.and_then(|resolve| resolve(slug)) {
                Some(item) => Some(item),
                None => self.find_item(plan_id, slug).await?,
            };
            match item {
                Some(item) => ids.push(item.id),
                None => self.logger().warn(
                    "risk references unknown work item",
                    json!({ "risk": risk, "slug": slug }),
                ),
            }
        }
        Ok(ids)
    }

    pub async fn update_risk(
        &self,
        plan_id: &str,
        key_or_id: &str,
        changes: RiskChanges,
        origin: &PlanOrigin,
    ) -> Result<Risk> {
        let (this, id) = (self.clone(), plan_id.to_owned());
        let (key_or_id, origin) = (key_or_id.to_owned(), origin.clone());
        self.with_plan(plan_id, async move {
            this.update_risk_locked(&id, &key_or_id, &changes, &origin).await
        })
        .await
    }

    async fn update_risk_locked(
        &self,
        plan_id: &str,
        key_or_id: &str,
        changes: &RiskChanges,
        origin: &PlanOrigin,
    ) -> Result<Risk> {
        let current = match self.stores().plan.risks.get(key_or_id).await? {
            Some(risk) => Some(risk),
            None => self.risk_by_key(plan_id, key_or_id).await?,
        };
        let mut risk = current
            .filter(|risk| risk.plan_id == plan_id)
            .ok_or_else(|| invalid(format!("risk '{key_or_id}' not found in plan {plan_id}")))?;
        let now = self.clock().iso_now();
        if changes.status.is_some_and(is_closed) && !is_closed(risk.status) {
            risk.closed_at = Some(now.clone());
        }
        changes.apply(&mut risk);
        risk.updated_at = now;
        if changes.likelihood.is_some() || changes.impact.is_some() {
            let matrix = self.require_plan(plan_id).await?.risk_matrix;
            if let Some(issue) = risk_rating_issue(risk.likelihood, risk.impact, &matrix) {
                return Err(invalid(format!("risk '{}': {issue}", risk.key)));
            }
        }
        self.stores().plan.risks.put(risk.clone()).await?;
        let updated = PlanEventRiskUpdated {
            risk_id: risk.id.clone(),
            changes: patch(changes),
        };
        self.journal(plan_id, origin, updated).await?;
        Ok(risk)
    }
}
