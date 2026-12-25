//! Planning signals lifted from artifact front matter.
//!
//! Agents never call a planning API; they write artifacts (ADR 0002). A spec that says `risks: [...]` or
//! `dependencies: [billing-api@spec]`, a risk register, or a decision matrix all carry structured front
//! matter, and this module normalises it so the PlanService can update the plan as the artifacts are
//! recorded. Unknown or malformed entries are reported, never thrown.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_js::json::{Exotic, Map, Value};
use orrery_js::regexp;
use orrery_model::{DEPENDENCY_REF_SCHEMA, DecisionInput, DependencyRef, RiskInput, RiskRegister, SLUG_MAX_LENGTH};
use orrery_schema::{Parse, ZodError};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanSignals {
    pub risks: Vec<RiskInput>,
    pub decisions: Vec<DecisionInput>,
    pub dependencies: Vec<DependencyRef>,
    pub issues: Vec<String>,
}

/// The parts of an artifact that signals are read from.
#[derive(Clone, Copy, Debug)]
pub struct SignalArtifact<'a> {
    pub kind: &'a str,
    pub name: &'a str,
    pub data: &'a IndexMap<String, Value>,
}

pub type SignalExtractor = Rc<dyn Fn(SignalArtifact<'_>) -> Option<PlanSignals>>;

/// Kebab-case key from free text, at most [`SLUG_MAX_LENGTH`] characters and never starting or ending in
/// `-`.
pub fn slugify(text: &str) -> String {
    let dashed = regexp!("[^a-z0-9]+", "g").replace(&text.to_lowercase(), "-");
    // Every run of other characters is one dash now, so there is one at most at each end.
    let trimmed = dashed.strip_prefix('-').unwrap_or(&dashed);
    let trimmed = trimmed.strip_suffix('-').unwrap_or(trimmed);
    let cut = &trimmed[..trimmed.len().min(SLUG_MAX_LENGTH as usize)];
    match cut.strip_suffix('-').unwrap_or(cut) {
        "" => "item".to_owned(),
        key => key.to_owned(),
    }
}

fn problems(error: &ZodError) -> String {
    let issues = error.issues.iter();
    let issues = issues.map(|issue| format!("{}: {}", issue.dotted(), issue.message));
    issues.collect::<Vec<_>>().join("; ")
}

/// `{ ...value }` of what `typeof` calls an object.
fn spread(value: &Value) -> Option<Map<String, Value>> {
    match Exotic::of(value) {
        None => {}
        // A date, a set or a map has no fields of its own, and those of a buffer are its indexes.
        Some(Exotic::Instance(_)) => return Some(Map::new()),
        Some(_) => return None,
    }
    match value {
        Value::Object(fields) => Some(fields.clone()),
        Value::Array(items) => {
            let items = items.iter().enumerate();
            Some(items.map(|(index, item)| (index.to_string(), item.clone())).collect())
        }
        _ => None,
    }
}

/// A key made from the title where the entry has none.
fn key_from_title(candidate: &mut Map<String, Value>) {
    if !candidate.contains_key("key")
        && let Some(title) = candidate.get("title").and_then(Value::as_str)
    {
        let key = slugify(title);
        candidate.insert("key".to_owned(), key.into());
    }
}

fn read<T: Parse>(candidate: Map<String, Value>, list: &str, index: usize, issues: &mut Vec<String>) -> Option<T> {
    match T::parse(&Value::Object(candidate)) {
        Ok(entry) => Some(entry),
        Err(error) => {
            issues.push(format!("{list}[{index}]: {}", problems(&error)));
            None
        }
    }
}

fn risk_from(raw: &Value, index: usize, issues: &mut Vec<String>) -> Option<RiskInput> {
    let mut candidate = match raw {
        Value::String(title) => Map::from_iter([
            ("key".to_owned(), slugify(title).into()),
            ("title".to_owned(), raw.clone()),
        ]),
        _ => spread(raw)?,
    };
    key_from_title(&mut candidate);
    if !candidate.contains_key("title")
        && let Some(key @ Value::String(_)) = candidate.get("key").cloned()
    {
        candidate.insert("title".to_owned(), key);
    }
    read(candidate, "risks", index, issues)
}

fn decision_from(mut candidate: Map<String, Value>, index: usize, issues: &mut Vec<String>) -> Option<DecisionInput> {
    key_from_title(&mut candidate);
    read(candidate, "decisions", index, issues)
}

/// The schema runs the grammar too, so the service never sees a reference that `parse_dependency_ref`
/// would refuse.
fn dependency_from(raw: &Value, index: usize, issues: &mut Vec<String>) -> Option<DependencyRef> {
    let error = match DEPENDENCY_REF_SCHEMA.read(raw) {
        Ok(reference) => return Some(reference),
        Err(error) => error,
    };
    let grammar = error.issues.iter().find(|issue| issue.code() == "custom");
    let message = grammar.map_or("not a dependency reference", |issue| &issue.message);
    issues.push(format!("dependencies[{index}]: {message}"));
    None
}

fn as_list(value: Option<&Value>) -> &[Value] {
    match value.filter(|value| !is_nullish(value)) {
        None => &[],
        Some(Value::Array(items)) => items,
        Some(value) => std::slice::from_ref(value),
    }
}

fn is_nullish(value: &Value) -> bool {
    value.is_null() || Exotic::of(value) == Some(Exotic::Undefined)
}

/// Default extraction rules, by artifact kind.
pub fn default_signal_extractor(artifact: SignalArtifact<'_>) -> PlanSignals {
    let data = artifact.data;
    let whole = || data.iter().map(|(key, value)| (key.clone(), value.clone())).collect();
    let mut out = PlanSignals::default();
    let issues = &mut out.issues;
    match artifact.kind {
        "risk-register" => match RiskRegister::parse(&Value::Object(whole())) {
            Ok(register) => out.risks = register.risks,
            Err(error) => issues.push(format!("risk-register: {}", problems(&error))),
        },
        "decision-matrix" => out.decisions.extend(decision_from(whole(), 0, issues)),
        // Any other artifact (decomposition, spec, intent, review ...) may carry planning fields.
        _ => {
            for (index, raw) in as_list(data.get("risks")).iter().enumerate() {
                out.risks.extend(risk_from(raw, index, issues));
            }
            for (index, raw) in as_list(data.get("decisions")).iter().enumerate() {
                let decision = spread(raw).and_then(|candidate| decision_from(candidate, index, issues));
                out.decisions.extend(decision);
            }
            let dependencies = data.get("dependencies").filter(|value| !is_nullish(value));
            let dependencies = dependencies.or_else(|| data.get("discoveredDependencies"));
            for (index, raw) in as_list(dependencies).iter().enumerate() {
                out.dependencies.extend(dependency_from(raw, index, issues));
            }
        }
    }
    out
}

/// What the default rules and then each of `extractors` read from `artifact`.
pub fn extract_plan_signals(artifact: SignalArtifact<'_>, extractors: &[SignalExtractor]) -> PlanSignals {
    let mut merged = default_signal_extractor(artifact);
    for part in extractors.iter().filter_map(|extract| extract(artifact)) {
        merged.risks.extend(part.risks);
        merged.decisions.extend(part.decisions);
        merged.dependencies.extend(part.dependencies);
        merged.issues.extend(part.issues);
    }
    merged
}
