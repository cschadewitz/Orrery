//! Risk matrix arithmetic. A risk's score is likelihood x impact; the plan's `RiskMatrixConfig`
//! maps scores to levels. Exposure of a work item is derived from the *open* risks that affect it,
//! and is what the scheduler compares against the policy's risk appetite.

use orrery_js::{number, string};
use orrery_model::planning::is_open_risk_status;
use orrery_model::{Risk, RiskLevel, RiskMatrixConfig, RiskStatus};
use serde::{Deserialize, Serialize};

pub fn risk_score(risk: &Risk) -> i64 {
    risk.likelihood * risk.impact
}

/// The rating a risk gets when the author gives none: the midpoint of the grid (3 on 1..5).
pub fn default_risk_rating(matrix: &RiskMatrixConfig) -> i64 {
    matrix.scale / 2 + matrix.scale % 2
}

/// Why a likelihood / impact pair does not fit the matrix, or `None` when it does.
pub fn risk_rating_issue(likelihood: i64, impact: i64, matrix: &RiskMatrixConfig) -> Option<String> {
    let off: Vec<String> = [("likelihood", likelihood), ("impact", impact)]
        .into_iter()
        .filter(|(_, rating)| *rating < 1 || *rating > matrix.scale)
        .map(|(name, rating)| format!("{name}={rating}"))
        .collect();
    if off.is_empty() {
        return None;
    }
    Some(format!(
        "{} outside the plan's risk matrix (1..{})",
        off.join(", "),
        matrix.scale
    ))
}

/// One line describing the matrix, for command line output and explanations.
pub fn describe_risk_matrix(matrix: &RiskMatrixConfig) -> String {
    let t = &matrix.thresholds;
    format!(
        "{scale}x{scale} (medium >= {}, high >= {}, critical >= {})",
        number::to_string(t.medium),
        number::to_string(t.high),
        number::to_string(t.critical),
        scale = matrix.scale
    )
}

pub fn risk_level(score: i64, matrix: &RiskMatrixConfig) -> RiskLevel {
    let t = &matrix.thresholds;
    let score = score as f64;
    if score >= t.critical {
        RiskLevel::Critical
    } else if score >= t.high {
        RiskLevel::High
    } else if score >= t.medium {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    }
}

/// The highest level of some risks, `none` when there are none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExposureLevel {
    None,
    Low,
    Medium,
    High,
    Critical,
}

impl ExposureLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            ExposureLevel::None => "none",
            ExposureLevel::Low => "low",
            ExposureLevel::Medium => "medium",
            ExposureLevel::High => "high",
            ExposureLevel::Critical => "critical",
        }
    }

    pub fn at_least(self, min: RiskLevel) -> bool {
        self >= min.into()
    }
}

impl From<RiskLevel> for ExposureLevel {
    fn from(level: RiskLevel) -> Self {
        match level {
            RiskLevel::Low => ExposureLevel::Low,
            RiskLevel::Medium => ExposureLevel::Medium,
            RiskLevel::High => ExposureLevel::High,
            RiskLevel::Critical => ExposureLevel::Critical,
        }
    }
}

/// 0 for `low` to 3 for `critical`.
pub fn level_rank(level: RiskLevel) -> usize {
    match level {
        RiskLevel::Low => 0,
        RiskLevel::Medium => 1,
        RiskLevel::High => 2,
        RiskLevel::Critical => 3,
    }
}

pub fn max_level(levels: impl IntoIterator<Item = RiskLevel>) -> ExposureLevel {
    levels
        .into_iter()
        .map(ExposureLevel::from)
        .max()
        .unwrap_or(ExposureLevel::None)
}

pub fn is_open_risk(risk: &Risk) -> bool {
    is_open_risk_status(risk.status)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScoredRisk {
    pub id: String,
    pub key: String,
    pub title: String,
    pub status: RiskStatus,
    pub score: i64,
    pub level: RiskLevel,
}

pub fn score_risk(risk: &Risk, matrix: &RiskMatrixConfig) -> ScoredRisk {
    let score = risk_score(risk);
    ScoredRisk {
        id: risk.id.clone(),
        key: risk.key.clone(),
        title: risk.title.clone(),
        status: risk.status,
        score,
        level: risk_level(score, matrix),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RiskExposure {
    /// Sum of the open risk scores affecting the item.
    pub score: i64,
    /// Highest open risk level affecting the item.
    pub level: ExposureLevel,
    pub risks: Vec<ScoredRisk>,
}

/// Open risks that list the work item in `affects`.
pub fn item_risk_exposure(work_item_id: &str, risks: &[Risk], matrix: &RiskMatrixConfig) -> RiskExposure {
    let own: Vec<ScoredRisk> = risks
        .iter()
        .filter(|risk| is_open_risk(risk) && risk.affects.iter().any(|id| id == work_item_id))
        .map(|risk| score_risk(risk, matrix))
        .collect();
    RiskExposure {
        score: own.iter().map(|risk| risk.score).sum(),
        level: max_level(own.iter().map(|risk| risk.level)),
        risks: own,
    }
}

/// Open risks that list the work item in `mitigated_by`: delivering the item reduces them.
pub fn risks_mitigated_by(work_item_id: &str, risks: &[Risk], matrix: &RiskMatrixConfig) -> Vec<ScoredRisk> {
    risks
        .iter()
        .filter(|risk| is_open_risk(risk) && risk.mitigated_by.iter().any(|id| id == work_item_id))
        .map(|risk| score_risk(risk, matrix))
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RisksByLevel {
    pub low: i64,
    pub medium: i64,
    pub high: i64,
    pub critical: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskSummary {
    pub total: i64,
    pub open: i64,
    pub by_level: RisksByLevel,
    /// Highest level among open risks.
    pub highest_level: ExposureLevel,
    /// Open risks, highest score first, the first few of them.
    pub top: Vec<ScoredRisk>,
    pub realized: Vec<String>,
}

/// `top` is how many of the open risks to list; the TypeScript lists 5 when nobody says.
pub fn summarize_risks(risks: &[Risk], matrix: &RiskMatrixConfig, top: usize) -> RiskSummary {
    let mut open: Vec<ScoredRisk> = risks
        .iter()
        .filter(|risk| is_open_risk(risk))
        .map(|risk| score_risk(risk, matrix))
        .collect();
    open.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| string::locale_compare(&a.key, &b.key))
    });
    let mut by_level = RisksByLevel::default();
    for risk in &open {
        match risk.level {
            RiskLevel::Low => by_level.low += 1,
            RiskLevel::Medium => by_level.medium += 1,
            RiskLevel::High => by_level.high += 1,
            RiskLevel::Critical => by_level.critical += 1,
        }
    }
    let highest_level = max_level(open.iter().map(|risk| risk.level));
    let count = open.len() as i64;
    open.truncate(top);
    RiskSummary {
        total: risks.len() as i64,
        open: count,
        by_level,
        highest_level,
        top: open,
        realized: risks
            .iter()
            .filter(|risk| risk.status == RiskStatus::Realized)
            .map(|risk| risk.key.clone())
            .collect(),
    }
}
