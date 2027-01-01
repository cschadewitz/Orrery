//! Session config options: the ACP shapes converted into Orrery's own [`SessionConfigOption`], so
//! the engine never depends on ACP. Legacy `modes` become one select with `category: "mode"`; when
//! an agent sends both, `configOptions` wins, as the ACP spec requires.
//!
//! From packages/agents/src/config-options.ts.

use super::model::{
    SessionConfigOption, SessionConfigOptionBoolean, SessionConfigOptionSelect, SessionConfigOptionSelectOptions,
    SessionConfigSelectGroup, SessionConfigSelectOption,
};
use crate::acp;

/// `...(text ? { key: text } : {})`: an empty text is left out too.
fn said(text: Option<&String>) -> Option<String> {
    text.filter(|text| !text.is_empty()).cloned()
}

fn select_option(option: &acp::SessionConfigSelectOption) -> SessionConfigSelectOption {
    SessionConfigSelectOption {
        value: option.value.clone(),
        name: option.name.clone(),
        description: said(option.description.as_ref()),
    }
}

pub fn normalize_config_option(option: &acp::SessionConfigOption) -> SessionConfigOption {
    let id = option.id.clone();
    let name = option.name.clone();
    let description = said(option.description.as_ref());
    let category = said(option.category.as_ref());
    match &option.value {
        acp::SessionConfigOptionValue::Boolean { current_value } => {
            SessionConfigOption::Boolean(SessionConfigOptionBoolean {
                id,
                name,
                description,
                category,
                current_value: *current_value,
            })
        }
        acp::SessionConfigOptionValue::Select { current_value, options } => {
            SessionConfigOption::Select(SessionConfigOptionSelect {
                id,
                name,
                description,
                category,
                current_value: current_value.clone(),
                options: match options {
                    acp::SessionConfigSelectOptions::Flat(options) => {
                        SessionConfigOptionSelectOptions::Options(options.iter().map(select_option).collect())
                    }
                    acp::SessionConfigSelectOptions::Grouped(groups) => SessionConfigOptionSelectOptions::Groups(
                        groups
                            .iter()
                            .map(|group| SessionConfigSelectGroup {
                                group: group.group.clone(),
                                name: group.name.clone(),
                                options: group.options.iter().map(select_option).collect(),
                            })
                            .collect(),
                    ),
                },
            })
        }
    }
}

/// The options a `session/new` (or load) response carries, `configOptions` preferred over `modes`.
pub fn normalize_session_config(
    config_options: Option<&[acp::SessionConfigOption]>,
    modes: Option<&acp::SessionModeState>,
) -> Vec<SessionConfigOption> {
    if let Some(options) = config_options {
        return options.iter().map(normalize_config_option).collect();
    }
    let Some(modes) = modes else { return Vec::new() };
    vec![SessionConfigOption::Select(SessionConfigOptionSelect {
        id: "mode".to_owned(),
        name: "Mode".to_owned(),
        description: None,
        category: Some("mode".to_owned()),
        current_value: modes.current_mode_id.clone(),
        options: SessionConfigOptionSelectOptions::Options(
            modes
                .available_modes
                .iter()
                .map(|mode| SessionConfigSelectOption {
                    value: mode.id.clone(),
                    name: mode.name.clone(),
                    description: said(mode.description.as_ref()),
                })
                .collect(),
        ),
    })]
}

/// One line naming each option's current value, for the event log.
pub fn describe_config_options(options: &[acp::SessionConfigOption]) -> String {
    if options.is_empty() {
        return "config options: none".to_owned();
    }
    let values: Vec<String> = options
        .iter()
        .map(|option| match &option.value {
            acp::SessionConfigOptionValue::Select { current_value, .. } => format!("{}={current_value}", option.id),
            acp::SessionConfigOptionValue::Boolean { current_value } => format!("{}={current_value}", option.id),
        })
        .collect();
    format!("config options: {}", values.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn options(value: Value) -> Vec<acp::SessionConfigOption> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn config_options_win_over_modes() {
        let modes: acp::SessionModeState = serde_json::from_value(json!({
            "currentModeId": "ask", "availableModes": [{"id": "ask", "name": "Ask", "description": ""}, {"id": "code", "name": "Code"}],
        }))
        .unwrap();
        let sent = options(json!([
            {"type": "select", "id": "model", "name": "Model", "category": "model", "currentValue": "a",
                "options": [{"group": "g", "name": "G", "options": [{"value": "a", "name": "A", "description": "d"}]}]},
            {"type": "boolean", "id": "fast", "name": "Fast", "description": "", "currentValue": true},
        ]));
        assert_eq!(
            serde_json::to_value(normalize_session_config(Some(&sent), Some(&modes))).unwrap(),
            json!([
                {"type": "select", "id": "model", "name": "Model", "category": "model", "currentValue": "a",
                    "options": [{"group": "g", "name": "G", "options": [{"value": "a", "name": "A", "description": "d"}]}]},
                {"type": "boolean", "id": "fast", "name": "Fast", "currentValue": true},
            ])
        );
        assert_eq!(
            serde_json::to_value(normalize_session_config(None, Some(&modes))).unwrap(),
            json!([{"type": "select", "id": "mode", "name": "Mode", "category": "mode", "currentValue": "ask",
                "options": [{"value": "ask", "name": "Ask"}, {"value": "code", "name": "Code"}]}])
        );
        assert!(normalize_session_config(Some(&[]), Some(&modes)).is_empty());
        assert!(normalize_session_config(None, None).is_empty());
        assert_eq!(describe_config_options(&sent), "config options: model=a, fast=true");
        assert_eq!(describe_config_options(&[]), "config options: none");
    }
}
