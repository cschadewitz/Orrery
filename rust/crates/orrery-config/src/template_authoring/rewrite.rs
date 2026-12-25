//! Rewriting sources in place: comments, and all that the change does not name, stay as they are.

use indexmap::IndexSet;
use orrery_base::{Json, Result};
use orrery_core::template::{PromptTemplate, parse_prompt_template, rename_partial};
use orrery_core::util::frontmatter::parse_front_matter;
use orrery_core::workflow::parse_workflow;
use orrery_js::json as js;
use orrery_js::regexp;
use orrery_js::string::trim_end;
use orrery_yaml::{Document, Key, Node, Object, ParseOptions, Value};

use super::catalog::{WorkflowSource, selections, step_name};
use crate::refusals::invalid;
use crate::workflow_drafts::target::next_workflow_version;

/// A template's front matter, and the text that it is at the start of.
pub(super) struct Front<'a> {
    text: &'a str,
    /// With the lines around it.
    whole: &'a str,
    yaml: &'a str,
    yaml_at: usize,
}

impl<'a> Front<'a> {
    pub fn of(text: &'a str) -> Option<Self> {
        let found = regexp!(r"^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)").exec(text)?;
        let whole = &text[found.bytes.clone()];
        let yaml = found.get(1)?;
        let yaml_at = whole.find(yaml)?;
        Some(Self {
            text,
            whole,
            yaml: &whole[yaml_at..yaml_at + yaml.len()],
            yaml_at,
        })
    }

    fn document(&self) -> Document {
        Document::parse(self.yaml, ParseOptions::default())
    }

    /// The text with another ID, everything else kept byte for byte. `None` when the ID is not a plain
    /// value, or not one that `is_expected`.
    pub fn with_id(&self, is_expected: impl FnOnce(&str) -> bool, new_id: &str) -> Option<String> {
        let document = self.document();
        let node = document.get("id")?;
        if !document.errors.is_empty() || !node.as_scalar()?.borrow().value.as_str().is_some_and(is_expected) {
            return None;
        }
        let [from, to, _] = node.range()?;
        let (before, after) = (&self.text[..self.yaml_at + from], &self.text[self.yaml_at + to..]);
        Some([before, &js::quote(new_id), after].concat())
    }
}

/// A workflow's text with the uses of a template renamed, and which uses those are:
/// `workflow:step`, and `text:workflow:step` for an include.
pub(super) struct RenamedUses {
    pub text: String,
    pub uses: Vec<String>,
}

/// A workflow's source with every use of template `id` renamed to `new_id`, comments kept, at its
/// next version; `None` when it has none. Refused unless the result parses to exactly the workflow
/// with those uses renamed: a use shared through a YAML alias with other text cannot be rewritten
/// alone.
pub(super) fn rename_uses(source: &WorkflowSource, id: &str, new_id: &str, shown: &str) -> Result<Option<RenamedUses>> {
    let workflow = &source.workflow;
    let mut chosen = selections(workflow);
    chosen.retain(|choice| choice.template_id.as_deref() == Some(id));
    let mut document = Document::parse(&source.text, ParseOptions::default());
    if !document.errors.is_empty() {
        return Err(invalid(format!("{shown} does not parse.")));
    }
    let original = document.to_js()?;
    let mut included = IndexSet::new();
    rename_includes(
        &document,
        &document.contents,
        &mut Vec::new(),
        (id, new_id),
        &mut |step| {
            included.insert(format!("text:{}:{step}", workflow.id));
        },
    )?;
    if chosen.is_empty() && included.is_empty() {
        return Ok(None);
    }
    for choice in &chosen {
        let path: Vec<Key> = choice
            .path
            .iter()
            .map(|part| &**part)
            .chain(["template"])
            .map(Key::from)
            .collect();
        document.set_in(&path, new_id)?;
    }
    let version = next_workflow_version(&workflow.version);
    document.set("version", &*version)?;
    let next = document.write()?;
    // Exactly what was asked for and nothing more: the old data, includes renamed, each chosen
    // template field set, the version counted up.
    let mut expected = renamed_in(original, id, new_id);
    let mut placed = true;
    for choice in &chosen {
        let step = choice
            .path
            .iter()
            .try_fold(&mut expected, |at, part| at.as_object_mut()?.get_mut(part));
        match step.and_then(Value::as_object_mut) {
            Some(step) => step.insert("template", new_id),
            None => placed = false,
        }
    }
    if let Some(workflow) = expected.as_object_mut() {
        workflow.insert("version", version);
    }
    let after = parse_workflow(&next, &source.path)
        .ok()
        .and_then(|_| Document::parse(&next, ParseOptions::default()).to_js().ok());
    if !placed || after != Some(expected) {
        return Err(invalid(format!(
            "{shown} uses {id} through a YAML alias or in a way that cannot be rewritten alone. Change it by hand \
             first."
        )));
    }
    let chosen = chosen
        .iter()
        .map(|choice| format!("{}:{}", workflow.id, choice.node_id));
    Ok(Some(RenamedUses {
        text: next,
        uses: chosen.chain(included).collect(),
    }))
}

/// Renames the includes in every text below a node, and names the step that each one is in.
fn rename_includes(
    document: &Document,
    node: &Node,
    at: &mut Vec<String>,
    (id, new_id): (&str, &str),
    renamed_in: &mut impl FnMut(String),
) -> Result<()> {
    match node {
        Node::Scalar(scalar) => {
            let renamed = scalar
                .borrow()
                .value
                .as_str()
                .map(|text| rename_partial(text, id, new_id));
            if let Some(renamed) = renamed.filter(|renamed| renamed.count > 0) {
                scalar.borrow_mut().value = renamed.text.into();
                renamed_in(step_at(at));
            }
        }
        Node::Map(map) => {
            for pair in &map.borrow().items {
                let key = match (&pair.key, pair.key_value()) {
                    (_, Some(key)) => key.to_js_string(),
                    (Node::Alias(alias), None) => format!("*{}", alias.borrow().source),
                    (key, None) => js::stringify(&document.node_to_js(key)?.into_json()),
                };
                at.push(key);
                rename_includes(document, &pair.value, at, (id, new_id), renamed_in)?;
                at.pop();
            }
        }
        Node::Seq(seq) => {
            for (index, item) in seq.borrow().items.iter().enumerate() {
                at.push(index.to_string());
                rename_includes(document, item, at, (id, new_id), renamed_in)?;
                at.pop();
            }
        }
        _ => {}
    }
    Ok(())
}

/// The step a YAML path is inside, named as `selections` names it, or the dotted path outside any step.
fn step_at(path: &[String]) -> String {
    match path.iter().rposition(|part| part == "nodes") {
        Some(nodes) if nodes + 1 < path.len() => step_name(path[..nodes + 2].iter().map(|part| &**part)),
        _ => path.join("."),
    }
}

/// A value with every string's partial includes of `id` renamed, at any depth: what a rewrite must
/// produce. An object with a class of its own, such as a date, comes out as one of its fields, so a
/// workflow that holds one is never rewritten.
fn renamed_in(value: Value, id: &str, new_id: &str) -> Value {
    match value {
        Value::String(text) => rename_partial(&text, id, new_id).text.into(),
        Value::Array(items) => Value::Array(items.into_iter().map(|item| renamed_in(item, id, new_id)).collect()),
        Value::Object(fields) => {
            let mut renamed = Object::new();
            for (key, field) in fields {
                renamed.insert(key, renamed_in(field, id, new_id));
            }
            Value::Object(renamed)
        }
        Value::Date(_) | Value::Set(_) | Value::Map(_) => Value::Object(Object::new()),
        Value::Bytes(bytes) => {
            let bytes = bytes.iter().enumerate();
            Value::Object(bytes.map(|(at, byte)| (at.to_string(), f64::from(*byte))).collect())
        }
        value => value,
    }
}

/// Whether any text in parsed data includes a template, at any depth.
pub(super) fn includes(value: &Json, id: &str) -> bool {
    match value {
        Json::String(text) => rename_partial(text, id, id).count > 0,
        Json::Array(items) => items.iter().any(|item| includes(item, id)),
        Json::Object(fields) => fields.values().any(|field| includes(field, id)),
        _ => false,
    }
}

/// A template's source with its body's `{{> id}}` includes renamed, the front matter kept byte for byte.
pub(super) fn rename_in_body(text: &str, id: &str, new_id: &str, shown: &str) -> Result<String> {
    let head = Front::of(text).map_or("", |front| front.whole);
    let renamed = rename_partial(&text[head.len()..], id, new_id);
    let next = format!("{head}{}", renamed.text);
    let before = parse_prompt_template(text, None)?;
    let expected = PromptTemplate {
        body: rename_partial(&before.body, id, new_id).text,
        ..before
    };
    if renamed.count == 0 || parse_prompt_template(&next, None).ok() != Some(expected) {
        return Err(invalid(format!(
            "Could not rewrite the includes of {id} in {shown}. Change them by hand first."
        )));
    }
    Ok(next)
}

/// A template's source with its front matter `id` replaced in place, everything else kept byte for byte.
pub(super) fn with_id(text: &str, id: &str, new_id: &str, shown: &str) -> Result<String> {
    let Some(front) = Front::of(text) else {
        return Err(invalid(format!("{shown} has no front matter to carry the new ID.")));
    };
    let Some(next) = front.with_id(|old| old == id, new_id) else {
        return Err(invalid(format!(
            "The ID in {shown} is not a plain value that can be rewritten. Change it by hand first."
        )));
    };
    let expected = PromptTemplate {
        id: new_id.to_owned(),
        ..parse_prompt_template(text, None)?
    };
    // A template tells of a set or an ordered map only that it is one; an ID may be in it by its anchor.
    let others = |text: &str| {
        let mut fields = parse_front_matter(text).ok()?.data;
        fields.shift_remove("id");
        Some(fields)
    };
    if parse_prompt_template(&next, None).ok() != Some(expected) || others(&next) != others(text) {
        return Err(invalid(format!(
            "Could not rewrite the ID in {shown}. Change it by hand first."
        )));
    }
    Ok(next)
}

/// A use as people read it: `workflow:step` becomes "step S of workflow W", `template:id` "template id".
pub(super) fn use_label(used_by: &str) -> String {
    if let Some(id) = used_by.strip_prefix("template:") {
        return format!("template {id}");
    }
    match used_by.split_once(':') {
        Some((workflow, step)) => format!("step {step} of workflow {workflow}"),
        None => used_by.to_owned(),
    }
}

/// A new template's front matter, with its id and name.
fn new_front(id: &str, name: &str) -> String {
    format!(
        "---\n\
         id: {}\n\
         name: {}\n\
         version: \"1\"\n\
         # Artifact kinds this prompt reads, such as spec; each is artifacts.<kind>.content in the body.\n\
         requires: []\n\
         ---\n",
        js::quote(id),
        js::quote(name),
    )
}

/// A new template's source: front matter with its id and name, and a body to replace.
pub(super) fn skeleton(id: &str, name: &str) -> String {
    let front = new_front(id, name);
    format!("{front}Describe what the agent should do in this step, what it should read and what it should produce.\n")
}

/// A copy of `text` under a new id and name: the front matter's `id` and `name` are replaced,
/// or added, and everything else is kept, comments included. Without front matter, the copy
/// gets the skeleton's and the whole text is its body.
pub(super) fn with_identity(text: &str, id: &str, name: &str) -> Result<String> {
    let Some(front) = Front::of(text) else {
        return Ok(new_front(id, name) + text);
    };
    let mut document = front.document();
    if !document.errors.is_empty() || !document.contents.is_collection() {
        return Err(invalid(
            "The template to copy has front matter that cannot carry a new ID. Repair it first.",
        ));
    }
    document.set("id", id)?;
    document.set("name", name)?;
    let newline = if front.whole.contains("\r\n") { "\r\n" } else { "\n" };
    let yaml = trim_end(&document.write()?).replace('\n', newline);
    let body = &text[front.whole.len()..];
    Ok(format!("---{newline}{yaml}{newline}---{newline}{body}"))
}
