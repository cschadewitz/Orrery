//! The model and effort choices of a Claude Agent SDK session (#1120), as Orrery session config
//! options: one `model` select (`category: "model"`, which a run's model selection sets, #187)
//! and, for a model that takes one, an `effort` select (`category: "thought_level"`).
//!
//! The models are the ones Claude Code itself lists at `initialize`. Their names and descriptions
//! are the CLI's text, shown to people as the choices' labels only: they are cut to a short length,
//! control characters are taken out, and a row without a usable id is left out. Nothing here
//! reaches an error message except the ids Orrery was asked for.

use orrery_contracts::agents::{
    SessionConfigOption, SessionConfigOptionSelect, SessionConfigOptionSelectOptions, SessionConfigSelectOption,
};
use orrery_js::{regexp, string};
use serde_json::Value;

use crate::js::{items_of, text_of};

pub const CLAUDE_SDK_MODEL_OPTION: &str = "model";
pub const CLAUDE_SDK_EFFORT_OPTION: &str = "effort";
/// The effort value that sets none: Claude Code's own default for the model.
pub const CLAUDE_SDK_DEFAULT_EFFORT: &str = "default";

/// The efforts Orrery offers, and their names for people.
const EFFORTS: [(&str, &str); 5] = [
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Xhigh"),
    ("max", "Max"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeModelChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    pub efforts: Vec<&'static str>,
}

const MAX_LABEL: usize = 80;
const MAX_DESCRIPTION: usize = 200;
const MAX_MODELS: usize = 64;

/// A model id: what Claude Code lists and `setModel` takes. Anything else is not offered.
fn is_model_id(value: &str) -> bool {
    regexp!(r"^[A-Za-z0-9][A-Za-z0-9._:@/[\]-]{0,127}$").test(value)
}

/// CLI text cleaned for showing to people: control and direction characters out, cut to `max`.
pub fn claude_label(value: Option<&Value>, max: usize) -> Option<String> {
    let clean: String = text_of(value)?
        .chars()
        .map(|c| match c {
            '\u{0}'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => ' ',
            c => c,
        })
        .collect();
    let clean = string::trim(&clean);
    if clean.is_empty() {
        return None;
    }
    if string::len(clean) <= max {
        return Some(clean.to_owned());
    }
    let end = isize::try_from(max).unwrap_or(isize::MAX) - 1;
    Some(format!("{}\u{2026}", string::slice(clean, 0, Some(end))))
}

/// The models Claude Code listed at `initialize`, cleaned; duplicates and bad rows left out.
pub fn claude_model_choices(models: Option<&Value>) -> Vec<ClaudeModelChoice> {
    let mut choices: Vec<ClaudeModelChoice> = Vec::new();
    for m in items_of(models).iter().take(MAX_MODELS) {
        let Some(value) = text_of(m.get("value")).filter(|v| is_model_id(v)) else {
            continue;
        };
        if choices.iter().any(|c| c.value == value) {
            continue;
        }
        let supported = items_of(m.get("supportedEffortLevels"));
        let takes_effort = m.get("supportsEffort") == Some(&Value::Bool(true));
        choices.push(ClaudeModelChoice {
            value: value.to_owned(),
            name: claude_label(m.get("displayName"), MAX_LABEL).unwrap_or_else(|| value.to_owned()),
            description: claude_label(m.get("description"), MAX_DESCRIPTION),
            efforts: EFFORTS
                .iter()
                .map(|(effort, _)| *effort)
                .filter(|effort| takes_effort && supported.iter().any(|s| s == effort))
                .collect(),
        });
    }
    choices
}

/// The model a session starts on: Claude Code's `default` row when it lists one, else the first.
pub fn initial_model(choices: &[ClaudeModelChoice]) -> Option<&str> {
    let default = choices.iter().find(|c| c.value == "default");
    default.or_else(|| choices.first()).map(|c| c.value.as_str())
}

fn efforts_of<'a>(choices: &'a [ClaudeModelChoice], model: &str) -> &'a [&'static str] {
    choices.iter().find(|c| c.value == model).map_or(&[], |c| &c.efforts)
}

/// The session's config options for `model` and `effort` as they stand.
pub fn claude_sdk_config_options(
    choices: &[ClaudeModelChoice],
    model: Option<&str>,
    effort: &str,
) -> Vec<SessionConfigOption> {
    let Some(model) = model.filter(|_| !choices.is_empty()) else {
        return Vec::new();
    };
    let select = |id: &str, name: &str, category: &str, current: &str, options| {
        SessionConfigOption::Select(SessionConfigOptionSelect {
            id: id.to_owned(),
            name: name.to_owned(),
            description: None,
            category: Some(category.to_owned()),
            current_value: current.to_owned(),
            options: SessionConfigOptionSelectOptions::Options(options),
        })
    };
    let models = choices.iter().map(|c| SessionConfigSelectOption {
        value: c.value.clone(),
        name: c.name.clone(),
        description: c.description.clone(),
    });
    let mut options = vec![select(
        CLAUDE_SDK_MODEL_OPTION,
        "Model",
        "model",
        model,
        models.collect(),
    )];
    let supported = efforts_of(choices, model);
    if !supported.is_empty() {
        let mut efforts = vec![SessionConfigSelectOption {
            value: CLAUDE_SDK_DEFAULT_EFFORT.to_owned(),
            name: "Default".to_owned(),
            description: Some("Claude Code's default for the model".to_owned()),
        }];
        efforts.extend(
            EFFORTS
                .iter()
                .filter(|(value, _)| supported.contains(value))
                .map(|(value, name)| SessionConfigSelectOption {
                    value: (*value).to_owned(),
                    name: (*name).to_owned(),
                    description: None,
                }),
        );
        options.push(select(
            CLAUDE_SDK_EFFORT_OPTION,
            "Effort",
            "thought_level",
            effort,
            efforts,
        ));
    }
    options
}

/// Whether `model` takes `effort` (`default` always fits).
pub fn effort_fits(choices: &[ClaudeModelChoice], model: &str, effort: &str) -> bool {
    effort == CLAUDE_SDK_DEFAULT_EFFORT || efforts_of(choices, model).contains(&effort)
}

#[cfg(test)]
mod tests {
    use orrery_js::json::{parse, to_value};
    use serde_json::json;

    use super::*;
    use crate::testing::answer;

    #[test]
    fn offers_what_the_typescript_offers() {
        orrery_vectors::load("claude/config-options.label").check(|case| {
            let input = parse(&case.input).unwrap();
            answer(claude_label(input.get("value"), 10).map(Value::from))
        });
        orrery_vectors::load("claude/config-options.options").check(|case| {
            let input = parse(&case.input).unwrap();
            let choices = claude_model_choices(input.get("models"));
            let initial = initial_model(&choices);
            let model = input["model"].as_str().or(initial);
            let effort = input["effort"].as_str().unwrap();
            answer(Some(json!({
                "initial": initial,
                "options": to_value(&claude_sdk_config_options(&choices, model, effort)),
                "fits": effort_fits(&choices, model.unwrap_or("none"), effort),
            })))
        });
    }
}
