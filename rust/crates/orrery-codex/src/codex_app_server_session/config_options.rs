//! The model and reasoning effort a person may choose, from Codex's own model list.

use orrery_base::Logger;
use orrery_model::generated::model_agent::{
    SessionConfigOption, SessionConfigOptionSelect, SessionConfigOptionSelectOptions, SessionConfigSelectOption,
};
use serde_json::json;

use crate::codex_app_server_live_controls::{CodexListedModel, codex_listed_models, codex_visible_models};

use super::state::Connection;

pub(super) const MODEL_OPTION: &str = "model";
pub(super) const EFFORT_OPTION: &str = "reasoning_effort";

/// The model and reasoning-effort options, from Codex's own model list. A list Codex cannot
/// give leaves only the current model, never a guess.
pub(super) async fn read_config_options(
    c: &Connection,
    model: Option<&str>,
    effort: Option<&str>,
    logger: &dyn Logger,
) -> Vec<SessionConfigOption> {
    let models = match c.request_within("model/list", json!({}), 10_000).await {
        Ok(answer) => codex_listed_models(&answer),
        Err(error) => {
            logger.warn("Codex did not list its models", json!({ "error": error.message() }));
            Vec::new()
        }
    };
    config_options_from(&models, model, effort)
}

/// The model and reasoning-effort options from Codex's listed models; only the current model when
/// none are listed.
pub(super) fn config_options_from(
    models: &[CodexListedModel],
    model: Option<&str>,
    effort: Option<&str>,
) -> Vec<SessionConfigOption> {
    let Some(model) = model.filter(|model| !model.is_empty()) else {
        return Vec::new();
    };
    let select = |id: &str, name: &str, category: &str, current: &str, options: Vec<SessionConfigSelectOption>| {
        SessionConfigOption::Select(SessionConfigOptionSelect {
            id: id.to_owned(),
            name: name.to_owned(),
            description: None,
            category: Some(category.to_owned()),
            current_value: current.to_owned(),
            options: SessionConfigOptionSelectOptions::Options(options),
        })
    };
    let mut visible = codex_visible_models(models, Some(model));
    if !visible.iter().any(|listed| listed.model == model) {
        let current = CodexListedModel {
            model: model.to_owned(),
            display_name: model.to_owned(),
            description: String::new(),
            hidden: false,
            efforts: Vec::new(),
            default_effort: None,
        };
        visible.insert(0, current);
    }
    let choices = visible.iter().map(|listed| SessionConfigSelectOption {
        value: listed.model.clone(),
        name: listed.display_name.clone(),
        description: Some(listed.description.clone()).filter(|description| !description.is_empty()),
    });
    let mut options = vec![select(MODEL_OPTION, "Model", "model", model, choices.collect())];
    let current = visible.iter().find(|listed| listed.model == model);
    let efforts = current.map_or(&[][..], |current| &current.efforts);
    // A Codex config that names no effort leaves the thread without one: it then runs on the model's
    // default.
    let running = effort.or_else(|| current?.default_effort.as_deref());
    if let Some(running) = running.filter(|running| !running.is_empty() && !efforts.is_empty()) {
        let choices = efforts
            .iter()
            .map(|effort| SessionConfigSelectOption::new(effort.clone(), effort.clone()));
        options.push(select(
            EFFORT_OPTION,
            "Reasoning effort",
            "thought_level",
            running,
            choices.collect(),
        ));
    }
    options
}
