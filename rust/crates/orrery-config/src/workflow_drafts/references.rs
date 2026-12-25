//! Which steps run a workflow, for a rename to rewrite and a delete to refuse (#1378).

use orrery_base::Result;
use orrery_core::workflow::parse_workflow;
use orrery_js::string::trim;
use orrery_model::workflow::Graph;
use orrery_model::{NodeDef, SubworkflowRef, WorkflowDefinition};
use orrery_protocol::{WorkflowDeleteResult, WorkflowRenameResult};
use orrery_yaml::{Document, Key, Node, ParseOptions, path};

use super::operations::text_at;
use super::target::next_workflow_version;
use crate::refusals::{invalid, one_or};

/// Where one reference to a workflow sits in its file, for a rename to rewrite (#1378).
#[derive(Clone, Debug, PartialEq)]
pub struct RefEdit {
    pub node: String,
    pub path: Vec<Key>,
    /// Set on a quoted `forEach.workflow` literal: the quote it is written with.
    pub quote: Option<char>,
}

/// The nodes that may run a workflow. `uses` name it - a `subworkflow` step, or a loop or parallel
/// body or branch, in inline graphs too; `dynamic` choose a workflow per item at run time
/// (`forEach.workflow`, an expression), so they may name it and cannot be ruled out, unless the
/// expression is a quoted string literal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkflowRefs {
    pub uses: Vec<String>,
    pub dynamic: Vec<String>,
    pub edits: Vec<RefEdit>,
}

/// The nodes of `workflow` that may run `target` (#1378).
pub fn workflow_refs(workflow: &WorkflowDefinition, target: &str) -> WorkflowRefs {
    let mut walk = Walk {
        target,
        found: WorkflowRefs::default(),
    };
    walk.graph(workflow.into(), "", &[]);
    walk.found
}

struct Walk<'a> {
    target: &'a str,
    found: WorkflowRefs,
}

impl Walk<'_> {
    fn graph(&mut self, graph: Graph<'_>, prefix: &str, path: &[Key]) {
        for (id, node) in graph.nodes {
            // An inline graph is addressed as the engine names it: `parent::node`, `parent::node::branch`.
            let at = if prefix.is_empty() {
                id.clone()
            } else {
                format!("{prefix}::{id}")
            };
            let here = |rest: &[Key]| [path, &path!["nodes", id], rest].concat();
            let hit = match node {
                NodeDef::Subworkflow(node) => {
                    let hit = node.workflow == self.target;
                    if hit {
                        self.edit(&at, here(&path!["workflow"]), None);
                    }
                    hit
                }
                NodeDef::Loop(node) => self.reference(&node.body, &at, "", here(&path!["body"])),
                NodeDef::Parallel(node) => {
                    let mut hit = false;
                    for (key, branch) in node.branches.iter().flatten() {
                        hit |= self.reference(branch, &at, key, here(&path!["branches", key]));
                    }
                    if let Some(each) = &node.for_each {
                        if let Some(body) = &each.body {
                            hit |= self.reference(body, &at, "", here(&path!["forEach", "body"]));
                        }
                        if let Some(chosen) = &each.workflow {
                            match literal(chosen) {
                                // Recorded whether or not the node also names the target elsewhere: a rename that
                                // rewrote the known reference would otherwise leave this choice behind.
                                None => self.found.dynamic.push(at.clone()),
                                Some((quote, name)) if name == self.target => {
                                    hit = true;
                                    self.edit(&at, here(&path!["forEach", "workflow"]), Some(quote));
                                }
                                Some(_) => {}
                            }
                        }
                    }
                    hit
                }
                _ => false,
            };
            if hit {
                self.found.uses.push(at);
            }
        }
    }

    fn reference(&mut self, reference: &SubworkflowRef, at: &str, branch: &str, path: Vec<Key>) -> bool {
        let below = |key: &str| [path.as_slice(), &path![key]].concat();
        match reference {
            SubworkflowRef::Workflow(named) if named.workflow == self.target => {
                self.edit(at, below("workflow"), None);
                true
            }
            SubworkflowRef::Workflow(_) => false,
            SubworkflowRef::Graph(inline) => {
                let prefix = if branch.is_empty() {
                    at.to_owned()
                } else {
                    format!("{at}::{branch}")
                };
                self.graph((&inline.graph).into(), &prefix, &below("graph"));
                false
            }
        }
    }

    fn edit(&mut self, node: &str, path: Vec<Key>, quote: Option<char>) {
        self.found.edits.push(RefEdit {
            node: node.to_owned(),
            path,
            quote,
        });
    }
}

/// The quote and the text of an expression that is one quoted string. No backslash: the expression
/// lexer decodes escapes, so only a plain literal is decided here.
fn literal(expression: &str) -> Option<(char, &str)> {
    let expression = trim(expression);
    let quote = expression.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let inner = expression.strip_prefix(quote)?.strip_suffix(quote)?;
    (!inner.contains(['\'', '"', '\\'])).then_some((quote, inner))
}

/// `text` with each reference rewritten to `new_id` and the version counted up, comments kept.
/// Refused unless the result parses and names `new_id` exactly where `text` named the old id.
pub fn rewrite_refs(text: &str, old_id: &str, new_id: &str, path: &str) -> Result<String> {
    let before = parse_workflow(text, path)?;
    let already = workflow_refs(&before, new_id).edits;
    let edits = workflow_refs(&before, old_id).edits;
    let written = |edit: &RefEdit| match edit.quote {
        Some(quote) => format!("{quote}{new_id}{quote}"),
        None => new_id.to_owned(),
    };
    let mut document = Document::parse(text, ParseOptions::default());
    if !document.errors.is_empty() {
        return Err(invalid(format!("{path} does not parse.")));
    }
    for edit in &edits {
        // An alias would rewrite every place sharing that node; refuse rather than guess.
        if matches!(document.get_in(&edit.path), Some(Node::Alias(_))) {
            return Err(invalid(format!(
                "{path} refers to '{old_id}' through a YAML alias at step {}. Change it by hand first.",
                edit.node
            )));
        }
        document.set_in(&edit.path, written(edit))?;
    }
    document.set("version", next_workflow_version(&before.version))?;
    let next = document.write()?;
    let after = parse_workflow(&next, path)?;
    // Field by field: every rewritten path names the new id now, no field names the old one, and
    // the fields naming the new id are exactly the ones that did before plus the rewritten ones.
    let reparsed = Document::parse(&next, ParseOptions::default());
    let left = workflow_refs(&after, old_id).edits;
    let named = workflow_refs(&after, new_id).edits;
    if !left.is_empty()
        || named.len() != already.len() + edits.len()
        || edits
            .iter()
            .any(|edit| text_at(reparsed.get_in(&edit.path)) != Some(written(edit)))
    {
        return Err(invalid(format!(
            "Could not rewrite the references to '{old_id}' in {path}. Change them by hand first."
        )));
    }
    Ok(next)
}

/// Refuses a rename that would leave a reference behind, or that nobody can check.
pub(super) fn renamable(workflow_id: &str, review: &WorkflowRenameResult) -> Result<()> {
    let (chosen, unparsed) = unchecked(&review.unchecked);
    if !chosen.is_empty() {
        let n = chosen.len();
        return Err(invalid(format!(
            "Could not rule out a use of '{workflow_id}' by {}, which {} at run time, so it cannot be updated. \
             Change {} first, then rename.",
            labels(&chosen),
            one_or(n, "chooses its workflow", "choose their workflows"),
            one_or(n, "it", "them"),
        )));
    }
    refuse_unparsed(&unparsed, "rename")?;
    refuse_drafts(review.drafts)
}

/// Refuses a delete that would leave a reference dangling, or that nobody can check.
pub(super) fn deletable(workflow_id: &str, review: &WorkflowDeleteResult) -> Result<()> {
    let (files, uses): (Vec<&String>, Vec<&String>) =
        review.used_by.iter().partition(|r#use| r#use.starts_with("file:"));
    if !files.is_empty() {
        let files: Vec<&str> = files.iter().map(|file| &file["file:".len()..]).collect();
        return Err(invalid(format!(
            "Another file also registers the workflow '{workflow_id}' ({}). Remove the duplicate by hand first.",
            files.join(", ")
        )));
    }
    if !uses.is_empty() {
        return Err(invalid(format!(
            "The workflow '{workflow_id}' is used by {}. Point {} at another workflow first, then delete it.",
            labels(&uses),
            one_or(uses.len(), "it", "them"),
        )));
    }
    let (chosen, unparsed) = unchecked(&review.unchecked);
    if !chosen.is_empty() {
        let n = chosen.len();
        return Err(invalid(format!(
            "Could not rule out a use of '{workflow_id}' by {}, which {} at run time. Change {} first, then delete it.",
            labels(&chosen),
            one_or(n, "chooses its workflow", "choose their workflows"),
            one_or(n, "it", "them"),
        )));
    }
    refuse_unparsed(&unparsed, "delete it")?;
    refuse_drafts(review.drafts)
}

/// The steps that choose a workflow at run time, and the files that do not parse.
fn unchecked(entries: &[String]) -> (Vec<&String>, Vec<&String>) {
    entries.iter().partition(|entry| entry.starts_with("workflow:"))
}

fn refuse_unparsed(files: &[&String], then: &str) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = files.iter().map(|file| file.as_str()).collect();
    Err(invalid(format!(
        "Could not check {} for uses of this workflow, because {} not parse. Repair {} first, then {then}.",
        names.join(", "),
        one_or(files.len(), "it does", "they do"),
        one_or(files.len(), "it", "them"),
    )))
}

fn refuse_drafts(drafts: i64) -> Result<()> {
    let (which, exist, them) = match drafts {
        0 => return Ok(()),
        1 => ("An unpublished draft".to_owned(), "exists", "it"),
        n => (format!("{n} unpublished drafts"), "exist", "them"),
    };
    Err(invalid(format!(
        "{which} of this workflow {exist}. Publish or discard {them} first."
    )))
}

fn labels(uses: &[&String]) -> String {
    let labels: Vec<String> = uses.iter().map(|r#use| use_label(r#use)).collect();
    labels.join(", ")
}

fn use_label(r#use: &str) -> String {
    if let Some(setting) = r#use.strip_prefix("setting:") {
        return format!("the {setting} setting");
    }
    if let Some(step) = r#use.strip_prefix("workflow:") {
        let (id, node) = step.split_once(':').unwrap_or((step, ""));
        return format!("step {node} of {id}");
    }
    r#use.to_owned()
}
