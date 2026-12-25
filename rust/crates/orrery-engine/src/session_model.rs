//! Applying a run's selected model to an agent session (#187), from
//! packages/engine/src/session-model.ts.
//!
//! The model comes from `run.overrides.model` (one id for every agent, or a map keyed by agent
//! id), falling back to the agent's configured `defaultModel`. It is applied through the
//! session's `category: "model"` config option when the agent offers one; an agent that offers
//! none can only be run on a model its config declares in `models`, which is recorded as
//! declared because there is nothing to set.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::AgentSession;
use orrery_model::{
    AgentSpec, RunOverrides, RunOverridesModel, SessionConfigOption, SessionConfigOptionSelect,
    SessionConfigOptionSelectOptions,
};

/// How a session came to run on a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppliedModel {
    /// A `session/set_config_option` was sent.
    Set,
    /// The option already had that value.
    Current,
    /// The agent has no model option and its config lists the id.
    Declared,
}

/// The model a run wants from this agent, or `None` when it selects none.
pub fn selected_model(overrides: Option<&RunOverrides>, agent: &AgentSpec) -> Option<String> {
    let own = match overrides.and_then(|overrides| overrides.model.as_ref()) {
        Some(RunOverridesModel::String(model)) => Some(model),
        Some(RunOverridesModel::Map(models)) => models.get(&agent.id),
        None => None,
    };
    own.or(agent.default_model.as_ref()).cloned()
}

fn model_option(session: &dyn AgentSession) -> Option<SessionConfigOptionSelect> {
    session.config_options().into_iter().find_map(|option| match option {
        SessionConfigOption::Select(option) if option.category.as_deref() == Some("model") => Some(option),
        _ => None,
    })
}

/// The model the session is on now: the model option's value, or `None` when it has none.
pub fn current_model(session: &dyn AgentSession) -> Option<String> {
    model_option(session).map(|option| option.current_value)
}

/// Make `session` run on `model`, and say how it got there. Fails with `AGENT_MODEL_NOT_FOUND`
/// naming what is available when the id is in neither place, and passes the agent's own refusal
/// of the set through as it came.
pub async fn apply_model(session: &dyn AgentSession, agent: &AgentSpec, model: &str) -> Result<AppliedModel> {
    if let Some(option) = model_option(session) {
        let offered = offered_values(&option);
        if !offered.contains(&model) {
            return Err(not_found(agent, model, &offered, "offered by the agent's session"));
        }
        if option.current_value == model {
            return Ok(AppliedModel::Current);
        }
        session.set_config_option(&option.id, model.into()).await?;
        return Ok(AppliedModel::Set);
    }
    let declared = Vec::from_iter(agent.models.iter().flatten().map(|declared| declared.id.as_str()));
    if !declared.contains(&model) {
        return Err(not_found(agent, model, &declared, "declared in its config (`models`)"));
    }
    Ok(AppliedModel::Declared)
}

/// Every value the select offers, flattening groups: `configOptionValues`.
fn offered_values(option: &SessionConfigOptionSelect) -> Vec<&str> {
    match &option.options {
        SessionConfigOptionSelectOptions::Options(options) => {
            options.iter().map(|option| option.value.as_str()).collect()
        }
        SessionConfigOptionSelectOptions::Groups(groups) => {
            let options = groups.iter().flat_map(|group| &group.options);
            options.map(|option| option.value.as_str()).collect()
        }
    }
}

fn not_found(agent: &AgentSpec, model: &str, available: &[&str], from: &str) -> OrreryError {
    let instead = if available.is_empty() {
        "it offers no model option and declares no models".to_owned()
    } else {
        format!("models {from}: {}", available.join(", "))
    };
    OrreryError::new(
        ErrorCode::AgentModelNotFound,
        format!("agent '{}' has no model '{model}'; {instead}", agent.id),
    )
    .with_details(json!({ "agentId": agent.id, "model": model, "available": available }))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use async_trait::async_trait;
    use orrery_base::{Promise, Subscription};
    use orrery_contracts::agents::{ConfigOptionValue, PromptInput, PromptOptions, TurnResult, UpdateListener};
    use orrery_model::{AgentSpecModels, PermissionPolicy};
    use pretty_assertions::assert_eq;
    use serde_json::Value;

    use super::*;

    /// A session that only has config options. It keeps what it was asked to set.
    #[derive(Default)]
    struct Offering {
        options: Vec<SessionConfigOption>,
        refuses: bool,
        sets: RefCell<Vec<(String, ConfigOptionValue)>>,
    }

    #[async_trait(?Send)]
    impl AgentSession for Offering {
        fn id(&self) -> &'static str {
            "session"
        }
        fn agent_id(&self) -> &'static str {
            "claude"
        }
        fn host_id(&self) -> &'static str {
            "local"
        }
        fn cwd(&self) -> &'static str {
            "/work"
        }
        fn acp_session_id(&self) -> &'static str {
            "session"
        }
        fn closed(&self) -> Promise<()> {
            Promise::resolved(())
        }
        async fn prompt(&self, _: PromptInput, _: PromptOptions) -> Result<TurnResult> {
            unreachable!("applying a model starts no turn")
        }
        fn on_update(&self, _: UpdateListener) -> Subscription {
            unreachable!("applying a model listens to nothing")
        }
        fn config_options(&self) -> Vec<SessionConfigOption> {
            self.options.clone()
        }
        async fn set_config_option(&self, id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
            if self.refuses {
                return Err(OrreryError::new(ErrorCode::AgentProtocol, "not now"));
            }
            self.sets.borrow_mut().push((id.to_owned(), value));
            Ok(self.options.clone())
        }
        async fn cancel(&self) -> Result<()> {
            Ok(())
        }
        async fn close(&self) -> Result<()> {
            Ok(())
        }
    }

    fn offering(options: Value) -> Offering {
        Offering {
            options: serde_json::from_value(options).expect("config options"),
            ..Offering::default()
        }
    }

    /// On `sonnet`, with `opus` to choose. The other options are not the model's.
    fn sonnet_or_opus() -> Offering {
        let choices = json!([{ "value": "sonnet", "name": "Sonnet" }, { "value": "opus", "name": "Opus" }]);
        offering(json!([
            { "type": "boolean", "id": "fast", "name": "Fast", "category": "model", "currentValue": true },
            { "type": "select", "id": "mode", "name": "Mode", "category": "mode", "currentValue": "ask", "options": [] },
            {
                "type": "select", "id": "model-id", "name": "Model", "category": "model", "currentValue": "sonnet",
                "options": choices,
            },
        ]))
    }

    fn declares(models: &[&str]) -> AgentSpec {
        let models = models
            .iter()
            .map(|id| AgentSpecModels::new((*id).to_owned(), (*id).to_owned()));
        let mut agent = AgentSpec::new("claude".to_owned(), PermissionPolicy::default());
        agent.models = Some(models.collect());
        agent
    }

    #[test]
    fn a_run_selects_its_override_before_the_agents_default() {
        let mut agent = declares(&[]);
        assert_eq!(selected_model(None, &agent), None);
        agent.default_model = Some("sonnet".to_owned());
        let selected = |model: Value| {
            let overrides = serde_json::from_value(json!({ "model": model })).expect("overrides");
            selected_model(Some(&overrides), &agent)
        };
        assert_eq!(selected(json!("opus")).as_deref(), Some("opus"));
        assert_eq!(selected(json!({ "claude": "opus" })).as_deref(), Some("opus"));
        assert_eq!(selected(json!({ "reviewer": "opus" })).as_deref(), Some("sonnet"));
        assert_eq!(selected_model(None, &agent).as_deref(), Some("sonnet"));
    }

    #[tokio::test]
    async fn sets_the_model_option_only_when_it_has_another_value() {
        let (session, agent) = (sonnet_or_opus(), declares(&[]));
        assert_eq!(current_model(&session).as_deref(), Some("sonnet"));
        let applied = apply_model(&session, &agent, "sonnet").await;
        assert_eq!(applied.expect("applied"), AppliedModel::Current);
        assert!(session.sets.borrow().is_empty());
        let applied = apply_model(&session, &agent, "opus").await;
        assert_eq!(applied.expect("applied"), AppliedModel::Set);
        assert_eq!(*session.sets.borrow(), [("model-id".to_owned(), "opus".into())]);
    }

    #[tokio::test]
    async fn finds_a_model_in_a_group() {
        let session = offering(json!([{
            "type": "select", "id": "model", "name": "Model", "category": "model", "currentValue": "a",
            "options": [
                { "group": "one", "name": "One", "options": [{ "value": "a", "name": "A" }] },
                { "group": "two", "name": "Two", "options": [{ "value": "b", "name": "B" }] },
            ],
        }]));
        let applied = apply_model(&session, &declares(&[]), "b").await;
        assert_eq!(applied.expect("applied"), AppliedModel::Set);
    }

    #[tokio::test]
    async fn passes_the_agents_own_refusal_through() {
        let session = Offering {
            refuses: true,
            ..sonnet_or_opus()
        };
        let refused = apply_model(&session, &declares(&[]), "opus")
            .await
            .expect_err("refused");
        assert!(refused.is(ErrorCode::AgentProtocol));
        assert_eq!(refused.message(), "not now");
    }

    #[tokio::test]
    async fn an_agent_with_no_model_option_runs_only_on_a_model_its_config_declares() {
        let (session, agent) = (Offering::default(), declares(&["m1"]));
        assert_eq!(current_model(&session), None);
        let applied = apply_model(&session, &agent, "m1").await;
        assert_eq!(applied.expect("applied"), AppliedModel::Declared);
    }

    #[tokio::test]
    async fn a_model_nobody_offers_is_refused_with_what_there_is() {
        let refusal = async |session: Offering, agent: AgentSpec| {
            let refused = apply_model(&session, &agent, "gpt-9").await.expect_err("refused");
            assert!(refused.is(ErrorCode::AgentModelNotFound));
            assert!(session.sets.borrow().is_empty());
            let available = refused.detail("available").cloned();
            (refused.message().to_owned(), available.unwrap_or_default())
        };
        // What the session offers answers alone: the config's list is not asked.
        assert_eq!(
            refusal(sonnet_or_opus(), declares(&["gpt-9"])).await,
            (
                "agent 'claude' has no model 'gpt-9'; models offered by the agent's session: sonnet, opus".to_owned(),
                json!(["sonnet", "opus"])
            )
        );
        assert_eq!(
            refusal(Offering::default(), declares(&["m1"])).await,
            (
                "agent 'claude' has no model 'gpt-9'; models declared in its config (`models`): m1".to_owned(),
                json!(["m1"])
            )
        );
        assert_eq!(
            refusal(Offering::default(), declares(&[])).await,
            (
                "agent 'claude' has no model 'gpt-9'; it offers no model option and declares no models".to_owned(),
                json!([])
            )
        );
    }
}
