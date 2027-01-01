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

/// Why an answer's options could not be read, in the words that JavaScript has for it: a person reads them as
/// the reason why the session did not open.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct UnreadableOptions(String);

type Read<T> = Result<T, UnreadableOptions>;

/// The options of an answer. The SDK checks what an agent asks and tells, and not what it answers,
/// so these are read as far as `normalizeConfigOption` in packages/agents/src/config-options.ts
/// gets: what is missing or no text reads as empty, and only what stops that function fails. A list
/// that is not read fails the open, for an option in it could be one a guard refuses.
///
/// The guards look at the current value and not at the `type`, so the value decides what an option
/// is here: `allow_all` that is `true` must never read as a choice of some other text.
///
/// `of` is what the TypeScript calls the answer.
pub(super) fn answered_options(of: &str, options: Option<&Value>) -> Read<Vec<SessionConfigOption>> {
    let options = list(options, &format!("{of}.configOptions"), "map")?;
    options.iter().map(answered_option).collect()
}

fn answered_option(option: &Value) -> Read<SessionConfigOption> {
    let option = fields(option, "id")?;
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
    let options = list(options, "sdk.options", "filter")?;
    if let Some(other) = options.iter().find(|option| !option.is_object() && !option.is_array()) {
        let other = other.as_str().map_or_else(|| json::stringify(other), str::to_owned);
        let why = format!("Cannot use 'in' operator to search for 'group' in {other}");
        return Err(UnreadableOptions(why));
    }
    let options = objects(options, "value")?;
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
            options: objects(list(group.get("options"), "g.options", "map")?, "value")?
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
    let available = list(modes.get("availableModes"), "created.modes.availableModes", "map")?;
    let available = objects(available, "id")?;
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

/// The list on which the TypeScript calls `method`. `name` is what stands there for it.
fn list<'a>(list: Option<&'a Value>, name: &str, method: &str) -> Read<&'a [Value]> {
    let why = match list {
        Some(Value::Array(list)) => return Ok(list),
        Some(Value::Null) => format!("Cannot read properties of null (reading '{method}')"),
        None => format!("Cannot read properties of undefined (reading '{method}')"),
        Some(_) => format!("{name}.{method} is not a function"),
    };
    Err(UnreadableOptions(why))
}

fn objects<'a>(list: &'a [Value], first: &str) -> Read<Vec<&'a Map<String, Value>>> {
    list.iter().map(|value| fields(value, first)).collect()
}

/// The fields of a value. JavaScript reads those of anything but `null`: of a list, a text or a number none is
/// there. `first` is the one it reads first.
fn fields<'a>(value: &'a Value, first: &str) -> Read<&'a Map<String, Value>> {
    static NONE: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);
    match value {
        Value::Null => {
            let why = format!("Cannot read properties of null (reading '{first}')");
            Err(UnreadableOptions(why))
        }
        Value::Object(fields) => Ok(fields),
        _ => Ok(&NONE),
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
