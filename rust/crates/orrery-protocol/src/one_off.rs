//! One-off workflows on the wire (#2440, protocol 2.179), from packages/protocol/src/one-off.ts: the
//! checks of its schemas, and the example of one-off-example.ts.

use std::collections::HashSet;

use orrery_js::json::Value;
use orrery_schema::fields::{has, list, text};
use orrery_schema::{Function, RefineCtx, path};

pub use crate::generated::one_off::*;

/// `ONE_OFF_ACTION_EXAMPLE`, as JSON text: the arguments of one proposed one-off workflow with every
/// step type a graph may hold.
pub const ONE_OFF_ACTION_EXAMPLE: &str = include_str!("one_off_example.json");

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/one-off.ts#CheckOneOffWorkflowResultSchema",
        "64b0510ccb3bf84f",
        guards_come_with_a_valid_graph,
    ),
    Function::issues(
        "protocol/src/one-off.ts#CoordinatorCheckedOneOffSchema",
        "16525adf355110f2",
        lists_every_workflow_once,
    ),
];

fn guards_come_with_a_valid_graph(result: &Value) -> bool {
    result["validation"]["ok"].as_bool() == Some(has(result, "guards"))
}

/// Every published workflow that would run, through another one too, has one entry.
fn lists_every_workflow_once(checked: &Value, ctx: &mut RefineCtx) {
    let workflows = list(&checked["workflows"]);
    let listed: HashSet<&str> = workflows.iter().map(|workflow| text(workflow, "id")).collect();
    if listed.len() != workflows.len() {
        ctx.add_issue(path!["workflows"], "lists a workflow twice");
    }
    let started = list(&checked["runs"]).iter().map(|run| text(run, "id"));
    let below = workflows.iter().flat_map(|workflow| list(&workflow["runs"]));
    let mut named = HashSet::new();
    for id in started.chain(below.filter_map(Value::as_str)) {
        if named.insert(id) && !listed.contains(id) {
            ctx.add_issue(path!["workflows"], format!("does not list '{id}', which would run"));
        }
    }
}
