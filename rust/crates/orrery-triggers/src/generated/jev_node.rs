//! Generated from packages/integrations/src/jev/node.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_artifact::ArtifactRef;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum JevQuestion {
    Noul(JevQuestionNoul),
    Choice(JevQuestionChoice),
    Score(JevQuestionScore),
}

impl<'de> Deserialize<'de> for JevQuestion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("noul") => types::read(value).map(Self::Noul),
            Some("choice") => types::read(value).map(Self::Choice),
            Some("score") => types::read(value).map(Self::Score),
            _ => Err(types::unknown_tag("JevQuestion", "type", &value)),
        }
    }
}

impl JevQuestion {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::Noul(_) => "noul",
            Self::Choice(_) => "choice",
            Self::Score(_) => "score",
        }
    }

    pub fn instructions(&self) -> &str {
        match self {
            Self::Noul(inner) => &inner.instructions,
            Self::Choice(inner) => &inner.instructions,
            Self::Score(inner) => &inner.instructions,
        }
    }
}

impl From<JevQuestionNoul> for JevQuestion {
    fn from(value: JevQuestionNoul) -> Self {
        Self::Noul(value)
    }
}

impl From<JevQuestionChoice> for JevQuestion {
    fn from(value: JevQuestionChoice) -> Self {
        Self::Choice(value)
    }
}

impl From<JevQuestionScore> for JevQuestion {
    fn from(value: JevQuestionScore) -> Self {
        Self::Score(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JevEvalNode {
    pub name: Option<String>,
    pub description: Option<String>,
    pub max_attempts: Option<i64>,
    pub meta: Option<IndexMap<String, Value>>,
    /// The artifacts to judge - explicit, never "everything the run has".
    pub inputs: Vec<ArtifactRef>,
    /// Extra state sections, each a template rendered against the step context (e.g. the acceptance criteria).
    pub context: IndexMap<String, String>,
    /// Pinned model version (`jev-1.13.0`); falls back to the plugin's. Aliases are refused.
    pub model: Option<String>,
    /// What the questions are, as a versioned unit, so an answer can be traced to the rubric that produced it.
    pub rubric: JevEvalNodeRubric,
    pub questions: IndexMap<String, JevQuestion>,
    /// Upper bound on the serialised state, in characters. Over it the step fails; nothing is truncated.
    pub max_state_chars: i64,
    /// Per-call timeout, cancelled earlier if the run is.
    pub timeout_ms: i64,
    /// `fail` (default): a provider error, an invalid response or an over-sized state fails the
    /// step like any other. `record`: the step completes with `data.status: "failed"` and an
    /// evaluation artifact that says so, so a shadow evaluation never blocks the run it shadows.
    /// Neither ever yields an answer that was not returned.
    pub on_error: JevEvalNodeOnError,
    /// `true` states that asking the model again is safe: an evaluation changes nothing outside
    /// Orrery. Only then may `maxAttempts` repeat an attempt whose request was already sent (a timeout
    /// or lost response leaves its outcome unknown). Failures before the request is sent are
    /// retried either way (#357).
    pub repeatable: Option<bool>,
    pub produces: JevEvalNodeProduces,
}

impl Serialize for JevEvalNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "custom:jev-eval")?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        map.serialize_entry("inputs", &self.inputs)?;
        map.serialize_entry("context", &self.context)?;
        if let Some(value) = &self.model {
            map.serialize_entry("model", value)?;
        }
        map.serialize_entry("rubric", &self.rubric)?;
        map.serialize_entry("questions", &self.questions)?;
        map.serialize_entry("maxStateChars", &self.max_state_chars)?;
        map.serialize_entry("timeoutMs", &self.timeout_ms)?;
        map.serialize_entry("onError", &self.on_error)?;
        if let Some(value) = &self.repeatable {
            map.serialize_entry("repeatable", value)?;
        }
        map.serialize_entry("produces", &self.produces)?;
        map.end()
    }
}

impl JevEvalNode {
    pub const TYPE: &'static str = "custom:jev-eval";
}

impl JevEvalNode {
    /// The fields without a default. The others have theirs.
    pub fn new(
        inputs: Vec<ArtifactRef>,
        rubric: JevEvalNodeRubric,
        questions: IndexMap<String, JevQuestion>,
        produces: JevEvalNodeProduces,
    ) -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            inputs,
            context: IndexMap::new(),
            model: None,
            rubric,
            questions,
            max_state_chars: 96000,
            timeout_ms: 60000,
            on_error: JevEvalNodeOnError::Fail,
            repeatable: None,
            produces,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JevQuestionNoul {
    pub instructions: String,
    pub criteria: Option<JevQuestionNoulCriteria>,
}

impl Serialize for JevQuestionNoul {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "noul")?;
        map.serialize_entry("instructions", &self.instructions)?;
        if let Some(value) = &self.criteria {
            map.serialize_entry("criteria", value)?;
        }
        map.end()
    }
}

impl JevQuestionNoul {
    pub const TYPE: &'static str = "noul";
}

impl JevQuestionNoul {
    /// The fields without a default. The others have theirs.
    pub fn new(instructions: String) -> Self {
        Self {
            instructions,
            criteria: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JevQuestionNoulCriteria {
    pub r#true: String,
    pub r#false: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JevQuestionChoice {
    pub instructions: String,
    pub criteria: IndexMap<String, JevQuestionChoiceCriteria>,
}

impl Serialize for JevQuestionChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "choice")?;
        map.serialize_entry("instructions", &self.instructions)?;
        map.serialize_entry("criteria", &self.criteria)?;
        map.end()
    }
}

impl JevQuestionChoice {
    pub const TYPE: &'static str = "choice";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum JevQuestionChoiceCriteria {
    String(String),
    Map(IndexMap<String, Value>),
}

impl<'de> Deserialize<'de> for JevQuestionChoiceCriteria {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_object()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Map(inner));
        }
        Err(types::no_variant("JevQuestionChoiceCriteria"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JevQuestionScore {
    pub instructions: String,
    pub criteria: Vec<String>,
}

impl Serialize for JevQuestionScore {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "score")?;
        map.serialize_entry("instructions", &self.instructions)?;
        map.serialize_entry("criteria", &self.criteria)?;
        map.end()
    }
}

impl JevQuestionScore {
    pub const TYPE: &'static str = "score";
}

/// What the questions are, as a versioned unit, so an answer can be traced to the rubric that produced it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JevEvalNodeRubric {
    pub id: String,
    pub version: JevEvalNodeRubricVersion,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum JevEvalNodeRubricVersion {
    String(String),
    Number(i64),
}

impl<'de> Deserialize<'de> for JevEvalNodeRubricVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_number() {
            return types::read(value).map(Self::Number);
        }
        Err(types::no_variant("JevEvalNodeRubricVersion"))
    }
}

orrery_schema::string_enum! {
    /// `fail` (default): a provider error, an invalid response or an over-sized state fails the
    /// step like any other. `record`: the step completes with `data.status: "failed"` and an
    /// evaluation artifact that says so, so a shadow evaluation never blocks the run it shadows.
    /// Neither ever yields an answer that was not returned.
    pub enum JevEvalNodeOnError {
        Fail = "fail",
        Record = "record",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JevEvalNodeProduces {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Default for JevEvalNodeProduces {
    fn default() -> Self {
        Self {
            kind: "evaluation".to_owned(),
            name: None,
        }
    }
}

/// `IdSchema`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 120);
/// `JevQuestionSchema`
pub static JEV_QUESTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 133);
/// `JevEvalNodeSchema`
pub static JEV_EVAL_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 152);
orrery_schema::parsed!(JevQuestion, JEV_QUESTION_SCHEMA);
orrery_schema::parsed!(JevEvalNode, JEV_EVAL_NODE_SCHEMA);
