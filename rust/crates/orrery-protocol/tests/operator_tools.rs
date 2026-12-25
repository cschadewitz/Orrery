//! The operator tool registry against the TypeScript (rust/vectors/protocol/operator-tools.rec.mjs),
//! and what packages/protocol/test/operator-tools.test.ts says of it that is not about a schema.

use std::collections::{HashMap, HashSet};

use orrery_model::{
    COORDINATOR_ASK_ALWAYS_TOOLS, COORDINATOR_MANDATE_NEVER_COVERS, COORDINATOR_MANDATE_TOOLS,
    COORDINATOR_REQUEST_MANDATE_TOOL,
};
use orrery_protocol::*;
use orrery_vectors::{Answer, load};
use serde_json::{Map, Value, json};

/// The names of the fields a tool's input takes, where it is not the operation's own.
fn input(tool: &OperatorToolDefinition) -> Value {
    match tool.input {
        OperatorToolInput::Operation => json!("operation"),
        OperatorToolInput::Page => json!([
            "target",
            "runId",
            "workflowId",
            "workflowVersion",
            "stepRunId",
            "requestId",
            "cursor",
            "limit"
        ]),
        OperatorToolInput::Runs => json!([
            "target",
            "runId",
            "workflowId",
            "workflowVersion",
            "stepRunId",
            "requestId",
            "status",
            "cursor",
            "limit"
        ]),
        OperatorToolInput::Paging => json!(["target", "cursor", "limit"]),
        OperatorToolInput::Plan => json!(["target", "cursor", "limit", "planId"]),
        OperatorToolInput::Schedule => json!(["target", "cursor", "limit", "itemId", "planId"]),
        OperatorToolInput::Message => json!(["target", "runId", "stepRunId", "sessionId", "text"]),
        OperatorToolInput::Setting => json!(["target", "runId", "stepRunId", "sessionId", "control"]),
    }
}

fn described(tool: &OperatorToolDefinition) -> Value {
    let mut out = Map::new();
    let mut put = |key: &str, value: Value| out.insert(key.to_owned(), value);
    put("name", json!(tool.name));
    put("description", json!(tool.description));
    put("operation", json!(tool.operation));
    put("method", json!(tool.method()));
    if let Some(collection) = tool.collection {
        put("collection", json!(collection));
    }
    if let Some(collection) = tool.plan_collection {
        put("planCollection", json!(collection));
    }
    put("effect", json!(tool.effect));
    put("approval", json!(tool.approval));
    put("audience", json!(tool.audience));
    if let Some(flag) = tool.flag {
        put("flag", json!(flag));
    }
    if let Some(approval) = tool.draft_approval {
        put("draftApproval", json!(approval));
    }
    if !tool.verbatim.is_empty() {
        put("verbatim", json!(tool.verbatim));
    }
    put("input", input(tool));
    Value::Object(out)
}

#[test]
fn publishes_the_tools_the_typescript_publishes() {
    load("protocol/operator-tools.tools").check(|case| {
        let flags: Vec<OperatorToolFlag> = case.input();
        let tools = operator_tools_with(|flag| flags.contains(&flag));
        Answer::json(&tools.iter().map(described).collect::<Vec<_>>())
    });
}

#[test]
fn calls_the_methods_the_typescript_calls() {
    let vectors = load("protocol/operator-tools.operations");
    assert_eq!(vectors.cases().len(), OperatorOperation::ALL.len());
    vectors.check(|case| {
        let operation: OperatorOperation = case.input();
        Answer::json(&json!({
            "method": operation.method(),
            "untargeted": untargeted_operation(operation),
            "bytes": operator_command_bytes(operation),
        }))
    });
}

#[test]
fn names_a_relay_as_the_typescript_does() {
    load("protocol/operator-tools.relay-id").check(|case| Answer::json(&relay_id_for(&case.input::<String>())));
}

fn named(name: &str) -> &'static OperatorToolDefinition {
    OPERATOR_TOOLS.iter().find(|tool| tool.name == name).expect(name)
}

#[test]
fn names_every_tool_once() {
    let names: HashSet<_> = OPERATOR_TOOLS.iter().map(|tool| tool.name).collect();
    assert_eq!(names.len(), OPERATOR_TOOLS.len());
}

#[test]
fn gives_each_page_collection_one_tool() {
    let mut read: Vec<_> = OPERATOR_TOOLS.iter().flat_map(tool_collections).collect();
    read.sort();
    let mut all = OperatorCollection::ALL.to_vec();
    all.sort();
    assert_eq!(read, all);
    for tool in OPERATOR_TOOLS {
        assert_eq!(
            tool.operation == OperatorOperation::Page,
            tool.collection.is_some(),
            "{}",
            tool.name
        );
    }
}

#[test]
fn tools_that_share_an_operation_share_its_effect() {
    let mut effects = HashMap::new();
    for tool in OPERATOR_TOOLS {
        assert_eq!(
            *effects.entry(tool.operation).or_insert(tool.effect),
            tool.effect,
            "{}",
            tool.name
        );
    }
}

#[test]
fn a_read_never_asks_and_every_other_effect_does() {
    for tool in OPERATOR_TOOLS {
        assert_eq!(
            tool.approval == OperatorToolApproval::Auto,
            tool.effect == OperatorToolEffect::Read,
            "{}",
            tool.name
        );
    }
}

#[test]
fn a_mandate_never_covers_a_tool_that_always_asks() {
    let mut always: Vec<_> = OPERATOR_TOOLS
        .iter()
        .filter(|tool| tool.approval == OperatorToolApproval::AskAlways)
        .map(|tool| tool.name)
        .collect();
    always.sort_unstable();
    let mut named_so = COORDINATOR_ASK_ALWAYS_TOOLS.to_vec();
    named_so.sort_unstable();
    assert_eq!(always, named_so);

    for name in COORDINATOR_MANDATE_TOOLS {
        let tool = named(name);
        assert_eq!(tool.approval, OperatorToolApproval::Ask);
        assert_ne!(tool.effect, OperatorToolEffect::Read);
        assert_eq!(tool.draft_approval, None);
    }
    assert!(
        OPERATOR_TOOLS
            .iter()
            .all(|tool| tool.name != COORDINATOR_REQUEST_MANDATE_TOOL)
    );
    for name in COORDINATOR_MANDATE_NEVER_COVERS {
        assert!(!COORDINATOR_MANDATE_TOOLS.contains(name), "{name}");
    }
    named_so.push(COORDINATOR_REQUEST_MANDATE_TOOL);
    named_so.sort_unstable();
    let mut never = COORDINATOR_MANDATE_NEVER_COVERS.to_vec();
    never.sort_unstable();
    assert_eq!(never, named_so);
}

#[test]
fn reads_a_plans_items_only_when_the_call_names_the_plan() {
    let args = |value: Value| value.as_object().cloned().unwrap_or_default();
    let get_plan = named("get_plan");
    let collections: Vec<_> = tool_collections(get_plan).collect();
    assert_eq!(collections, [OperatorCollection::Plans, OperatorCollection::PlanItems]);
    let read = |tool, value| tool_collection(tool, &args(value));
    assert_eq!(read(get_plan, json!({})), Some(OperatorCollection::Plans));
    assert_eq!(
        read(get_plan, json!({ "planId": "sso" })),
        Some(OperatorCollection::PlanItems)
    );
    assert_eq!(
        read(named("list_runs"), json!({ "planId": "sso" })),
        Some(OperatorCollection::Runs)
    );
}

#[test]
fn keeps_the_ui_tools_last_and_to_reads_and_one_proposal() {
    let ui: Vec<_> = OPERATOR_TOOLS
        .iter()
        .filter(|tool| tool.method().starts_with("ui."))
        .collect();
    let last: Vec<_> = OPERATOR_TOOLS[OPERATOR_TOOLS.len() - ui.len()..].iter().collect();
    assert_eq!(ui, last);
    // Every ui method is decided one way or the other: a new one cannot become a tool by default.
    let mut decided: Vec<_> = ui.iter().map(|tool| tool.method()).collect();
    decided.extend(UI_METHODS_WITHOUT_A_TOOL);
    decided.sort_unstable();
    let mut methods = UI_METHODS.to_vec();
    methods.sort_unstable();
    assert_eq!(decided, methods);
}

#[test]
fn offers_a_proposal_only_to_a_proposer() {
    let reads = [
        "ui.catalog",
        "ui.views.validate",
        "ui.views.list",
        "ui.views.get",
        "ui.feedback.list",
    ];
    let with = |more: &[&'static str]| ui_proposal_offered(&[&reads[..], more].concat());
    assert!(with(&["ui.views.save"]));
    assert!(!ui_proposal_offered(UI_METHODS));
    for method in UI_MANAGE_METHODS {
        assert!(UI_OWNER_ONLY_METHODS.contains(method));
        assert!(!with(&["ui.views.save", method]), "{method}");
    }
    assert!(!with(&[]));
    assert!(!ui_proposal_offered::<&str>(&[]));
    // Holding the viewer's data grant alone is not the person's authority over views.
    assert!(with(&["ui.views.save", "ui.data.query"]));
}
