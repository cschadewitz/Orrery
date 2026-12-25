//! What the plan steps write, against what the TypeScript makes of it (rust/vectors/plan/steps.rec.mjs).

use std::collections::HashMap;

use orrery_core::plan::{ScheduleInput, compact_schedule, compute_schedule};
use orrery_js::json::{Value, json};
use orrery_model::{Decision, Dependency, Plan, Risk, WorkItem};
use orrery_plan::{PlanSnapshot, decision_view, render_schedule_markdown};
use orrery_vectors::Answer;
use serde::Deserialize;

#[derive(Deserialize)]
struct Input {
    plan: Plan,
    items: Vec<WorkItem>,
    dependencies: Vec<Dependency>,
    risks: Vec<Risk>,
    decisions: Vec<Decision>,
}

#[test]
fn writes_a_schedule_and_shows_a_decision_as_typescript_does() {
    orrery_vectors::load("plan/steps.markdown").check(|case| {
        let input: Input = case.input();
        let snapshot = PlanSnapshot {
            plan: input.plan,
            items: input.items,
            dependencies: input.dependencies,
            risks: input.risks,
            decisions: input.decisions,
        };
        let schedule = compute_schedule(&ScheduleInput {
            plan: &snapshot.plan,
            items: &snapshot.items,
            dependencies: &snapshot.dependencies,
            risks: &snapshot.risks,
            decisions: &snapshot.decisions,
            now: "2026-01-02T00:00:00.000Z",
            policy: None,
            in_scope: None,
            running: &[],
        });
        let compact = compact_schedule(&schedule, &snapshot.items);
        let slugs: HashMap<&str, &str> = snapshot
            .items
            .iter()
            .map(|item| (item.id.as_str(), item.slug.as_str()))
            .collect();
        let decisions = snapshot.decisions.iter();
        let decisions: Vec<Value> = decisions
            .map(|decision| decision_view(decision, &snapshot.dependencies, |id| slugs.get(id).copied()))
            .collect();
        Answer::json(&json!({
            "text": render_schedule_markdown(&schedule, &snapshot, &compact),
            "decisions": decisions,
        }))
    });
}
