//! Where a new workflow or template goes, and what a new workflow is made of (#1373).

use orrery_base::{Result, node_path};
use orrery_core::util::glob::posix_matches_glob;
use orrery_js::{json as js, number, regexp};
use orrery_protocol::WorkflowCreateTarget;
use orrery_yaml::{Document, ParseOptions};

use super::NEW_BASE_VERSION;
use crate::refusals::invalid;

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

/// A native path with `/` between its parts.
pub(super) fn slashed(path: &str) -> String {
    path.replace(node_path::SEP, "/")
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
