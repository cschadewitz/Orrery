//! What differs between two configurations, and which of it needs a restart.

use std::collections::BTreeSet;

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError};
use orrery_js::json::from_value;
use orrery_js::string::compare;
use orrery_protocol::generated::config::ConfigApplyResultValidationErrors;
use orrery_run::generation::GenerationSnapshot;

use super::validation_details;

/// Exhaustive allow-list. Every other setting, including newly introduced ones, requires restart.
/// `hooks` (#1933): an edit makes a new generation that new runs use; admitted runs keep theirs.
pub const RELOADABLE_CONFIG_FIELDS: [&str; 5] = ["roles", "program", "workflows", "templates", "hooks"];

/// The fields that differ and that no reload can change, sorted.
pub fn restart_required(active: &Json, candidate: &Json) -> Vec<String> {
    let nothing = JsonObject::new();
    let before = active.as_object().unwrap_or(&nothing);
    let after = candidate.as_object().unwrap_or(&nothing);
    let fields: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let mut fields: Vec<String> = fields
        .into_iter()
        .filter(|field| !RELOADABLE_CONFIG_FIELDS.contains(&field.as_str()))
        .filter(|field| before.get(*field) != after.get(*field))
        .cloned()
        .collect();
    fields.sort_by(|a, b| compare(a, b));
    fields
}

/// The path of each field of `raw` that `parsed` does not have.
pub(super) fn unknown_fields(raw: &Json, parsed: &Json) -> Vec<String> {
    let mut out = Vec::new();
    collect(raw, Some(parsed), "", &mut out);
    out
}

fn collect(raw: &Json, parsed: Option<&Json>, prefix: &str, out: &mut Vec<String>) {
    match raw {
        Json::Array(items) => {
            // A list that the schema read as something else has no fields to miss.
            if let Some(Json::Array(parsed)) = parsed {
                for (index, item) in items.iter().enumerate() {
                    collect(item, parsed.get(index), &format!("{prefix}[{index}]"), out);
                }
            }
        }
        Json::Object(fields) => {
            let parsed = parsed.and_then(Json::as_object);
            for (key, value) in fields {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                match parsed.and_then(|parsed| parsed.get(key)) {
                    Some(parsed) => collect(value, Some(parsed), &path, out),
                    None => out.push(path),
                }
            }
        }
        _ => {}
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowChange {
    pub id: String,
    pub version: String,
    pub removed: bool,
}

pub(super) fn workflow_changes(before: &GenerationSnapshot, after: &GenerationSnapshot) -> Vec<WorkflowChange> {
    let changed = after.workflows.iter().filter(|item| !before.workflows.contains(item));
    let is_gone = |id: &str| after.workflows.iter().all(|next| next.id != id);
    let removed = before.workflows.iter().filter(|item| is_gone(&item.id));
    changed
        .map(|item| (item, false))
        .chain(removed.map(|item| (item, true)))
        .map(|(item, removed)| WorkflowChange {
            id: item.id.clone(),
            version: item.version.clone(),
            removed,
        })
        .collect()
}

pub(super) fn candidate_invalid(path: &str, message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, "candidate configuration is invalid")
        .with_details(validation_details(path, message))
}

/// What [`candidate_invalid`] said. `None` for any other failure.
pub(super) fn candidate_issue(error: &OrreryError) -> Option<ConfigApplyResultValidationErrors> {
    from_value(error.detail("generationValidation")?.clone()).ok()
}
