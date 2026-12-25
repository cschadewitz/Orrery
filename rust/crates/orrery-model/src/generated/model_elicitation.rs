//! Generated from packages/core/src/model/elicitation.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The type of [`ELICITATION_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ElicitationLimits {
    pub fields: i64,
    pub options: i64,
    pub label: i64,
    pub message: i64,
    pub text: i64,
    pub answer: i64,
}

/// Bounds on what Orrery shows and accepts; a form beyond them is declined.
pub const ELICITATION_LIMITS: ElicitationLimits = ElicitationLimits {
    fields: 20,
    options: 50,
    label: 2_000,
    message: 8_000,
    text: 4_000,
    answer: 65_536,
};

/// The answer that declines a form: the agent is told the person would not answer.
pub const ELICITATION_DECLINE: &str = "{\"action\":\"decline\"}";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElicitationOption {
    /// What the agent is answered with.
    pub value: String,
    /// What a person reads.
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl ElicitationOption {
    /// The fields without a default. The others have theirs.
    pub fn new(value: String, label: String) -> Self {
        Self {
            value,
            label,
            description: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ElicitationField {
    Choice(ElicitationFieldChoice),
    Multi(ElicitationFieldMulti),
    Text(ElicitationFieldText),
    Number(ElicitationFieldNumber),
    Boolean(ElicitationFieldBoolean),
}

impl<'de> Deserialize<'de> for ElicitationField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("choice") => types::read(value).map(Self::Choice),
            Some("multi") => types::read(value).map(Self::Multi),
            Some("text") => types::read(value).map(Self::Text),
            Some("number") => types::read(value).map(Self::Number),
            Some("boolean") => types::read(value).map(Self::Boolean),
            _ => Err(types::unknown_tag("ElicitationField", "kind", &value)),
        }
    }
}

impl ElicitationField {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Choice(_) => "choice",
            Self::Multi(_) => "multi",
            Self::Text(_) => "text",
            Self::Number(_) => "number",
            Self::Boolean(_) => "boolean",
        }
    }

    pub fn key(&self) -> &str {
        match self {
            Self::Choice(inner) => &inner.key,
            Self::Multi(inner) => &inner.key,
            Self::Text(inner) => &inner.key,
            Self::Number(inner) => &inner.key,
            Self::Boolean(inner) => &inner.key,
        }
    }

    pub fn title(&self) -> Option<&str> {
        match self {
            Self::Choice(inner) => inner.title.as_deref(),
            Self::Multi(inner) => inner.title.as_deref(),
            Self::Text(inner) => inner.title.as_deref(),
            Self::Number(inner) => inner.title.as_deref(),
            Self::Boolean(inner) => inner.title.as_deref(),
        }
    }

    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Choice(inner) => inner.description.as_deref(),
            Self::Multi(inner) => inner.description.as_deref(),
            Self::Text(inner) => inner.description.as_deref(),
            Self::Number(inner) => inner.description.as_deref(),
            Self::Boolean(inner) => inner.description.as_deref(),
        }
    }

    pub fn required(&self) -> bool {
        match self {
            Self::Choice(inner) => inner.required,
            Self::Multi(inner) => inner.required,
            Self::Text(inner) => inner.required,
            Self::Number(inner) => inner.required,
            Self::Boolean(inner) => inner.required,
        }
    }
}

impl From<ElicitationFieldChoice> for ElicitationField {
    fn from(value: ElicitationFieldChoice) -> Self {
        Self::Choice(value)
    }
}

impl From<ElicitationFieldMulti> for ElicitationField {
    fn from(value: ElicitationFieldMulti) -> Self {
        Self::Multi(value)
    }
}

impl From<ElicitationFieldText> for ElicitationField {
    fn from(value: ElicitationFieldText) -> Self {
        Self::Text(value)
    }
}

impl From<ElicitationFieldNumber> for ElicitationField {
    fn from(value: ElicitationFieldNumber) -> Self {
        Self::Number(value)
    }
}

impl From<ElicitationFieldBoolean> for ElicitationField {
    fn from(value: ElicitationFieldBoolean) -> Self {
        Self::Boolean(value)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ElicitationForm {
    pub message: String,
    pub fields: Vec<ElicitationField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ElicitationFieldChoice {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub options: Vec<ElicitationOption>,
    pub default: Option<String>,
}

impl Serialize for ElicitationFieldChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("key", &self.key)?;
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("kind", "choice")?;
        map.serialize_entry("options", &self.options)?;
        if let Some(value) = &self.default {
            map.serialize_entry("default", value)?;
        }
        map.end()
    }
}

impl ElicitationFieldChoice {
    pub const KIND: &'static str = "choice";
}

impl ElicitationFieldChoice {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, required: bool, options: Vec<ElicitationOption>) -> Self {
        Self {
            key,
            title: None,
            description: None,
            required,
            options,
            default: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationFieldMulti {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub options: Vec<ElicitationOption>,
    pub min_items: Option<i64>,
    pub max_items: Option<i64>,
    pub default: Option<Vec<String>>,
}

impl Serialize for ElicitationFieldMulti {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("key", &self.key)?;
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("kind", "multi")?;
        map.serialize_entry("options", &self.options)?;
        if let Some(value) = &self.min_items {
            map.serialize_entry("minItems", value)?;
        }
        if let Some(value) = &self.max_items {
            map.serialize_entry("maxItems", value)?;
        }
        if let Some(value) = &self.default {
            map.serialize_entry("default", value)?;
        }
        map.end()
    }
}

impl ElicitationFieldMulti {
    pub const KIND: &'static str = "multi";
}

impl ElicitationFieldMulti {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, required: bool, options: Vec<ElicitationOption>) -> Self {
        Self {
            key,
            title: None,
            description: None,
            required,
            options,
            min_items: None,
            max_items: None,
            default: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationFieldText {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub min_length: Option<i64>,
    pub max_length: Option<i64>,
    pub format: Option<ElicitationFieldTextFormat>,
    pub default: Option<String>,
}

impl Serialize for ElicitationFieldText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("key", &self.key)?;
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("kind", "text")?;
        if let Some(value) = &self.min_length {
            map.serialize_entry("minLength", value)?;
        }
        if let Some(value) = &self.max_length {
            map.serialize_entry("maxLength", value)?;
        }
        if let Some(value) = &self.format {
            map.serialize_entry("format", value)?;
        }
        if let Some(value) = &self.default {
            map.serialize_entry("default", value)?;
        }
        map.end()
    }
}

impl ElicitationFieldText {
    pub const KIND: &'static str = "text";
}

impl ElicitationFieldText {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, required: bool) -> Self {
        Self {
            key,
            title: None,
            description: None,
            required,
            min_length: None,
            max_length: None,
            format: None,
            default: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ElicitationFieldTextFormat {
        Email = "email",
        Uri = "uri",
        Date = "date",
        DateTime = "date-time",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ElicitationFieldNumber {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub integer: bool,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub default: Option<f64>,
}

impl Serialize for ElicitationFieldNumber {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("key", &self.key)?;
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("kind", "number")?;
        map.serialize_entry("integer", &self.integer)?;
        if let Some(value) = &self.minimum {
            map.serialize_entry("minimum", value)?;
        }
        if let Some(value) = &self.maximum {
            map.serialize_entry("maximum", value)?;
        }
        if let Some(value) = &self.default {
            map.serialize_entry("default", value)?;
        }
        map.end()
    }
}

impl ElicitationFieldNumber {
    pub const KIND: &'static str = "number";
}

impl ElicitationFieldNumber {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, required: bool, integer: bool) -> Self {
        Self {
            key,
            title: None,
            description: None,
            required,
            integer,
            minimum: None,
            maximum: None,
            default: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ElicitationFieldBoolean {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub default: Option<bool>,
}

impl Serialize for ElicitationFieldBoolean {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("key", &self.key)?;
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("kind", "boolean")?;
        if let Some(value) = &self.default {
            map.serialize_entry("default", value)?;
        }
        map.end()
    }
}

impl ElicitationFieldBoolean {
    pub const KIND: &'static str = "boolean";
}

impl ElicitationFieldBoolean {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, required: bool) -> Self {
        Self {
            key,
            title: None,
            description: None,
            required,
            default: None,
        }
    }
}

/// `label`
pub static LABEL_SCHEMA: Schema = Schema::at(&super::GRAPH, 2332);
/// `ElicitationOptionSchema`
pub static ELICITATION_OPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2334);
/// `ElicitationFieldSchema`
pub static ELICITATION_FIELD_SCHEMA: Schema = Schema::at(&super::GRAPH, 2346);
/// `ElicitationFormSchema`
pub static ELICITATION_FORM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2349);
orrery_schema::parsed!(ElicitationOption, ELICITATION_OPTION_SCHEMA);
orrery_schema::parsed!(ElicitationField, ELICITATION_FIELD_SCHEMA);
orrery_schema::parsed!(ElicitationForm, ELICITATION_FORM_SCHEMA);
