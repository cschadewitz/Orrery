//! `custom:plan-schedule`

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, JsonObject, Result};
use orrery_core::plan::{
    CompactSchedule, DecisionMatrixInput, PlanGraphInput, Schedule, decision_blocks, is_open_risk, plan_to_mermaid,
    render_decision_matrix, risk_level, risk_score,
};
use orrery_core::util::frontmatter::serialize_front_matter;
use orrery_js::json::{Value, json, to_value};
use orrery_js::{number, regexp};
use orrery_model::{ArtifactSpec, NodeDef};
use orrery_run::model::NodeValidation;
use orrery_run::step::{NodeExecutor, RecordArtifact, StepContext, StepOutcome};

use super::{completed, origin_of, plan_of, plan_service, policy_of, set_vars};
use crate::generated::PlanScheduleNode;
use crate::node_validation::{invalid_node, parse_node, validate_node};
use crate::service::{PlanSnapshot, ScheduleOptions};

pub struct PlanScheduleExecutor;

#[async_trait(?Send)]
impl NodeExecutor for PlanScheduleExecutor {
    fn node_type(&self) -> &str {
        PlanScheduleNode::TYPE
    }

    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        Some(validate_node::<PlanScheduleNode>(node))
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let ctx = &*ctx;
        let node: PlanScheduleNode = match parse_node(ctx.node()) {
            Ok(node) => node,
            Err(issues) => return Ok(invalid_node(ctx, &issues)),
        };
        let service = plan_service(ctx)?;
        let plan = match plan_of(ctx, &service, node.plan.as_deref()).await {
            Ok(plan) => plan,
            Err(error) => {
                return Ok(StepOutcome::failed(ErrorCode::PlanNotFound, error.message()).with_details(json!({})));
            }
        };
        let policy = node.policy.as_ref().map(|policy| policy_of(Some(policy)));
        let origin = origin_of(ctx);
        let options = ScheduleOptions {
            policy: policy.as_ref(),
            ..ScheduleOptions::default()
        };
        let recorded = ScheduleOptions {
            record: node.record,
            run_id: Some(&ctx.run().id),
            origin: Some(&origin),
            ..options
        };
        let schedule = service.schedule(&plan.id, recorded).await?;
        let snapshot = service.snapshot(&plan.id).await?;
        let compact = service.compact_schedule(&plan.id, options).await?;
        set_vars(ctx, json!({ "schedule": to_value(&compact) })).await?;

        let mut artifact_ids = Vec::new();
        if !node.artifact_path.is_empty() {
            let relative = ctx.render(&node.artifact_path, None).await?;
            let content = render_schedule_markdown(&schedule, &snapshot, &compact);
            let mut spec = ArtifactSpec::new("schedule".to_owned(), relative.clone());
            spec.name = Some("schedule".to_owned());
            let path = format!("{}/{relative}", ctx.workspace().cwd);
            let path = regexp!(r"\/+", "g").replace(&path, "/");
            let extra = RecordArtifact {
                path: Some(path.clone()),
                ..RecordArtifact::default()
            };
            let artifact = ctx.record_artifact(&spec, &content, extra).await?;
            artifact_ids.push(artifact.id);
            // Materialise for humans too (best effort; the artifact store keeps the canonical copy).
            let path = artifact.path.unwrap_or(path);
            if let Err(error) = write_copy(ctx, &path, &content).await {
                ctx.logger().warn(
                    "could not write schedule.md to the workspace",
                    json!({ "error": error.message() }),
                );
            }
        }
        let ready: Vec<&str> = schedule.ready.iter().map(|item| item.slug.as_str()).collect();
        let mut outcome = completed(json!({
            "ready": ready,
            "waiting": schedule.waiting.len(),
            "held": schedule.held.len(),
            "unschedulable": schedule.unschedulable.len(),
            "highestRisk": to_value(&schedule.risk.highest_level),
            "openDecisions": schedule.open_decisions.len(),
            "criticalPath": compact.critical_path,
        }));
        if let StepOutcome::Completed { result } = &mut outcome {
            result.artifact_ids = artifact_ids;
        }
        Ok(outcome)
    }
}

async fn write_copy(ctx: &dyn StepContext, path: &str, content: &str) -> Result<()> {
    let files = ctx.agents().host(&ctx.workspace().host_id)?.fs();
    files
        .mkdirp(path.rsplit_once('/').map_or("", |(folder, _)| folder))
        .await?;
    files.write_file(path, content).await
}

pub fn render_schedule_markdown(schedule: &Schedule, snapshot: &PlanSnapshot, compact: &CompactSchedule) -> String {
    let slug = |id: &str| -> String {
        let item = snapshot.items.iter().find(|item| item.id == id);
        item.map_or(id, |item| &item.slug).to_owned()
    };
    let quoted = |ids: &[String], between: &str| -> String {
        let slugs: Vec<String> = ids.iter().map(|id| format!("`{}`", slug(id))).collect();
        slugs.join(between)
    };
    let mut lines: Vec<String> = Vec::new();
    let mut say = |line: String| lines.push(line);
    say(format!("# Schedule for plan `{}`", snapshot.plan.key));
    say(String::new());
    say(format!(
        "Computed {} with strategy **{}** (risk appetite: {}).",
        schedule.computed_at, schedule.strategy, schedule.policy.risk_appetite
    ));
    say(String::new());
    say("## Ready (dispatch order)".to_owned());
    say(String::new());
    if schedule.ready.is_empty() {
        say("_nothing is ready_".to_owned());
    }
    for (index, item) in schedule.ready.iter().enumerate() {
        let reasons = match item.priority.reasons.is_empty() {
            true => String::new(),
            false => format!(" - {}", item.priority.reasons.join("; ")),
        };
        let score = number::to_string(item.priority.score);
        say(format!("{}. `{}` (score {score}){reasons}", index + 1, item.slug));
    }
    if !schedule.waiting.is_empty() {
        heading(&mut say, "Waiting");
        for item in &schedule.waiting {
            let on: Vec<&str> = item.waiting_on.iter().map(|on| on.detail.as_str()).collect();
            say(format!("- `{}`: {}", item.slug, on.join("; ")));
        }
    }
    if !schedule.held.is_empty() {
        heading(&mut say, "Held for risk");
        for item in &schedule.held {
            say(format!("- `{}`: {}", item.slug, item.reason));
        }
    }
    if !schedule.unschedulable.is_empty() {
        heading(&mut say, "Cannot run");
        for item in &schedule.unschedulable {
            say(format!("- `{}`: {}", item.slug, item.reason));
        }
    }
    heading(&mut say, "Waves");
    for (index, wave) in schedule.waves.iter().enumerate() {
        say(format!("{}. {}", index + 1, quoted(wave, ", ")));
    }
    if !schedule.critical_path.work_item_ids.is_empty() {
        say(String::new());
        say(format!(
            "Critical path ({}): {}",
            number::to_string(schedule.critical_path.length),
            quoted(&schedule.critical_path.work_item_ids, " -> ")
        ));
    }
    heading(&mut say, "Risks");
    if schedule.risk.open == 0 {
        say("_no open risks_".to_owned());
    } else {
        say("| risk | level | L x I | status | affects | mitigation |".to_owned());
        say("| --- | --- | --- | --- | --- | --- |".to_owned());
        for risk in snapshot.risks.iter().filter(|risk| is_open_risk(risk)) {
            let affects: Vec<String> = risk.affects.iter().map(|id| slug(id)).collect();
            say(format!(
                "| {} | {} | {} x {} | {} | {} | {} |",
                risk.key,
                risk_level(risk_score(risk), &snapshot.plan.risk_matrix),
                risk.likelihood,
                risk.impact,
                risk.status,
                affects.join(", "),
                risk.mitigation.as_deref().unwrap_or("")
            ));
        }
    }
    if !snapshot.decisions.is_empty() {
        heading(&mut say, "Decisions");
        for decision in &snapshot.decisions {
            let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
            let chosen = filled(&decision.chosen).map_or(String::new(), |chosen| format!(" = {chosen}"));
            say(format!(
                "### {}: {} ({}{chosen})",
                decision.key, decision.title, decision.status
            ));
            say(String::new());
            if !decision.question.is_empty() {
                say(decision.question.clone());
                say(String::new());
            }
            if let Some(result) = &decision.result
                && !decision.criteria.is_empty()
                && !decision.options.is_empty()
            {
                let matrix = DecisionMatrixInput {
                    criteria: &decision.criteria,
                    options: &decision.options,
                    scale: decision.scale,
                };
                say(render_decision_matrix(matrix, result));
                say(String::new());
            }
            if let Some(rationale) = filled(&decision.rationale) {
                say(format!("Rationale: {rationale}"));
                say(String::new());
            }
            let blocks = decision_blocks(&decision.id, &snapshot.dependencies);
            if !blocks.is_empty() {
                let blocks: Vec<String> = blocks.iter().map(|id| slug(id)).collect();
                say(format!("Blocks: {}", blocks.join(", ")));
                say(String::new());
            }
        }
    }
    heading(&mut say, "Dependency graph");
    say("```mermaid".to_owned());
    say(plan_to_mermaid(PlanGraphInput {
        items: &snapshot.items,
        dependencies: &snapshot.dependencies,
        decisions: &snapshot.decisions,
        title: None,
    }));
    say("```".to_owned());
    say(String::new());
    let mut data = JsonObject::new();
    data.insert("status".to_owned(), "done".into());
    if let Value::Object(compact) = to_value(compact) {
        data.extend(compact);
    }
    serialize_front_matter(&data, &lines.join("\n"))
}

fn heading(say: &mut impl FnMut(String), title: &str) {
    say(String::new());
    say(format!("## {title}"));
    say(String::new());
}
