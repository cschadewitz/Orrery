//! Live controls and diagnostics (#1181). On Codex's stable protocol a model or effort switch
//! applies from the next turn (`turn/start` carries it). No control here reaches the approval
//! policy, the approvals reviewer or the sandbox: those stay what `policy_params` set. There is no
//! MCP reload: Codex's `config/mcpServer/reload` reads its config at the call and starts any server
//! added there, and Orrery cannot bind that config to what it admitted (Cal, PR 1639).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, JsonObject, Result};
use orrery_contracts::agents::{
    LiveControlScope, LiveDiagnosticsPart, LiveMcpServer, LiveSessionControl, LiveSessionControlKind,
    LiveSessionControlOutcome, LiveSessionControls, LiveSessionDiagnostics, LiveSettingKind, LiveSettingRestored,
    LiveSettingsApply, LiveSettingsCheckpoint, SessionConfigOption, SteerDelivery, SteerFrom, SteerOutcome,
};
use serde_json::{Value, json};

use crate::codex_app_server_live_controls::{
    CodexListedModel, codex_listed_models, codex_live_hooks, codex_live_mcp_servers, codex_live_model_choices,
    codex_visible_models,
};
use crate::json::{known, text};

use super::config_options::config_options_from;
use super::session::redacted;
use super::state::{Connection, Session};
use super::steer::Guidance;

/// How long each part of a control's reads may take.
const LIVE_PART_MS: u64 = 5_000;

impl Session {
    fn live_connection(&self) -> Result<Rc<Connection>> {
        self.still_open()?;
        self.conn()
            .filter(|c| c.closed().is_none() && self.restarting.borrow().is_none())
            .ok_or_else(|| {
                self.refusal(
                    ErrorCode::RunState,
                    "the Codex app-server is restarting; try again once it runs",
                    Value::Null,
                )
            })
    }

    /// After an await: the control still applies to the connection it was asked on. A session that
    /// broke, closed or restarted meanwhile takes no change from it (#1181, Cal on PR 1639).
    fn still_on(&self, c: &Rc<Connection>, scope: Option<&LiveControlScope>) -> Result<()> {
        let refuse = |why| Err(self.refusal(ErrorCode::RunState, why, Value::Null));
        if scope.is_some_and(|scope| !(scope.held)()) {
            return refuse("the step let go of the session; nothing was changed");
        }
        if !self.is_live(c) || c.closed().is_some() || self.is_broken() || self.closing.get() {
            return refuse("the session changed while the control was read; nothing was changed");
        }
        Ok(())
    }

    /// Codex's models, read now; a list Codex cannot give is a refusal that quotes nothing Codex said.
    async fn list_models(&self, c: &Connection) -> Result<Vec<CodexListedModel>> {
        match c.request_within("model/list", json!({}), LIVE_PART_MS).await {
            Ok(answer) => Ok(codex_listed_models(&answer)),
            Err(_) => Err(self.refusal(ErrorCode::AgentProtocol, "Codex did not list its models", Value::Null)),
        }
    }

    /// One page-bounded read of Orrery's MCP servers on the thread.
    async fn list_mcp_servers(&self, c: &Connection) -> Result<Vec<LiveMcpServer>> {
        let mut servers = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let mut params = JsonObject::new();
            params.insert("threadId".into(), self.thread_id().into());
            params.insert("detail".into(), "toolsAndAuthOnly".into());
            if let Some(cursor) = cursor {
                params.insert("cursor".into(), cursor.into());
            }
            let answer = c
                .request_within("mcpServerStatus/list", Value::Object(params), LIVE_PART_MS)
                .await?;
            servers.extend(codex_live_mcp_servers(&answer, &self.setup.mcp_names));
            cursor = text(&answer, "nextCursor")
                .filter(|next| !next.is_empty())
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(servers)
    }

    async fn live_diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        let c = self.live_connection()?;
        let servers = async {
            if self.setup.mcp_names.is_empty() {
                return Ok(Vec::new());
            }
            self.list_mcp_servers(&c).await
        };
        // Asked for as the join gets to it, so the three go out in the order they stand here.
        let hooks = async {
            let thread = json!({ "threadId": self.thread_id() });
            c.request_within("hooks/list", thread, LIVE_PART_MS).await
        };
        let (models, servers, hooks) = tokio::join!(self.list_models(&c), servers, hooks);
        let mut unavailable = Vec::new();
        for (failed, part) in [
            (models.is_err(), LiveDiagnosticsPart::Models),
            (servers.is_err(), LiveDiagnosticsPart::McpServers),
            (hooks.is_err(), LiveDiagnosticsPart::Hooks),
        ] {
            if failed {
                unavailable.push(part);
            }
        }
        let listed = models.unwrap_or_default();
        let filled = |value: Option<String>| value.filter(|value| !value.is_empty());
        let model = self.model.borrow().clone();
        let current = listed.iter().find(|listed| Some(&listed.model) == model.as_ref());
        let efforts = current.map(|current| current.efforts.clone());
        Ok(LiveSessionDiagnostics {
            efforts: efforts.filter(|efforts| !efforts.is_empty()),
            models: codex_live_model_choices(&codex_visible_models(&listed, model.as_deref())),
            model: filled(model),
            effort: filled(self.effort.borrow().clone()),
            turn_running: self.active.borrow().is_some(),
            mcp_servers: servers.unwrap_or_default(),
            hooks: hooks.ok().map(|hooks| codex_live_hooks(&hooks)),
            settings_apply: Some(LiveSettingsApply::NextTurn),
            unavailable,
            ..LiveSessionDiagnostics::default()
        })
    }

    async fn switch_model(
        &self,
        c: &Rc<Connection>,
        asked: &str,
        scope: Option<&LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        let models = self.list_models(c).await?;
        let listed = codex_visible_models(&models, self.model.borrow().as_deref());
        self.still_on(c, scope)?;
        let Some(chosen) = listed.iter().find(|listed| listed.model == asked) else {
            return Err(self.refusal(
                ErrorCode::NotSupported,
                "Codex does not offer that model",
                json!({ "control": "model" }),
            ));
        };
        let from = self.model.replace(Some(chosen.model.clone()));
        // An effort the new model does not take would fail the next turn: it runs on the model's
        // default.
        let mut note = String::new();
        let effort = self.effort.borrow().clone().filter(|effort| !effort.is_empty());
        if effort.is_some_and(|effort| !chosen.efforts.contains(&effort)) {
            note = match &chosen.default_effort {
                Some(effort) => format!("; reasoning effort set to its default, {effort}"),
                None => "; reasoning effort left to Codex".to_owned(),
            };
            self.effort.borrow_mut().clone_from(&chosen.default_effort);
        }
        self.offer_options(&listed);
        self.logger().info(
            "Codex model switched",
            known(json!({ "from": from, "to": chosen.model })),
        );
        Ok(LiveSessionControlOutcome {
            record: format!("model switched to {} from the next turn{note}", chosen.model),
            delivery: None,
        })
    }

    async fn switch_effort(
        &self,
        c: &Rc<Connection>,
        asked: String,
        scope: Option<&LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        let listed = self.list_models(c).await?;
        self.still_on(c, scope)?;
        let model = self.model.borrow().clone();
        let current = listed.iter().find(|listed| Some(&listed.model) == model.as_ref());
        if !current.is_some_and(|current| current.efforts.contains(&asked)) {
            return Err(self.refusal(
                ErrorCode::NotSupported,
                "the current model does not take that reasoning effort",
                json!({ "control": "effort" }),
            ));
        }
        *self.effort.borrow_mut() = Some(asked.clone());
        self.offer_options(&codex_visible_models(&listed, model.as_deref()));
        self.logger()
            .info("Codex reasoning effort switched", json!({ "effort": asked }));
        Ok(LiveSessionControlOutcome {
            record: format!("reasoning effort switched to {asked} from the next turn"),
            delivery: None,
        })
    }

    fn offer_options(&self, listed: &[CodexListedModel]) {
        let (model, effort) = (self.model.borrow().clone(), self.effort.borrow().clone());
        *self.config_options.borrow_mut() = config_options_from(listed, model.as_deref(), effort.as_deref());
    }

    async fn steer_live(
        &self,
        c: &Rc<Connection>,
        text: &str,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        self.still_on(c, scope.as_ref())?;
        let guidance = Guidance {
            signal: None,
            scope,
            from: SteerFrom::Person,
            hold: true,
        };
        // The record never repeats the person's words: the run's log keeps only what happened.
        let sent = self.give_guidance(text, guidance).await?;
        let (record, delivery) = match sent.outcome {
            SteerOutcome::Steered => ("guidance sent into the running turn", SteerDelivery::Steered),
            SteerOutcome::NextPrompt => ("guidance held for the next prompt", SteerDelivery::NextPrompt),
            // `NotSteered` is a peer steer's (#1854, `hold: false`); a person's steer always holds, so
            // it never comes here. Were it to, the words were not delivered: never `Steered`.
            SteerOutcome::Unknown | SteerOutcome::NotSteered => (
                "guidance sent, but Codex did not confirm the running turn took it",
                SteerDelivery::Unknown,
            ),
        };
        Ok(LiveSessionControlOutcome {
            record: record.to_owned(),
            delivery: Some(delivery),
        })
    }

    async fn apply_control(
        &self,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        let c = self.live_connection()?;
        match control {
            LiveSessionControl::Model { model } => self.switch_model(&c, &model, scope.as_ref()).await,
            LiveSessionControl::Effort { effort } => self.switch_effort(&c, effort, scope.as_ref()).await,
            LiveSessionControl::Steer { text } => self.steer_live(&c, &text, scope).await,
            LiveSessionControl::PermissionMode { .. }
            | LiveSessionControl::StopTask { .. }
            | LiveSessionControl::McpReconnect { .. }
            | LiveSessionControl::McpEnabled { .. } => Err(self.refusal(
                ErrorCode::NotSupported,
                "Codex sessions do not take that control",
                json!({ "control": "unsupported" }),
            )),
        }
    }
}

pub(super) struct CodexLiveControls(pub Rc<Session>);

#[async_trait(?Send)]
impl LiveSessionControls for CodexLiveControls {
    fn kinds(&self) -> &[LiveSessionControlKind] {
        &[
            LiveSessionControlKind::Model,
            LiveSessionControlKind::Effort,
            LiveSessionControlKind::Steer,
        ]
    }

    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        redacted(&self.0, |session| async move { session.live_diagnostics().await }).await
    }

    async fn apply(
        &self,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        redacted(
            &self.0,
            |session| async move { session.apply_control(control, scope).await },
        )
        .await
    }

    fn checkpoint(&self) -> Option<Rc<dyn LiveSettingsCheckpoint>> {
        let session = &self.0;
        Some(Rc::new(Checkpoint {
            model: session.model.borrow().clone(),
            effort: session.effort.borrow().clone(),
            config_options: session.config_options.borrow().clone(),
            session: session.clone(),
        }))
    }
}

/// The settings a step found, to be put back when it lets go of the session.
struct Checkpoint {
    session: Rc<Session>,
    model: Option<String>,
    effort: Option<String>,
    config_options: Vec<SessionConfigOption>,
}

#[async_trait(?Send)]
impl LiveSettingsCheckpoint for Checkpoint {
    async fn restore(&self) -> Result<Vec<LiveSettingRestored>> {
        let session = &self.session;
        let mut restored = Vec::new();
        let mut put_back = |kind, record| restored.push(LiveSettingRestored { kind, record });
        let mut changed = false;
        if *session.model.borrow() != self.model {
            let model = self.model.as_deref().unwrap_or("Codex's default");
            put_back(
                LiveSettingKind::Model,
                format!("model put back to {model} for the next step"),
            );
            changed = true;
        }
        if *session.effort.borrow() != self.effort {
            let record = match self.effort.as_deref().filter(|effort| !effort.is_empty()) {
                Some(effort) => format!("reasoning effort put back to {effort} for the next step"),
                None => "reasoning effort left to Codex again for the next step".to_owned(),
            };
            put_back(LiveSettingKind::Effort, record);
            changed = true;
        }
        if changed {
            session.model.borrow_mut().clone_from(&self.model);
            session.effort.borrow_mut().clone_from(&self.effort);
            session.config_options.borrow_mut().clone_from(&self.config_options);
            session.logger().info(
                "Codex model and effort put back for the next step",
                json!({ "model": self.model, "effort": self.effort }),
            );
        }
        // Guidance the step queued and never sent is its own: the next step does not get it.
        let unsent = {
            let mut held = session.undelivered.borrow_mut();
            let before = held.len();
            held.retain(|words| words.scope.as_ref().is_none_or(|scope| (scope.held)()));
            before - held.len()
        };
        if unsent > 0 {
            put_back(
                LiveSettingKind::Steer,
                format!("guidance the step held for its next prompt dropped unsent ({unsent})"),
            );
            session.logger().info(
                "a step's unsent guidance dropped as it let go of the session",
                json!({ "agentId": session.agent_id() }),
            );
        }
        Ok(restored)
    }
}
