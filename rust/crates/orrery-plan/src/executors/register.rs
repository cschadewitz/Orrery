//! `custom:plan-register`

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Result};
use orrery_js::json::{Value, json, to_value};
use orrery_model::{DecisionStatus, Decomposition, NodeDef, PlanOrigin, PlanOriginKind, RequestStatus};
use orrery_run::model::NodeValidation;
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_schema::Parse as _;
use serde::Serialize;

use super::{artifact_named_or_of_kind, completed, decision_view, issue_lines, plan_service, set_vars, text_var};
use crate::generated::PlanRegisterNode;
use crate::node_validation::{invalid_node, parse_node, validate_node};
use crate::service::{EnsurePlanInput, RegisterInput};

pub struct PlanRegisterExecutor;

fn values<T: Serialize>(items: &[T]) -> Vec<Value> {
    items.iter().map(to_value).collect()
}

#[async_trait(?Send)]
impl NodeExecutor for PlanRegisterExecutor {
    fn node_type(&self) -> &str {
        PlanRegisterNode::TYPE
    }

    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        Some(validate_node::<PlanRegisterNode>(node))
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let ctx = &*ctx;
        let node: PlanRegisterNode = match parse_node(ctx.node()) {
            Ok(node) => node,
            Err(issues) => return Ok(invalid_node(ctx, &issues)),
        };
        let service = plan_service(ctx)?;
        let source = artifact_named_or_of_kind(ctx, &node.artifact, &node.artifact).await?;
        let parsed = match Decomposition::parse(&to_value(&source.artifact.data)) {
            Ok(parsed) => parsed,
            Err(error) => {
                let message = format!("decomposition artifact is not valid: {}", issue_lines(&error));
                return Ok(StepOutcome::failed(ErrorCode::ArtifactInvalid, message).with_details(json!({})));
            }
        };

        let request = ctx.run().request().await?;
        let request_id = request.as_ref().map_or(&ctx.run().id, |request| &request.id).clone();
        let key = match node
            .plan
            .or_else(|| text_var(ctx, "plan"))
            .filter(|key| !key.is_empty())
        {
            Some(template) => Some(ctx.render(&template, None).await?),
            None => None,
        };
        let name = match node.plan_name.filter(|name| !name.is_empty()) {
            Some(template) => Some(ctx.render(&template, None).await?),
            None => None,
        };
        let mut origin = PlanOrigin::new(PlanOriginKind::Decomposition);
        origin.run_id = Some(ctx.run().id.clone());
        origin.artifact_id = Some(source.artifact.id.clone());
        let input = EnsurePlanInput {
            key: key.filter(|key| !key.is_empty()),
            name,
            request_id: Some(request_id.clone()),
            ..EnsurePlanInput::default()
        };
        let plan = service.ensure_plan(input, &origin).await?;
        let input = RegisterInput {
            request_id,
            items: values(&parsed.items),
            risks: values(&parsed.risks),
            decisions: values(&parsed.decisions),
        };
        let registered = service.register_work_items(&plan.id, input, &origin).await?;
        for warning in &registered.warnings {
            ctx.logger().warn(&format!("plan-register: {warning}"), json!({}));
        }
        if let Some(mut request) = request {
            request.status = RequestStatus::InProgress;
            request.updated_at = ctx.clock().iso_now();
            ctx.stores().requests.put(request).await?;
        }

        let snapshot = service.snapshot(&plan.id).await?;
        let slugs: HashMap<&str, &str> = snapshot
            .items
            .iter()
            .map(|item| (item.id.as_str(), item.slug.as_str()))
            .collect();
        let decisions: Vec<&str> = registered
            .decisions
            .iter()
            .map(|decision| decision.key.as_str())
            .collect();
        let registered_keys: HashSet<&str> = decisions.iter().copied().collect();
        let open_decisions: Vec<Value> = snapshot
            .decisions
            .iter()
            .filter(|decision| {
                registered_keys.contains(decision.key.as_str())
                    && matches!(decision.status, DecisionStatus::Open | DecisionStatus::Deferred)
            })
            .map(|decision| decision_view(decision, &snapshot.dependencies, |id| slugs.get(id).copied()))
            .collect();
        let open = open_decisions.len();
        let risks: Vec<&str> = registered.risks.iter().map(|risk| risk.key.as_str()).collect();
        let ids: Vec<&str> = registered.items.iter().map(|item| item.id.as_str()).collect();
        let slugs: Vec<&str> = registered.items.iter().map(|item| item.slug.as_str()).collect();
        set_vars(
            ctx,
            json!({
                "planId": plan.id,
                "plan": plan.key,
                "workItems": to_value(&registered.items),
                "workItemIds": ids,
                "openDecisions": open_decisions,
                "registration": {
                    "warnings": registered.warnings,
                    "dependencies": registered.dependencies.len(),
                    "risks": risks,
                    "decisions": decisions,
                },
            }),
        )
        .await?;
        Ok(completed(json!({
            "planId": plan.id,
            "plan": plan.key,
            "count": registered.items.len(),
            "slugs": slugs,
            "dependencies": registered.dependencies.len(),
            "risks": registered.risks.len(),
            "decisions": registered.decisions.len(),
            "openDecisions": open,
            "warnings": registered.warnings,
        })))
    }
}
