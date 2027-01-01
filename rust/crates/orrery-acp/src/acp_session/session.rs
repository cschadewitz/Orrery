//! The session Orrery holds once its agent took it.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Promise, Result, Subscription, Timeout, finish, json};
use orrery_contracts::acp::{
    BooleanTag, PromptRequest, PromptResponse, SetSessionConfigOptionRequest, SetSessionConfigOptionResponse,
    SetSessionConfigOptionValue, StopReason, methods,
};
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, PromptInput, PromptOptions, SessionPromptCapabilities, TurnResult, UpdateListener,
    normalize_config_option,
};
use orrery_guards::secrets::redact_error;
use orrery_js::json as js_json;
use orrery_model::SessionConfigOption;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::state::{Running, Shared, Turn};

pub(super) struct AcpSession {
    pub shared: Rc<Shared>,
    pub acp_session_id: String,
    pub embedded_context: bool,
    pub served_local: Vec<String>,
    pub closed: Promise<()>,
    /// Settles when the owned process's exit is observed. A failure means the exit cannot be observed at
    /// all, which is not evidence it is gone, so it stays a failure for callers.
    pub terminated: Promise<Result<()>>,
}

impl AcpSession {
    /// Runs `work` to its end whether or not anybody waits, and keeps the session's secret values out of
    /// its error.
    async fn redacted<T: 'static>(&self, work: impl Future<Output = Result<T>> + 'static) -> Result<T> {
        finish(work)
            .await
            .map_err(|error| redact_error(error, &self.shared.values.all()))
    }

    fn running(&self) -> Result<&Running> {
        self.shared
            .running
            .get()
            .ok_or_else(|| OrreryError::new(ErrorCode::Internal, "the session has no agent"))
    }
}

/// An answer of the agent's, which nothing has checked yet, as JavaScript reads it: a word or a list has no
/// fields, and of `null` there is none to ask for, not even the `first` that is read.
pub(super) fn read<T: DeserializeOwned>(answer: Value, first: &str) -> Result<T> {
    let answer = match answer {
        Value::Null => {
            return Err(OrreryError::plain(format!(
                "Cannot read properties of null (reading '{first}')"
            )));
        }
        Value::Object(_) => answer,
        _ => json!({}),
    };
    js_json::from_value(answer).map_err(OrreryError::foreign)
}

/// Takes the turn off the session again, however the prompt ended.
struct EndTurn {
    session: Rc<Shared>,
    turn: Rc<Turn>,
}

impl Drop for EndTurn {
    fn drop(&mut self) {
        self.turn.abort.abort("turn ended");
        let grace = self.turn.grace.borrow_mut().take();
        drop(grace);
        let ended = self.session.active.borrow_mut().take();
        drop(ended);
    }
}

#[async_trait(?Send)]
impl AgentSession for AcpSession {
    fn id(&self) -> &str {
        &self.shared.id
    }

    fn agent_id(&self) -> &str {
        &self.shared.options.agent.id
    }

    fn host_id(&self) -> &str {
        self.shared.options.host.id()
    }

    fn cwd(&self) -> &str {
        &self.shared.options.cwd
    }

    fn acp_session_id(&self) -> &str {
        &self.acp_session_id
    }

    fn closed(&self) -> Promise<()> {
        self.closed.clone()
    }

    fn terminated(&self) -> Option<Promise<Result<()>>> {
        Some(self.terminated.clone())
    }

    fn prompt_capabilities(&self) -> Option<SessionPromptCapabilities> {
        Some(SessionPromptCapabilities {
            embedded_context: self.embedded_context,
        })
    }

    fn served_local_mcp_servers(&self) -> Option<Vec<String>> {
        Some(self.served_local.clone())
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let session = self.shared.clone();
        // Refused before anything is sent (`promptSent: false`): a caller holding a claim for this prompt
        // releases it untouched (#376).
        if session.active.borrow().is_some() {
            return Err(
                OrreryError::new(ErrorCode::RunState, "a prompt turn is already active on this session")
                    .with_details(json!({ "promptSent": false })),
            );
        }
        if let Some(reason) = options.signal.as_ref().and_then(|signal| signal.reason()) {
            let refused = OrreryError::new(ErrorCode::Cancelled, reason.to_js_string());
            return Err(redact_error(refused, &self.shared.values.all()));
        }
        let connection = self.running()?.connection.clone();
        let started = session.clock.now();
        let turn = Turn::new();
        *session.active.borrow_mut() = Some(turn.clone());
        let ending = EndTurn {
            session: session.clone(),
            turn: turn.clone(),
        };
        let cancelled = options.signal.as_ref().map(|signal| {
            let session = session.clone();
            signal.on_abort(move |reason| session.request_cancel(&format!("aborted: {}", reason.to_js_string())))
        });
        // A limit past 2^31 ms holds here. Node's `setTimeout` cannot count that far and fires at once.
        let timer = options.timeout_ms.filter(|ms| *ms != 0).map(|ms| {
            let session = session.clone();
            Timeout::new(u64::try_from(ms).unwrap_or(0), move || {
                session.cancel_turn(&format!("turn timed out after {ms}ms"), true);
            })
        });
        let prompt = PromptRequest {
            session_id: self.acp_session_id.clone(),
            prompt: input.into_blocks(),
            meta: None,
        };
        let answer = connection.request(methods::agent::SESSION_PROMPT, session.about_session(&prompt));
        self.redacted(async move {
            let _ending = ending;
            let _until_then = (cancelled, timer);
            let failure = tokio::select! {
                biased;
                // The agent is wedged, or an answer it needs could not be asked for: the ACP request itself may
                // never answer.
                failure = turn.failed() => return Err(failure),
                answer = answer => {
                    // An answer after the time limit is a stopped turn's, also one that says it ended
                    // normally.
                    let timed_out = turn.timed_out.get() && answer.is_ok();
                    let stop_reason = if timed_out {
                        Ok(StopReason::Cancelled)
                    } else {
                        let answer = answer.and_then(|answer| read::<PromptResponse>(answer, "stopReason"));
                        answer.map(|answer| answer.stop_reason)
                    };
                    match stop_reason {
                        Ok(stop_reason) => return Ok(TurnResult {
                            timed_out,
                            ..TurnResult::new(stop_reason, session.clock.now() - started)
                        }),
                        Err(failure) => failure,
                    }
                }
            };
            Err(OrreryError::new(
                ErrorCode::AgentProtocol,
                format!("prompt failed: {}", failure.message()),
            )
            .with_details(json!({ "stderr": session.stderr_tail() }))
            .with_cause(failure))
        })
        .await
    }

    fn active_turn_id(&self) -> Option<String> {
        self.shared.active.borrow().as_ref().map(|turn| turn.id.clone())
    }

    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.shared.listeners.borrow().subscribe(listener)
    }

    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.shared.config_options.borrow().clone()
    }

    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        let request = SetSessionConfigOptionRequest {
            session_id: self.acp_session_id.clone(),
            config_id: config_id.to_owned(),
            value: match &value {
                ConfigOptionValue::Switch(on) => SetSessionConfigOptionValue::Boolean {
                    kind: BooleanTag::Boolean,
                    value: *on,
                },
                ConfigOptionValue::Choice(choice) => SetSessionConfigOptionValue::Choice { value: choice.clone() },
            },
        };
        let connection = &self.running()?.connection;
        let answer = connection.request(
            methods::agent::SESSION_SET_CONFIG_OPTION,
            self.shared.about_session(&request),
        );
        let (session, config_id) = (self.shared.clone(), config_id.to_owned());
        self.redacted(async move {
            let answer = answer.await.map_err(|error| {
                OrreryError::new(
                    ErrorCode::AgentProtocol,
                    format!(
                        "agent '{}' rejected session/set_config_option {config_id}={}: {}",
                        session.options.agent.id,
                        value.to_js_string(),
                        error.message()
                    ),
                )
                .with_details(json!({ "configId": config_id, "value": value.to_json() }))
                .with_cause(error)
            })?;
            let answer: SetSessionConfigOptionResponse = read(answer, "configOptions")?;
            let options: Vec<_> = answer.config_options.iter().map(normalize_config_option).collect();
            *session.config_options.borrow_mut() = options.clone();
            Ok(options)
        })
        .await
    }

    async fn cancel(&self) -> Result<()> {
        self.shared.request_cancel("cancel requested");
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        let ended = self.shared.terminate(None);
        self.redacted(ended).await
    }
}
