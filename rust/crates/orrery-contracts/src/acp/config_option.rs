//! Session config options as the wire has them. Orrery's own shape is `SessionConfigOption` in
//! the model; `config_options::normalize_config_option` in `orrery-acp` maps one to the other.

use std::sync::LazyLock;

use orrery_js::json;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Meta, lossy};

/// `SessionConfigOption`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigOption {
    #[serde(flatten)]
    pub value: SessionConfigOptionValue,
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `mode`, `model`, `model_config`, `thought_level`, or a word of the agent's own.
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// The part of an option its `type` decides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionConfigOptionValue {
    #[serde(rename_all = "camelCase")]
    Select {
        current_value: String,
        options: SessionConfigSelectOptions,
    },
    #[serde(rename_all = "camelCase")]
    Boolean { current_value: bool },
}

/// Plain options, or options in groups.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionConfigSelectOptions {
    Flat(Vec<SessionConfigSelectOption>),
    Grouped(Vec<SessionConfigSelectGroup>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigSelectOption {
    pub value: String,
    pub name: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigSelectGroup {
    pub group: String,
    pub name: String,
    #[serde(default, deserialize_with = "lossy::vec")]
    pub options: Vec<SessionConfigSelectOption>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// The older `modes` of a session, which `configOptions` replaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModeState {
    pub current_mode_id: String,
    pub available_modes: Vec<SessionMode>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMode {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// Why an answer's options could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct UnreadableOptions(&'static str);

type Read<T> = Result<T, UnreadableOptions>;

/// The options of an answer. The SDK checks what an agent asks and tells, and not what it answers,
/// so these are read as far as `normalizeConfigOption` in packages/agents/src/config-options.ts
/// gets: what is missing or no text reads as empty, and only what stops that function fails. A list
/// that is not read fails the open, for an option in it could be one a guard refuses.
///
/// The guards look at the current value and not at the `type`, so the value decides what an option
/// is here: `allow_all` that is `true` must never read as a choice of some other text.
pub(super) fn answered_options(options: &Value) -> Read<Vec<SessionConfigOption>> {
    let options = options
        .as_array()
        .ok_or(UnreadableOptions("the session config options are not a list"))?;
    options.iter().map(answered_option).collect()
}

fn answered_option(option: &Value) -> Read<SessionConfigOption> {
    let option = fields(option).ok_or(UnreadableOptions("Cannot read properties of null (reading 'id')"))?;
    let options = if option.get("type").is_some_and(|kind| kind == "boolean") {
        SessionConfigSelectOptions::Flat(Vec::new())
    } else {
        answered_choices(option.get("options"))?
    };
    Ok(SessionConfigOption {
        value: match option.get("currentValue") {
            Some(Value::Bool(current_value)) => SessionConfigOptionValue::Boolean {
                current_value: *current_value,
            },
            _ => SessionConfigOptionValue::Select {
                current_value: text(option, "currentValue"),
                options,
            },
        },
        id: text(option, "id"),
        name: text(option, "name"),
        description: said(option, "description"),
        category: said(option, "category"),
        meta: None,
    })
}

fn answered_choices(options: Option<&Value>) -> Read<SessionConfigSelectOptions> {
    let choices = list(options, NO_CHOICES)?;
    // The TypeScript looks for `group` in each one, and a text or a number has nothing in it.
    if !choices.iter().all(|choice| choice.is_object() || choice.is_array()) {
        return Err(NO_OBJECT);
    }
    let options = objects(choices)?;
    let groups: Vec<_> = options.iter().filter(|option| option.contains_key("group")).collect();
    if groups.is_empty() {
        return Ok(SessionConfigSelectOptions::Flat(
            options.into_iter().map(choice).collect(),
        ));
    }
    let groups = groups.into_iter().map(|group| {
        Ok(SessionConfigSelectGroup {
            group: text(group, "group"),
            name: text(group, "name"),
            options: objects(list(group.get("options"), NO_LIST)?)?
                .into_iter()
                .map(choice)
                .collect(),
            meta: None,
        })
    });
    Ok(SessionConfigSelectOptions::Grouped(groups.collect::<Read<_>>()?))
}

fn choice(option: &Map<String, Value>) -> SessionConfigSelectOption {
    SessionConfigSelectOption {
        value: text(option, "value"),
        name: text(option, "name"),
        description: said(option, "description"),
        meta: None,
    }
}

/// The `modes` of an answer without `configOptions`, read the same way.
pub(super) fn answered_modes(modes: &Value) -> Read<Option<SessionModeState>> {
    if !lossy::is_truthy(modes) {
        return Ok(None);
    }
    let available = objects(list(modes.get("availableModes"), NO_LIST)?)?;
    Ok(Some(SessionModeState {
        current_mode_id: modes
            .as_object()
            .map(|modes| text(modes, "currentModeId"))
            .unwrap_or_default(),
        available_modes: available
            .into_iter()
            .map(|mode| SessionMode {
                id: text(mode, "id"),
                name: text(mode, "name"),
                description: said(mode, "description"),
                meta: None,
            })
            .collect(),
        meta: None,
    }))
}

// What JavaScript says where the list is not there at all.
const NO_CHOICES: UnreadableOptions = UnreadableOptions("Cannot read properties of undefined (reading 'filter')");
const NO_LIST: UnreadableOptions = UnreadableOptions("Cannot read properties of undefined (reading 'map')");

const NO_OBJECT: UnreadableOptions = UnreadableOptions("a choice of a session config option is not an object");

fn list(list: Option<&Value>, missing: UnreadableOptions) -> Read<&[Value]> {
    let list = list.ok_or(missing)?.as_array();
    Ok(list.ok_or(UnreadableOptions(
        "the choices of a session config option are not a list",
    ))?)
}

fn objects(list: &[Value]) -> Read<Vec<&Map<String, Value>>> {
    list.iter().map(|value| fields(value).ok_or(NO_OBJECT)).collect()
}

/// The fields of a value. JavaScript reads those of anything but `null`: of a list, a text or a number none is
/// there.
fn fields(value: &Value) -> Option<&Map<String, Value>> {
    static NONE: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);
    match value {
        Value::Null => None,
        Value::Object(fields) => Some(fields),
        _ => Some(&NONE),
    }
}

/// A value that is no text keeps its JSON, so that it equals no text a guard allows.
fn text(of: &Map<String, Value>, key: &str) -> String {
    match of.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => json::stringify(other),
    }
}

fn said(of: &Map<String, Value>, key: &str) -> Option<String> {
    of.get(key).and_then(Value::as_str).map(str::to_owned)
}
