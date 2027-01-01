//! Claude's permission mode pinned to Manual, from packages/agents/test/claude-mode-pin.test.ts. The real
//! adapter's behaviour (it starts in `auto`, and the pin moves it to `default`) is observed in
//! packages/cli/test/claude-hook-acceptance-704.test.ts; this covers the guard's own logic.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::claude_mode::{ClaudeModePin, guard_claude_session, pin_claude_mode};
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::model::SessionConfigOption;
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, PromptInput, PromptOptions, SessionLayer, SessionMeta, SessionMetaContext,
    TurnResult,
};
use orrery_testkit::{FakeSession, local};
use serde_json::Value;

use crate::common::typed;

const MODES: &[&str] = &["default", "acceptEdits", "plan", "auto", "bypassPermissions"];

/// A session that is in a mode, or has none.
struct InMode {
    session: Rc<dyn AgentSession>,
    mode: RefCell<Option<String>>,
    offers: &'static [&'static str],
    /// It answers a change of mode with the mode it had.
    sticky: bool,
    set: RefCell<Vec<(String, ConfigOptionValue)>>,
    prompts: Cell<u32>,
    closes: Cell<u32>,
}

impl InMode {
    fn build(mode: Option<&str>, offers: &'static [&'static str], sticky: bool) -> Rc<Self> {
        Rc::new(InMode {
            session: Rc::new(FakeSession::new("a", "claude")),
            mode: RefCell::new(mode.map(str::to_owned)),
            offers,
            sticky,
            set: RefCell::default(),
            prompts: Cell::default(),
            closes: Cell::default(),
        })
    }

    fn new(mode: &str) -> Rc<Self> {
        Self::build(Some(mode), MODES, false)
    }

    fn stuck(mode: &str) -> Rc<Self> {
        Self::build(Some(mode), MODES, true)
    }

    /// The agent changes its mode itself.
    fn drift(&self, mode: &str) {
        self.mode.replace(Some(mode.to_owned()));
    }

    fn was_set(&self) -> Vec<(String, ConfigOptionValue)> {
        self.set.borrow().clone()
    }
}

#[async_trait(?Send)]
impl SessionLayer for InMode {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        let mode = self.mode.borrow();
        let Some(mode) = mode.as_ref() else {
            return Vec::new();
        };
        let offers: Vec<Value> = self
            .offers
            .iter()
            .map(|offer| json!({ "value": offer, "name": offer }))
            .collect();
        typed(json!([{
            "id": "mode",
            "name": "Mode",
            "category": "mode",
            "type": "select",
            "currentValue": mode,
            "options": offers,
        }]))
    }
    async fn prompt(&self, _: PromptInput, _: PromptOptions) -> Result<TurnResult> {
        self.prompts.set(self.prompts.get() + 1);
        Ok(TurnResult::new(StopReason::EndTurn, 1))
    }
    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        self.set.borrow_mut().push((config_id.to_owned(), value.clone()));
        if !self.sticky {
            self.mode.replace(Some(value.to_js_string()));
        }
        Ok(SessionLayer::config_options(self))
    }
    async fn close(&self) -> Result<()> {
        self.closes.set(self.closes.get() + 1);
        Ok(())
    }
}

fn to_manual() -> (String, ConfigOptionValue) {
    ("mode".to_owned(), "default".into())
}

#[track_caller]
fn not_supported<T>(result: Result<T>) -> OrreryError {
    let error = result.err().expect("a refusal");
    assert!(error.is(ErrorCode::NotSupported), "{error:?}");
    error
}

mod pinning {
    use super::*;

    #[test]
    fn leaves_a_session_already_in_manual_alone() {
        local(async {
            let session = InMode::new("default");
            pin_claude_mode(&*session).await.unwrap();
            assert!(session.was_set().is_empty());
        });
    }

    #[test]
    fn switches_a_session_in_another_mode_to_manual() {
        local(async {
            for mode in ["auto", "acceptEdits", "bypassPermissions", "plan"] {
                let session = InMode::new(mode);
                pin_claude_mode(&*session).await.unwrap();
                assert_eq!(session.was_set(), [to_manual()], "{mode}");
            }
        });
    }

    #[test]
    fn refuses_a_session_with_no_mode_without_manual_on_offer_or_that_will_not_switch() {
        local(async {
            for (session, why, details) in [
                (
                    InMode::build(None, MODES, false),
                    "reports no permission mode",
                    json!({ "agentId": "claude" }),
                ),
                (
                    InMode::build(Some("auto"), &["auto"], false),
                    "does not offer mode 'default'",
                    json!({ "agentId": "claude", "mode": "auto" }),
                ),
                (
                    InMode::stuck("auto"),
                    "stayed in mode 'auto' when Orrery set 'default'",
                    json!({ "agentId": "claude", "mode": "auto" }),
                ),
            ] {
                let refused = not_supported(pin_claude_mode(&*session).await);
                assert_eq!(
                    refused.message(),
                    format!(
                        "Claude session {why}; Orrery runs Claude only in mode 'default' (Manual), where every call \
                         Claude Code does not settle by a rule is asked through Orrery's permission policy."
                    )
                );
                assert_eq!(refused.details(), details.as_object());
            }
        });
    }
}

mod guarding {
    use super::*;

    #[test]
    fn refuses_switching_out_of_manual_and_passes_other_options_through() {
        local(async {
            let session = InMode::new("default");
            let guarded = guard_claude_session(session.clone());
            for mode in ["auto", "bypassPermissions"] {
                not_supported(guarded.set_config_option("mode", mode.into()).await);
            }
            assert!(session.was_set().is_empty());
            guarded.set_config_option("mode", "default".into()).await.unwrap();
            guarded.set_config_option("model", "opus".into()).await.unwrap();
            assert_eq!(session.was_set().last(), Some(&("model".to_owned(), "opus".into())));
        });
    }

    #[test]
    fn switches_a_session_that_left_manual_back_before_a_prompt_or_refuses_the_prompt() {
        local(async {
            let session = InMode::new("default");
            let guarded = guard_claude_session(session.clone());
            session.drift("acceptEdits");
            guarded.prompt("hi".into(), PromptOptions::default()).await.unwrap();
            assert_eq!(session.was_set(), [to_manual()]);
            assert_eq!(session.prompts.get(), 1);

            let stuck = InMode::stuck("default");
            let guarded = guard_claude_session(stuck.clone());
            stuck.drift("auto");
            not_supported(guarded.prompt("hi".into(), PromptOptions::default()).await);
            assert_eq!(stuck.prompts.get(), 0);
        });
    }
}

mod the_pin_of_a_session {
    use super::*;

    /// What the agent said of itself at `initialize`.
    fn initialized(name: &str, version: &str) -> SessionMetaContext {
        SessionMetaContext {
            agent_info: Some(typed(json!({ "name": name, "version": version }))),
            ext: Rc::new(|_, _| Box::pin(async { Ok(Value::Null) })),
            agent_pid: Some(1),
            signal: AbortSignal::never(),
        }
    }

    fn claude() -> SessionMetaContext {
        initialized("@agentclientprotocol/claude-agent-acp", "0.109.1")
    }

    #[test]
    fn holds_an_agent_that_said_it_is_the_adapter_and_passes_the_inner_meta_through() {
        local(async {
            let pin = ClaudeModePin::new();
            let inner: SessionMeta =
                Rc::new(|_| Box::pin(async { Ok(Some(typed(json!({ "claudeCode": { "options": {} } })))) }));
            let meta = pin.session_meta(Some(inner))(claude()).await.unwrap();
            assert_eq!(json!(meta), json!({ "claudeCode": { "options": {} } }));
            let guarded = pin.guard(InMode::new("auto")).await.unwrap();
            let options = crate::common::json_of(&guarded.config_options());
            assert_eq!(options[0]["currentValue"], "default");
            not_supported(guarded.set_config_option("mode", "auto".into()).await);
        });
    }

    #[test]
    fn leaves_another_agents_session_as_it_is() {
        local(async {
            let pin = ClaudeModePin::new();
            let meta = pin.session_meta(None)(initialized("codex-acp", "1")).await.unwrap();
            assert_eq!(meta, None);
            let session = InMode::new("auto");
            let given: Rc<dyn AgentSession> = session.clone();
            let guarded = pin.guard(given.clone()).await.unwrap();
            assert!(Rc::ptr_eq(&guarded, &given));
            assert!(session.was_set().is_empty());
        });
    }

    #[test]
    fn closes_a_session_it_cannot_hold_and_refuses_it() {
        local(async {
            let pin = ClaudeModePin::new();
            pin.session_meta(None)(claude()).await.unwrap();
            let session = InMode::stuck("auto");
            not_supported(pin.guard(session.clone()).await);
            assert_eq!(session.closes.get(), 1);
        });
    }
}
