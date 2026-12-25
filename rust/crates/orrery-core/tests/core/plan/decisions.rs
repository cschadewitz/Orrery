use orrery_core::plan::{
    DecisionMatrixInput, evaluate_decision_matrix, render_decision_matrix, validate_decision_matrix,
};
use orrery_js::json;
use orrery_model::{DecisionCriterion, DecisionMatrixResultConfidence, DecisionOption};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::T;

fn criteria() -> Vec<DecisionCriterion> {
    let criteria = json!([
        { "key": "fit", "name": "Fit", "weight": 3, "direction": "maximize" },
        { "key": "cost", "name": "Cost", "weight": 1, "direction": "minimize" },
    ]);
    json::from_value(criteria).expect("criteria")
}

fn option(key: &str, scores: Value) -> DecisionOption {
    let name = key.to_uppercase();
    let option = json!({ "key": key, "name": name, "scores": scores, "pros": [], "cons": [], "risks": [] });
    json::from_value(option).expect("an option")
}

fn options() -> [DecisionOption; 2] {
    [
        option("a", json!({ "fit": 8, "cost": 8 })),
        option("b", json!({ "fit": 6, "cost": 2 })),
    ]
}

fn input<'a>(criteria: &'a [DecisionCriterion], options: &'a [DecisionOption]) -> DecisionMatrixInput<'a> {
    DecisionMatrixInput {
        criteria,
        options,
        scale: 10,
    }
}

#[test]
fn ranks_with_weights_and_inverts_minimize_criteria() {
    let (criteria, [a, b]) = (criteria(), options());
    let tie = [a.clone(), b];
    let result = evaluate_decision_matrix(input(&criteria, &tie), T).expect("a result");
    // a: 0.75*8 + 0.25*(10-8) = 6.5 ; b: 0.75*6 + 0.25*(10-2) = 6.5 -> tie, authoring order wins
    let ranking = result.ranking.iter().map(|entry| (entry.option.as_str(), entry.score));
    assert_eq!(ranking.collect::<Vec<_>>(), [("a", 6.5), ("b", 6.5)]);
    assert_eq!(result.recommended, "a");
    assert_eq!(result.margin, 0.0);
    assert_eq!(result.confidence, DecisionMatrixResultConfidence::Tie);
    let clear = [a, option("b", json!({ "fit": 2, "cost": 9 }))];
    let clear = evaluate_decision_matrix(input(&criteria, &clear), T).expect("a result");
    assert_eq!(clear.recommended, "a");
    assert_eq!(clear.confidence, DecisionMatrixResultConfidence::Clear);
    assert!(clear.pivotal_criteria.is_empty());
}

#[test]
fn reports_pivotal_criteria() {
    let (criteria, options) = (criteria(), options());
    let close = [option("a", json!({ "fit": 7, "cost": 9 })), options[1].clone()];
    let result = evaluate_decision_matrix(input(&criteria, &close), T).expect("a result");
    // a: 5.25+0.25 = 5.5 ; b: 4.5+2 = 6.5 -> b; dropping cost flips it to a
    assert_eq!(result.recommended, "b");
    assert_eq!(result.pivotal_criteria, ["cost"]);
    let rendered = render_decision_matrix(input(&criteria, &options), &result);
    assert!(rendered.contains("Recommended: **b**"), "{rendered}");
}

#[test]
fn renders_a_result_whose_options_the_matrix_no_longer_has() {
    let (criteria, options) = (criteria(), options());
    let result = evaluate_decision_matrix(input(&criteria, &options), T).expect("a result");
    let renamed = [option("c", json!({ "fit": 1, "cost": 1 }))];
    let renamed = render_decision_matrix(input(&criteria, &renamed), &result);
    assert!(renamed.contains("| **a** |  |  | 6.5 |"), "{renamed}");
    assert!(renamed.contains("| b |  |  | 6.5 |"), "{renamed}");
    let empty = render_decision_matrix(input(&criteria, &[]), &result);
    assert!(empty.contains("Recommended: **a**"), "{empty}");
}

#[test]
fn validates_shape() {
    let criteria = criteria();
    let issues = validate_decision_matrix(input(&criteria, &[option("a", json!({ "fit": 11 }))]));
    let paths: Vec<&str> = issues.iter().map(|issue| issue.path.as_str()).collect();
    assert_eq!(paths, ["options[0].scores.fit", "options[0].scores.cost"]);
    let error = evaluate_decision_matrix(input(&[], &options()), T).expect_err("a refusal");
    assert!(
        error.message().contains("at least one criterion"),
        "{}",
        error.message()
    );
}
