//! What stands in for a deliverable without a fixture.
//!
//! It is a document whose front matter sets `dryRun: true` and each checked field: to the first value
//! its `fieldValues` allows, else to `dry-run`. A decision that reads a field the placeholder could not
//! choose for falls to its `defaultOption`, which is often the very branch worth seeing.

use orrery_base::{JsonObject, json};
use orrery_js::json::{order_index_keys, quote, stringify};
use orrery_js::string;
use orrery_model::ArtifactSpec;

pub(super) fn is_json(spec: &ArtifactSpec) -> bool {
    spec.media_type.as_deref() == Some("application/json") || spec.path.ends_with(".json")
}

/// One placeholder document for a deliverable, which passes the deliverable's own checks.
pub fn placeholder_artifact(spec: &ArtifactSpec, node_id: &str) -> String {
    let validate = spec.validate.as_ref();
    let mut fields = JsonObject::new();
    fields.insert("dryRun".to_owned(), json!(true));
    for (field, allowed) in validate
        .and_then(|rules| rules.field_values.as_ref())
        .into_iter()
        .flatten()
    {
        if let Some(first) = allowed.first().filter(|value| !value.is_empty()) {
            fields.insert(field.clone(), json!(first));
        }
    }
    for field in validate
        .and_then(|rules| rules.required_fields.as_ref())
        .into_iter()
        .flatten()
    {
        fields.entry(field.clone()).or_insert_with(|| json!("dry-run"));
    }
    let kind = &spec.kind;
    let sentence = format!("Dry-run placeholder for the {kind} of step '{node_id}': no agent wrote this. ");
    let least = validate.and_then(|rules| rules.min_body_length).unwrap_or(0).max(0) as usize;
    let repeats = (least + 1).div_ceil(string::len(&sentence));
    let body = sentence.repeat(repeats);
    let body = string::trim(&body);
    if is_json(spec) {
        fields.insert("body".to_owned(), json!(body));
        order_index_keys(&mut fields);
        return stringify(&fields);
    }
    order_index_keys(&mut fields);
    let front = fields
        .iter()
        .map(|(key, value)| format!("{}: {}", quote(key), stringify(value)));
    let front = front.collect::<Vec<_>>().join("\n");
    format!("---\n{front}\n---\n{body}\n")
}
