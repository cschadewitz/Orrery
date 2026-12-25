//! Planning against what the TypeScript makes of it (rust/vectors/core/plan.rec.mjs).

use indexmap::IndexMap;
use orrery_core::plan::{
    DecisionMatrixInput, PlanGraphInput, PlanSignals, ScheduleInput, SchedulingPolicyOverrides, SignalArtifact,
    compact_schedule, compute_schedule, evaluate_decision_matrix, explain_work_item, extract_plan_signals,
    plan_event_summary, plan_to_mermaid, render_decision_matrix, slugify,
};
use orrery_core::util::frontmatter::extract_structured_data;
use orrery_js::json;
use orrery_model::{Decision, DecisionCriterion, DecisionOption, Dependency, Plan, Risk, WorkItem};
use orrery_schema::Parse as _;
use orrery_vectors::Answer;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{T, decision, dep, item, risk};
use crate::expr_vectors::refusal;

const NOW: &str = "2026-01-02T00:00:00.000Z";

#[derive(Deserialize)]
struct Planning {
    own: Value,
    matrix: Option<Value>,
    title: Option<String>,
    items: Vec<(String, Value)>,
    dependencies: Vec<(String, Value, Value)>,
    risks: Vec<(String, i64, i64, Value)>,
    decisions: Vec<(String, Value)>,
    policy: Option<SchedulingPolicyOverrides>,
    #[serde(default)]
    running: Vec<String>,
    scope: Option<Vec<String>>,
}

fn dependency(index: usize, from: &str, target: Value, mut extra: Value) -> Dependency {
    extra["id"] = json!(format!("dep_{index}"));
    extra["target"] = target;
    dep(from, from, extra)
}

#[test]
fn schedules_explains_and_draws_a_plan_as_typescript_does() {
    orrery_vectors::load("core/plan.schedule").check(|case| {
        let input: Planning = case.input();
        let mut plan = json!({
            "id": "plan_1", "key": "p", "name": "P", "createdAt": T, "updatedAt": T, "policy": input.own,
        });
        if let Some(matrix) = input.matrix {
            plan["riskMatrix"] = matrix;
        }
        let plan = Plan::parse(&plan).unwrap();
        let items: Vec<WorkItem> = input
            .items
            .into_iter()
            .map(|(slug, extra)| item(&slug, extra))
            .collect();
        let dependencies = input.dependencies.into_iter().enumerate();
        let dependencies: Vec<Dependency> = dependencies
            .map(|(index, (from, target, extra))| dependency(index, &from, target, extra))
            .collect();
        let risks: Vec<Risk> = input
            .risks
            .into_iter()
            .map(|(key, likelihood, impact, extra)| risk(&key, likelihood, impact, &[], extra))
            .collect();
        let decisions: Vec<Decision> = input
            .decisions
            .into_iter()
            .map(|(key, mut extra)| {
                extra["title"] = json!(format!("The {key}"));
                decision(&key, extra)
            })
            .collect();
        let scope = input.scope;
        let in_scope = |item: &WorkItem| scope.as_ref().is_none_or(|scope| scope.contains(&item.slug));
        let schedule = compute_schedule(&ScheduleInput {
            plan: &plan,
            items: &items,
            dependencies: &dependencies,
            risks: &risks,
            decisions: &decisions,
            now: NOW,
            policy: input.policy.as_ref(),
            in_scope: scope.as_ref().map(|_| &in_scope as &dyn Fn(&WorkItem) -> bool),
            running: &input.running,
        });
        let explained = items.iter().map(|item| explain_work_item(&schedule, &items, &item.id));
        let mermaid = plan_to_mermaid(PlanGraphInput {
            items: &items,
            dependencies: &dependencies,
            decisions: &decisions,
            title: input.title.as_deref(),
        });
        Answer::json(&json!({
            "schedule": json::to_value(&schedule),
            "compact": json::to_value(&compact_schedule(&schedule, &items)),
            "explained": explained.collect::<Vec<_>>(),
            "mermaid": mermaid,
        }))
    });
}

#[derive(Deserialize)]
struct Matrix {
    criteria: Vec<DecisionCriterion>,
    options: Vec<DecisionOption>,
    scale: i64,
}

impl Matrix {
    fn input(&self) -> DecisionMatrixInput<'_> {
        DecisionMatrixInput {
            criteria: &self.criteria,
            options: &self.options,
            scale: self.scale,
        }
    }
}

#[test]
fn weighs_a_decision_as_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        #[serde(flatten)]
        matrix: Matrix,
        shown: Option<Matrix>,
    }
    orrery_vectors::load("core/plan.decision").check(|case| {
        let Input { matrix, shown } = case.input();
        match evaluate_decision_matrix(matrix.input(), T) {
            Ok(result) => Answer::json(&json!({
                "result": json::to_value(&result),
                "text": render_decision_matrix(shown.as_ref().unwrap_or(&matrix).input(), &result),
            })),
            Err(error) => refusal(&error),
        }
    });
}

#[test]
fn reads_planning_signals_as_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        kind: String,
        data: IndexMap<String, Value>,
    }
    orrery_vectors::load("core/plan.signals").check(|case| {
        let Input { kind, data } = case.input();
        let artifact = SignalArtifact {
            kind: &kind,
            name: &kind,
            data: &data,
        };
        read_signals(&extract_plan_signals(artifact, &[]))
    });
}

fn read_signals(signals: &PlanSignals) -> Answer {
    Answer::json(&json!({
        "risks": json::to_value(&signals.risks),
        "decisions": json::to_value(&signals.decisions),
        "dependencies": json::to_value(&signals.dependencies),
        "issues": signals.issues,
    }))
}

#[test]
fn reads_planning_signals_from_values_json_has_no_form_for() {
    #[derive(Deserialize)]
    struct Input {
        kind: String,
        front: String,
    }
    orrery_vectors::load("core/plan.front").check(|case| {
        let Input { kind, front } = case.input();
        let data = extract_structured_data(&format!("---\n{front}\n---\n"), None).unwrap();
        let artifact = SignalArtifact {
            kind: &kind,
            name: &kind,
            data: &data.into_iter().collect(),
        };
        read_signals(&extract_plan_signals(artifact, &[]))
    });
}

#[test]
fn slugifies_as_typescript_does() {
    orrery_vectors::load("core/plan.slug").check(|case| Answer::json(&slugify(&case.input::<String>())));
}

#[test]
fn puts_the_plan_journal_in_words_as_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        r#type: String,
        payload: Value,
    }
    orrery_vectors::load("core/plan.journal").check(|case| {
        let Input { r#type, payload } = case.input();
        Answer::json(&plan_event_summary(&r#type, &payload, |id| format!("<{id}>")))
    });
}
