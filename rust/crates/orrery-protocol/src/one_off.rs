//! One-off workflows on the wire (#2440), from packages/protocol/src/one-off.ts: what the shapes of the
//! check's answer and of the proposed action promise.

use indexmap::IndexSet;
use orrery_js::json::Value;
use orrery_schema::fields::{field, has, is_true, items, text};
use orrery_schema::{Function, RefineCtx, path};

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/one-off.ts#CheckOneOffWorkflowResultSchema",
        "64b0510ccb3bf84f",
        |result| {
            field(result, "validation").is_some_and(|validation| is_true(validation, "ok") == has(result, "guards"))
        },
    ),
    Function::issues(
        "protocol/src/one-off.ts#CoordinatorCheckedOneOffSchema",
        "16525adf355110f2",
        lists_what_would_run,
    ),
];

/// Every published workflow that would run has its one entry.
fn lists_what_would_run(checked: &Value, ctx: &mut RefineCtx) {
    let workflows = items(checked, "workflows");
    let listed: IndexSet<&str> = workflows.iter().map(|workflow| text(workflow, "id")).collect();
    if listed.len() != workflows.len() {
        ctx.add_issue(path!["workflows"], "lists a workflow twice");
    }
    let through = workflows
        .iter()
        .flat_map(|workflow| items(workflow, "runs"))
        .filter_map(Value::as_str);
    let named: IndexSet<&str> = items(checked, "runs")
        .iter()
        .map(|run| text(run, "id"))
        .chain(through)
        .collect();
    for id in named.difference(&listed) {
        ctx.add_issue(path!["workflows"], format!("does not list '{id}', which would run"));
    }
}
