//! packages/core/test/mermaid-export.test.ts. Labels and conditions in an exported Mermaid diagram are
//! text (#1315). Each fixture is exported, read back with a strict reader of the lines the exporters
//! write, and must give the same nodes, edges and texts it was made from.

use std::collections::HashSet;
use std::time::Instant;

use orrery_core::plan::{PlanGraphInput, plan_to_mermaid};
use orrery_core::workflow::to_mermaid;
use orrery_js::json::from_value;
use orrery_js::regexp;
use orrery_model::WorkflowGraph;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// What a Mermaid renderer shows for a quoted string's inside: entity codes decoded, `<br/>` a line
/// break.
fn decode(inside: &str) -> String {
    let code = regexp!(r"#(\d+);", "g");
    let shown = inside.split("<br/>").map(|part| {
        // Nothing that Mermaid or HTML could read as syntax: no quote, backtick, angle bracket or stray `#`.
        let plain = code.replace(part, "");
        assert!(!regexp!("[\"`<>|;%&#]").test(&plain), "{part}");
        code.replace_with(part, |found| {
            let point: u32 = found.get(1).unwrap().parse().unwrap();
            char::from_u32(point).unwrap().to_string()
        })
    });
    shown.collect::<Vec<_>>().join("\n")
}

#[derive(Debug, Default)]
struct Diagram {
    title: Option<String>,
    nodes: Vec<(String, String)>,
    edges: Vec<(String, String, Option<String>)>,
}

/// A strict reader of a `to_mermaid` diagram: every line is a header, a node or an edge, and nothing
/// else.
fn read(diagram: &str) -> Diagram {
    let node = regexp!(
        r#"^  ([A-Za-z0-9_]+(?:-[A-Za-z0-9_]+)*)(?:\(\("([^"]*)"\)\)|\(\(\("([^"]*)"\)\)\)|\{"([^"]*)"\}|\[\["([^"]*)"\]\]|\["([^"]*)"\])$"#
    );
    let edge =
        regexp!(r#"^  ([A-Za-z0-9_]+(?:-[A-Za-z0-9_]+)*) -->(?:\|"([^"]*)"\|)? ([A-Za-z0-9_]+(?:-[A-Za-z0-9_]+)*)$"#);
    let mut read = Diagram::default();
    let mut lines: Vec<&str> = diagram.split('\n').collect();
    if lines[0] == "---" {
        read.title = Some(lines[1].strip_prefix("title: ").unwrap_or(lines[1]).to_owned());
        assert_eq!(lines[2], "---");
        lines.drain(..3);
    }
    assert_eq!(lines[0], "flowchart TD");
    for line in &lines[1..] {
        if let Some(found) = node.exec(line) {
            let text = (2..=6).find_map(|group| found.get(group)).unwrap();
            let id = found.get(1).unwrap().to_owned();
            assert!(!read.nodes.iter().any(|(known, _)| *known == id), "{id} twice");
            read.nodes.push((id, decode(text)));
            continue;
        }
        let found = edge
            .exec(line)
            .unwrap_or_else(|| panic!("not a node or an edge: {line}"));
        let part = |group| found.get(group).map(str::to_owned);
        read.edges
            .push((part(1).unwrap(), part(3).unwrap(), found.get(2).map(decode)));
    }
    read
}

fn graph(nodes: Value, edges: Value) -> WorkflowGraph {
    let mut nodes = nodes;
    // The reader takes a node's shape and name only; the type needs its other fields.
    for node in nodes.as_object_mut().unwrap().values_mut() {
        let more = match node["type"].as_str().unwrap() {
            "decision" => json!({ "source": { "kind": "expression", "expr": "1" }, "options": [] }),
            "agent" => json!({ "agent": "x", "inputs": [], "produces": [], "vars": {},
                "completion": { "mode": "turn-end", "maxFollowUps": 1, "maxAttempts": 1 } }),
            "gate" => json!({ "question": "", "options": [] }),
            "end" => json!({ "outcome": "success" }),
            _ => json!({}),
        };
        for (key, value) in more.as_object().unwrap() {
            node[key] = value.clone();
        }
    }
    from_value(json!({ "start": "start", "nodes": nodes, "edges": edges })).unwrap()
}

#[test]
fn keeps_labels_and_conditions_as_text() {
    for text in [
        "Review verdict",
        "Deploy: open PR / ship (fast) [x] {y} -> a --> b; c | d & e % f",
        "He said \"ship it\" and 'go', then `run` #1 #quot; #35;",
        "<b>bold</b> <img src=x onerror=alert(1)> %% comment",
        "first line\nsecond line\r\nthird",
        "Überprüfung 審査 ✓ — done",
    ] {
        let graph = graph(
            json!({
                "start": { "type": "start" },
                "check": { "type": "decision", "name": text },
                "work": { "type": "agent", "name": text },
                "done": { "type": "end", "name": text },
            }),
            json!([
                { "from": "start", "to": "check" },
                { "from": "check", "to": "work", "label": text },
                { "from": "check", "to": "done", "when": text },
                { "from": "work", "to": "done" },
            ]),
        );
        let shown = text.replace("\r\n", "\n");
        let read = read(&to_mermaid(&graph, None));
        let node = |id: &str, text: &str| (id.to_owned(), text.to_owned());
        assert_eq!(
            read.nodes,
            [
                node("start", "start"),
                node("check", &shown),
                node("work", &shown),
                node("done", &shown)
            ]
        );
        let edge = |from: &str, to: &str, text: Option<&str>| (from.to_owned(), to.to_owned(), text.map(str::to_owned));
        assert_eq!(
            read.edges,
            [
                edge("start", "check", None),
                edge("check", "work", Some(&shown)),
                edge("check", "done", Some(&shown)),
                edge("work", "done", None),
            ]
        );
    }
}

#[test]
fn keeps_a_plain_diagram_as_it_was_quoted() {
    let graph = graph(
        json!({ "start": { "type": "start" }, "spec-gate": { "type": "gate", "name": "Approve spec" } }),
        json!([{ "from": "start", "to": "spec-gate", "when": "choice == 'approve'" }]),
    );
    let expected = [
        "---",
        "title: AI-native SDLC loop",
        "---",
        "flowchart TD",
        r#"  start(("start"))"#,
        r#"  spec-gate{"Approve spec"}"#,
        r#"  start -->|"choice == 'approve'"| spec-gate"#,
    ];
    assert_eq!(to_mermaid(&graph, Some("AI-native SDLC loop")), expected.join("\n"));
}

#[test]
fn gives_ids_mermaid_reads_as_syntax_a_stand_in_and_keeps_the_edges() {
    let graph = graph(
        json!({
            "start": { "type": "start" },
            "end": { "type": "end" },
            "o-ring": { "type": "agent" },
            "a--b": { "type": "agent" },
            "end_n": { "type": "agent" },
            "subgraph": { "type": "agent" },
        }),
        json!([
            { "from": "start", "to": "o-ring" },
            { "from": "o-ring", "to": "a--b" },
            { "from": "a--b", "to": "end_n" },
            { "from": "end_n", "to": "subgraph" },
            { "from": "subgraph", "to": "end" },
        ]),
    );
    let Diagram { nodes, edges, .. } = read(&to_mermaid(&graph, None));
    // The names still say what the person wrote.
    let names: Vec<&str> = nodes.iter().map(|(_, name)| name.as_str()).collect();
    assert_eq!(names, ["start", "end", "o-ring", "a--b", "end_n", "subgraph"]);
    let ids: Vec<&str> = nodes.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 6);
    // A plain id is kept; a stand-in never takes an id a node already has.
    assert_eq!(ids[0], "start");
    assert_eq!(ids[4], "end_n");
    for id in [ids[1], ids[2], ids[3], ids[5]] {
        assert!(!regexp!("^(end|subgraph|o-ring|a--b|end_n)$", "i").test(id), "{id}");
    }
    let at = |id: &String| ids.iter().position(|known| known == id).unwrap();
    let between: Vec<_> = edges.iter().map(|(from, to, _)| (at(from), at(to))).collect();
    assert_eq!(between, [(0, 2), (2, 3), (3, 4), (4, 5), (5, 1)]);
}

#[test]
fn quotes_a_title_that_is_not_plain_text_on_one_line() {
    let graph = graph(json!({ "start": { "type": "start" } }), json!([]));
    let title = read(&to_mermaid(&graph, Some("Plan: \"fast\"\n# done"))).title;
    assert_eq!(title.unwrap(), r#""Plan: \"fast\" # done""#);
}

fn title(text: &str) -> String {
    let diagram = to_mermaid(&graph(json!({}), json!([])), Some(text));
    diagram.split('\n').nth(1).unwrap().to_owned()
}

#[test]
fn writes_plan_labels_the_same_way() {
    let mermaid = plan_to_mermaid(PlanGraphInput {
        title: Some("x: y"),
        ..PlanGraphInput::default()
    });
    assert_eq!(mermaid.split('\n').nth(1), Some(r#"title: "x: y""#));
}

#[test]
fn writes_titles_on_one_line() {
    for (text, expected) in [
        ("a\nb", "title: a b"),
        ("a \t\n\t b", "title: a b"),
        ("a\r\nb\rc", "title: a b c"),
        ("a\n\n\nb", "title: a b"),
        ("a  b", "title: a  b"),
        ("\n a", r#"title: " a""#),
    ] {
        assert_eq!(title(text), expected, "{text:?}");
    }
}

#[test]
fn does_linear_work_on_long_runs_of_whitespace() {
    let started = Instant::now();
    title(&format!("a{}b", " ".repeat(200_000)));
    title(&format!("a{}b", " \n".repeat(100_000)));
    assert!(started.elapsed().as_secs() < 2);
}
