//! The scripted agent of `orrery-testkit`, over real sessions.
//!
//! From packages/testing/test/scripted-agent-mcp.test.ts and scripted-agent-state.test.ts.

mod mcp;
mod state;

use orrery_core::template::deliverables::render_deliverables_block;
use orrery_model::PermissionPolicy;
use serde_json::{Value, json};

use crate::common::typed;

/// A prompt that asks for each `(kind, path)`.
fn asking_for<'a>(items: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let items = items.into_iter();
    let items: Vec<Value> = items
        .map(|(kind, path)| json!({ "kind": kind, "path": path, "required": true }))
        .collect();
    render_deliverables_block(&typed::<Vec<orrery_core::template::deliverables::Deliverable>>(
        items.into(),
    ))
}

/// `{ default, rules: [] }`: neither rules of the agent's own nor Orrery's.
fn policy(default: &str) -> PermissionPolicy {
    typed(json!({ "default": default, "rules": [] }))
}
