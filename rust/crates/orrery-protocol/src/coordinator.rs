//! What the schemas of packages/protocol/src/coordinator.ts check beyond their shape.

use serde_json::Value;

/// `CoordinatorProposedViewSchema`: a revision names its view and expected revision; a new view names
/// neither.
pub fn proposed_view_names_its_revision(proposed: &Value) -> bool {
    let named = proposed.get("viewId").is_some() && proposed.get("expectedRevision").is_some();
    (proposed.get("kind").and_then(Value::as_str) == Some("revision")) == named
}
