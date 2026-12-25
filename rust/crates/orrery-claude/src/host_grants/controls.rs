//! Live controls (#1144) on the Claude Code running now, its step's settings kept across a restart.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexSet;
use orrery_base::{ErrorCode, OrreryError, Result, finish};
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, LiveControlScope, LiveSessionControl, LiveSessionControlKind,
    LiveSessionControlOutcome, LiveSessionControls, LiveSessionDiagnostics, LiveSettingKind, LiveSettingRestored,
    LiveSettingsCheckpoint,
};

use super::restarting::{Config, LiveSettings, Restarting, config_of, value_of};
use crate::config_options::{CLAUDE_SDK_EFFORT_OPTION, CLAUDE_SDK_MODEL_OPTION};

pub(super) struct RestartingControls {
    whole: Rc<Restarting>,
    kinds: Vec<LiveSessionControlKind>,
}

impl RestartingControls {
    pub(super) fn new(whole: Rc<Restarting>, kinds: &[LiveSessionControlKind]) -> Self {
        Self {
            whole,
            kinds: kinds.to_vec(),
        }
    }
}

impl Restarting {
    fn controls_of(&self, session: &Rc<dyn AgentSession>) -> Result<Rc<dyn LiveSessionControls>> {
        session.live_controls().ok_or_else(|| {
            self.error(
                ErrorCode::AgentProtocol,
                "the restarted Claude Code offers no live controls",
            )
        })
    }
}

fn kind_of(id: &str) -> Option<(LiveSettingKind, &'static str)> {
    match id {
        CLAUDE_SDK_MODEL_OPTION => Some((LiveSettingKind::Model, "model")),
        CLAUDE_SDK_EFFORT_OPTION => Some((LiveSettingKind::Effort, "effort")),
        _ => None,
    }
}

/// `String(value)` of a value there may be none of.
fn said(value: Option<&ConfigOptionValue>) -> String {
    value.map_or_else(|| "undefined".to_owned(), ConfigOptionValue::to_js_string)
}

#[async_trait(?Send)]
impl LiveSessionControls for RestartingControls {
    fn kinds(&self) -> &[LiveSessionControlKind] {
        &self.kinds
    }

    /// A read never starts a Claude Code: after a revoked grant there is none to ask until the next prompt.
    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        let whole = &self.whole;
        if let Some(ended) = whole.ended() {
            return Err(ended);
        }
        if whole.revoked() {
            return Err(whole.error(
                ErrorCode::RunState,
                "Claude Code is stopped after a revoked host grant and starts again at the next prompt",
            ));
        }
        whole.controls_of(&whole.current())?.diagnostics().await
    }

    async fn apply(
        &self,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        let whole = self.whole.clone();
        // A step that let go starts no Claude Code either.
        if scope.as_ref().is_some_and(|scope| !(scope.held)()) {
            let what = format!(
                "the step let go of the session; the {} control changed nothing",
                control.kind().as_str()
            );
            return Err(whole.error(ErrorCode::RunState, &what));
        }
        finish(async move {
            let controls = whole.controls_of(&whole.running().await?)?;
            let outcome = controls.apply(control.clone(), scope).await?;
            let mut live = whole.live.borrow_mut();
            match control {
                LiveSessionControl::PermissionMode { mode } => live.mode = mode,
                LiveSessionControl::McpEnabled { server, enabled } => turned(&mut live.off, server, enabled),
                _ => {}
            }
            Ok(outcome)
        })
        .await
    }

    fn checkpoint(&self) -> Option<Rc<dyn LiveSettingsCheckpoint>> {
        let whole = self.whole.clone();
        let process = whole.current();
        let live = whole.live.borrow().clone();
        let saved = Checkpoint {
            taken: process.live_controls().and_then(|controls| controls.checkpoint()),
            process,
            config: whole.effective_config(),
            live,
            whole,
        };
        Some(Rc::new(saved))
    }
}

fn turned(off: &mut IndexSet<String>, server: String, on: bool) {
    if on {
        off.shift_remove(&server);
    } else {
        off.insert(server);
    }
}

#[derive(Clone)]
struct Checkpoint {
    whole: Rc<Restarting>,
    /// The Claude Code that ran when the step took the session, and its own checkpoint.
    process: Rc<dyn AgentSession>,
    taken: Option<Rc<dyn LiveSettingsCheckpoint>>,
    config: Config,
    live: LiveSettings,
}

#[async_trait(?Send)]
impl LiveSettingsCheckpoint for Checkpoint {
    async fn restore(&self) -> Result<Vec<LiveSettingRestored>> {
        let saved = self.clone();
        finish(async move { saved.put_back().await }).await
    }
}

impl Checkpoint {
    async fn put_back(self) -> Result<Vec<LiveSettingRestored>> {
        let whole = &self.whole;
        if whole.ended().is_some() || whole.closing() {
            return Ok(Vec::new());
        }
        // The same Claude Code: its own checkpoint puts back what changed, confirmed by it.
        if Rc::ptr_eq(&whole.current(), &self.process) && !whole.revoked() {
            let restored = match &self.taken {
                Some(taken) => taken.restore().await?,
                None => Vec::new(),
            };
            whole.live.replace(self.live.clone());
            return Ok(restored);
        }
        // No Claude Code runs (stopped after a revoked grant, none started since): letting go starts none. The
        // next one, if any prompt comes, starts with the step's settings.
        if whole.revoked() {
            return Ok(self.defer());
        }
        // Another Claude Code took over: it carries the step's settings, so each goes back to what the step
        // started with, on the one running now.
        let mut restored = Vec::new();
        if let Err(error) = self.put_back_on_the_running_one(&mut restored).await
            && whole.ended().is_none()
        {
            // Not put back: the session is not handed on with another step's settings.
            let now = whole.current();
            whole.retire(&now, None);
            let _unconfirmed = now.close().await;
            let what = "a live control could not be put back on the restarted Claude Code when its step ended";
            whole.fail(what, Some(error)).await;
        }
        Ok(restored)
    }

    /// The servers that were turned off then or are now.
    fn servers(&self, now: &LiveSettings) -> IndexSet<String> {
        now.off.union(&self.live.off).cloned().collect()
    }

    fn defer(&self) -> Vec<LiveSettingRestored> {
        let whole = &self.whole;
        let mut restored = Vec::new();
        let was = whole.effective_config();
        for (id, value) in &self.config {
            let before = value_of(&was, id);
            if let Some((kind, name)) = kind_of(id).filter(|_| before != Some(value)) {
                let record = format!(
                    "{name} put back to {} (was {}) as its step ended; the next Claude Code starts with it",
                    value.to_js_string(),
                    said(before)
                );
                restored.push(LiveSettingRestored { kind, record });
            }
        }
        let live = whole.live.borrow().clone();
        if live.mode != self.live.mode {
            restored.push(LiveSettingRestored {
                kind: LiveSettingKind::PermissionMode,
                record: format!(
                    "permission mode put back to {} (was {}) as its step ended; the next Claude Code starts with it",
                    self.live.mode.as_str(),
                    live.mode.as_str()
                ),
            });
        }
        for server in self.servers(&live) {
            let was_off = self.live.off.contains(&server);
            if live.off.contains(&server) != was_off {
                restored.push(LiveSettingRestored {
                    kind: LiveSettingKind::McpEnabled,
                    record: format!(
                        "MCP server {server} turned {} again as its step ended; the next Claude Code starts so",
                        if was_off { "off" } else { "on" }
                    ),
                });
            }
        }
        whole.deferred.replace(Some(self.config.clone()));
        whole.live.replace(self.live.clone());
        restored
    }

    async fn put_back_on_the_running_one(&self, restored: &mut Vec<LiveSettingRestored>) -> Result<()> {
        let whole = &self.whole;
        let now = whole.running().await?;
        for (id, value) in &self.config {
            let was = value_of(&config_of(&now), id).cloned();
            let Some((kind, name)) = kind_of(id).filter(|_| was.as_ref() != Some(value)) else {
                continue;
            };
            now.set_config_option(id, value.clone()).await?;
            if value_of(&config_of(&now), id) != Some(value) {
                return Err(OrreryError::plain(format!("{id} not put back")));
            }
            let record = format!(
                "{name} put back to {} (was {}) as its step ended",
                value.to_js_string(),
                said(was.as_ref())
            );
            restored.push(LiveSettingRestored { kind, record });
        }
        let was = whole.live.borrow().mode;
        let mode = self.live.mode;
        if was != mode {
            let back = LiveSessionControl::PermissionMode { mode };
            whole.controls_of(&now)?.apply(back, None).await?;
            whole.live.borrow_mut().mode = mode;
            restored.push(LiveSettingRestored {
                kind: LiveSettingKind::PermissionMode,
                record: format!(
                    "permission mode put back to {} (was {}) as its step ended",
                    mode.as_str(),
                    was.as_str()
                ),
            });
        }
        let servers = self.servers(&whole.live.borrow());
        for server in servers {
            let was_off = self.live.off.contains(&server);
            if whole.live.borrow().off.contains(&server) == was_off {
                continue;
            }
            let back = LiveSessionControl::McpEnabled {
                server: server.clone(),
                enabled: !was_off,
            };
            whole.controls_of(&now)?.apply(back, None).await?;
            turned(&mut whole.live.borrow_mut().off, server.clone(), !was_off);
            restored.push(LiveSettingRestored {
                kind: LiveSettingKind::McpEnabled,
                record: format!(
                    "MCP server {server} turned {} again as its step ended",
                    if was_off { "off" } else { "on" }
                ),
            });
        }
        Ok(())
    }
}
