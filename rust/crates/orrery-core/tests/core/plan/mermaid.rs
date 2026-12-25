use orrery_core::plan::{PlanGraphInput, plan_to_mermaid};
use orrery_js::regexp;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::{changed, decision, dep, item};

fn external(id: &str, key: &str) -> serde_json::Value {
    json!({ "id": id, "target": { "kind": "external", "key": key } })
}

#[test]
fn renders_items_dependency_types_decisions_and_externals() {
    let plain = dep("a", "b", json!({}));
    let mermaid = plan_to_mermaid(PlanGraphInput {
        items: &[item("a", json!({})), item("b", json!({ "status": "done" }))],
        dependencies: &[
            dep("a", "b", json!({ "stage": "spec", "requiredBy": "build" })),
            changed(&plain, json!({ "id": "d2", "type": "soft" })),
            changed(
                &plain,
                json!({ "id": "d3", "target": { "kind": "decision", "decisionId": "dec_k" } }),
            ),
            changed(&plain, external("d4", "vendor")),
        ],
        decisions: &[decision("k", json!({ "status": "decided", "chosen": "x" }))],
        title: None,
    });
    for expected in [
        "wi_a -->|\"@spec #35;build\"| wi_b",
        "wi_a -.-> wi_b",
        "dec_k{\"decision: k<br/><small>decided = x</small>\"}:::decision",
        "ext_vendor[[\"external: vendor\"]]:::external",
        ":::done",
    ] {
        assert!(mermaid.contains(expected), "{expected} in\n{mermaid}");
    }
}

/// #1459
#[test]
fn gives_distinct_plan_ids_distinct_node_ids_and_keeps_each_edges_endpoints() {
    let base = dep("c", "x", json!({}));
    let item_target = |id: &str| json!({ "kind": "work-item", "workItemId": id });
    let mermaid = plan_to_mermaid(PlanGraphInput {
        items: &[
            item("a-b", json!({ "id": "wi_a-b" })),
            item("a.b", json!({ "id": "wi_a.b" })),
            item("c", json!({})),
            item("ext", json!({ "id": "ext_x" })),
        ],
        dependencies: &[
            changed(&base, json!({ "id": "e1", "target": item_target("wi_a-b") })),
            changed(
                &base,
                json!({ "id": "e2", "target": item_target("wi_a.b"), "type": "soft" }),
            ),
            changed(&base, external("e3", "x")),
            changed(&base, external("e4", "x!")),
            changed(&base, external("e5", "x_")),
            changed(
                &base,
                json!({ "id": "e6", "from": "wi_a.b", "target": { "kind": "decision", "decisionId": "wi_a-b" } }),
            ),
        ],
        decisions: &[decision("k", json!({ "id": "wi_a-b" }))],
        title: None,
    });
    let lines: Vec<&str> = mermaid.split('\n').collect();
    let id_of = |text: &str| {
        let start = format!("\"{text}");
        let line = lines.iter().find(|line| line.contains(&start)).expect(text);
        let found = regexp!(r"^ {2}([A-Za-z0-9_-]+)[[{(]").exec(line).expect(line);
        found.get(1).expect("an id").to_owned()
    };
    let ids = [
        "a-b<",
        "a.b<",
        "c<",
        "ext<",
        "decision: k",
        "external: x\"",
        "external: x!",
        "external: x_",
    ]
    .map(id_of);
    let distinct: std::collections::HashSet<&String> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len());
    for id in &ids {
        assert!(regexp!("^[A-Za-z0-9_]+(?:-[A-Za-z0-9_]+)*$").test(id), "{id}");
    }
    // Ids Mermaid already reads as plain keep their output; the first node to want an id keeps it.
    assert_eq!(ids[..4], ["wi_a-b", "wi_a_b_n", "wi_c", "ext_x"]);
    let [dashed, dotted, c, _, decided, x, x_bang, x_under] = &ids;
    for edge in [
        format!("  {c} --> {dashed}"),
        format!("  {c} -.-> {dotted}"),
        format!("  {c} --> {x}"),
        format!("  {c} --> {x_bang}"),
        format!("  {c} --> {x_under}"),
        format!("  {dotted} --> {decided}"),
    ] {
        assert!(lines.contains(&edge.as_str()), "{edge} in\n{mermaid}");
    }
    let edges = lines
        .iter()
        .filter(|line| line.contains("-->") || line.contains("-.->"));
    assert_eq!(edges.count(), 6);
}

/// #1459
#[test]
fn never_writes_a_mermaid_keyword_as_a_node_id() {
    let target = json!({ "kind": "work-item", "workItemId": "Graph" });
    let mermaid = plan_to_mermaid(PlanGraphInput {
        items: &[
            item("end", json!({ "id": "end" })),
            item("graph", json!({ "id": "Graph" })),
        ],
        dependencies: &[dep("x", "y", json!({ "from": "end", "target": target }))],
        ..PlanGraphInput::default()
    });
    for expected in [
        "  end_n[\"end<br/><small>pending</small>\"]:::pending",
        "  Graph_n[\"graph<br/><small>pending</small>\"]:::pending",
        "  end_n --> Graph_n",
    ] {
        assert!(mermaid.contains(expected), "{expected} in\n{mermaid}");
    }
    assert!(!regexp!(r"^ {2}(end|graph)\b", "im").test(&mermaid), "{mermaid}");
}

/// #1315
#[test]
fn writes_decision_keys_and_choices_as_text() {
    let decided = json!({ "key": "db \"engine\"", "status": "decided", "chosen": "a|b<br>" });
    let target = json!({ "kind": "decision", "decisionId": "dec_k" });
    let mermaid = plan_to_mermaid(PlanGraphInput {
        items: &[item("a", json!({})), item("b", json!({}))],
        dependencies: &[dep("a", "b", json!({ "target": target }))],
        decisions: &[decision("k", decided)],
        title: None,
    });
    let expected = "dec_k{\"decision: db #34;engine#34;<br/><small>decided = a#124;b#60;br#62;</small>\"}:::decision";
    assert!(mermaid.contains(expected), "{mermaid}");
}
