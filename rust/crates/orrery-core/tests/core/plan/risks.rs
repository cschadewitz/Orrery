use orrery_core::plan::{
    ExposureLevel, default_risk_rating, describe_risk_matrix, item_risk_exposure, risk_level, risk_rating_issue,
    summarize_risks,
};
use orrery_js::json;
use orrery_model::planning::default_risk_thresholds;
use orrery_model::{RISK_MATRIX_CONFIG_SCHEMA, RiskLevel, RiskMatrixConfig};
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::risk;

fn matrix(input: Value) -> RiskMatrixConfig {
    RiskMatrixConfig::parse(&input).expect("a risk matrix")
}

fn refusals(input: Value) -> Vec<String> {
    let error = RISK_MATRIX_CONFIG_SCHEMA.safe_parse(&input).expect_err("a refusal");
    error.issues.into_iter().map(|issue| issue.message).collect()
}

#[test]
fn maps_scores_to_levels_with_the_default_thresholds() {
    let default = matrix(json!({}));
    assert_eq!(risk_level(1, &default), RiskLevel::Low);
    assert_eq!(risk_level(5, &default), RiskLevel::Medium);
    assert_eq!(risk_level(12, &default), RiskLevel::High);
    assert_eq!(risk_level(20, &default), RiskLevel::Critical);
    assert_eq!(
        json::to_value(&default),
        json!({ "scale": 5, "thresholds": { "medium": 5, "high": 10, "critical": 16 } })
    );
}

#[test]
fn derives_thresholds_from_the_scale_so_every_level_stays_reachable_on_any_grid() {
    assert_eq!(
        json::to_value(&matrix(json!({ "scale": 3 }))),
        json!({ "scale": 3, "thresholds": { "medium": 2, "high": 4, "critical": 6 } })
    );
    assert_eq!(risk_level(9, &matrix(json!({ "scale": 3 }))), RiskLevel::Critical);
    for scale in 2..=10 {
        let thresholds = default_risk_thresholds(scale);
        assert!(thresholds.medium < thresholds.high, "scale {scale}");
        assert!(thresholds.high < thresholds.critical, "scale {scale}");
        assert!(thresholds.critical <= (scale * scale) as f64, "scale {scale}");
        let matrix = matrix(json!({ "scale": scale }));
        assert_eq!(risk_level(scale * scale, &matrix), RiskLevel::Critical);
        assert_eq!(default_risk_rating(&matrix), (scale + 1) / 2);
    }
    // Thresholds given explicitly win; the rest still follow the scale.
    assert_eq!(
        json::to_value(&matrix(json!({ "scale": 4, "thresholds": { "critical": 12 } }))),
        json!({ "scale": 4, "thresholds": { "medium": 4, "high": 7, "critical": 12 } })
    );
    assert_eq!(
        describe_risk_matrix(&matrix(json!({ "scale": 4 }))),
        "4x4 (medium >= 4, high >= 7, critical >= 11)"
    );
}

#[test]
fn rejects_thresholds_that_are_out_of_order_or_unreachable_on_the_grid() {
    let unordered = refusals(json!({ "thresholds": { "medium": 10, "high": 5 } }));
    assert_eq!(unordered.len(), 1);
    assert!(unordered[0].contains("strictly increasing"));
    assert!(unordered[0].contains("medium=10, high=5, critical=16"));
    let unreachable = refusals(json!({ "scale": 3, "thresholds": { "medium": 5, "high": 10, "critical": 16 } }));
    assert_eq!(unreachable.len(), 1);
    assert!(unreachable[0].contains("critical=16 is unreachable on a 3x3 grid (maximum score 9)"));
    assert!(!refusals(json!({ "scale": 11 })).is_empty());
}

#[test]
fn tells_a_rating_that_does_not_fit_the_matrix() {
    let matrix = matrix(json!({ "scale": 3 }));
    assert_eq!(risk_rating_issue(3, 1, &matrix), None);
    assert_eq!(
        risk_rating_issue(4, 0, &matrix).as_deref(),
        Some("likelihood=4, impact=0 outside the plan's risk matrix (1..3)")
    );
}

#[test]
fn computes_exposure_from_open_risks_only_and_summarises() {
    let default = matrix(json!({}));
    let risks = [
        risk("a", 5, 5, &["x"], json!({})),
        risk("b", 2, 2, &["x", "y"], json!({})),
        risk("c", 4, 4, &["y"], json!({ "status": "accepted" })),
    ];
    let x = item_risk_exposure("wi_x", &risks, &default);
    assert_eq!((x.score, x.level), (29, ExposureLevel::Critical));
    let y = item_risk_exposure("wi_y", &risks, &default);
    assert_eq!((y.score, y.level), (4, ExposureLevel::Low));
    let summary = summarize_risks(&risks, &default, 5);
    assert_eq!((summary.total, summary.open), (3, 2));
    assert_eq!(summary.highest_level, ExposureLevel::Critical);
    assert_eq!(
        json::to_value(&summary.by_level),
        json!({ "low": 1, "medium": 0, "high": 0, "critical": 1 })
    );
    assert_eq!(summary.top[0].key, "a");
}
