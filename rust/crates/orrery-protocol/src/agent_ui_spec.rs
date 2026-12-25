//! Agent-designed UI: view spec v1 and its validator, from packages/protocol/src/agent-ui-spec.ts
//! (#1965, ADR 0016).
//!
//! A view spec is one JSON object: `spec` (its version), `title`, an optional `summary`, `data`
//! (binding id to `{ source, params?, limit? }`) and `root`, a tree of nodes. A node is
//! `{ id, kind, ...props, children? }`: `kind` is an id from the component catalog and the other keys
//! are exactly that kind's props. Everything is strict, so a key no schema names (`style`, `class`,
//! `html`, `href`, `src`, an `on*` handler, an expression) is an error, never passed through. A node
//! refers to data by binding id and to a value by field name; there is no way to compute, format,
//! concatenate or branch.
//!
//! [`validate_ui_spec`] is the one validator: the daemon runs it before a spec is stored and again when
//! one is read. It is pure and never fails, whatever it is handed. It answers the spec as it read it,
//! or a bounded list of issues `{ path, code, message }` that an agent can act on.
//!
//! Versions. `spec.major` must be this build's. A higher `spec.minor` may carry kinds and sources this
//! build does not know: a writer (the daemon) refuses such a spec, and a reader that asks for
//! [`NewerMinor::Placeholder`] keeps each unknown node as a `$placeholder` node and each unknown source
//! as an opaque binding, which the daemon answers `unavailable`. Nothing is guessed.
//!
//! Spec 1.1 (#1976) added `timeline`, `workflow-graph` and `dependency-graph` and four sources. A spec
//! uses one only when its own `spec.minor` is at least the minor it arrived in (`spec-version`
//! otherwise): the minor a spec states is then true, which is what lets a reader one minor behind keep
//! placeholders for those nodes instead of refusing the whole spec.

mod checks;
mod read;
mod warnings;

use indexmap::IndexMap;
use orrery_js::{json, string};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::agent_ui_catalog::{
    UI_COMPONENT_KINDS, UI_KIND_PATTERN, UiDataShape, UiDataSourceDefinition, ui_component, ui_data_source,
};
use crate::agent_ui_limits::{UI_LIMITS, UI_SPEC_VERSION, canonical_json, ui_inert_text_within};
pub use crate::generated::agent_ui_spec::*;

/// An issue as this build's validator writes it: its code is one of `UI_SPEC_ISSUE_CODES`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UiSpecIssue {
    /// Where: `root.children[2].columns[0].as`, `data.active.params.status`, or empty for the whole
    /// spec.
    pub path: String,
    pub code: UiSpecIssueCode,
    /// One plain sentence. Anything echoed from the spec is cut and made inert first.
    pub message: String,
}

impl From<UiSpecIssue> for UiSpecIssueRead {
    fn from(issue: UiSpecIssue) -> Self {
        Self {
            path: issue.path,
            code: issue.code.as_str().to_owned(),
            message: issue.message,
        }
    }
}

/// What the validator makes of a spec that is one.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidUiSpec {
    pub spec: UiReadSpec,
    /// Advice that does not refuse the spec (sentence case, no emoji).
    pub warnings: Vec<UiSpecIssue>,
}

/// What to do with a spec whose `minor` is newer than this build's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewerMinor {
    /// A writer's answer: a `spec-version` issue.
    #[default]
    Refuse,
    /// A reader's: unknown kinds become `$placeholder` nodes and unknown sources stay opaque;
    /// everything this build does know is still checked in full.
    Placeholder,
}

#[derive(Default)]
struct Issues {
    list: Vec<UiSpecIssue>,
    dropped: usize,
}

impl Issues {
    fn add(&mut self, path: &str, code: UiSpecIssueCode, message: &str) {
        if self.list.len() as i64 >= UI_LIMITS.issues - 1 {
            self.dropped += 1;
            return;
        }
        self.list.push(UiSpecIssue {
            path: string::slice(path, 0, Some(400)),
            code,
            message: ui_inert_text_within(message, 400),
        });
    }

    fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn done(mut self) -> Vec<UiSpecIssue> {
        if self.dropped > 0 {
            let were = if self.dropped == 1 { "issue was" } else { "issues were" };
            self.list.push(UiSpecIssue {
                path: String::new(),
                code: UiSpecIssueCode::TooManyIssues,
                message: format!("{} more {were} found; fix these first", self.dropped),
            });
        }
        self.list
    }
}

/// The issue that ended the reading is already in the list.
struct Fatal;

/// A string from the spec, safe to put in a message: inert, cut, quoted.
fn show(text: &str) -> String {
    json::quote(&ui_inert_text_within(text, 40))
}

fn list<T: AsRef<str>>(values: impl IntoIterator<Item = T>) -> String {
    let mut out = String::new();
    for value in values {
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(value.as_ref());
    }
    out
}

/// `path.key`, or `path.?` for a key that is not a plain word.
fn at_key(path: &str, key: &str) -> String {
    let key = if orrery_js::regexp!("^[A-Za-z0-9_$-]{1,64}$").test(key) {
        key
    } else {
        "?"
    };
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

// ---------------------------------------------------------------- reading untrusted JSON

const FORBIDDEN_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];
/// No valid spec nests JSON this deep (8 node levels, each a few levels of JSON).
const MAX_JSON_DEPTH: usize = 48;
/// No spec under the byte limit holds more values than this.
const MAX_JSON_VALUES: usize = UI_LIMITS.spec_bytes as usize;

/// Walks the input before anything else reads it: no forbidden key; bounded in depth, in values and in
/// total string length, so nothing after this can be made to do unbounded work.
struct Scan<'a> {
    values: usize,
    chars: usize,
    issues: &'a mut Issues,
}

impl Scan<'_> {
    fn fail(&mut self, code: UiSpecIssueCode, message: &str) -> Result<(), Fatal> {
        self.issues.add("", code, message);
        Err(Fatal)
    }

    fn too_large(&mut self) -> Result<(), Fatal> {
        let message = format!("a spec is at most {} bytes of JSON", UI_LIMITS.spec_bytes);
        self.fail(UiSpecIssueCode::TooLarge, &message)
    }

    fn text(&mut self, text: &str) -> Result<(), Fatal> {
        self.chars += string::len(text);
        if self.chars > UI_LIMITS.spec_bytes as usize {
            self.too_large()?;
        }
        Ok(())
    }

    fn visit(&mut self, value: &Value, depth: usize) -> Result<(), Fatal> {
        self.values += 1;
        if self.values > MAX_JSON_VALUES {
            self.too_large()?;
        }
        if depth > MAX_JSON_DEPTH {
            let message = format!("a spec nests at most {} levels of components", UI_LIMITS.depth);
            self.fail(UiSpecIssueCode::TooDeep, &message)?;
        }
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
            Value::String(text) => self.text(text),
            Value::Array(items) => items.iter().try_for_each(|item| self.visit(item, depth + 1)),
            Value::Object(fields) => fields.iter().try_for_each(|(name, item)| {
                if FORBIDDEN_KEYS.contains(&name.as_str()) {
                    let message = format!("{} is not allowed as a key anywhere in a spec", show(name));
                    self.fail(UiSpecIssueCode::ForbiddenKey, &message)?;
                }
                self.text(name)?;
                self.visit(item, depth + 1)
            }),
        }
    }
}

/// Counts the tree and bounds its depth before any schema walks it, and replaces each node of a kind
/// this build does not know with a `$placeholder` (reporting it unless a newer minor explains it).
struct PrepareTree<'a> {
    nodes: i64,
    lenient: bool,
    issues: &'a mut Issues,
}

impl PrepareTree<'_> {
    fn visit(&mut self, node: &Value, path: &str, depth: i64) -> Result<Value, Fatal> {
        let Value::Object(fields) = node else {
            return Ok(node.clone());
        };
        self.nodes += 1;
        if self.nodes > UI_LIMITS.nodes {
            let message = format!("a view has at most {} components", UI_LIMITS.nodes);
            self.issues.add("root", UiSpecIssueCode::TooManyNodes, &message);
            return Err(Fatal);
        }
        if depth > UI_LIMITS.depth {
            let message = format!("components nest at most {} levels, the root included", UI_LIMITS.depth);
            self.issues.add(path, UiSpecIssueCode::TooDeep, &message);
            return Err(Fatal);
        }
        if let Some(Value::String(kind)) = fields.get("kind")
            && ui_component(kind).is_none()
        {
            let well_formed = UI_KIND_PATTERN.test(kind);
            if !(self.lenient && well_formed) {
                let message = format!(
                    "{} is not a component kind; the catalog has {}",
                    show(kind),
                    list(UI_COMPONENT_KINDS)
                );
                self.issues
                    .add(&format!("{path}.kind"), UiSpecIssueCode::UnknownKind, &message);
            }
            let mut placeholder = Map::new();
            if let Some(id) = fields.get("id") {
                placeholder.insert("id".into(), id.clone());
            }
            placeholder.insert("kind".into(), UI_PLACEHOLDER_KIND.into());
            let of = if well_formed { kind.as_str() } else { "unknown" };
            placeholder.insert("of".into(), of.into());
            return Ok(Value::Object(placeholder));
        }
        let mut prepared = Map::new();
        for (key, value) in fields {
            let value = match value {
                Value::Array(children) if key == "children" => Value::Array(
                    children
                        .iter()
                        .enumerate()
                        .map(|(index, child)| self.visit(child, &format!("{path}.children[{index}]"), depth + 1))
                        .collect::<Result<_, _>>()?,
                ),
                _ => value.clone(),
            };
            prepared.insert(key.clone(), value);
        }
        Ok(Value::Object(prepared))
    }
}

// ---------------------------------------------------------------- the tree

/// The fields every node has are on [`UiReadNode`] itself; this is what only some have.
impl UiReadNode {
    pub fn children(&self) -> &[UiReadNode] {
        match self {
            Self::Stack(node) => &node.children,
            Self::Grid(node) => &node.children,
            Self::Section(node) => &node.children,
            Self::Note(_)
            | Self::Stat(_)
            | Self::StatusCounts(_)
            | Self::BarList(_)
            | Self::Table(_)
            | Self::List(_)
            | Self::KeyValue(_)
            | Self::Timeline(_)
            | Self::WorkflowGraph(_)
            | Self::DependencyGraph(_)
            | Self::Placeholder(_) => &[],
        }
    }
}

/// A node with its place in the tree. The root is `root`, at depth 1.
#[derive(Clone, Debug, PartialEq)]
pub struct UiNodeEntry<'a> {
    pub node: &'a UiReadNode,
    pub path: String,
    pub depth: usize,
}

/// Every node of a spec with its path, parents first.
pub fn ui_nodes(root: &UiReadNode) -> impl Iterator<Item = UiNodeEntry<'_>> {
    let mut stack = vec![UiNodeEntry {
        node: root,
        path: "root".to_owned(),
        depth: 1,
    }];
    std::iter::from_fn(move || {
        let entry = stack.pop()?;
        let children = entry.node.children().iter().enumerate().rev();
        stack.extend(children.map(|(index, node)| UiNodeEntry {
            node,
            path: format!("{}.children[{index}]", entry.path),
            depth: entry.depth + 1,
        }));
        Some(entry)
    })
}

/// The most rows `node` can draw from the bindings in `data`: what the render budget
/// (`UI_LIMITS.drawn_rows`) sums. A `table` or `list` draws its binding's `limit`, or the source's
/// default when it names none; a `bar-list` or `status-counts` the most groups the source answers; a
/// `key-value` its pairs; a `stat` one. Of spec 1.1 (#1976), a `timeline` draws a row a bucket, and a
/// `workflow-graph` or `dependency-graph` draws its nodes and its edges, counted like a table's rows; a
/// step overlay marks nodes already counted. Layout, prose and a `$placeholder` draw none. A binding
/// whose source this build does not know (a newer minor) counts as the most any source may answer. A
/// renderer caps what it draws for a node at this number, so a daemon that answers more rows than the
/// spec asked for cannot spend more than the budget.
pub fn ui_node_drawn_rows(node: &UiReadNode, data: &IndexMap<String, UiBinding>) -> i64 {
    // The rows one `rows` binding may answer: its `limit`, or the source's default, never past the
    // source's most.
    let rows_of = |id: &str| -> i64 {
        let Some(bound) = data.get(id) else { return 0 };
        let rows = ui_data_source(&bound.source).and_then(|source| source.shape(UiDataShape::Rows));
        let max = rows.and_then(|rows| rows.max).unwrap_or(UI_LIMITS.rows);
        let asked = bound.limit.or(rows.and_then(|rows| rows.default)).unwrap_or(max);
        asked.min(max)
    };
    let groups_of = |id: &str| -> i64 {
        let Some(bound) = data.get(id) else { return 0 };
        let groups = ui_data_source(&bound.source).and_then(|source| source.shape(UiDataShape::Groups));
        groups
            .and_then(|groups| groups.max)
            .unwrap_or(UI_LIMITS.groups)
            .min(UI_LIMITS.groups)
    };
    match node {
        UiReadNode::Table(node) => rows_of(&node.data),
        UiReadNode::List(node) => rows_of(&node.data),
        UiReadNode::Timeline(node) => rows_of(&node.data),
        UiReadNode::WorkflowGraph(node) => rows_of(&node.nodes) + rows_of(&node.edges),
        UiReadNode::DependencyGraph(node) => rows_of(&node.items) + rows_of(&node.edges),
        UiReadNode::BarList(node) => groups_of(&node.data),
        UiReadNode::StatusCounts(node) => groups_of(&node.data),
        UiReadNode::KeyValue(node) => node.pairs.len() as i64,
        UiReadNode::Stat(_) => 1,
        UiReadNode::Stack(_)
        | UiReadNode::Grid(_)
        | UiReadNode::Section(_)
        | UiReadNode::Note(_)
        | UiReadNode::Placeholder(_) => 0,
    }
}

/// A data source a spec reads: what an approval card lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiSpecSource<'a> {
    pub binding: &'a str,
    pub source: &'a str,
    /// The permission the source needs; absent for a source this build does not know.
    pub permission: Option<&'static str>,
}

/// The data sources a valid spec reads, with the permission each needs.
pub fn ui_spec_sources(data: &IndexMap<String, UiBinding>) -> impl Iterator<Item = UiSpecSource<'_>> {
    data.iter().map(|(binding, bound)| UiSpecSource {
        binding,
        source: &bound.source,
        permission: ui_data_source(&bound.source).map(|source| source.permission),
    })
}

/// Whether a binding's params fit its source's strict schema. Read them with the source's generated
/// type then (`UiDataSourcesRunsListParams` and so on).
pub fn ui_params_fit(source: &UiDataSourceDefinition, params: Option<&IndexMap<String, Value>>) -> bool {
    let mut issues = Issues::default();
    read::params(source, params, "", &mut issues);
    issues.is_empty()
}

// ---------------------------------------------------------------- the validator

/// The integer a JSON number is, as JavaScript sees one: a number has one type there.
fn integer(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|number| orrery_js::number::is_integer(*number))
}

fn validate(input: Option<&Value>, newer_minor: NewerMinor, issues: &mut Issues) -> Result<ValidUiSpec, Fatal> {
    let Some(input) = input else {
        let message = "a spec is plain JSON: objects, arrays, strings, numbers, booleans";
        issues.add("", UiSpecIssueCode::NotJson, message);
        return Err(Fatal);
    };
    Scan {
        values: 0,
        chars: 0,
        issues,
    }
    .visit(input, 0)?;
    let Value::Object(fields) = input else {
        let message = "a view spec is a JSON object with spec, title, data and root";
        issues.add("", UiSpecIssueCode::Invalid, message);
        return Err(Fatal);
    };
    if string::byte_len(&canonical_json(input)) as i64 > UI_LIMITS.spec_bytes {
        let message = format!("a spec is at most {} bytes of JSON", UI_LIMITS.spec_bytes);
        issues.add("", UiSpecIssueCode::TooLarge, &message);
        return Err(Fatal);
    }

    // The version decides how everything after it is read, so it is settled first.
    let mut lenient = false;
    if let Some(Value::Object(version)) = fields.get("spec")
        && let (Some(major), Some(minor)) = (integer(version.get("major")), integer(version.get("minor")))
    {
        if major != UI_SPEC_VERSION.major as f64 {
            let message = format!("this build reads spec major {} only", UI_SPEC_VERSION.major);
            issues.add("spec.major", UiSpecIssueCode::SpecVersion, &message);
            return Err(Fatal);
        }
        if minor > UI_SPEC_VERSION.minor as f64 {
            if newer_minor != NewerMinor::Placeholder {
                let message = format!(
                    "this build writes spec {}.{}; a newer minor is not accepted",
                    UI_SPEC_VERSION.major, UI_SPEC_VERSION.minor
                );
                issues.add("spec.minor", UiSpecIssueCode::SpecVersion, &message);
                return Err(Fatal);
            }
            lenient = true;
        }
    }

    if let Some(Value::Object(data)) = fields.get("data")
        && data.len() as i64 > UI_LIMITS.bindings
    {
        let message = format!("a view has at most {} bindings", UI_LIMITS.bindings);
        issues.add("data", UiSpecIssueCode::TooManyBindings, &message);
        return Err(Fatal);
    }

    let mut prepared = fields.clone();
    if let Some(root) = fields.get("root") {
        let mut tree = PrepareTree {
            nodes: 0,
            lenient,
            issues,
        };
        prepared.insert("root".into(), tree.visit(root, "root", 1)?);
    }
    read::envelope(&prepared, issues);
    if !issues.is_empty() {
        return Err(Fatal);
    }
    let Ok(spec) = json::from_value::<UiReadSpec>(Value::Object(prepared)) else {
        // `read` takes nothing the type does not.
        issues.add("", UiSpecIssueCode::NotJson, "the spec could not be read as plain JSON");
        return Err(Fatal);
    };

    let mut bound = checks::bindings(&spec, lenient, issues);
    checks::tree(&spec, &mut bound, issues);
    if !issues.is_empty() {
        return Err(Fatal);
    }
    let warnings = warnings::of(&spec);
    Ok(ValidUiSpec { spec, warnings })
}

/// Validate a view spec. Pure; answers for any `input`, `None` being a value that is not there. See the
/// module's comment for what is checked and how versions are read.
pub fn validate_ui_spec<'a>(
    input: impl Into<Option<&'a Value>>,
    newer_minor: NewerMinor,
) -> Result<ValidUiSpec, Vec<UiSpecIssue>> {
    let mut issues = Issues::default();
    validate(input.into(), newer_minor, &mut issues).map_err(|Fatal| issues.done())
}

#[cfg(test)]
mod tests;
