//! Session config options as the wire has them. Orrery's own shape is `SessionConfigOption` in
//! the model; `config_options::normalize_config_option` in `orrery-acp` maps one to the other.

use serde::{Deserialize, Serialize};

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
