//! `custom:decision-matrix`, and the `matrix` source of a decision node.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_core::plan::{DecisionMatrixInput, evaluate_decision_matrix};
use orrery_js::json::{Value, json, to_value};
use orrery_model::{
    DecisionDecidedBy, DecisionInput, DecisionMatrixResult, DecisionResolved, NodeDef, PlanOrigin, PlanOriginKind,
};
use orrery_run::model::NodeValidation;
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_schema::Parse as _;

use super::{artifact_named_or_of_kind, issue_lines, plan_service};
use crate::generated::DecisionMatrixNode;
use crate::node_validation::{invalid_node, parse_node, validate_node};
use crate::service::DecisionChoice;

#[derive(Clone, Debug, PartialEq)]
pub struct MatrixChoice {
    pub key: String,
    pub choice: String,
    /// `None` only for a decision that an older store kept without it.
    pub decided_by: Option<DecisionDecidedBy>,
    pub result: Option<DecisionMatrixResult>,
    pub recorded: bool,
}

impl MatrixChoice {
    /// What `decision.resolved` says made the choice: `matrix:<key>:<decided by>`.
    pub fn source(&self) -> String {
        let decided_by = self.decided_by.map_or("undefined", DecisionDecidedBy::as_str);
        format!("matrix:{}:{decided_by}", self.key)
    }
}

/// Shared by the custom node and the `matrix` decision source.
pub async fn resolve_matrix_choice(
    ctx: &dyn StepContext,
    artifact_name: &str,
    decision_key: Option<&str>,
) -> Result<MatrixChoice> {
    let kind = match artifact_name {
        "decisionMatrix" => "decision-matrix",
        name => name,
    };
    let source = artifact_named_or_of_kind(ctx, artifact_name, kind).await?.artifact;
    let mut data = to_value(&source.data);
    if let Some(key) = decision_key.filter(|key| !key.is_empty()) {
        data["key"] = key.into();
    }
    let input = DecisionInput::parse(&data).map_err(|error| {
        OrreryError::plain(format!(
            "decision-matrix artifact '{}' is not valid: {}",
            source.name,
            issue_lines(&error)
        ))
    })?;
    let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let service = plan_service(ctx)?;
    let run = ctx.run().state.borrow().run.clone();
    if let Some(plan) = service.plan_for_run(&run).await? {
        let mut origin = PlanOrigin::new(PlanOriginKind::Agent);
        origin.run_id = Some(ctx.run().id.clone());
        origin.artifact_id = Some(source.id.clone());
        // `upsert_decision` decides when the artifact carries a valid `chosen`; otherwise evaluate the matrix.
        // When the artifact was recorded by a step of this run, intake (`PlanService::on_artifact_recorded`)
        // has usually done both already; `evaluate_decision` is then a no-op that hands back the recorded
        // choice rather than journalling a second `decision.resolved` (#79).
        let definition = DecisionInput {
            chosen: None,
            rationale: None,
            ..input.clone()
        };
        let decision = service
            .upsert_decision(&plan.id, &to_value(&definition), &origin)
            .await?;
        let choice = DecisionChoice {
            chosen: filled(&input.chosen),
            decided_by: Some(DecisionDecidedBy::Agent),
            rationale: filled(&input.rationale),
        };
        let evaluated = service
            .evaluate_decision(&plan.id, &decision.id, choice, &origin)
            .await?;
        return Ok(MatrixChoice {
            key: decision.key,
            choice: evaluated.choice,
            decided_by: evaluated.decision.decided_by,
            result: evaluated.result,
            recorded: true,
        });
    }
    let result = if input.criteria.is_empty() || input.options.is_empty() {
        None
    } else {
        let matrix = DecisionMatrixInput {
            criteria: &input.criteria,
            options: &input.options,
            scale: input.scale,
        };
        Some(evaluate_decision_matrix(matrix, &ctx.clock().iso_now())?)
    };
    let explicit = filled(&input.chosen)
        .filter(|chosen| input.options.is_empty() || input.options.iter().any(|option| option.key == *chosen));
    let decided_by = match explicit {
        Some(_) => DecisionDecidedBy::Agent,
        None => DecisionDecidedBy::Matrix,
    };
    let recommended = result.as_ref().map(|result| result.recommended.clone());
    let choice = explicit.or(recommended).filter(|choice| !choice.is_empty());
    Ok(MatrixChoice {
        key: input.key,
        choice: choice.ok_or_else(|| {
            OrreryError::plain(format!(
                "decision-matrix artifact '{}' has no options to choose from",
                source.name
            ))
        })?,
        decided_by: Some(decided_by),
        result,
        recorded: false,
    })
}

pub struct DecisionMatrixExecutor;

impl DecisionMatrixExecutor {
    async fn choose(ctx: &dyn StepContext, node: &DecisionMatrixNode) -> Result<MatrixChoice> {
        let key = match node.decision.as_deref().filter(|key| !key.is_empty()) {
            Some(template) => Some(ctx.render(template, None).await?),
            None => None,
        };
        resolve_matrix_choice(ctx, &node.artifact, key.as_deref()).await
    }
}

#[async_trait(?Send)]
impl NodeExecutor for DecisionMatrixExecutor {
    fn node_type(&self) -> &str {
        DecisionMatrixNode::TYPE
    }

    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        Some(validate_node::<DecisionMatrixNode>(node))
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let ctx = &*ctx;
        let node: DecisionMatrixNode = match parse_node(ctx.node()) {
            Ok(node) => node,
            Err(issues) => return Ok(invalid_node(ctx, &issues)),
        };
        let made = match Self::choose(ctx, &node).await {
            Ok(made) => made,
            Err(error) => {
                return Ok(StepOutcome::failed(ErrorCode::ArtifactInvalid, error.message()).with_details(json!({})));
            }
        };
        let mut resolved = DecisionResolved::new(ctx.step_id().to_owned(), made.choice.clone(), made.source());
        resolved.raw = made.result.as_ref().map(to_value);
        ctx.emit(resolved.into()).await?;
        let mut data = json!({ "decision": made.key, "chosen": made.choice });
        if let Some(decided_by) = &made.decided_by {
            data["decidedBy"] = to_value(decided_by);
        }
        data["recorded"] = made.recorded.into();
        if let Some(result) = &made.result {
            let ranking = result.ranking.iter();
            let ranking: Vec<Value> = ranking
                .map(|entry| json!({ "option": entry.option, "score": to_value(&entry.score) }))
                .collect();
            data["recommended"] = result.recommended.as_str().into();
            data["margin"] = to_value(&result.margin);
            data["confidence"] = to_value(&result.confidence);
            data["ranking"] = ranking.into();
            data["pivotalCriteria"] = to_value(&result.pivotal_criteria);
        }
        let mut outcome = super::completed(data);
        if let StepOutcome::Completed { result } = &mut outcome {
            result.choice = Some(made.choice);
        }
        Ok(outcome)
    }
}
