//! The session half of a guard whose agent has session options that approve every tool without
//! asking (Cline's auto-approve, Copilot's allow-all and autopilot): the session is refused when it
//! opens with one on, never sets one, and is ended when it reports one turned on.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result, Subscription, json, spawn};
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::{AgentSession, ConfigOptionValue, PromptInput, PromptOptions, SessionLayer, TurnResult};
use orrery_model::SessionConfigOption;

/// What one product's options and prompts may not do.
pub struct GrantRules {
    /// The product, as messages name it.
    pub product: &'static str,
    /// True for an option value that turns the agent's permission asks off.
    pub grants: fn(&str, &ConfigOptionValue) -> bool,
    /// Why a prompt may not be sent, when it may not.
    pub refuses: fn(&PromptInput) -> Option<&'static str>,
}

/// `option.currentValue`.
pub fn current_value(option: &SessionConfigOption) -> ConfigOptionValue {
    match option {
        SessionConfigOption::Select(select) => ConfigOptionValue::Choice(select.current_value.clone()),
        SessionConfigOption::Boolean(switch) => ConfigOptionValue::Switch(switch.current_value),
    }
}

impl GrantRules {
    fn granting_in(&self, options: &[SessionConfigOption]) -> Vec<String> {
        options
            .iter()
            .filter(|option| (self.grants)(option.id(), &current_value(option)))
            .map(|option| option.id().to_owned())
            .collect()
    }

    fn ended(&self, session: &dyn AgentSession, what: &str, tripped: &[String]) -> OrreryError {
        OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "{} session {what}: {} approves tools without asking Orrery, so the session was ended.",
                self.product,
                tripped.join(", ")
            ),
        )
        .with_details(json!({ "agentId": session.agent_id(), "options": tripped }))
    }
}

struct GuardedSession {
    session: Rc<dyn AgentSession>,
    rules: &'static GrantRules,
    /// The options that were found on; empty for as long as every tool is asked about.
    tripped: Rc<RefCell<Vec<String>>>,
    watch: RefCell<Option<Subscription>>,
}

impl GuardedSession {
    fn still_asking(&self) -> Result<()> {
        let tripped = self.tripped.borrow();
        if tripped.is_empty() {
            return Ok(());
        }
        Err(self.rules.ended(&*self.session, "turned on", &tripped))
    }
}

#[async_trait(?Send)]
impl SessionLayer for GuardedSession {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        self.still_asking()?;
        if let Some(why) = (self.rules.refuses)(&input) {
            return Err(OrreryError::new(ErrorCode::NotSupported, why)
                .with_details(json!({ "agentId": self.session.agent_id() })));
        }
        let result = self.session.prompt(input, options).await?;
        self.still_asking()?;
        Ok(result)
    }

    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        if (self.rules.grants)(config_id, &value) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "Orrery does not set {}'s '{config_id}' to '{}': it approves tools without asking Orrery.",
                    self.rules.product,
                    value.to_js_string()
                ),
            )
            .with_details(json!({ "agentId": self.session.agent_id(), "configId": config_id })));
        }
        self.session.set_config_option(config_id, value).await
    }

    async fn close(&self) -> Result<()> {
        drop(self.watch.take());
        self.session.close().await
    }
}

/// `session`, held to `rules`. One that opened with a granting option on is closed and refused.
pub fn guard_grants(session: Rc<dyn AgentSession>, rules: &'static GrantRules) -> Result<Rc<dyn AgentSession>> {
    let opened_with = rules.granting_in(&session.config_options());
    if !opened_with.is_empty() {
        let refused = rules.ended(&*session, "opened with", &opened_with);
        spawn(async move { drop(session.close().await) });
        return Err(refused);
    }
    let tripped = Rc::new(RefCell::new(Vec::new()));
    let watch = {
        // Weak, or the session would keep itself alive through its own listener.
        let (watched, tripped) = (Rc::downgrade(&session), Rc::clone(&tripped));
        session.on_update(Box::new(move |event| {
            if !matches!(event.raw, SessionUpdate::ConfigOptionUpdate(_)) {
                return;
            }
            let Some(session) = watched.upgrade() else { return };
            let on = rules.granting_in(&session.config_options());
            if on.is_empty() {
                return;
            }
            tripped.replace(on);
            spawn(async move {
                drop(session.cancel().await);
                // The agent is told before its end of the connection goes: the line is written by a task.
                tokio::task::yield_now().await;
                drop(session.close().await);
            });
        }))
    };
    Ok(Rc::new(GuardedSession {
        session,
        rules,
        tripped,
        watch: RefCell::new(Some(watch)),
    }))
}
