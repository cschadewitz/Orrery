//! The session's model and effort (#187): what Claude Code offers, what is on, and changing them.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, finish, json};
use orrery_contracts::agents::{ConfigOptionValue, SessionConfigOption, SessionConfigOptionSelectOptions};
use serde_json::{Map, Value};

use super::live::Live;
use crate::adapter::SdkError;
use crate::config_options::{
    CLAUDE_SDK_DEFAULT_EFFORT, CLAUDE_SDK_MODEL_OPTION, ClaudeModelChoice, claude_model_choices,
    claude_sdk_config_options, effort_fits, initial_model,
};

#[derive(Default)]
pub(super) struct Settings {
    pub(super) models: Vec<ClaudeModelChoice>,
    pub(super) model: Option<String>,
    pub(super) effort: String,
    pub(super) options: Vec<SessionConfigOption>,
}

impl Settings {
    /// What Claude Code listed at `initialize`.
    pub(super) fn listed(models: Option<&Value>) -> Self {
        let models = claude_model_choices(models);
        let mut settings = Self {
            model: initial_model(&models).map(str::to_owned),
            effort: CLAUDE_SDK_DEFAULT_EFFORT.to_owned(),
            models,
            options: Vec::new(),
        };
        settings.relist();
        settings
    }

    fn relist(&mut self) {
        self.options = claude_sdk_config_options(&self.models, self.model.as_deref(), &self.effort);
    }

    pub(super) fn offers(&self, model: &str) -> bool {
        self.models.iter().any(|choice| choice.value == model)
    }

    /// The effort that stays on with `model`. One it does not take goes back to the default, which every model
    /// takes.
    fn effort_with(&self, model: &str) -> &str {
        if effort_fits(&self.models, model, &self.effort) {
            &self.effort
        } else {
            CLAUDE_SDK_DEFAULT_EFFORT
        }
    }

    /// Claude Code runs on `model` now.
    pub(super) fn moved_to(&mut self, model: &str) {
        let effort = self.effort_with(model).to_owned();
        self.set(model.to_owned(), effort);
    }

    fn set(&mut self, model: String, effort: String) {
        self.model = Some(model);
        self.effort = effort;
        self.relist();
    }
}

/// The values of `config_id` among `options`, or `None` when it is not one of them.
fn offered(options: &[SessionConfigOption], config_id: &str) -> Option<Vec<String>> {
    options.iter().find_map(|option| match option {
        SessionConfigOption::Select(select) if select.id == config_id => Some(match &select.options {
            SessionConfigOptionSelectOptions::Options(options) => options.iter().map(|o| o.value.clone()).collect(),
            SessionConfigOptionSelectOptions::Groups(groups) => groups
                .iter()
                .flat_map(|group| group.options.iter().map(|o| o.value.clone()))
                .collect(),
        }),
        _ => None,
    })
}

/// A change asked for and not yet settled.
struct Pending(Rc<Live>);

impl Pending {
    fn of(live: &Rc<Live>) -> Self {
        live.config_pending.set(live.config_pending.get() + 1);
        Self(live.clone())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.config_pending.set(self.0.config_pending.get() - 1);
    }
}

/// What may still stop a live switch once its turn in the order comes.
pub(super) type StillAsked = Box<dyn Fn() -> Result<()>>;

impl Live {
    fn config_refusal(
        &self,
        config_id: &str,
        value: &ConfigOptionValue,
        why: &str,
        more: impl IntoIterator<Item = (&'static str, Value)>,
    ) -> OrreryError {
        let mut details = Map::from_iter([
            ("configId".to_owned(), config_id.into()),
            ("value".to_owned(), value.to_json()),
        ]);
        details.extend(more.into_iter().map(|(name, value)| (name.to_owned(), value)));
        let message = format!(
            "agent '{}' rejected session/set_config_option {config_id}={}: {why}",
            self.agent_id(),
            value.to_js_string()
        );
        OrreryError::new(ErrorCode::AgentProtocol, message).with_details(details)
    }

    /// Changes one option, after every change already asked for. Counted from the call, so a prompt sent while
    /// this change waits its turn is refused too. `live`: a person's live switch (#1144), which may land in a
    /// running turn.
    pub(super) async fn change_option(
        self: &Rc<Self>,
        config_id: &str,
        value: ConfigOptionValue,
        live: Option<StillAsked>,
    ) -> Result<Vec<SessionConfigOption>> {
        let pending = Pending::of(self);
        let (session, config_id) = (self.clone(), config_id.to_owned());
        finish(async move {
            let _pending = pending;
            let _in_order = session.config_order.lock().await;
            if let Some(still_asked) = &live {
                still_asked()?;
            }
            session.set_option(&config_id, &value, live.is_some()).await
        })
        .await
    }

    async fn set_option(
        self: &Rc<Self>,
        config_id: &str,
        value: &ConfigOptionValue,
        live: bool,
    ) -> Result<Vec<SessionConfigOption>> {
        self.check_live()?;
        let turn = self.active_turn();
        if turn.is_some() && !live {
            let what = format!("a turn is running; change {config_id} after it ends");
            return Err(self.error(ErrorCode::RunState, &what));
        }
        // The retry a person is being shown, or picked, names the session's model now (#1135): a switch under
        // it would make that retry one nobody approved.
        let picked = turn.is_some_and(|turn| turn.approved_fallback.borrow().is_some());
        if live && (self.offers_open.get() > 0 || picked) {
            return Err(self.error(
                ErrorCode::RunState,
                "Claude Code's offer to retry on another model is open; switch the model after it is answered",
            ));
        }
        let ConfigOptionValue::Choice(choice) = value else {
            return Err(self.config_refusal(config_id, value, "it takes a value from its list", []));
        };
        let Some(offered) = offered(&self.settings.borrow().options, config_id) else {
            return Err(self.config_refusal(config_id, value, "the session has no such option", []));
        };
        if !offered.contains(choice) {
            let why = format!("offered: {}", offered.join(", "));
            return Err(self.config_refusal(config_id, value, &why, [("available", json!(offered))]));
        }
        // An effort the new model does not take is set back first, while the old model is still on: then only
        // the model call is left.
        let (model, effort, next_model, next_effort) = {
            let now = self.settings.borrow();
            let model = now.model.clone().unwrap_or_default();
            let (next_model, next_effort) = if config_id == CLAUDE_SDK_MODEL_OPTION {
                (choice.clone(), now.effort_with(choice).to_owned())
            } else {
                (model.clone(), choice.clone())
            };
            (model, now.effort.clone(), next_model, next_effort)
        };
        let mut effort_sent = false;
        let sent = async {
            if next_effort != effort {
                self.send_effort(&next_effort).await?;
                effort_sent = true;
            }
            if next_model != model {
                self.sdk()?.set_model(&next_model).await?;
            }
            Ok::<_, SdkError>(())
        };
        if let Err(refused) = sent.await {
            // Put back what was already changed. If that fails too, Orrery no longer knows what Claude runs on,
            // so the session is stopped rather than left in a state nobody chose.
            if effort_sent && self.send_effort(&effort).await.is_err() {
                self.o.logger.warn(
                    "claude did not take back an effort change; stopping the session",
                    json!({ "agentId": self.agent_id() }),
                );
                self.terminate(true);
                let what = format!(
                    "Claude Code took part of the change {config_id}={choice} and refused to undo it; the session was \
                     stopped"
                );
                return Err(self
                    .error(ErrorCode::AgentTransport, &what)
                    .with_details(json!({ "configId": config_id, "value": choice, "sdkError": refused.name })));
            }
            let why = "Claude Code refused it";
            return Err(self.config_refusal(config_id, value, why, [("sdkError", refused.name.into())]));
        }
        let mut settings = self.settings.borrow_mut();
        settings.set(next_model, next_effort);
        Ok(settings.options.clone())
    }

    async fn send_effort(&self, effort: &str) -> Result<(), SdkError> {
        let level = Some(effort).filter(|effort| *effort != CLAUDE_SDK_DEFAULT_EFFORT);
        self.sdk()?
            .apply_flag_settings(json!({ "effortLevel": level }))
            .await
            .map(drop)
    }
}
