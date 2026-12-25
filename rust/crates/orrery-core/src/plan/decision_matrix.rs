//! Weighted decision matrix.
//!
//! An agent (or a human) fills in criteria with weights and options with a score per criterion;
//! Orrery does the arithmetic so the ranking is reproducible and auditable rather than buried in
//! prose. `minimize` criteria (cost, effort, risk) are inverted on the scale before weighting. The
//! result also says how close the call was and which criteria are pivotal, so a gate can ask a human
//! only when the matrix is not decisive.

use std::collections::HashSet;

use indexmap::IndexMap;
use orrery_base::OrreryError;
use orrery_js::number;
use orrery_model::{
    DecisionCriterion, DecisionCriterionDirection, DecisionMatrixResult, DecisionMatrixResultConfidence,
    DecisionOption, DecisionRankingEntry,
};

#[derive(Clone, Copy, Debug)]
pub struct DecisionMatrixInput<'a> {
    pub criteria: &'a [DecisionCriterion],
    pub options: &'a [DecisionOption],
    pub scale: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatrixIssue {
    pub path: String,
    pub message: String,
}

pub fn validate_decision_matrix(m: DecisionMatrixInput<'_>) -> Vec<MatrixIssue> {
    let mut issues = Vec::new();
    let mut issue = |path: String, message: String| issues.push(MatrixIssue { path, message });
    if m.criteria.is_empty() {
        issue("criteria".to_owned(), "at least one criterion is required".to_owned());
    }
    if m.options.is_empty() {
        issue("options".to_owned(), "at least one option is required".to_owned());
    }
    let mut seen = HashSet::new();
    for (i, c) in m.criteria.iter().enumerate() {
        if !seen.insert(&c.key) {
            issue(
                format!("criteria[{i}].key"),
                format!("duplicate criterion key '{}'", c.key),
            );
        }
        // NaN is not positive either.
        if c.weight.is_nan() || c.weight <= 0.0 {
            issue(format!("criteria[{i}].weight"), "weight must be positive".to_owned());
        }
    }
    let mut seen = HashSet::new();
    for (i, o) in m.options.iter().enumerate() {
        if !seen.insert(&o.key) {
            issue(format!("options[{i}].key"), format!("duplicate option key '{}'", o.key));
        }
        for c in m.criteria {
            let path = format!("options[{i}].scores.{}", c.key);
            match o.scores.get(&c.key) {
                None => issue(
                    path,
                    format!("option '{}' has no score for criterion '{}'", o.key, c.key),
                ),
                Some(score) if !score.is_finite() || *score < 0.0 || *score > m.scale as f64 => issue(
                    path,
                    format!("score {} is outside 0..{}", number::to_string(*score), m.scale),
                ),
                Some(_) => {}
            }
        }
    }
    issues
}

/// `ignored` is a criterion that counts for nothing.
fn rank(m: DecisionMatrixInput<'_>, ignored: Option<&str>) -> Vec<DecisionRankingEntry> {
    let weight = |c: &DecisionCriterion| if ignored == Some(&c.key) { 0.0 } else { c.weight };
    let sum = m.criteria.iter().fold(0.0, |sum, c| sum + weight(c));
    let total = if sum == 0.0 { 1.0 } else { sum };
    let scale = m.scale as f64;
    let mut entries: Vec<DecisionRankingEntry> = m
        .options
        .iter()
        .map(|o| {
            let mut by_criterion = IndexMap::new();
            let mut score = 0.0;
            for c in m.criteria {
                let raw = o.scores.get(&c.key).copied().unwrap_or(0.0).clamp(0.0, scale);
                let effective = match c.direction {
                    DecisionCriterionDirection::Minimize => scale - raw,
                    DecisionCriterionDirection::Maximize => raw,
                };
                let contribution = (weight(c) / total) * effective;
                by_criterion.insert(c.key.clone(), round(contribution));
                score += contribution;
            }
            DecisionRankingEntry {
                option: o.key.clone(),
                score: round(score),
                normalized: round(score / scale),
                by_criterion,
            }
        })
        .collect();
    // Stable: ties keep the authoring order.
    entries.sort_by(|a, b| b.score.total_cmp(&a.score));
    entries
}

fn round(n: f64) -> f64 {
    number::round(n * 1000.0) / 1000.0
}

pub fn evaluate_decision_matrix(m: DecisionMatrixInput<'_>, now: &str) -> Result<DecisionMatrixResult, OrreryError> {
    let issues = validate_decision_matrix(m);
    if !issues.is_empty() {
        let issues: Vec<String> = issues.iter().map(|i| format!("{}: {}", i.path, i.message)).collect();
        return Err(OrreryError::plain(format!(
            "invalid decision matrix: {}",
            issues.join("; ")
        )));
    }
    let ranking = rank(m, None);
    let recommended = ranking[0].option.clone();
    let margin = ranking
        .get(1)
        .map_or(1.0, |second| round(ranking[0].normalized - second.normalized));
    // Sensitivity: which single criterion, if dropped, would change the recommendation?
    let pivotal_criteria = m
        .criteria
        .iter()
        .filter(|c| m.criteria.len() >= 2 && rank(m, Some(&c.key))[0].option != recommended)
        .map(|c| c.key.clone())
        .collect();
    Ok(DecisionMatrixResult {
        ranking,
        recommended,
        margin,
        confidence: if margin >= 0.1 {
            DecisionMatrixResultConfidence::Clear
        } else if margin > 0.0 {
            DecisionMatrixResultConfidence::Close
        } else {
            DecisionMatrixResultConfidence::Tie
        },
        pivotal_criteria,
        evaluated_at: now.to_owned(),
    })
}

/// Markdown rendering of a matrix result, for schedule artifacts and command line output.
///
/// The result may have been computed from an earlier version of the matrix (options renamed or
/// removed since); a ranked option the matrix no longer knows is rendered by its key with blank
/// scores rather than failing.
pub fn render_decision_matrix(m: DecisionMatrixInput<'_>, result: &DecisionMatrixResult) -> String {
    let join = |cells: Vec<String>| cells.join(" | ");
    let header = join(
        m.criteria
            .iter()
            .map(|c| {
                let min = match c.direction {
                    DecisionCriterionDirection::Minimize => ", min",
                    DecisionCriterionDirection::Maximize => "",
                };
                format!("{} (w{}{min})", c.name, number::to_string(c.weight))
            })
            .collect(),
    );
    let mut lines = vec![
        format!("| option | {header} | score |"),
        format!(
            "| --- | {} | --- |",
            join(m.criteria.iter().map(|_| "---".to_owned()).collect())
        ),
    ];
    for r in &result.ranking {
        let option = m.options.iter().find(|o| o.key == r.option);
        let name = option.map_or(&r.option, |o| &o.name);
        let name = if r.option == result.recommended {
            format!("**{name}**")
        } else {
            name.clone()
        };
        let scores = join(
            m.criteria
                .iter()
                .map(|c| {
                    option
                        .and_then(|o| o.scores.get(&c.key))
                        .map_or(String::new(), |score| number::to_string(*score))
                })
                .collect(),
        );
        lines.push(format!("| {name} | {scores} | {} |", number::to_string(r.score)));
    }
    lines.push(String::new());
    let pivotal = if result.pivotal_criteria.is_empty() {
        String::new()
    } else {
        format!("; pivotal criteria: {}", result.pivotal_criteria.join(", "))
    };
    lines.push(format!(
        "Recommended: **{}** ({}, margin {}){pivotal}",
        result.recommended,
        result.confidence,
        number::to_string(result.margin)
    ));
    lines.join("\n")
}
