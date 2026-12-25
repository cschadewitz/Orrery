//! Generated from packages/protocol/src/agent-ui-spec.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;
use std::sync::LazyLock;

use super::agent_ui_catalog::{UiComponentsBarListPropsValue, UiFieldRef, UiLabelledField, UiValueRef};

/// The kind a reader gives a node whose own kind it does not know. Never written in a spec.
pub const UI_PLACEHOLDER_KIND: &str = "$placeholder";

pub const UI_SPEC_ISSUE_CODES: &[&str] = &[
    "not-json",
    "too-large",
    "too-deep",
    "too-many-nodes",
    "too-many-bindings",
    "too-many-notes",
    "too-many-rows",
    "spec-version",
    "invalid",
    "unknown-key",
    "forbidden-key",
    "forbidden-character",
    "not-nfc",
    "untrimmed",
    "too-many-lines",
    "too-long",
    "too-many-items",
    "unknown-kind",
    "unknown-source",
    "invalid-params",
    "limit-not-allowed",
    "duplicate-id",
    "unknown-binding",
    "unused-binding",
    "wrong-data-shape",
    "unknown-field",
    "wrong-field-type",
    "presentation-not-allowed",
    "grid-nesting",
    "too-many-issues",
    "emoji",
    "sentence-case",
];

/// What an issue code looks like, known or not: a lower-case word with hyphens.
pub static UI_SPEC_ISSUE_CODE_PATTERN: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^[a-z][a-z0-9-]{0,39}$", ""));

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StackOwn {
    pub id: String,
}

impl Serialize for StackOwn {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "stack")?;
        map.end()
    }
}

impl StackOwn {
    pub const KIND: &'static str = "stack";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct GridOwn {
    pub id: String,
    pub columns: i64,
}

impl Serialize for GridOwn {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "grid")?;
        map.serialize_entry("columns", &self.columns)?;
        map.end()
    }
}

impl GridOwn {
    pub const KIND: &'static str = "grid";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SectionOwn {
    pub id: String,
    pub title: String,
}

impl Serialize for SectionOwn {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "section")?;
        map.serialize_entry("title", &self.title)?;
        map.end()
    }
}

impl SectionOwn {
    pub const KIND: &'static str = "section";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiNoteNode {
    pub id: String,
    pub text: String,
}

impl Serialize for UiNoteNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "note")?;
        map.serialize_entry("text", &self.text)?;
        map.end()
    }
}

impl UiNoteNode {
    pub const KIND: &'static str = "note";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiStatNode {
    pub id: String,
    pub label: String,
    pub value: UiValueRef,
    pub of: Option<UiValueRef>,
    pub noun: Option<String>,
}

impl Serialize for UiStatNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "stat")?;
        map.serialize_entry("label", &self.label)?;
        map.serialize_entry("value", &self.value)?;
        if let Some(value) = &self.of {
            map.serialize_entry("of", value)?;
        }
        if let Some(value) = &self.noun {
            map.serialize_entry("noun", value)?;
        }
        map.end()
    }
}

impl UiStatNode {
    pub const KIND: &'static str = "stat";
}

impl UiStatNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, label: String, value: UiValueRef) -> Self {
        Self {
            id,
            label,
            value,
            of: None,
            noun: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiStatusCountsNode {
    pub id: String,
    pub label: Option<String>,
    pub data: String,
}

impl Serialize for UiStatusCountsNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "status-counts")?;
        if let Some(value) = &self.label {
            map.serialize_entry("label", value)?;
        }
        map.serialize_entry("data", &self.data)?;
        map.end()
    }
}

impl UiStatusCountsNode {
    pub const KIND: &'static str = "status-counts";
}

impl UiStatusCountsNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, data: String) -> Self {
        Self { id, label: None, data }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiBarListNode {
    pub id: String,
    pub data: String,
    pub label: UiFieldRef,
    pub value: UiComponentsBarListPropsValue,
    pub noun: Option<String>,
    pub empty: Option<String>,
}

impl Serialize for UiBarListNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "bar-list")?;
        map.serialize_entry("data", &self.data)?;
        map.serialize_entry("label", &self.label)?;
        map.serialize_entry("value", &self.value)?;
        if let Some(value) = &self.noun {
            map.serialize_entry("noun", value)?;
        }
        if let Some(value) = &self.empty {
            map.serialize_entry("empty", value)?;
        }
        map.end()
    }
}

impl UiBarListNode {
    pub const KIND: &'static str = "bar-list";
}

impl UiBarListNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, data: String, label: UiFieldRef, value: UiComponentsBarListPropsValue) -> Self {
        Self {
            id,
            data,
            label,
            value,
            noun: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiTableNode {
    pub id: String,
    pub data: String,
    pub columns: Vec<UiLabelledField>,
    pub empty: Option<String>,
}

impl Serialize for UiTableNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "table")?;
        map.serialize_entry("data", &self.data)?;
        map.serialize_entry("columns", &self.columns)?;
        if let Some(value) = &self.empty {
            map.serialize_entry("empty", value)?;
        }
        map.end()
    }
}

impl UiTableNode {
    pub const KIND: &'static str = "table";
}

impl UiTableNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, data: String, columns: Vec<UiLabelledField>) -> Self {
        Self {
            id,
            data,
            columns,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiListNode {
    pub id: String,
    pub data: String,
    pub primary: UiFieldRef,
    pub status: Option<UiFieldRef>,
    pub meta: Option<UiFieldRef>,
    pub empty: Option<String>,
}

impl Serialize for UiListNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "list")?;
        map.serialize_entry("data", &self.data)?;
        map.serialize_entry("primary", &self.primary)?;
        if let Some(value) = &self.status {
            map.serialize_entry("status", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.empty {
            map.serialize_entry("empty", value)?;
        }
        map.end()
    }
}

impl UiListNode {
    pub const KIND: &'static str = "list";
}

impl UiListNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, data: String, primary: UiFieldRef) -> Self {
        Self {
            id,
            data,
            primary,
            status: None,
            meta: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiKeyValueNode {
    pub id: String,
    pub data: String,
    pub pairs: Vec<UiLabelledField>,
}

impl Serialize for UiKeyValueNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "key-value")?;
        map.serialize_entry("data", &self.data)?;
        map.serialize_entry("pairs", &self.pairs)?;
        map.end()
    }
}

impl UiKeyValueNode {
    pub const KIND: &'static str = "key-value";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiTimelineNode {
    pub id: String,
    pub data: String,
    pub label: Option<String>,
    pub noun: Option<String>,
    pub empty: Option<String>,
}

impl Serialize for UiTimelineNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "timeline")?;
        map.serialize_entry("data", &self.data)?;
        if let Some(value) = &self.label {
            map.serialize_entry("label", value)?;
        }
        if let Some(value) = &self.noun {
            map.serialize_entry("noun", value)?;
        }
        if let Some(value) = &self.empty {
            map.serialize_entry("empty", value)?;
        }
        map.end()
    }
}

impl UiTimelineNode {
    pub const KIND: &'static str = "timeline";
}

impl UiTimelineNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, data: String) -> Self {
        Self {
            id,
            data,
            label: None,
            noun: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiWorkflowGraphNode {
    pub id: String,
    pub nodes: String,
    pub edges: String,
    /// A `run.steps` binding: each node is drawn with the status of its latest step.
    pub steps: Option<String>,
    pub label: Option<String>,
    pub empty: Option<String>,
}

impl Serialize for UiWorkflowGraphNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "workflow-graph")?;
        map.serialize_entry("nodes", &self.nodes)?;
        map.serialize_entry("edges", &self.edges)?;
        if let Some(value) = &self.steps {
            map.serialize_entry("steps", value)?;
        }
        if let Some(value) = &self.label {
            map.serialize_entry("label", value)?;
        }
        if let Some(value) = &self.empty {
            map.serialize_entry("empty", value)?;
        }
        map.end()
    }
}

impl UiWorkflowGraphNode {
    pub const KIND: &'static str = "workflow-graph";
}

impl UiWorkflowGraphNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, nodes: String, edges: String) -> Self {
        Self {
            id,
            nodes,
            edges,
            steps: None,
            label: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiDependencyGraphNode {
    pub id: String,
    pub items: String,
    pub edges: String,
    pub label: Option<String>,
    pub empty: Option<String>,
}

impl Serialize for UiDependencyGraphNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "dependency-graph")?;
        map.serialize_entry("items", &self.items)?;
        map.serialize_entry("edges", &self.edges)?;
        if let Some(value) = &self.label {
            map.serialize_entry("label", value)?;
        }
        if let Some(value) = &self.empty {
            map.serialize_entry("empty", value)?;
        }
        map.end()
    }
}

impl UiDependencyGraphNode {
    pub const KIND: &'static str = "dependency-graph";
}

impl UiDependencyGraphNode {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, items: String, edges: String) -> Self {
        Self {
            id,
            items,
            edges,
            label: None,
            empty: None,
        }
    }
}

/// A node of a kind from a newer spec minor, as a reader keeps it: its id and the kind it named,
/// none of its props or children. Only `validateUiSpec` makes one, and only when asked to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiPlaceholderNode {
    pub id: String,
    /// The kind the spec named.
    pub of: String,
}

impl Serialize for UiPlaceholderNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "$placeholder")?;
        map.serialize_entry("of", &self.of)?;
        map.end()
    }
}

impl UiPlaceholderNode {
    pub const KIND: &'static str = "$placeholder";
}

/// A node as a spec may write it: one of the catalog's kinds, strict.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UiNode {
    Stack(UiNodeStack),
    Grid(UiNodeGrid),
    Section(UiNodeSection),
    Note(UiNoteNode),
    Stat(UiStatNode),
    StatusCounts(UiStatusCountsNode),
    BarList(UiBarListNode),
    Table(UiTableNode),
    List(UiListNode),
    KeyValue(UiKeyValueNode),
    Timeline(UiTimelineNode),
    WorkflowGraph(UiWorkflowGraphNode),
    DependencyGraph(UiDependencyGraphNode),
}

impl<'de> Deserialize<'de> for UiNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("stack") => types::read(value).map(Self::Stack),
            Some("grid") => types::read(value).map(Self::Grid),
            Some("section") => types::read(value).map(Self::Section),
            Some("note") => types::read(value).map(Self::Note),
            Some("stat") => types::read(value).map(Self::Stat),
            Some("status-counts") => types::read(value).map(Self::StatusCounts),
            Some("bar-list") => types::read(value).map(Self::BarList),
            Some("table") => types::read(value).map(Self::Table),
            Some("list") => types::read(value).map(Self::List),
            Some("key-value") => types::read(value).map(Self::KeyValue),
            Some("timeline") => types::read(value).map(Self::Timeline),
            Some("workflow-graph") => types::read(value).map(Self::WorkflowGraph),
            Some("dependency-graph") => types::read(value).map(Self::DependencyGraph),
            _ => Err(types::unknown_tag("UiNode", "kind", &value)),
        }
    }
}

impl UiNode {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Stack(_) => "stack",
            Self::Grid(_) => "grid",
            Self::Section(_) => "section",
            Self::Note(_) => "note",
            Self::Stat(_) => "stat",
            Self::StatusCounts(_) => "status-counts",
            Self::BarList(_) => "bar-list",
            Self::Table(_) => "table",
            Self::List(_) => "list",
            Self::KeyValue(_) => "key-value",
            Self::Timeline(_) => "timeline",
            Self::WorkflowGraph(_) => "workflow-graph",
            Self::DependencyGraph(_) => "dependency-graph",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Stack(inner) => &inner.id,
            Self::Grid(inner) => &inner.id,
            Self::Section(inner) => &inner.id,
            Self::Note(inner) => &inner.id,
            Self::Stat(inner) => &inner.id,
            Self::StatusCounts(inner) => &inner.id,
            Self::BarList(inner) => &inner.id,
            Self::Table(inner) => &inner.id,
            Self::List(inner) => &inner.id,
            Self::KeyValue(inner) => &inner.id,
            Self::Timeline(inner) => &inner.id,
            Self::WorkflowGraph(inner) => &inner.id,
            Self::DependencyGraph(inner) => &inner.id,
        }
    }
}

impl From<UiNodeStack> for UiNode {
    fn from(value: UiNodeStack) -> Self {
        Self::Stack(value)
    }
}

impl From<UiNodeGrid> for UiNode {
    fn from(value: UiNodeGrid) -> Self {
        Self::Grid(value)
    }
}

impl From<UiNodeSection> for UiNode {
    fn from(value: UiNodeSection) -> Self {
        Self::Section(value)
    }
}

impl From<UiNoteNode> for UiNode {
    fn from(value: UiNoteNode) -> Self {
        Self::Note(value)
    }
}

impl From<UiStatNode> for UiNode {
    fn from(value: UiStatNode) -> Self {
        Self::Stat(value)
    }
}

impl From<UiStatusCountsNode> for UiNode {
    fn from(value: UiStatusCountsNode) -> Self {
        Self::StatusCounts(value)
    }
}

impl From<UiBarListNode> for UiNode {
    fn from(value: UiBarListNode) -> Self {
        Self::BarList(value)
    }
}

impl From<UiTableNode> for UiNode {
    fn from(value: UiTableNode) -> Self {
        Self::Table(value)
    }
}

impl From<UiListNode> for UiNode {
    fn from(value: UiListNode) -> Self {
        Self::List(value)
    }
}

impl From<UiKeyValueNode> for UiNode {
    fn from(value: UiKeyValueNode) -> Self {
        Self::KeyValue(value)
    }
}

impl From<UiTimelineNode> for UiNode {
    fn from(value: UiTimelineNode) -> Self {
        Self::Timeline(value)
    }
}

impl From<UiWorkflowGraphNode> for UiNode {
    fn from(value: UiWorkflowGraphNode) -> Self {
        Self::WorkflowGraph(value)
    }
}

impl From<UiDependencyGraphNode> for UiNode {
    fn from(value: UiDependencyGraphNode) -> Self {
        Self::DependencyGraph(value)
    }
}

/// A node as a reader holds it: the same, or a `$placeholder` the validator put there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UiReadNode {
    Stack(UiReadNodeStack),
    Grid(UiReadNodeGrid),
    Section(UiReadNodeSection),
    Note(UiNoteNode),
    Stat(UiStatNode),
    StatusCounts(UiStatusCountsNode),
    BarList(UiBarListNode),
    Table(UiTableNode),
    List(UiListNode),
    KeyValue(UiKeyValueNode),
    Timeline(UiTimelineNode),
    WorkflowGraph(UiWorkflowGraphNode),
    DependencyGraph(UiDependencyGraphNode),
    Placeholder(UiPlaceholderNode),
}

impl<'de> Deserialize<'de> for UiReadNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("stack") => types::read(value).map(Self::Stack),
            Some("grid") => types::read(value).map(Self::Grid),
            Some("section") => types::read(value).map(Self::Section),
            Some("note") => types::read(value).map(Self::Note),
            Some("stat") => types::read(value).map(Self::Stat),
            Some("status-counts") => types::read(value).map(Self::StatusCounts),
            Some("bar-list") => types::read(value).map(Self::BarList),
            Some("table") => types::read(value).map(Self::Table),
            Some("list") => types::read(value).map(Self::List),
            Some("key-value") => types::read(value).map(Self::KeyValue),
            Some("timeline") => types::read(value).map(Self::Timeline),
            Some("workflow-graph") => types::read(value).map(Self::WorkflowGraph),
            Some("dependency-graph") => types::read(value).map(Self::DependencyGraph),
            Some("$placeholder") => types::read(value).map(Self::Placeholder),
            _ => Err(types::unknown_tag("UiReadNode", "kind", &value)),
        }
    }
}

impl UiReadNode {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Stack(_) => "stack",
            Self::Grid(_) => "grid",
            Self::Section(_) => "section",
            Self::Note(_) => "note",
            Self::Stat(_) => "stat",
            Self::StatusCounts(_) => "status-counts",
            Self::BarList(_) => "bar-list",
            Self::Table(_) => "table",
            Self::List(_) => "list",
            Self::KeyValue(_) => "key-value",
            Self::Timeline(_) => "timeline",
            Self::WorkflowGraph(_) => "workflow-graph",
            Self::DependencyGraph(_) => "dependency-graph",
            Self::Placeholder(_) => "$placeholder",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Stack(inner) => &inner.id,
            Self::Grid(inner) => &inner.id,
            Self::Section(inner) => &inner.id,
            Self::Note(inner) => &inner.id,
            Self::Stat(inner) => &inner.id,
            Self::StatusCounts(inner) => &inner.id,
            Self::BarList(inner) => &inner.id,
            Self::Table(inner) => &inner.id,
            Self::List(inner) => &inner.id,
            Self::KeyValue(inner) => &inner.id,
            Self::Timeline(inner) => &inner.id,
            Self::WorkflowGraph(inner) => &inner.id,
            Self::DependencyGraph(inner) => &inner.id,
            Self::Placeholder(inner) => &inner.id,
        }
    }
}

impl From<UiReadNodeStack> for UiReadNode {
    fn from(value: UiReadNodeStack) -> Self {
        Self::Stack(value)
    }
}

impl From<UiReadNodeGrid> for UiReadNode {
    fn from(value: UiReadNodeGrid) -> Self {
        Self::Grid(value)
    }
}

impl From<UiReadNodeSection> for UiReadNode {
    fn from(value: UiReadNodeSection) -> Self {
        Self::Section(value)
    }
}

impl From<UiNoteNode> for UiReadNode {
    fn from(value: UiNoteNode) -> Self {
        Self::Note(value)
    }
}

impl From<UiStatNode> for UiReadNode {
    fn from(value: UiStatNode) -> Self {
        Self::Stat(value)
    }
}

impl From<UiStatusCountsNode> for UiReadNode {
    fn from(value: UiStatusCountsNode) -> Self {
        Self::StatusCounts(value)
    }
}

impl From<UiBarListNode> for UiReadNode {
    fn from(value: UiBarListNode) -> Self {
        Self::BarList(value)
    }
}

impl From<UiTableNode> for UiReadNode {
    fn from(value: UiTableNode) -> Self {
        Self::Table(value)
    }
}

impl From<UiListNode> for UiReadNode {
    fn from(value: UiListNode) -> Self {
        Self::List(value)
    }
}

impl From<UiKeyValueNode> for UiReadNode {
    fn from(value: UiKeyValueNode) -> Self {
        Self::KeyValue(value)
    }
}

impl From<UiTimelineNode> for UiReadNode {
    fn from(value: UiTimelineNode) -> Self {
        Self::Timeline(value)
    }
}

impl From<UiWorkflowGraphNode> for UiReadNode {
    fn from(value: UiWorkflowGraphNode) -> Self {
        Self::WorkflowGraph(value)
    }
}

impl From<UiDependencyGraphNode> for UiReadNode {
    fn from(value: UiDependencyGraphNode) -> Self {
        Self::DependencyGraph(value)
    }
}

impl From<UiPlaceholderNode> for UiReadNode {
    fn from(value: UiPlaceholderNode) -> Self {
        Self::Placeholder(value)
    }
}

/// One binding. `params` is checked against the source's own strict schema by `validateUiSpec`;
/// here it is only an object. `limit` is how many rows to answer, where the source has rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiBinding {
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

impl UiBinding {
    /// The fields without a default. The others have theirs.
    pub fn new(source: String) -> Self {
        Self {
            source,
            params: None,
            limit: None,
        }
    }
}

/// A view spec's shape, strict. Shape only: the limits that span the whole spec, the catalog
/// checks on bindings and fields, and the version rules are `validateUiSpec`'s, which is what
/// every host calls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewSpec {
    pub spec: UiViewSpecSpec,
    /// One line, shown in Orrery's frame around the view, in the list and in the palette.
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Binding id to query. May be empty; at most `UI_LIMITS.bindings`.
    pub data: IndexMap<String, UiBinding>,
    pub root: UiNode,
}

impl UiViewSpec {
    /// The fields without a default. The others have theirs.
    pub fn new(spec: UiViewSpecSpec, title: String, data: IndexMap<String, UiBinding>, root: UiNode) -> Self {
        Self {
            spec,
            title,
            summary: None,
            data,
            root,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiReadSpec {
    pub spec: UiReadSpecSpec,
    /// One line, shown in Orrery's frame around the view, in the list and in the palette.
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Binding id to query. May be empty; at most `UI_LIMITS.bindings`.
    pub data: IndexMap<String, UiBinding>,
    pub root: UiReadNode,
}

impl UiReadSpec {
    /// The fields without a default. The others have theirs.
    pub fn new(spec: UiReadSpecSpec, title: String, data: IndexMap<String, UiBinding>, root: UiReadNode) -> Self {
        Self {
            spec,
            title,
            summary: None,
            data,
            root,
        }
    }
}

orrery_schema::string_enum! {
    /// The codes this build's validator writes: closed, so a switch over them is exhaustive.
    pub enum UiSpecIssueCode {
        NotJson = "not-json",
        TooLarge = "too-large",
        TooDeep = "too-deep",
        TooManyNodes = "too-many-nodes",
        TooManyBindings = "too-many-bindings",
        TooManyNotes = "too-many-notes",
        TooManyRows = "too-many-rows",
        SpecVersion = "spec-version",
        Invalid = "invalid",
        UnknownKey = "unknown-key",
        ForbiddenKey = "forbidden-key",
        ForbiddenCharacter = "forbidden-character",
        NotNfc = "not-nfc",
        Untrimmed = "untrimmed",
        TooManyLines = "too-many-lines",
        TooLong = "too-long",
        TooManyItems = "too-many-items",
        UnknownKind = "unknown-kind",
        UnknownSource = "unknown-source",
        InvalidParams = "invalid-params",
        LimitNotAllowed = "limit-not-allowed",
        DuplicateId = "duplicate-id",
        UnknownBinding = "unknown-binding",
        UnusedBinding = "unused-binding",
        WrongDataShape = "wrong-data-shape",
        UnknownField = "unknown-field",
        WrongFieldType = "wrong-field-type",
        PresentationNotAllowed = "presentation-not-allowed",
        GridNesting = "grid-nesting",
        TooManyIssues = "too-many-issues",
        Emoji = "emoji",
        SentenceCase = "sentence-case",
    }
}

/// An issue as a reader takes it from the wire. While the feature incubates `code` is open on
/// purpose (#1975): a later minor may add a code, and a reader that held the list closed would
/// refuse the whole answer for one word it does not know. A reader keeps such an issue, with
/// its path and message, as a generic one (`uiSpecIssueCode` answers `undefined` for it). The
/// validator itself only ever writes a code from `UI_SPEC_ISSUE_CODES` (`UiSpecIssue`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSpecIssueRead {
    /// Where: `root.children\[2].columns\[0].as`, `data.active.params.status`, or empty for the whole spec.
    pub path: String,
    pub code: String,
    /// One plain sentence. Anything echoed from the spec is cut and made inert first.
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiNodeStack {
    pub id: String,
    pub children: Vec<UiNode>,
}

impl Serialize for UiNodeStack {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "stack")?;
        map.serialize_entry("children", &self.children)?;
        map.end()
    }
}

impl UiNodeStack {
    pub const KIND: &'static str = "stack";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiNodeGrid {
    pub id: String,
    pub columns: i64,
    pub children: Vec<UiNode>,
}

impl Serialize for UiNodeGrid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "grid")?;
        map.serialize_entry("columns", &self.columns)?;
        map.serialize_entry("children", &self.children)?;
        map.end()
    }
}

impl UiNodeGrid {
    pub const KIND: &'static str = "grid";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiNodeSection {
    pub id: String,
    pub title: String,
    pub children: Vec<UiNode>,
}

impl Serialize for UiNodeSection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "section")?;
        map.serialize_entry("title", &self.title)?;
        map.serialize_entry("children", &self.children)?;
        map.end()
    }
}

impl UiNodeSection {
    pub const KIND: &'static str = "section";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiReadNodeStack {
    pub id: String,
    pub children: Vec<UiReadNode>,
}

impl Serialize for UiReadNodeStack {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "stack")?;
        map.serialize_entry("children", &self.children)?;
        map.end()
    }
}

impl UiReadNodeStack {
    pub const KIND: &'static str = "stack";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiReadNodeGrid {
    pub id: String,
    pub columns: i64,
    pub children: Vec<UiReadNode>,
}

impl Serialize for UiReadNodeGrid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "grid")?;
        map.serialize_entry("columns", &self.columns)?;
        map.serialize_entry("children", &self.children)?;
        map.end()
    }
}

impl UiReadNodeGrid {
    pub const KIND: &'static str = "grid";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiReadNodeSection {
    pub id: String,
    pub title: String,
    pub children: Vec<UiReadNode>,
}

impl Serialize for UiReadNodeSection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("kind", "section")?;
        map.serialize_entry("title", &self.title)?;
        map.serialize_entry("children", &self.children)?;
        map.end()
    }
}

impl UiReadNodeSection {
    pub const KIND: &'static str = "section";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewSpecSpec {
    pub major: i64,
    pub minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiReadSpecSpec {
    pub major: i64,
    pub minor: i64,
}

/// `StackOwn`
pub static STACK_OWN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1422);
/// `GridOwn`
pub static GRID_OWN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1424);
/// `SectionOwn`
pub static SECTION_OWN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1426);
/// `NoteNodeSchema`
pub static NOTE_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1428);
/// `StatNodeSchema`
pub static STAT_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1430);
/// `StatusCountsNodeSchema`
pub static STATUS_COUNTS_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1432);
/// `BarListNodeSchema`
pub static BAR_LIST_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1434);
/// `TableNodeSchema`
pub static TABLE_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1436);
/// `ListNodeSchema`
pub static LIST_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1438);
/// `KeyValueNodeSchema`
pub static KEY_VALUE_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1440);
/// `TimelineNodeSchema`
pub static TIMELINE_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1442);
/// `WorkflowGraphNodeSchema`
pub static WORKFLOW_GRAPH_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1444);
/// `DependencyGraphNodeSchema`
pub static DEPENDENCY_GRAPH_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1446);
/// `PlaceholderNodeSchema`
pub static PLACEHOLDER_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1449);
/// `UiNodeSchema`
pub static UI_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1450);
/// `UiReadNodeSchema`
pub static UI_READ_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1451);
/// `UiBindingSchema`
pub static UI_BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 1454);
/// `UiViewSpecSchema`
pub static UI_VIEW_SPEC_SCHEMA: Schema = Schema::at(&super::GRAPH, 1459);
/// `UiReadSpecSchema`
pub static UI_READ_SPEC_SCHEMA: Schema = Schema::at(&super::GRAPH, 1460);
/// `UiSpecIssueCodeSchema`
pub static UI_SPEC_ISSUE_CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1461);
/// `UiSpecIssueSchema`
pub static UI_SPEC_ISSUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1464);
orrery_schema::parsed!(StackOwn, STACK_OWN_SCHEMA);
orrery_schema::parsed!(GridOwn, GRID_OWN_SCHEMA);
orrery_schema::parsed!(SectionOwn, SECTION_OWN_SCHEMA);
orrery_schema::parsed!(UiNoteNode, NOTE_NODE_SCHEMA);
orrery_schema::parsed!(UiStatNode, STAT_NODE_SCHEMA);
orrery_schema::parsed!(UiStatusCountsNode, STATUS_COUNTS_NODE_SCHEMA);
orrery_schema::parsed!(UiBarListNode, BAR_LIST_NODE_SCHEMA);
orrery_schema::parsed!(UiTableNode, TABLE_NODE_SCHEMA);
orrery_schema::parsed!(UiListNode, LIST_NODE_SCHEMA);
orrery_schema::parsed!(UiKeyValueNode, KEY_VALUE_NODE_SCHEMA);
orrery_schema::parsed!(UiTimelineNode, TIMELINE_NODE_SCHEMA);
orrery_schema::parsed!(UiWorkflowGraphNode, WORKFLOW_GRAPH_NODE_SCHEMA);
orrery_schema::parsed!(UiDependencyGraphNode, DEPENDENCY_GRAPH_NODE_SCHEMA);
orrery_schema::parsed!(UiPlaceholderNode, PLACEHOLDER_NODE_SCHEMA);
orrery_schema::parsed!(UiNode, UI_NODE_SCHEMA);
orrery_schema::parsed!(UiReadNode, UI_READ_NODE_SCHEMA);
orrery_schema::parsed!(UiBinding, UI_BINDING_SCHEMA);
orrery_schema::parsed!(UiViewSpec, UI_VIEW_SPEC_SCHEMA);
orrery_schema::parsed!(UiReadSpec, UI_READ_SPEC_SCHEMA);
orrery_schema::parsed!(UiSpecIssueRead, UI_SPEC_ISSUE_SCHEMA);
