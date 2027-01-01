//! Where a new workflow or template goes, and what a new workflow is made of (#1373).

use orrery_base::{ErrorCode, OrreryError, Result, node_path};
use orrery_core::util::glob::posix_matches_glob;
use orrery_core::workflow::parse_workflow;
use orrery_js::json::{Map, Value as Json};
use orrery_js::{json as js, number, regexp};
use orrery_model::{NODE_DEF_SCHEMA, WorkflowDefinition};
use orrery_protocol::WorkflowCreateTarget;
use orrery_yaml::{Document, ParseOptions, WriteOptions};

use super::NEW_BASE_VERSION;
use crate::refusals::invalid;
use crate::source_files::slashed;

/// The next version a publish writes. Trailing digits count up (`1` → `2`, `1.4` → `1.5`,
/// `v3` → `v4`); a version with none gains `.1`. Publication needs a new version - a recorded
/// version with different content is refused by generation activation (#179).
pub fn next_workflow_version(version: &str) -> String {
    match regexp!(r"^(.*?)(\d+)$").exec(version) {
        Some(found) => {
            let (before, digits) = (found.get(1).unwrap_or_default(), found.get(2).unwrap_or_default());
            format!("{before}{}", number::to_string(number::from_string(digits) + 1.0))
        }
        None => format!("{version}.1"),
    }
}

fn is_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?', '[', '{'])
}

/// Whether a list of patterns is a managed release's.
pub(super) fn managed(patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| pattern.contains("${"))
}

/// A configured pattern, relative to the configuration directory and `/`-separated; `None` when it
/// points outside it.
fn relative_pattern(pattern: &str, base_dir: &str) -> Option<String> {
    let relative = if node_path::is_absolute(pattern) {
        slashed(&node_path::relative(base_dir, pattern))
    } else {
        pattern.replace('\\', "/")
    };
    let normal = node_path::posix::normalize(&relative);
    let normal = normal.strip_prefix("./").unwrap_or(&normal);
    let outside = normal == ".." || normal.starts_with("../") || node_path::posix::is_absolute(normal);
    (!outside).then(|| normal.to_owned())
}

/// Whether a configured pattern registers the file at `path` (relative, `/`-separated).
pub fn covered_by(patterns: &[String], path: &str, base_dir: &str) -> Result<bool> {
    let base_dir = node_path::resolve(&[base_dir]);
    for pattern in patterns {
        let covers = match relative_pattern(pattern, &base_dir) {
            None => false,
            Some(pattern) if is_glob(&pattern) => posix_matches_glob(path, &pattern)?,
            Some(pattern) => pattern == path,
        };
        if covers {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a kind of new file needs of a pattern that takes it.
#[derive(Clone, Copy, Debug)]
pub struct TargetKind {
    /// A file a pattern must take to be one for new files.
    probe: &'static str,
    /// The folder when no configured pattern takes one, with the pattern to add then.
    folder: &'static str,
    pattern: &'static str,
}

pub const WORKFLOW_KIND: TargetKind = TargetKind {
    probe: "new-workflow.yaml",
    folder: "workflows",
    pattern: "workflows/*.yaml",
};

/// Templates (#1377): ids are nested paths, so the probe is nested and the pattern recursive.
pub const TEMPLATE_KIND: TargetKind = TargetKind {
    probe: "starter/new-template.md",
    folder: "templates",
    pattern: "templates/**/*.md",
};

/// Where a new prompt template goes (#1379): the same rule as a starter's templates.
pub fn template_create_target(patterns: &[String], base_dir: &str) -> Result<CreateTarget> {
    create_target(patterns, base_dir, TEMPLATE_KIND)
}

/// Where a new file goes, or why it cannot be made.
pub type CreateTarget = std::result::Result<WorkflowCreateTarget, &'static str>;

/// The folder a new file is saved in: the literal folder of the first configured pattern that takes
/// a new file there, or the kind's own folder with the pattern to add when none does.
pub fn create_target(patterns: &[String], base_dir: &str, kind: TargetKind) -> Result<CreateTarget> {
    if managed(patterns) {
        return Ok(Err("Workflows from a managed release are read-only here."));
    }
    for pattern in patterns {
        let Some(pattern) = relative_pattern(pattern, base_dir).filter(|pattern| is_glob(pattern)) else {
            continue;
        };
        let literal: Vec<&str> = pattern.split('/').take_while(|segment| !is_glob(segment)).collect();
        let folder = match literal.join("/") {
            folder if folder.is_empty() => ".".to_owned(),
            folder => folder,
        };
        if posix_matches_glob(&node_path::posix::join(&[&folder, kind.probe]), &pattern)? {
            return Ok(Ok(WorkflowCreateTarget::new(folder, true)));
        }
    }
    let covered = covered_by(patterns, &format!("{}/{}", kind.folder, kind.probe), base_dir)?;
    Ok(Ok(WorkflowCreateTarget {
        pattern: (!covered).then(|| kind.pattern.to_owned()),
        ..WorkflowCreateTarget::new(kind.folder.to_owned(), covered)
    }))
}

/// A blank workflow: start, one agent step, end. The agent is the first configured one, else a role
/// validation names.
pub fn blank_workflow(workflow_id: &str, name: &str, agent_id: Option<&str>) -> String {
    let agent = match agent_id {
        Some(id) => format!("{{ id: {} }}", js::quote(id)),
        None => "{ role: builder }".to_owned(),
    };
    let name = js::quote(name);
    format!(
        r#"id: {workflow_id}
name: {name}
version: "{NEW_BASE_VERSION}"
start: start
nodes:
  start: {{ type: start }}
  work:
    type: agent
    name: "Do the work"
    agent: {agent}
    prompt: "Describe what this step should do."
  done: {{ type: end, outcome: success }}
edges:
  - {{ from: start, to: work }}
  - {{ from: work, to: done }}
"#
    )
}

/// A copy of a workflow under a new id and name, comments and all, at the version a publish counts up
/// to 1 from.
pub fn copy_workflow(text: &str, workflow_id: &str, name: &str) -> Result<String> {
    let mut document = Document::parse(text, ParseOptions::default());
    if !document.errors.is_empty() {
        return Err(invalid("The workflow to copy does not parse."));
    }
    document.set("id", workflow_id)?;
    document.set("name", name)?;
    document.set("version", NEW_BASE_VERSION)?;
    Ok(document.write()?)
}

/// A recorded definition written out as a new workflow's file (#2446). A record holds every default
/// filled in; the file leaves out what a load fills in the same way, so it reads as written by hand.
/// What it loads as is checked against the record, so nothing the run had is lost on the way.
pub fn workflow_text(recorded: &WorkflowDefinition, workflow_id: &str, name: &str) -> Result<String> {
    let Json::Object(mut whole) = js::to_value(recorded) else {
        unreachable!("a definition is an object")
    };
    for (key, value) in [("id", workflow_id), ("name", name), ("version", NEW_BASE_VERSION)] {
        whole.insert(key.to_owned(), Json::from(value));
    }
    let mut written = Map::new();
    let mut put = |key: &str, value: Json| written.insert(key.to_owned(), value);
    for key in ["id", "name", "version"] {
        put(key, whole[key].clone());
    }
    for (key, value) in &whole {
        let elsewhere = ["id", "name", "version", "start", "nodes", "edges"].contains(&key.as_str());
        if !elsewhere && value.as_object().is_none_or(|fields| !fields.is_empty()) {
            put(key, value.clone());
        }
    }
    put("start", whole["start"].clone());
    put("nodes", plain_nodes(&whole["nodes"])?);
    put("edges", whole["edges"].clone());
    let text = Document::new(Json::Object(written)).write_with(WriteOptions { line_width: 0 })?;
    if js::to_value(&parse_workflow(&text, "<inline>")?) != Json::Object(whole) {
        return Err(OrreryError::new(
            ErrorCode::Internal,
            "The recorded graph could not be written as a workflow file without changing it.",
        ));
    }
    Ok(text)
}

/// Nodes without the fields a load fills in by itself, nested graphs included.
fn plain_nodes(nodes: &Json) -> Result<Json> {
    let nodes = nodes.as_object().into_iter().flatten();
    nodes.map(|(id, node)| Ok((id.clone(), plain_node(node)?))).collect()
}

fn plain_node(node: &Json) -> Result<Json> {
    let nested = |reference: Option<&mut Json>| -> Result<()> {
        if let Some(nodes) = reference.and_then(|reference| reference.get_mut("graph")?.get_mut("nodes")) {
            *nodes = plain_nodes(nodes)?;
        }
        Ok(())
    };
    let mut plain = node.clone();
    match plain["type"].as_str() {
        Some("loop") => nested(plain.get_mut("body"))?,
        Some("parallel") => {
            let branches = plain.get_mut("branches").and_then(Json::as_object_mut);
            for (_, branch) in branches.into_iter().flatten() {
                nested(Some(branch))?;
            }
            nested(plain.get_mut("forEach").and_then(|each| each.get_mut("body")))?;
        }
        _ => {}
    }
    let whole = NODE_DEF_SCHEMA.parse(&plain)?;
    trim(&mut plain, &mut Vec::new(), &whole);
    // Taking a key out and putting it back moved it last; the record's order is the readable one.
    Ok(in_order_of(node, plain))
}

/// Takes out each key below `path` without which the node still loads as `whole`.
fn trim(node: &mut Json, path: &mut Vec<Step>, whole: &Json) {
    let steps: Vec<Step> = match at(node, path) {
        Json::Object(fields) => fields.keys().cloned().map(Step::Key).collect(),
        Json::Array(items) => (0..items.len()).map(Step::Index).collect(),
        _ => return,
    };
    for step in steps {
        if let Step::Key(key) = &step
            && let Json::Object(fields) = at(node, path)
            && let Some(was) = fields.shift_remove(key)
        {
            if NODE_DEF_SCHEMA.safe_parse(node).is_ok_and(|read| read == *whole) {
                continue;
            }
            if let Json::Object(fields) = at(node, path) {
                fields.insert(key.clone(), was);
            }
            // A nested graph's own nodes were trimmed before.
            if key == "graph" {
                continue;
            }
        }
        path.push(step);
        trim(node, path, whole);
        path.pop();
    }
}

enum Step {
    Key(String),
    Index(usize),
}

fn at<'a>(value: &'a mut Json, path: &[Step]) -> &'a mut Json {
    path.iter().fold(value, |value, step| match step {
        Step::Key(key) => &mut value[key.as_str()],
        Step::Index(index) => &mut value[*index],
    })
}

/// `value` with each object's keys in the order `like` has them.
fn in_order_of(like: &Json, value: Json) -> Json {
    match (like, value) {
        (Json::Object(like), Json::Object(mut fields)) => {
            let kept = like.iter().filter_map(|(key, like)| {
                let value = fields.shift_remove(key)?;
                Some((key.clone(), in_order_of(like, value)))
            });
            kept.collect()
        }
        (Json::Array(like), Json::Array(items)) => {
            let items = items.into_iter().enumerate();
            let items = items.map(|(index, item)| in_order_of(like.get(index).unwrap_or(&Json::Null), item));
            items.collect()
        }
        (_, value) => value,
    }
}
