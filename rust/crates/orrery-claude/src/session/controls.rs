//! What a person can change and read while the session runs (#1144), and putting a step's changes back.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result, finish, json};
use orrery_contracts::agents::{
    LIVE_PERMISSION_MODES, LiveControlScope, LiveDiagnosticsPart, LiveModelChoice, LivePermissionMode,
    LiveSessionControl, LiveSessionControlKind, LiveSessionControlOutcome, LiveSessionControls, LiveSessionDiagnostics,
    LiveSettingKind, LiveSettingRestored, LiveSettingsCheckpoint,
};
use serde_json::Value;

use super::live::Live;
use crate::adapter::SdkError;
use crate::config_options::{CLAUDE_SDK_EFFORT_OPTION, CLAUDE_SDK_MODEL_OPTION};
use crate::js::text_of;
use crate::live_controls::{live_commands, live_context_usage, live_mcp_servers};

/// How long one diagnostics read waits for Claude Code before that part is left out.
const LIVE_READ: Duration = Duration::from_secs(5);

/// A mode a person may switch to, by its name.
fn offered_mode(mode: Option<&str>) -> Option<LivePermissionMode> {
    LIVE_PERMISSION_MODES
        .into_iter()
        .find(|offered| Some(offered.as_str()) == mode)
}

/// What Claude Code answered in time.
async fn in_time(read: impl Future<Output = Result<Value, SdkError>>) -> Option<Value> {
    tokio::time::timeout(LIVE_READ, read).await.ok()?.ok()
}

fn done(record: String) -> Result<LiveSessionControlOutcome> {
    Ok(LiveSessionControlOutcome { record, delivery: None })
}

fn was(value: Option<&str>) -> &str {
    value.unwrap_or("unknown")
}

pub(super) struct Controls {
    live: Rc<Live>,
    kinds: Vec<LiveSessionControlKind>,
}

impl Controls {
    pub(super) fn new(live: Rc<Live>) -> Self {
        let mut kinds = vec![
            LiveSessionControlKind::Model,
            LiveSessionControlKind::PermissionMode,
            LiveSessionControlKind::StopTask,
        ];
        if !live.o.mcp_servers.is_empty() {
            kinds.extend([LiveSessionControlKind::McpReconnect, LiveSessionControlKind::McpEnabled]);
        }
        Self { live, kinds }
    }
}

#[async_trait(?Send)]
impl LiveSessionControls for Controls {
    fn kinds(&self) -> &[LiveSessionControlKind] {
        &self.kinds
    }

    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        self.live.diagnostics().await
    }

    async fn apply(
        &self,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        let live = self.live.clone();
        finish(async move {
            let _in_order = live.control_order.lock().await;
            live.apply(control, scope).await
        })
        .await
    }

    fn checkpoint(&self) -> Option<Rc<dyn LiveSettingsCheckpoint>> {
        let live = self.live.clone();
        let settings = live.settings.borrow();
        let saved = Checkpoint {
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            permission_mode: live.permission_mode.borrow().clone(),
            off: live.mcp_off.borrow().clone(),
            live: live.clone(),
        };
        Some(Rc::new(saved))
    }
}

impl Live {
    fn live_refusal(&self, what: &str) -> OrreryError {
        self.error(ErrorCode::AgentProtocol, what)
    }

    fn mcp_names(&self) -> impl Iterator<Item = &str> {
        self.o.mcp_servers.iter().map(|server| server.name.as_str())
    }

    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        self.check_live()?;
        let Ok(sdk) = self.sdk() else {
            return Err(self.error(ErrorCode::AgentTransport, "the session has ended"));
        };
        let no_servers = self.o.mcp_servers.is_empty();
        let (commands, context, servers) = tokio::join!(
            in_time(sdk.supported_commands()),
            // `summary`: from the last response and local estimates, with no token-count calls.
            in_time(sdk.get_context_usage(json!({ "detail": "summary" }))),
            async {
                if no_servers {
                    Some(json!([]))
                } else {
                    in_time(sdk.mcp_server_status()).await
                }
            },
        );
        let context_usage = live_context_usage(context.as_ref());
        let missing = [
            (commands.is_none(), LiveDiagnosticsPart::Commands),
            (context_usage.is_none(), LiveDiagnosticsPart::Context),
            (servers.is_none(), LiveDiagnosticsPart::McpServers),
        ];
        let settings = self.settings.borrow();
        Ok(LiveSessionDiagnostics {
            model: settings.model.clone(),
            effort: Some(settings.effort.clone()),
            permission_mode: self.permission_mode.borrow().clone(),
            permission_modes: LIVE_PERMISSION_MODES.to_vec(),
            turn_running: self.active_turn().is_some(),
            models: settings
                .models
                .iter()
                .map(|choice| LiveModelChoice {
                    value: choice.value.clone(),
                    name: choice.name.clone(),
                    description: choice.description.clone(),
                })
                .collect(),
            commands: live_commands(commands.as_ref()),
            context: context_usage,
            mcp_servers: servers
                .as_ref()
                .map(|servers| live_mcp_servers(Some(servers), self.mcp_names()))
                .unwrap_or_default(),
            tasks: self.live_tasks.borrow().list(),
            unavailable: missing
                .into_iter()
                .filter_map(|(missing, part)| missing.then_some(part))
                .collect(),
            ..LiveSessionDiagnostics::default()
        })
    }

    /// Asks for `mode`; the mode Claude Code's answer names.
    async fn ask_mode(&self, mode: LivePermissionMode) -> Result<Option<String>, SdkError> {
        let answer = self.sdk()?.set_permission_mode(mode.as_str()).await?;
        Ok(text_of(answer.get("mode")).map(str::to_owned))
    }

    /// Asks for `mode` and accepts only an answer that names it.
    async fn confirmed_mode(&self, mode: LivePermissionMode) -> bool {
        matches!(self.ask_mode(mode).await, Ok(Some(answered)) if answered == mode.as_str())
    }

    /// Put the permission mode back to `target` before anything else runs: no turn starts until Claude Code's
    /// answer names `target` (and a running one is interrupted when `interrupt`), and any other answer, or
    /// none, stops the session.
    async fn fence_mode(self: &Rc<Self>, target: LivePermissionMode, interrupt: Option<&str>) -> Result<()> {
        self.mode_fenced.set(true);
        self.permission_mode.replace(None);
        if let Some(why) = interrupt {
            self.request_cancel(why);
        }
        if !self.confirmed_mode(target).await {
            let stopped = self.error(
                ErrorCode::AgentTransport,
                "Claude Code did not confirm a permission mode Orrery offers; the session was stopped",
            );
            self.o.logger.warn(
                "Claude Code did not confirm a permission mode Orrery offers; stopping the session",
                json!({ "agentId": self.agent_id() }),
            );
            self.stop_for(&stopped);
            return Err(stopped);
        }
        self.permission_mode.replace(Some(target.as_str().to_owned()));
        self.mode_fenced.set(false);
        Ok(())
    }

    async fn apply(
        self: &Rc<Self>,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        self.check_live()?;
        // A control is its step's (Cal on PR 1639): once the step lets go, it changes nothing more.
        let let_go = {
            let what = format!(
                "the step let go of the session; the {} control changed nothing",
                control.kind().as_str()
            );
            self.error(ErrorCode::RunState, &what)
        };
        let held = move || match &scope {
            Some(scope) if !(scope.held)() => Err(let_go.clone()),
            _ => Ok(()),
        };
        held()?;
        match control {
            LiveSessionControl::Model { model } => {
                let (before, before_effort) = {
                    let settings = self.settings.borrow();
                    (settings.model.clone(), settings.effort.clone())
                };
                self.change_option(CLAUDE_SDK_MODEL_OPTION, model.as_str().into(), Some(Box::new(held)))
                    .await?;
                let effort = self.settings.borrow().effort.clone();
                let reset = if effort == before_effort {
                    String::new()
                } else {
                    format!("; effort back to {effort}")
                };
                done(format!(
                    "model switched to {model} (was {}){reset}",
                    was(before.as_deref())
                ))
            }
            LiveSessionControl::PermissionMode { mode } => self.switch_mode(mode, &held).await,
            LiveSessionControl::StopTask { task_id } => {
                if !self.live_tasks.borrow().has(&task_id) {
                    return Err(self
                        .live_refusal(&format!("no running background task {task_id}"))
                        .with_details(json!({ "taskId": task_id })));
                }
                let stopped = match held() {
                    Ok(()) => self.stop_task(&task_id).await.map_err(|error| error.name),
                    Err(_) => Err("OrreryError".to_owned()),
                };
                stopped.map_err(|error| {
                    self.live_refusal(&format!("Claude Code did not stop task {task_id}"))
                        .with_details(json!({ "sdkError": error }))
                })?;
                done(format!("background task {task_id} stopped"))
            }
            LiveSessionControl::McpReconnect { server } => {
                self.own_server(&server)?;
                held()?;
                let asked = async { self.sdk()?.reconnect_mcp_server(&server).await };
                asked.await.map_err(|error| self.server_refused(&server, &error))?;
                done(format!("MCP server {server} reconnected"))
            }
            LiveSessionControl::McpEnabled { server, enabled } => {
                self.own_server(&server)?;
                held()?;
                self.toggle_server(&server, enabled)
                    .await
                    .map_err(|error| self.server_refused(&server, &error))?;
                done(format!(
                    "MCP server {server} turned {}",
                    if enabled { "on" } else { "off" }
                ))
            }
            other @ (LiveSessionControl::Effort { .. } | LiveSessionControl::Steer { .. }) => {
                Err(self.live_refusal(&format!("unknown live control {}", other.kind().as_str())))
            }
        }
    }

    pub(super) async fn stop_task(&self, task_id: &str) -> Result<(), SdkError> {
        self.sdk()?.stop_task(task_id).await.map(drop)
    }

    /// Only the servers Orrery gave the session; their calls are still decided by Orrery's policy.
    fn own_server(&self, server: &str) -> Result<()> {
        if self.mcp_names().any(|name| name == server) {
            return Ok(());
        }
        Err(self
            .live_refusal(&format!("the session has no MCP server {server} from Orrery"))
            .with_details(json!({ "server": server })))
    }

    fn server_refused(&self, server: &str, error: &SdkError) -> OrreryError {
        self.live_refusal(&format!("Claude Code refused the change to MCP server {server}"))
            .with_details(json!({ "server": server, "sdkError": error.name }))
    }

    async fn toggle_server(&self, server: &str, enabled: bool) -> Result<(), SdkError> {
        self.sdk()?.toggle_mcp_server(server, enabled).await?;
        let mut off = self.mcp_off.borrow_mut();
        if enabled {
            off.remove(server);
        } else {
            off.insert(server.to_owned());
        }
        Ok(())
    }

    async fn switch_mode(
        self: &Rc<Self>,
        mode: LivePermissionMode,
        held: &dyn Fn() -> Result<()>,
    ) -> Result<LiveSessionControlOutcome> {
        let before = self.permission_mode.borrow().clone();
        let back = offered_mode(before.as_deref()).unwrap_or(LivePermissionMode::Default);
        let (asked, was_on) = (mode.as_str(), back.as_str());
        // A step that let go is refused before anything is sent: then nothing changed.
        held()?;
        let answered = match self.ask_mode(mode).await {
            Ok(answered) => answered,
            Err(error) => {
                // Sent, but not answered: whether the mode changed is unknown (#1144 review). Nothing more runs
                // until Claude Code confirms the mode the step had, or the session stops.
                self.fence_mode(back, None).await?;
                let what =
                    format!("Claude Code did not answer permission mode {asked}; it confirmed it is back to {was_on}");
                return Err(self.live_refusal(&what).with_details(json!({ "sdkError": error.name })));
            }
        };
        // Only Claude Code's answer naming a mode says which mode is on: an answer with no mode confirms
        // nothing, not even the one asked for (#1144 review).
        let Some(now) = offered_mode(answered.as_deref()) else {
            // Claude Code runs in a mode Orrery never offers, or one nobody knows. Until Claude Code itself
            // confirms `default`, nothing more runs: no turn starts, and a running one is interrupted. Only an
            // answer naming `default` is that confirmation; an answer with no mode, another mode, or a failure
            // is none, and the session is stopped.
            let why = "Claude Code did not confirm a permission mode Orrery offers";
            self.fence_mode(LivePermissionMode::Default, Some(why)).await?;
            let what =
                format!("Claude Code did not confirm permission mode {asked}; it confirmed it is back to default");
            return Err(self.live_refusal(&what));
        };
        self.permission_mode.replace(Some(now.as_str().to_owned()));
        if now == mode {
            return done(format!(
                "permission mode set to {asked} (was {})",
                was(before.as_deref())
            ));
        }
        let answered = format!("Claude Code answered permission mode {asked} with {}", now.as_str());
        if now == back {
            return Err(self.live_refusal(&format!("{answered}, as before")));
        }
        // Another mode Orrery offers is on: a change all the same, and not the one asked for. It is put back
        // now, with Claude Code's confirmation, so no caller has to know of it.
        self.fence_mode(back, None).await?;
        Err(self.live_refusal(&format!("{answered}; it confirmed it is back to {was_on}")))
    }

    /// The step's settings could not be put back: the session is not handed on.
    fn not_put_back(self: &Rc<Self>) {
        self.o.logger.warn(
            "a live control could not be put back when its step ended; stopping the session",
            json!({ "agentId": self.agent_id() }),
        );
        self.ended.set(true);
        self.terminate(true);
    }
}

/// The settings a step's controls may change, as they were when the step took the session.
struct Checkpoint {
    live: Rc<Live>,
    model: Option<String>,
    effort: String,
    permission_mode: Option<String>,
    off: HashSet<String>,
}

#[async_trait(?Send)]
impl LiveSettingsCheckpoint for Checkpoint {
    /// Between steps, after the turn: what this step's controls changed goes back before the session can reach
    /// the next step. A setting that cannot be put back, with Claude Code's confirmation where it gives one,
    /// stops the session rather than hand it on.
    async fn restore(&self) -> Result<Vec<LiveSettingRestored>> {
        let (live, model, effort) = (self.live.clone(), self.model.clone(), self.effort.clone());
        let (mode, off) = (self.permission_mode.clone(), self.off.clone());
        finish(async move {
            let _in_order = live.control_order.lock().await;
            let mut restored = Vec::new();
            if live.over() {
                return Ok(restored);
            }
            let put_back = async {
                live.put_config_back(model, effort, &mut restored).await?;
                live.put_mode_back(mode, &mut restored).await?;
                live.put_servers_back(&off, &mut restored).await
            };
            if put_back.await.is_none() {
                live.not_put_back();
            }
            Ok(restored)
        })
        .await
    }
}

/// Each answers `None` when a setting could not be put back.
impl Live {
    async fn put_config_back(
        self: &Rc<Self>,
        model: Option<String>,
        effort: String,
        restored: &mut Vec<LiveSettingRestored>,
    ) -> Option<()> {
        let unchecked = || Some(Box::new(|| Ok(())) as super::settings::StillAsked);
        let before = self.settings.borrow().model.clone();
        if let Some(model) = model.filter(|model| before.as_ref() != Some(model)) {
            self.change_option(CLAUDE_SDK_MODEL_OPTION, model.as_str().into(), unchecked())
                .await
                .ok()?;
            restored.push(LiveSettingRestored {
                kind: LiveSettingKind::Model,
                record: format!(
                    "model put back to {model} (was {}) as its step ended",
                    was(before.as_deref())
                ),
            });
        }
        let before = self.settings.borrow().effort.clone();
        if before != effort {
            self.change_option(CLAUDE_SDK_EFFORT_OPTION, effort.as_str().into(), unchecked())
                .await
                .ok()?;
            restored.push(LiveSettingRestored {
                kind: LiveSettingKind::Effort,
                record: format!("effort put back to {effort} (was {before}) as its step ended"),
            });
        }
        Some(())
    }

    async fn put_mode_back(&self, saved: Option<String>, restored: &mut Vec<LiveSettingRestored>) -> Option<()> {
        let before = self.permission_mode.borrow().clone();
        let Some(saved) = saved.filter(|saved| before.as_ref() != Some(saved)) else {
            return Some(());
        };
        let target = offered_mode(Some(&saved))?;
        if !self.confirmed_mode(target).await {
            return None;
        }
        self.permission_mode.replace(Some(saved));
        restored.push(LiveSettingRestored {
            kind: LiveSettingKind::PermissionMode,
            record: format!(
                "permission mode put back to {} (was {}) as its step ended",
                target.as_str(),
                was(before.as_deref())
            ),
        });
        Some(())
    }

    async fn put_servers_back(&self, saved: &HashSet<String>, restored: &mut Vec<LiveSettingRestored>) -> Option<()> {
        for server in self.mcp_names() {
            let was_off = saved.contains(server);
            if self.mcp_off.borrow().contains(server) == was_off {
                continue;
            }
            self.toggle_server(server, !was_off).await.ok()?;
            restored.push(LiveSettingRestored {
                kind: LiveSettingKind::McpEnabled,
                record: format!(
                    "MCP server {server} turned {} again as its step ended",
                    if was_off { "off" } else { "on" }
                ),
            });
        }
        Some(())
    }
}
