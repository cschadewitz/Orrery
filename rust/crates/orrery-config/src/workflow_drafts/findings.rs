//! What is wrong with a draft, each finding on a graph and a node or an edge.

use std::collections::HashSet;

use orrery_base::{Json, Result};
use orrery_core::workflow::{ValidationContext, validate_workflow};
use orrery_js::{json as js, regexp};
use orrery_model::generated::model_workflow::{
    AGENT_NODE_SCHEMA, DECISION_NODE_SCHEMA, END_NODE_SCHEMA, GATE_NODE_SCHEMA, LOOP_NODE_SCHEMA, PARALLEL_NODE_SCHEMA,
    SET_NODE_SCHEMA, START_NODE_SCHEMA, SUBWORKFLOW_NODE_SCHEMA, WORKFLOW_DEFINITION_SCHEMA,
};
use orrery_protocol::generated::workflow_drafts::DraftIssueSeverity as Severity;
use orrery_protocol::workflow_drafts::draft_graph_key;
use orrery_protocol::{DraftGraphStep, DraftIssue};
use orrery_schema::{Issue, Schema, Segment};
use orrery_yaml::{Document, ParseOptions};

/// The most schema issues one draft shows.
const MAX_SCHEMA_ISSUES: usize = 200;

/// The draft's findings, each placed on a graph and a node or edge. The runtime's own schema
/// and graph validator decide errors and warnings, against the active generation, so a clean
/// draft is one activation accepts; three rules are the editor's (docs/design/70):
///
/// - an unreachable node is an **error** here, not the runtime's warning (#180) - in an editor,
///   a node nothing reaches is a node somebody forgot to connect;
/// - a field the node's type does not use is a **warning** - a changed type keeps its old fields
///   in the draft rather than dropping them, and says so;
/// - an auto-approving gate is a **note**, as is a parallel node with one branch a warning.
pub fn validate_draft(text: &str, workflow_id: &str, context: &ValidationContext<'_>) -> Result<Vec<DraftIssue>> {
    let whole = |message: String| DraftIssue::new(Severity::Error, message, String::new(), Vec::new());
    let document = Document::parse(text, ParseOptions::default());
    if let Some(error) = document.errors.first() {
        return Ok(vec![whole(format!("The YAML does not parse: {}", error.message))]);
    }
    let raw = document.to_js()?;
    if !raw.is_object_like() {
        return Ok(vec![whole("The workflow is empty.".to_owned())]);
    }
    let raw = raw.into_json();
    let mut issues = Vec::new();
    if raw.get("id").and_then(Json::as_str) != Some(workflow_id) {
        issues.push(DraftIssue {
            path: "id".to_owned(),
            ..whole("A draft cannot change the workflow's id.".to_owned())
        });
    }
    let parsed = match WORKFLOW_DEFINITION_SCHEMA.safe_parse(&raw) {
        Ok(parsed) => parsed,
        Err(error) => {
            let found = field_issues(&raw, &error.issues);
            issues.extend(found.into_iter().take(MAX_SCHEMA_ISSUES).map(|issue| {
                let path = joined(&issue.path, ".");
                let place = if path.is_empty() { "workflow" } else { &path };
                let message = format!("{place}: {}", issue.message);
                locate(&issue.path).issue(Severity::Error, message, path)
            }));
            return Ok(issues);
        }
    };
    let Ok(definition) = js::from_value(parsed.clone()) else {
        issues.push(whole("The workflow could not be validated.".to_owned()));
        return Ok(issues);
    };
    let result = validate_workflow(&definition, context);
    issues.extend(result.errors.into_iter().map(|issue| {
        let (path, place) = from_validator_path(&issue.path);
        place.issue(Severity::Error, issue.message, path)
    }));
    // A graph whose start names no node reaches nothing, so every node in it would also be
    // "unreachable": one row for the cause, not one per node for its echo.
    let startless: HashSet<String> = issues
        .iter()
        .filter(|issue| {
            issue.path.ends_with("start") && regexp!("^start node '.*' does not exist$").test(&issue.message)
        })
        .map(|issue| draft_graph_key(&issue.graph))
        .collect();
    for issue in result.warnings {
        let unreachable = issue.message.ends_with("is unreachable from start");
        let (path, place) = from_validator_path(&issue.path);
        if unreachable && startless.contains(&draft_graph_key(&place.graph)) {
            continue;
        }
        let severity = if unreachable {
            Severity::Error
        } else {
            Severity::Warning
        };
        issues.push(place.issue(severity, issue.message, path));
    }
    editor_findings(Some(&raw), &parsed, &[], "", &mut issues);
    issues.sort_by_key(|issue| match issue.severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Note => 2,
    });
    Ok(issues)
}

/// The editor's own rules, on a graph as it was written and as the schema reads it.
fn editor_findings(
    raw: Option<&Json>,
    graph: &Json,
    path: &[DraftGraphStep],
    prefix: &str,
    issues: &mut Vec<DraftIssue>,
) {
    for (id, node) in fields(graph.get("nodes")) {
        let raw = raw.and_then(|raw| raw.get("nodes")?.get(id));
        let at = format!("{prefix}nodes.{id}");
        let r#type = node.get("type").and_then(Json::as_str).unwrap_or_default();
        let row = |severity, message: String, field: &str| DraftIssue {
            node: Some(id.clone()),
            ..DraftIssue::new(severity, message, format!("{at}.{field}"), path.to_vec())
        };
        if !r#type.starts_with("custom:") {
            for (field, _) in fields(raw) {
                if node.get(field).is_none() {
                    let message = format!(
                        "'{field}' is not used by a {type} node. It is kept in the draft and ignored when the \
                         workflow runs."
                    );
                    issues.push(row(Severity::Warning, message, field));
                }
            }
        }
        let approves = node.get("autoApproveWhen").and_then(Json::as_str);
        if let Some(when) = approves.filter(|when| r#type == "gate" && !when.is_empty()) {
            let message = format!("This gate approves itself when {when}.");
            issues.push(row(Severity::Note, message, "autoApproveWhen"));
        }
        for inner in nested(id, r#type, node) {
            let raw = raw.and_then(|raw| inner.slot.iter().try_fold(raw, |at, key| at.get(key)));
            let path = [path, &[inner.step]].concat();
            editor_findings(
                raw,
                inner.graph,
                &path,
                &format!("{at}.{}.", inner.slot.join(".")),
                issues,
            );
        }
        if r#type == "parallel" && fields(node.get("branches")).count() == 1 {
            let message = "This parallel node has one branch; it runs nothing in parallel.".to_owned();
            issues.push(row(Severity::Warning, message, "branches"));
        }
    }
}

struct Nested<'a> {
    step: DraftGraphStep,
    graph: &'a Json,
    /// Where it is below its node.
    slot: Vec<&'a str>,
}

/// The inline graphs of a node.
fn nested<'a>(id: &str, r#type: &str, node: &'a Json) -> Vec<Nested<'a>> {
    let step = DraftGraphStep::new(id.to_owned());
    let mut out = Vec::new();
    let mut add = |step, body: Option<&'a Json>, slot| {
        if let Some(graph) = body.and_then(|body| body.get("graph")) {
            out.push(Nested { step, graph, slot });
        }
    };
    match r#type {
        "loop" => add(step, node.get("body"), vec!["body", "graph"]),
        "parallel" => {
            for (branch, body) in fields(node.get("branches")) {
                let step = DraftGraphStep {
                    branch: Some(branch.clone()),
                    ..step.clone()
                };
                add(step, Some(body), vec!["branches", branch, "graph"]);
            }
            let body = node.get("forEach").and_then(|each| each.get("body"));
            let step = DraftGraphStep { for_each: true, ..step };
            add(step, body, vec!["forEach", "body", "graph"]);
        }
        _ => {}
    }
    out
}

fn fields(value: Option<&Json>) -> impl Iterator<Item = (&String, &Json)> {
    value.and_then(Json::as_object).into_iter().flatten()
}

/// Where a finding is.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub graph: Vec<DraftGraphStep>,
    pub node: Option<String>,
    pub edge: Option<usize>,
}

impl Place {
    fn issue(self, severity: Severity, message: String, path: String) -> DraftIssue {
        DraftIssue {
            node: self.node,
            edge: self.edge.map(|edge| edge as i64),
            ..DraftIssue::new(severity, message, path, self.graph)
        }
    }
}

/// Place a schema or validator path on a graph, a node and an edge. Tolerates the `graph` hop either way.
pub fn locate(tokens: &[Segment]) -> Place {
    let mut place = Place::default();
    let mut rest = tokens;
    loop {
        rest = match rest {
            [] => break,
            [Segment::Key(list), Segment::Key(id), rest @ ..] if list == "nodes" => match inner_graph(id, rest) {
                Some((step, inside)) => {
                    place.graph.push(step);
                    inside
                }
                None => {
                    place.node = Some(id.clone());
                    break;
                }
            },
            [Segment::Key(list), Segment::Index(edge), ..] if list == "edges" => {
                place.edge = Some(*edge);
                break;
            }
            [_, rest @ ..] => rest,
        };
    }
    place
}

/// The step into a node's inline graph that the rest of a path takes, and the path inside it.
fn inner_graph<'a>(node: &str, rest: &'a [Segment]) -> Option<(DraftGraphStep, &'a [Segment])> {
    let key = |at: usize| rest.get(at).and_then(Segment::as_key);
    let step = DraftGraphStep::new(node.to_owned());
    let (step, hops) = match (key(0)?, key(1)) {
        ("branches", Some(branch)) => (
            DraftGraphStep {
                branch: Some(branch.to_owned()),
                ..step
            },
            2,
        ),
        ("forEach", Some("body")) => (DraftGraphStep { for_each: true, ..step }, 2),
        ("body", _) => (step, 1),
        _ => return None,
    };
    let inside = if key(hops) == Some("graph") { hops + 1 } else { hops };
    matches!(key(inside)?, "nodes" | "edges" | "start").then(|| (step, &rest[inside..]))
}

/// `workflow(id).nodes.loop.body.edges[2].when` with its tokens located, and the path kept for the YAML reader.
fn from_validator_path(path: &str) -> (String, Place) {
    let body = regexp!(r"^workflow\([^)]*\)\.?").replace(path, "");
    let mut tokens = Vec::new();
    for part in body.split('.').filter(|part| !part.is_empty()) {
        let indexed = regexp!(r"^(.*)\[(\d+)\]$").exec(part);
        match indexed.and_then(|found| Some((found.get(1)?.to_owned(), found.get(2)?.parse().ok()?))) {
            Some((list, index)) => tokens.extend([Segment::Key(list), Segment::Index(index)]),
            None => tokens.push(Segment::Key(part.to_owned())),
        }
    }
    let place = locate(&tokens);
    (body, place)
}

/// The schema of each built-in node type, to say which of a node's own fields is wrong (#1376).
fn built_in_schema(r#type: &str) -> Option<&'static Schema> {
    Some(match r#type {
        "start" => &START_NODE_SCHEMA,
        "end" => &END_NODE_SCHEMA,
        "agent" => &AGENT_NODE_SCHEMA,
        "decision" => &DECISION_NODE_SCHEMA,
        "gate" => &GATE_NODE_SCHEMA,
        "set" => &SET_NODE_SCHEMA,
        "loop" => &LOOP_NODE_SCHEMA,
        "parallel" => &PARALLEL_NODE_SCHEMA,
        "subworkflow" => &SUBWORKFLOW_NODE_SCHEMA,
        _ => return None,
    })
}

struct FieldIssue {
    path: Vec<Segment>,
    message: String,
    /// It comes from the schema of the node's own type.
    own: bool,
}

/// A node is one of several types, so when a field of a built-in node is wrong the union reports
/// it against the node's `type` - "must match pattern /^custom:…/", the last type it tried. That
/// names neither the field nor the problem. A node whose `type` is a built-in one is parsed again
/// with that type's own schema, and its issues replace the union's, on the field they belong to
/// (`nodes.build.produces`), so the editor shows each beside the box it is about (#1376).
fn field_issues(raw: &Json, issues: &[Issue]) -> Vec<FieldIssue> {
    let mut out: Vec<FieldIssue> = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |issue: FieldIssue| {
        if seen.insert((joined(&issue.path, "\0"), issue.message.clone())) {
            out.push(issue);
        }
    };
    let mut expanded = HashSet::new();
    for issue in issues {
        let as_it_is = || FieldIssue {
            path: issue.path.clone(),
            message: issue.message.clone(),
            own: false,
        };
        let Some(prefix) = node_of(&issue.path) else {
            push(as_it_is());
            continue;
        };
        let mut node = Some(raw);
        for step in prefix {
            node = node.and_then(|node| node.as_object()?.get(&step.to_string()));
        }
        let r#type = node.and_then(|node| node.as_object()?.get("type")?.as_str());
        let schema = r#type.and_then(built_in_schema);
        if let (Some(node), Some(schema)) = (node, schema)
            && let Err(own) = schema.safe_parse(node)
        {
            if expanded.insert(joined(prefix, "\0")) {
                // A container's inner graph goes through the same union, so its nodes are placed the same way.
                for inner in field_issues(node, &own.issues) {
                    push(FieldIssue {
                        path: [prefix, &inner.path].concat(),
                        message: inner.message,
                        own: true,
                    });
                }
            }
            continue;
        }
        match r#type {
            // Neither built in nor `custom:<name>`: say that, rather than which pattern it missed.
            Some(r#type) if schema.is_none() && !is_custom_type(r#type) => push(FieldIssue {
                path: [prefix, &[Segment::Key("type".to_owned())]].concat(),
                message: format!("'{type}' is not a node type. Use a built-in type or a registered custom:<name>."),
                own: false,
            }),
            _ => push(as_it_is()),
        }
    }
    // The union's own issues about a node it has now explained are echoes of the ones above.
    out.retain(|issue| {
        let about_type = match issue.path.split_last() {
            Some((Segment::Key(last), node)) if last == "type" => expanded.contains(&joined(node, "\0")),
            _ => false,
        };
        issue.own || (!about_type && !expanded.contains(&joined(&issue.path, "\0")))
    });
    out
}

/// The node a union's issue is about: it names the node itself (`nodes.loop`) or its `type`
/// (`nodes.build.type`).
fn node_of(path: &[Segment]) -> Option<&[Segment]> {
    let key = |back: usize| path.len().checked_sub(back).and_then(|at| path[at].as_key());
    if key(1) == Some("type") && key(3) == Some("nodes") {
        Some(&path[..path.len() - 1])
    } else {
        (key(2) == Some("nodes")).then_some(path)
    }
}

/// Whether a node type is one a plugin can register.
pub(super) fn is_custom_type(r#type: &str) -> bool {
    regexp!("^custom:[a-z0-9][a-z0-9-]*$").test(r#type)
}

fn joined(path: &[Segment], separator: &str) -> String {
    path.iter().map(ToString::to_string).collect::<Vec<_>>().join(separator)
}
