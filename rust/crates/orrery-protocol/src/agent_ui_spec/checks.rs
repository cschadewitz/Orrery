//! What a spec's schema cannot say: that each binding fits its source, that each node names a binding
//! and a field that are there and that it can draw, and the bounds over the whole view.

use std::collections::HashSet;

use indexmap::IndexMap;
use serde_json::Value;

use super::{Issues, UiReadNode, UiReadSpec, UiSpecIssueCode as Code, list, read, show, ui_node_drawn_rows};
use crate::agent_ui_catalog::{
    UI_DEPENDENCY_GRAPH_SUBJECT, UI_WORKFLOW_GRAPH_SUBJECT, UiDataShape, UiDataSourceDefinition, UiFieldRef,
    UiFieldType, UiIdKind, UiNeededField, UiPresentation, UiShapeDefinition, UiValueRef, ui_component, ui_data_source,
    ui_needed_fields,
};
use crate::agent_ui_limits::{UI_COUNT_FIELD, UI_LIMITS, UI_SPEC_VERSION};

pub(super) struct Bound<'a> {
    /// `None`: the binding's source is from a newer minor, so nothing about it can be checked.
    source: Option<&'static UiDataSourceDefinition>,
    source_id: &'a str,
    /// The binding's params as the spec wrote them.
    params: Option<&'a IndexMap<String, Value>>,
    used: bool,
}

fn since(what: &str, minor: i64) -> String {
    format!(
        "{what} arrived in spec {}.{minor}; a spec that uses it says spec.minor {minor}",
        UI_SPEC_VERSION.major
    )
}

pub(super) fn bindings<'a>(spec: &'a UiReadSpec, lenient: bool, issues: &mut Issues) -> IndexMap<&'a str, Bound<'a>> {
    let mut bound = IndexMap::new();
    for (id, binding) in &spec.data {
        let path = format!("data.{id}");
        let source = ui_data_source(&binding.source);
        let entry = Bound {
            source,
            source_id: &binding.source,
            params: binding.params.as_ref(),
            used: false,
        };
        bound.insert(id.as_str(), entry);
        let Some(source) = source else {
            if !lenient {
                let message = format!("{} is not a data source in the catalog", show(&binding.source));
                issues.add(&format!("{path}.source"), Code::UnknownSource, &message);
            }
            continue;
        };
        if source.since > spec.spec.minor {
            let message = since(source.id, source.since);
            issues.add(&format!("{path}.source"), Code::SpecVersion, &message);
        }
        read::params(source, binding.params.as_ref(), &format!("{path}.params"), issues);
        if let Some(limit) = binding.limit {
            let max = source.shape(UiDataShape::Rows).and_then(|rows| rows.max);
            let message = match max {
                None => format!("{} answers no rows, so it takes no limit", source.id),
                Some(max) if limit > max => format!("{} answers at most {max} rows", source.id),
                Some(_) => continue,
            };
            issues.add(&format!("{path}.limit"), Code::LimitNotAllowed, &message);
        }
    }
    bound
}

/// The checks a node's references to data go through.
struct DataChecks<'a, 'b> {
    bound: &'b mut IndexMap<&'a str, Bound<'a>>,
    issues: &'b mut Issues,
}

impl DataChecks<'_, '_> {
    /// The shape `shape` of binding `id`, used by the node at `path`; `None` when it cannot be checked.
    fn shape(&mut self, id: &str, shape: UiDataShape, path: &str, kind: &str) -> Option<&'static UiShapeDefinition> {
        let Some(binding) = self.bound.get_mut(id) else {
            let message = format!("{} is not a binding in data", show(id));
            self.issues.add(path, Code::UnknownBinding, &message);
            return None;
        };
        binding.used = true;
        let source = binding.source?;
        let definition = source.shape(shape);
        if definition.is_none() {
            let message = format!(
                "a {kind} draws {shape}, and {} answers {}",
                binding.source_id,
                list(source.shapes.iter().map(|(shape, _)| shape.as_str()))
            );
            self.issues.add(path, Code::WrongDataShape, &message);
        }
        definition
    }

    /// The field `name` of `shape`, optionally of one of `types`.
    fn field(
        &mut self,
        shape: Option<&'static UiShapeDefinition>,
        name: &str,
        path: &str,
        types: Option<&[UiFieldType]>,
    ) -> Option<UiFieldType> {
        let shape = shape?;
        let Some(definition) = shape.field(name) else {
            let message = format!(
                "{} is not a field here; it has {}",
                show(name),
                list(shape.fields.iter().map(|field| field.name))
            );
            self.issues.add(path, Code::UnknownField, &message);
            return None;
        };
        if let Some(types) = types
            && !types.contains(&definition.r#type)
        {
            let message = format!(
                "{name} is a {} field; this takes {}",
                definition.r#type,
                list(types.iter().map(|r#type| r#type.as_str()))
            );
            self.issues.add(path, Code::WrongFieldType, &message);
        }
        Some(definition.r#type)
    }

    /// The field that the slot at `path` names, presented `as`.
    fn presented(
        &mut self,
        shape: Option<&'static UiShapeDefinition>,
        name: &str,
        r#as: Option<UiPresentation>,
        path: &str,
        types: Option<&[UiFieldType]>,
    ) {
        let Some(r#type) = self.field(shape, name, &format!("{path}.field"), types) else {
            return;
        };
        let allowed = r#type.presentations();
        if let Some(r#as) = r#as
            && !allowed.contains(&r#as)
        {
            let message = format!(
                "{name} is a {type} field, shown as {}, not as {as}",
                list(allowed.iter().map(|presentation| presentation.as_str()))
            );
            self.issues
                .add(&format!("{path}.as"), Code::PresentationNotAllowed, &message);
        }
    }

    fn reference(
        &mut self,
        shape: Option<&'static UiShapeDefinition>,
        reference: &UiFieldRef,
        path: &str,
        types: Option<&[UiFieldType]>,
    ) {
        self.presented(shape, &reference.field, reference.r#as, path, types);
    }

    /// The rows of binding `id`, which the slot at `path` of a `kind` needs to hold `needed`: each field
    /// present, of its type, and for an id naming that kind of object.
    fn rows_with(&mut self, id: &str, needed: &[UiNeededField], path: &str, kind: &str) {
        let Some(rows) = self.shape(id, UiDataShape::Rows, path, kind) else {
            return;
        };
        let missing: Vec<&UiNeededField> = needed
            .iter()
            .filter(|want| {
                rows.field(want.name).is_none_or(|has| {
                    has.r#type != want.r#type || (want.id_kind.is_some() && has.id_kind != want.id_kind)
                })
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        let say = |want: &UiNeededField| {
            let what = want.id_kind.map_or(want.r#type.as_str(), UiIdKind::as_str);
            format!("{} ({what})", want.name)
        };
        let message = format!(
            "this slot of a {kind} needs rows with {}; {} has no {}",
            list(needed.iter().map(say)),
            self.bound.get(id).map_or("", |binding| binding.source_id),
            list(missing.into_iter().map(say))
        );
        self.issues.add(path, Code::WrongDataShape, &message);
    }

    /// Two bindings that draw one object name the same one: the `param` of both is equal.
    fn same_subject(&mut self, a: &str, b: &str, param: &str, path: &str, kind: &str) {
        let named = |id: &str| -> Option<&str> {
            let binding = self.bound.get(id)?;
            binding.source?;
            binding.params?.get(param)?.as_str()
        };
        if let (Some(one), Some(other)) = (named(a), named(b))
            && one != other
        {
            let message = format!("the two bindings of a {kind} name the same {param}; these name two");
            self.issues.add(path, Code::Invalid, &message);
        }
    }

    /// A stat's `value` or `of`: a count field of a record, or `$count` of rows.
    fn count(&mut self, reference: &UiValueRef, path: &str) {
        let data = format!("{path}.data");
        if reference.field == UI_COUNT_FIELD {
            self.shape(&reference.data, UiDataShape::Rows, &data, "stat's $count");
            return;
        }
        let record = self.shape(&reference.data, UiDataShape::Record, &data, "stat");
        let types = Some(&[UiFieldType::Count][..]);
        self.field(record, &reference.field, &format!("{path}.field"), types);
    }

    fn node(&mut self, node: &UiReadNode, path: &str) {
        let kind = node.kind();
        let at = |slot: &str| format!("{path}.{slot}");
        match node {
            UiReadNode::Stat(node) => {
                self.count(&node.value, &at("value"));
                if let Some(of) = &node.of {
                    self.count(of, &at("of"));
                }
            }
            UiReadNode::StatusCounts(node) => {
                let groups = self.shape(&node.data, UiDataShape::Groups, &at("data"), kind);
                if let Some(key) = groups.and_then(|groups| groups.key) {
                    self.field(groups, key, &at("data"), Some(&[UiFieldType::Status]));
                }
            }
            UiReadNode::BarList(node) => {
                let groups = self.shape(&node.data, UiDataShape::Groups, &at("data"), kind);
                self.reference(groups, &node.label, &at("label"), None);
                self.field(
                    groups,
                    &node.value.field,
                    &at("value.field"),
                    Some(&[UiFieldType::Count]),
                );
            }
            UiReadNode::Table(node) => {
                let rows = self.shape(&node.data, UiDataShape::Rows, &at("data"), kind);
                for (index, column) in node.columns.iter().enumerate() {
                    self.presented(
                        rows,
                        &column.field,
                        column.r#as,
                        &at(&format!("columns[{index}]")),
                        None,
                    );
                }
            }
            UiReadNode::List(node) => {
                let rows = self.shape(&node.data, UiDataShape::Rows, &at("data"), kind);
                self.reference(rows, &node.primary, &at("primary"), None);
                if let Some(status) = &node.status {
                    // `UI_LIST_STATUS_TYPES`
                    let types = [UiFieldType::Status, UiFieldType::Health, UiFieldType::Schedule];
                    self.reference(rows, status, &at("status"), Some(&types));
                }
                if let Some(meta) = &node.meta {
                    self.reference(rows, meta, &at("meta"), None);
                }
            }
            UiReadNode::KeyValue(node) => {
                let record = self.shape(&node.data, UiDataShape::Record, &at("data"), kind);
                for (index, pair) in node.pairs.iter().enumerate() {
                    self.presented(record, &pair.field, pair.r#as, &at(&format!("pairs[{index}]")), None);
                }
            }
            UiReadNode::Timeline(node) => {
                self.rows_with(&node.data, ui_needed_fields::TIMELINE_DATA, &at("data"), kind);
            }
            UiReadNode::WorkflowGraph(node) => {
                self.rows_with(&node.nodes, ui_needed_fields::WORKFLOW_GRAPH_NODES, &at("nodes"), kind);
                self.rows_with(&node.edges, ui_needed_fields::WORKFLOW_GRAPH_EDGES, &at("edges"), kind);
                if let Some(steps) = &node.steps {
                    self.rows_with(steps, ui_needed_fields::WORKFLOW_GRAPH_STEPS, &at("steps"), kind);
                }
                self.same_subject(&node.nodes, &node.edges, UI_WORKFLOW_GRAPH_SUBJECT, &at("edges"), kind);
            }
            UiReadNode::DependencyGraph(node) => {
                self.rows_with(
                    &node.items,
                    ui_needed_fields::DEPENDENCY_GRAPH_ITEMS,
                    &at("items"),
                    kind,
                );
                self.rows_with(
                    &node.edges,
                    ui_needed_fields::DEPENDENCY_GRAPH_EDGES,
                    &at("edges"),
                    kind,
                );
                self.same_subject(
                    &node.items,
                    &node.edges,
                    UI_DEPENDENCY_GRAPH_SUBJECT,
                    &at("edges"),
                    kind,
                );
            }
            UiReadNode::Stack(_)
            | UiReadNode::Grid(_)
            | UiReadNode::Section(_)
            | UiReadNode::Note(_)
            | UiReadNode::Placeholder(_) => {}
        }
    }
}

struct Walk<'a, 'b> {
    spec: &'a UiReadSpec,
    checks: DataChecks<'a, 'b>,
    seen: HashSet<&'a str>,
    notes: i64,
    graphs: i64,
    placeholders: usize,
    drawn: i64,
}

impl<'a> Walk<'a, '_> {
    fn add(&mut self, path: &str, code: Code, message: &str) {
        self.checks.issues.add(path, code, message);
    }

    fn visit(&mut self, node: &'a UiReadNode, path: &str, grids: i64) {
        if !self.seen.insert(node.id()) {
            let message = format!("the id {} is used by an earlier node", show(node.id()));
            self.add(&format!("{path}.id"), Code::DuplicateId, &message);
        }
        let mut in_grids = grids;
        match node {
            UiReadNode::Placeholder(_) => {
                self.placeholders += 1;
                return;
            }
            UiReadNode::Note(_) => {
                self.notes += 1;
                if self.notes == UI_LIMITS.notes + 1 {
                    let message = format!("a view has at most {} notes", UI_LIMITS.notes);
                    self.add(path, Code::TooManyNotes, &message);
                }
            }
            UiReadNode::WorkflowGraph(_) | UiReadNode::DependencyGraph(_) => {
                self.graphs += 1;
                if self.graphs == UI_LIMITS.graphs + 1 {
                    let message = format!("a view has at most {} graphs", UI_LIMITS.graphs);
                    self.add(path, Code::TooManyItems, &message);
                }
            }
            UiReadNode::Grid(_) => in_grids += 1,
            UiReadNode::Stack(_)
            | UiReadNode::Section(_)
            | UiReadNode::Stat(_)
            | UiReadNode::StatusCounts(_)
            | UiReadNode::BarList(_)
            | UiReadNode::Table(_)
            | UiReadNode::List(_)
            | UiReadNode::KeyValue(_)
            | UiReadNode::Timeline(_) => {}
        }
        let minor = ui_component(node.kind()).map_or(0, |component| component.since);
        if minor > self.spec.spec.minor {
            let message = since(node.kind(), minor);
            self.add(&format!("{path}.kind"), Code::SpecVersion, &message);
        }
        if in_grids > grids && in_grids > UI_LIMITS.grid_nesting {
            let message = format!("a grid may hold a grid, and no deeper than {}", UI_LIMITS.grid_nesting);
            self.add(path, Code::GridNesting, &message);
        }
        self.checks.node(node, path);
        self.drawn += ui_node_drawn_rows(node, &self.spec.data);
        for (index, child) in node.children().iter().enumerate() {
            self.visit(child, &format!("{path}.children[{index}]"), in_grids);
        }
    }
}

pub(super) fn tree<'a>(spec: &'a UiReadSpec, bound: &mut IndexMap<&'a str, Bound<'a>>, issues: &mut Issues) {
    let mut walk = Walk {
        spec,
        checks: DataChecks { bound, issues },
        seen: HashSet::new(),
        notes: 0,
        graphs: 0,
        placeholders: 0,
        drawn: 0,
    };
    walk.visit(&spec.root, "root", 0);
    if walk.drawn > UI_LIMITS.drawn_rows {
        let message = format!(
            "a view draws at most {} rows over all its components, and this one may draw {}; give its bindings a lower limit or use fewer tables and lists",
            UI_LIMITS.drawn_rows, walk.drawn
        );
        walk.add("root", Code::TooManyRows, &message);
    }
    // A node this build cannot read may be what uses a binding, so nothing can be called unused.
    if walk.placeholders > 0 {
        return;
    }
    for (id, _) in bound.iter().filter(|(_, binding)| !binding.used) {
        let message = format!("no component uses the binding {}", show(id));
        issues.add(&format!("data.{id}"), Code::UnusedBinding, &message);
    }
}
