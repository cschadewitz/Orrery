//! The deliverables block.
//!
//! Every rendered prompt ends with a machine-readable list of the artifacts the step must produce.
//! Agents (and humans) can read it; Orrery's watcher uses the same list to know which files to wait
//! for. The scripted test agent parses it to know what to write.
//!
//! ```text
//! <!-- orrery:deliverables
//! - kind: spec
//!   path: /abs/workspace/.orrery/work/auth-api/spec.md
//!   required: true
//! -->
//! ```

use indexmap::IndexMap;
use orrery_base::OrreryError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::expr::JsValue;
use crate::util::yaml;

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Deliverable {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub path: String,
    #[serde(default = "yes")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// Human-facing constraints copied from ArtifactValidation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_fields: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_values: Option<IndexMap<String, Vec<String>>>,
}

/// A deliverable as the block lists it. An agent step's also carries the spec it was planned from.
pub trait BlockItem {
    fn deliverable(&self) -> &Deliverable;

    /// The whole item, as the block writes it and as a template sees it. Two fields that are one
    /// object in TypeScript must be one here: YAML writes the second as an alias of the first.
    fn view(&self) -> JsValue {
        JsValue::from(&orrery_js::json::to_value(self.deliverable()))
    }
}

impl BlockItem for Deliverable {
    fn deliverable(&self) -> &Deliverable {
        self
    }
}

const OPEN: &str = "<!-- orrery:deliverables";
const CLOSE: &str = "-->";

fn human_line(item: &Deliverable) -> String {
    let optional = if item.required { "" } else { " (optional)" };
    let mut bits = vec![format!("**{}** at `{}`{optional}", item.kind, item.path)];
    if let Some(fields) = item.required_fields.as_ref().filter(|fields| !fields.is_empty()) {
        bits.push(format!("front matter must include: {}", fields.join(", ")));
    }
    for (field, values) in item.field_values.iter().flatten() {
        bits.push(format!("`{field}` must be one of: {}", values.join(" | ")));
    }
    format!("- {}", bits.join("; "))
}

pub fn render_deliverables_block<D: BlockItem>(items: &[D]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let human: Vec<String> = items.iter().map(|item| human_line(item.deliverable())).collect();
    let list = yaml::stringify_value(&JsValue::array(items.iter().map(BlockItem::view)));
    format!(
        "## Deliverables\n\nWhen you are done, make sure these files exist with the described content. Orrery reads them to continue the workflow.\n\n{}\n\n{OPEN}\n{}\n{CLOSE}\n",
        human.join("\n"),
        list
    )
}

/// The prompt an agent turn sends (#1380): the rendered task, then the paragraph that fences the
/// turn to its supplied inputs and private output slot, then the deliverables block. One function
/// for the live turn and the dry run, so the text a dry run records is the text a live turn sends.
pub fn compose_agent_prompt<D: BlockItem>(task: &str, deliverables: &[D]) -> String {
    format!(
        "{task}\n\nUse only the explicitly supplied input artifacts as prior workflow context. Files in .orrery/work, \
         .orrery/program or .orrery-attempts from other runs or attempts are not inputs; do not explore or copy them. \
         Write this attempt's outputs only to the exact deliverable paths below.\n\n{}",
        render_deliverables_block(deliverables)
    )
}

pub fn parse_deliverables_block(text: &str) -> Result<Vec<Deliverable>, OrreryError> {
    let Some(start) = text.rfind(OPEN) else {
        return Ok(Vec::new());
    };
    let rest = &text[start + OPEN.len()..];
    let Some(end) = rest.find(CLOSE) else {
        return Ok(Vec::new());
    };
    match yaml::parse(&rest[..end])? {
        Value::Array(items) => items
            .into_iter()
            .map(|item| orrery_js::json::from_value(item).map_err(OrreryError::foreign))
            .collect(),
        _ => Ok(Vec::new()),
    }
}
