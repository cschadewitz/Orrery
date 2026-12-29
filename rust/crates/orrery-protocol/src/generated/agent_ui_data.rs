//! Generated from packages/protocol/src/agent-ui-data.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// Reserved for #1968: the one method that turns a stored revision's bindings into values.
pub const UI_DATA_QUERY_METHOD: &str = "ui.data.query";

pub const UI_BINDING_STATES: &[&str] = &["ok", "forbidden", "not-found", "unavailable"];

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum UiCellValue {
    String(String),
    Number(f64),
    Id(UiCellValueId),
}

impl<'de> Deserialize<'de> for UiCellValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_number() {
            return types::read(value).map(Self::Number);
        }
        if types::only(&value, &["id", "name"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Id(inner));
        }
        Err(types::no_variant("UiCellValue"))
    }
}

impl From<UiCellValueId> for UiCellValue {
    fn from(value: UiCellValueId) -> Self {
        Self::Id(value)
    }
}

/// A field as an answer describes it. `type` is open text on purpose: a newer daemon may send a
/// type this reader does not know, and the reader then draws nothing for that field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiResultField {
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id_kind: Option<String>,
}

impl UiResultField {
    /// The fields without a default. The others have theirs.
    pub fn new(r#type: String) -> Self {
        Self { r#type, id_kind: None }
    }
}

/// The one object every row of an answer belongs to (2.188): the run whose steps these are, the
/// workflow whose nodes. `idKind` is open text, as a field's type is: a reader links the kinds it
/// knows and ignores the rest. A run also names the workflow it ran, so a reader can tell whether
/// its steps are steps at the nodes of the workflow it draws: node ids are unique only within one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSubject {
    pub id_kind: String,
    pub id: String,
    /// With `idKind: "run"`: the id of the workflow the run ran, as the daemon read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
}

impl UiSubject {
    /// The fields without a default. The others have theirs.
    pub fn new(id_kind: String, id: String) -> Self {
        Self {
            id_kind,
            id,
            workflow_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiRowsData {
    pub fields: IndexMap<String, UiResultField>,
    /// As the daemon read it, never as the spec wrote it. Absent from most sources and from a daemon without 2.188.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<UiSubject>,
    pub items: Vec<IndexMap<String, Option<UiCellValue>>>,
    /// How many rows match for this caller, before the row limit: what `$count` shows.
    pub total: i64,
    /// True when rows were left out for the row limit or the byte limit.
    pub truncated: bool,
}

impl UiRowsData {
    /// The fields without a default. The others have theirs.
    pub fn new(
        fields: IndexMap<String, UiResultField>,
        items: Vec<IndexMap<String, Option<UiCellValue>>>,
        total: i64,
        truncated: bool,
    ) -> Self {
        Self {
            fields,
            subject: None,
            items,
            total,
            truncated,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiRecordData {
    pub fields: IndexMap<String, UiResultField>,
    pub values: IndexMap<String, Option<UiCellValue>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiGroupsData {
    pub fields: IndexMap<String, UiResultField>,
    /// The field a group is keyed by.
    pub key: String,
    pub items: Vec<IndexMap<String, Option<UiCellValue>>>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum UiBindingResult {
    Ok(UiBindingResultOk),
    Forbidden(UiBindingResultForbidden),
    NotFound(UiBindingResultNotFound),
    Unavailable(UiBindingResultUnavailable),
}

impl<'de> Deserialize<'de> for UiBindingResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("forbidden") => types::read(value).map(Self::Forbidden),
            Some("not-found") => types::read(value).map(Self::NotFound),
            Some("unavailable") => types::read(value).map(Self::Unavailable),
            _ => Err(types::unknown_tag("UiBindingResult", "state", &value)),
        }
    }
}

impl UiBindingResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Forbidden(_) => "forbidden",
            Self::NotFound(_) => "not-found",
            Self::Unavailable(_) => "unavailable",
        }
    }
}

impl From<UiBindingResultOk> for UiBindingResult {
    fn from(value: UiBindingResultOk) -> Self {
        Self::Ok(value)
    }
}

impl From<UiBindingResultForbidden> for UiBindingResult {
    fn from(value: UiBindingResultForbidden) -> Self {
        Self::Forbidden(value)
    }
}

impl From<UiBindingResultNotFound> for UiBindingResult {
    fn from(value: UiBindingResultNotFound) -> Self {
        Self::NotFound(value)
    }
}

impl From<UiBindingResultUnavailable> for UiBindingResult {
    fn from(value: UiBindingResultUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

/// `ui.data.query`'s params: a revision of a view the caller owns, and optionally which of its
/// bindings to answer (all of them when absent). A caller cannot send a source or params of its
/// own: only queries that sit in a stored, validated revision can run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataQueryParams {
    pub view_id: String,
    pub revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bindings: Option<Vec<String>>,
}

impl UiDataQueryParams {
    /// The fields without a default. The others have theirs.
    pub fn new(view_id: String, revision: i64) -> Self {
        Self {
            view_id,
            revision,
            bindings: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataQueryResult {
    pub view_id: String,
    pub revision: i64,
    /// One answer per binding asked for, by binding id.
    pub bindings: IndexMap<String, UiBindingResult>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiCellValueId {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl UiCellValueId {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self { id, name: None }
    }
}

/// One row, record or group: values by field name. A field with no value is absent or `null`.
pub type UiRow = IndexMap<String, Option<UiCellValue>>;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiBindingResultOk {
    pub rows: Option<UiRowsData>,
    pub record: Option<UiRecordData>,
    pub groups: Option<UiGroupsData>,
    /// The daemon's clock when it read the source.
    pub as_of: String,
    /// Notifications after which a client asks again, at most once a second a binding.
    pub refresh_on: Vec<String>,
}

impl Serialize for UiBindingResultOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "ok")?;
        if let Some(value) = &self.rows {
            map.serialize_entry("rows", value)?;
        }
        if let Some(value) = &self.record {
            map.serialize_entry("record", value)?;
        }
        if let Some(value) = &self.groups {
            map.serialize_entry("groups", value)?;
        }
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("refreshOn", &self.refresh_on)?;
        map.end()
    }
}

impl UiBindingResultOk {
    pub const STATE: &'static str = "ok";
}

impl UiBindingResultOk {
    /// The fields without a default. The others have theirs.
    pub fn new(as_of: String, refresh_on: Vec<String>) -> Self {
        Self {
            rows: None,
            record: None,
            groups: None,
            as_of,
            refresh_on,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct UiBindingResultForbidden {
    /// The permission the source's method needs, so a screen can say what is missing.
    pub permission: Option<String>,
}

impl Serialize for UiBindingResultForbidden {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "forbidden")?;
        if let Some(value) = &self.permission {
            map.serialize_entry("permission", value)?;
        }
        map.end()
    }
}

impl UiBindingResultForbidden {
    pub const STATE: &'static str = "forbidden";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct UiBindingResultNotFound {}

impl Serialize for UiBindingResultNotFound {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "not-found")?;
        map.end()
    }
}

impl UiBindingResultNotFound {
    pub const STATE: &'static str = "not-found";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct UiBindingResultUnavailable {}

impl Serialize for UiBindingResultUnavailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.end()
    }
}

impl UiBindingResultUnavailable {
    pub const STATE: &'static str = "unavailable";
}

/// `UiCellValueSchema`
pub static UI_CELL_VALUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1403);
/// `UiResultFieldSchema`
pub static UI_RESULT_FIELD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1406);
/// `Fields`
pub static FIELDS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1407);
/// `UiRowSchema`
pub static UI_ROW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1408);
/// `UiSubjectSchema`
pub static UI_SUBJECT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1410);
/// `UiRowsDataSchema`
pub static UI_ROWS_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1413);
/// `UiRecordDataSchema`
pub static UI_RECORD_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1414);
/// `UiGroupsDataSchema`
pub static UI_GROUPS_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1415);
/// `UiBindingResultSchema`
pub static UI_BINDING_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1426);
/// `UiDataQueryParamsSchema`
pub static UI_DATA_QUERY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1429);
/// `UiDataQueryResultSchema`
pub static UI_DATA_QUERY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1431);
orrery_schema::parsed!(UiResultField, UI_RESULT_FIELD_SCHEMA);
orrery_schema::parsed!(UiSubject, UI_SUBJECT_SCHEMA);
orrery_schema::parsed!(UiRowsData, UI_ROWS_DATA_SCHEMA);
orrery_schema::parsed!(UiRecordData, UI_RECORD_DATA_SCHEMA);
orrery_schema::parsed!(UiGroupsData, UI_GROUPS_DATA_SCHEMA);
orrery_schema::parsed!(UiBindingResult, UI_BINDING_RESULT_SCHEMA);
orrery_schema::parsed!(UiDataQueryParams, UI_DATA_QUERY_PARAMS_SCHEMA);
orrery_schema::parsed!(UiDataQueryResult, UI_DATA_QUERY_RESULT_SCHEMA);
