//! The planning rules of the model: what a dependency reference says, and how a risk matrix fills
//! in. The behaviour over a whole plan is in `orrery_core::plan`.

use orrery_base::OrreryError;
use orrery_js::{number, regexp, string};

use crate::{
    DEFAULT_RISK_SCALE, DEPENDENCY_START_PHASE, DependencyRef, DependencyType, PRIORITY_RANK, RiskMatrixConfig,
    RiskMatrixInput, RiskStatus, RiskThresholds, WorkItemPriority,
};
use orrery_schema::{RefineCtx, path};

/// Parsed, normalised form of a `DependencyRef`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDependencyRef {
    pub target_kind: DependencyTargetKind,
    pub key: String,
    pub stage: Option<String>,
    pub r#type: DependencyType,
    pub required_by: String,
    pub rationale: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DependencyTargetKind {
    WorkItem,
    Decision,
    External,
}

impl DependencyTargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DependencyTargetKind::WorkItem => "work-item",
            DependencyTargetKind::Decision => "decision",
            DependencyTargetKind::External => "external",
        }
    }
}

/// The parts a reference string spells out: `type`, `stage` and `required_by` are absent when the
/// string leaves them out.
struct RefParts {
    target_kind: DependencyTargetKind,
    key: String,
    r#type: Option<DependencyType>,
    stage: Option<String>,
    required_by: Option<String>,
}

fn match_ref(text: &str) -> Result<RefParts, OrreryError> {
    // Keys may not contain the grammar's separators, so a stray prefix (`decision:`) never becomes a key.
    let grammar =
        regexp!(r"^(?:(soft|informs|blocks):)?(?:(decision|external):)?([^@#:]+)(?:@([^@#]+))?(?:#([^@#]+))?$");
    let invalid = || OrreryError::plain(format!("invalid dependency reference '{text}'"));
    let found = grammar.exec(string::trim(text)).ok_or_else(invalid)?;
    let part = |group: usize| found.get(group).map(|part| string::trim(part).to_owned());
    let (key, stage, required_by) = (part(3), part(4), part(5));
    let key = key.filter(|key| !key.is_empty()).ok_or_else(invalid)?;
    if stage.as_deref() == Some("") || required_by.as_deref() == Some("") {
        return Err(invalid());
    }
    Ok(RefParts {
        target_kind: match found.get(2) {
            Some("decision") => DependencyTargetKind::Decision,
            Some("external") => DependencyTargetKind::External,
            _ => DependencyTargetKind::WorkItem,
        },
        key,
        r#type: match found.get(1) {
            Some("soft") => Some(DependencyType::Soft),
            Some("informs") => Some(DependencyType::Informs),
            Some("blocks") => Some(DependencyType::Blocks),
            _ => None,
        },
        stage,
        required_by,
    })
}

/// Normalise a reference. Fails on text the grammar does not accept, and on an object whose `on`
/// string spells out a type, stage or phase that disagrees with the object's own field, so the two
/// forms can never silently mean different things.
pub fn parse_dependency_ref(reference: &DependencyRef) -> Result<ParsedDependencyRef, OrreryError> {
    let (text, object) = match reference {
        DependencyRef::String(text) => (text, None),
        DependencyRef::DependencyRefObject(object) => (&object.on, Some(object)),
    };
    let parts = match_ref(text)?;
    let conflict = |field: &str, inline: &str, explicit: &str| {
        OrreryError::plain(format!(
            "invalid dependency reference '{text}': {field} '{inline}' conflicts with {field} '{explicit}'"
        ))
    };
    let pick = |field: &str, inline: Option<String>, explicit: Option<&String>| match (inline, explicit) {
        (Some(inline), Some(explicit)) if inline != *explicit => Err(conflict(field, &inline, explicit)),
        (inline, explicit) => Ok(explicit.cloned().or(inline)),
    };
    let stage = pick("stage", parts.stage, object.and_then(|o| o.stage.as_ref()))?;
    let r#type = match (parts.r#type, object.and_then(|o| o.r#type)) {
        (Some(inline), Some(explicit)) if inline != explicit => {
            return Err(conflict("type", inline.as_str(), explicit.as_str()));
        }
        (inline, explicit) => explicit.or(inline).unwrap_or(DependencyType::Blocks),
    };
    let required_by = pick(
        "requiredBy",
        parts.required_by,
        object.and_then(|o| o.required_by.as_ref()),
    )?;
    let filled = |text: &String| !text.is_empty();
    Ok(ParsedDependencyRef {
        target_kind: parts.target_kind,
        key: parts.key,
        stage: stage.filter(filled),
        r#type,
        required_by: required_by.unwrap_or_else(|| DEPENDENCY_START_PHASE.to_owned()),
        rationale: object.and_then(|o| o.rationale.clone()).filter(filled),
    })
}

/// Render a parsed reference back to the string grammar, for prompts and command line output.
pub fn format_dependency_ref(reference: &ParsedDependencyRef) -> String {
    let mut out = String::new();
    if reference.r#type != DependencyType::Blocks {
        out += reference.r#type.as_str();
        out.push(':');
    }
    if reference.target_kind != DependencyTargetKind::WorkItem {
        out += reference.target_kind.as_str();
        out.push(':');
    }
    out += &reference.key;
    if let Some(stage) = reference.stage.as_ref().filter(|stage| !stage.is_empty()) {
        out.push('@');
        out += stage;
    }
    if !reference.required_by.is_empty() && reference.required_by != DEPENDENCY_START_PHASE {
        out.push('#');
        out += &reference.required_by;
    }
    out
}

/// Thresholds for a `scale` x `scale` grid. The 5x5 defaults (5 / 10 / 16) are kept as fractions of
/// the maximum score, so a smaller grid still reaches every level: 3x3 gives 2 / 4 / 6, 10x10 gives
/// 20 / 40 / 64.
pub fn default_risk_thresholds(scale: i64) -> RiskThresholds {
    let max = (scale * scale) as f64;
    RiskThresholds {
        medium: (max * 0.2).ceil(),
        high: (max * 0.4).ceil(),
        critical: (max * 0.64).ceil(),
    }
}

/// Fill the thresholds the input leaves out from the scale. `risk_matrix_issues` then checks the result.
pub fn complete_risk_matrix(input: &RiskMatrixInput) -> RiskMatrixConfig {
    let scale = input.scale.unwrap_or(DEFAULT_RISK_SCALE);
    let defaults = default_risk_thresholds(scale);
    let given = input.thresholds.as_ref();
    RiskMatrixConfig {
        scale,
        thresholds: RiskThresholds {
            medium: given.and_then(|t| t.medium).unwrap_or(defaults.medium),
            high: given.and_then(|t| t.high).unwrap_or(defaults.high),
            critical: given.and_then(|t| t.critical).unwrap_or(defaults.critical),
        },
    }
}

/// The check of `RiskMatrixConfigSchema`: the levels are in order, and `critical` can be reached.
pub fn check_risk_matrix(matrix: &RiskMatrixConfig, ctx: &mut RefineCtx) {
    let RiskThresholds { medium, high, critical } = matrix.thresholds;
    if !(medium < high && high < critical) {
        ctx.add_issue(
            path!["thresholds"],
            format!(
                "risk matrix thresholds must be strictly increasing (medium < high < critical); got medium={}, high={}, critical={}",
                number::to_string(medium),
                number::to_string(high),
                number::to_string(critical)
            ),
        );
    }
    let scale = matrix.scale;
    let max = scale * scale;
    if critical > max as f64 {
        ctx.add_issue(
            path!["thresholds", "critical"],
            format!(
                "risk matrix threshold critical={} is unreachable on a {scale}x{scale} grid (maximum score {max})",
                number::to_string(critical)
            ),
        );
    }
}

/// The check of `DependencyRefSchema`: the grammar accepts the reference.
pub fn check_dependency_ref(reference: &DependencyRef, ctx: &mut RefineCtx) {
    if let Err(error) = parse_dependency_ref(reference) {
        ctx.add_message(error.message());
    }
}

/// Statuses that count towards an item's exposure. `realized` is deliberately open: the harm is
/// happening, so exposed items stay held above the appetite until a human closes or accepts the
/// risk. `mitigated`, `accepted` and `closed` no longer count.
pub fn is_open_risk_status(status: RiskStatus) -> bool {
    match status {
        RiskStatus::Open | RiskStatus::Mitigating | RiskStatus::Realized => true,
        RiskStatus::Mitigated | RiskStatus::Accepted | RiskStatus::Closed => false,
    }
}

/// What an estimate weighs in the critical path: a positive number as it is, a shirt size by its
/// name, and 1 for anything else.
pub fn estimate_weight(estimate: Option<&str>) -> f64 {
    let Some(estimate) = estimate.filter(|estimate| !estimate.is_empty()) else {
        return 1.0;
    };
    let n = number::from_string(estimate);
    if n.is_finite() && n > 0.0 {
        return n;
    }
    match string::trim(estimate).to_uppercase().as_str() {
        "XS" => 0.5,
        "S" => 1.0,
        "M" => 2.0,
        "L" => 3.0,
        "XL" => 5.0,
        _ => 1.0,
    }
}

pub fn priority_rank(priority: WorkItemPriority) -> i64 {
    match priority {
        WorkItemPriority::Critical => PRIORITY_RANK.critical,
        WorkItemPriority::High => PRIORITY_RANK.high,
        WorkItemPriority::Normal => PRIORITY_RANK.normal,
        WorkItemPriority::Low => PRIORITY_RANK.low,
    }
}
