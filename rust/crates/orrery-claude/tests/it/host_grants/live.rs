//! Live controls (#1144) across a restart, with sessions that run nothing: a step's settings go along to the new
//! Claude Code, and its put-back reaches the one running then, or, with none, the one that starts next.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Promise, Result};
use orrery_contracts::agents::{
    LiveControlScope, LivePermissionMode, LiveSessionControl, LiveSessionControlKind, LiveSessionControlOutcome,
    LiveSessionControls, LiveSessionDiagnostics, LiveSettingKind, LiveSettingRestored, LiveSettingsCheckpoint,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::{Inert, Restarted, Session, failure, restart_failure};

const KINDS: [LiveSessionControlKind; 3] = [
    LiveSessionControlKind::Model,
    LiveSessionControlKind::PermissionMode,
    LiveSessionControlKind::McpEnabled,
];

#[derive(Clone, Debug, PartialEq)]
struct Settings {
    mode: LivePermissionMode,
    off: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: LivePermissionMode::Default,
            off: Vec::new(),
        }
    }
}

/// Live controls that change a permission mode and the servers turned off, and nothing else.
#[derive(Default)]
struct Live {
    settings: Rc<RefCell<Settings>>,
    applied: RefCell<Vec<LiveSessionControl>>,
    refuses_modes: Cell<bool>,
}

impl Live {
    fn settings(&self) -> Settings {
        self.settings.borrow().clone()
    }
}

#[async_trait(?Send)]
impl LiveSessionControls for Live {
    fn kinds(&self) -> &[LiveSessionControlKind] {
        &KINDS
    }

    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        Ok(LiveSessionDiagnostics {
            permission_mode: Some(self.settings().mode.as_str().to_owned()),
            ..LiveSessionDiagnostics::default()
        })
    }

    async fn apply(
        &self,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        if scope.is_some_and(|scope| !(scope.held)()) {
            return Err(OrreryError::new(ErrorCode::RunState, "let go"));
        }
        self.applied.borrow_mut().push(control.clone());
        let mut settings = self.settings.borrow_mut();
        match control {
            LiveSessionControl::PermissionMode { .. } if self.refuses_modes.get() => {
                return Err(OrreryError::new(ErrorCode::AgentProtocol, "refused"));
            }
            LiveSessionControl::PermissionMode { mode } => settings.mode = mode,
            LiveSessionControl::McpEnabled { server, enabled: true } => settings.off.retain(|off| *off != server),
            LiveSessionControl::McpEnabled { server, .. } => settings.off.push(server),
            _ => {}
        }
        Ok(LiveSessionControlOutcome::default())
    }

    fn checkpoint(&self) -> Option<Rc<dyn LiveSettingsCheckpoint>> {
        Some(Rc::new(Saved {
            settings: self.settings.clone(),
            then: self.settings(),
        }))
    }
}

struct Saved {
    settings: Rc<RefCell<Settings>>,
    then: Settings,
}

#[async_trait(?Send)]
impl LiveSettingsCheckpoint for Saved {
    async fn restore(&self) -> Result<Vec<LiveSettingRestored>> {
        let was = self.settings.replace(self.then.clone());
        let back = LiveSettingRestored {
            kind: LiveSettingKind::PermissionMode,
            record: "mode back".to_owned(),
        };
        Ok(Vec::from_iter((was.mode != self.then.mode).then_some(back)))
    }
}

fn mode(mode: LivePermissionMode) -> LiveSessionControl {
    LiveSessionControl::PermissionMode { mode }
}

fn plan() -> LiveSessionControl {
    mode(LivePermissionMode::Plan)
}

fn kinds(restored: &[LiveSettingRestored]) -> Vec<LiveSettingKind> {
    restored.iter().map(|restored| restored.kind).collect()
}

fn live_of(session: &Session) -> Rc<dyn LiveSessionControls> {
    session.live_controls().expect("live controls")
}

async fn choose(session: &Session, id: &str, value: &str) {
    let value = orrery_contracts::agents::ConfigOptionValue::Choice(value.to_owned());
    session.set_config_option(id, value).await.unwrap();
}

#[test]
fn are_offered_by_the_wrapped_session_and_reach_the_claude_code_running_now() {
    local(async {
        let controls = Rc::new(Live::default());
        let first = Inert::with_live(&[("model", "sonnet")], controls.clone());
        let restarted = Restarted::new(&first, &Inert::new(&[]));
        let live = live_of(&restarted.session);
        assert_eq!(live.kinds(), KINDS);
        live.apply(plan(), None).await.unwrap();
        assert_eq!(controls.settings().mode, LivePermissionMode::Plan);
        // A step that let go starts nothing and changes nothing.
        let let_go = LiveControlScope {
            held: Rc::new(|| false),
        };
        let refused = live.apply(mode(LivePermissionMode::Default), Some(let_go)).await;
        assert!(failure(refused).is(ErrorCode::RunState));
        assert_eq!(controls.settings().mode, LivePermissionMode::Plan);
    });
}

#[test]
fn takes_the_steps_mode_and_servers_along_reads_nothing_while_stopped_and_puts_them_back_on_the_new_one() {
    local(async {
        let first = Inert::with_live(&[("model", "sonnet")], Rc::new(Live::default()));
        let controls = Rc::new(Live::default());
        let next = Inert::with_live(&[("model", "sonnet")], controls.clone());
        let restarted = Restarted::new(&first, &next);
        let live = live_of(&restarted.session);
        let checkpoint = live.checkpoint().unwrap();
        live.apply(plan(), None).await.unwrap();
        let tools_off = LiveSessionControl::McpEnabled {
            server: "tools".into(),
            enabled: false,
        };
        live.apply(tools_off, None).await.unwrap();
        restarted.revoke(Promise::resolved(true));
        first.end();
        // A read while no Claude Code runs starts none.
        assert!(failure(live.diagnostics().await).is(ErrorCode::RunState));
        assert_eq!(restarted.reopened.get(), 0);
        restarted.prompt("hello").await.unwrap();
        let of_the_step = Settings {
            mode: LivePermissionMode::Plan,
            off: vec!["tools".into()],
        };
        assert_eq!(controls.settings(), of_the_step);
        let mode = live.diagnostics().await.unwrap().permission_mode;
        assert_eq!(mode.as_deref(), Some("plan"));
        // The step's put-back, with another Claude Code under it, sets the step's settings on that one.
        next.set("model", "opus");
        let restored = checkpoint.restore().await.unwrap();
        assert_eq!(
            kinds(&restored),
            [
                LiveSettingKind::Model,
                LiveSettingKind::PermissionMode,
                LiveSettingKind::McpEnabled
            ]
        );
        assert_eq!(
            restored[0].record,
            "model put back to sonnet (was opus) as its step ended"
        );
        assert_eq!(controls.settings(), Settings::default());
        assert_eq!(next.values(), ["sonnet"]);
    });
}

#[test]
fn starts_no_claude_code_to_put_a_steps_settings_back_after_a_revoked_grant_and_the_next_one_starts_with_them() {
    local(async {
        let first = Inert::with_live(&[("model", "sonnet")], Rc::new(Live::default()));
        let controls = Rc::new(Live::default());
        let next = Inert::with_live(&[("model", "opus")], controls.clone());
        let restarted = Restarted::new(&first, &next);
        let live = live_of(&restarted.session);
        let checkpoint = live.checkpoint().unwrap();
        choose(&restarted.session, "model", "opus").await;
        live.apply(plan(), None).await.unwrap();
        restarted.revoke(Promise::resolved(true));
        first.end();
        // The step lets go with no Claude Code running: its put-back starts none.
        let restored = checkpoint.restore().await.unwrap();
        assert_eq!(restarted.reopened.get(), 0);
        assert_eq!(
            kinds(&restored),
            [LiveSettingKind::Model, LiveSettingKind::PermissionMode]
        );
        assert_eq!(
            restored[0].record,
            "model put back to sonnet (was opus) as its step ended; the next Claude Code starts with it"
        );
        // The next prompt starts one, with the settings the step started with.
        restarted.prompt("hello").await.unwrap();
        assert_eq!(restarted.reopened.get(), 1);
        assert_eq!(next.values(), ["sonnet"]);
        assert_eq!(controls.applied.take(), []);
        assert_eq!(controls.settings().mode, LivePermissionMode::Default);
    });
}

#[test]
fn keeps_a_pending_put_back_when_another_step_holds_and_lets_go_without_a_prompt() {
    local(async {
        let baseline = [("model", "sonnet"), ("effort", "medium")];
        let first = Inert::with_live(&baseline, Rc::new(Live::default()));
        let changed = [("model", "opus"), ("effort", "high")];
        let next = Inert::with_live(&changed, Rc::new(Live::default()));
        let restarted = Restarted::new(&first, &next);
        let live = live_of(&restarted.session);
        // Step one changes model and effort, then the grant is revoked and the process stops.
        let one = live.checkpoint().unwrap();
        choose(&restarted.session, "model", "opus").await;
        choose(&restarted.session, "effort", "high").await;
        restarted.revoke(Promise::resolved(true));
        first.end();
        one.restore().await.unwrap();
        // Step two holds and lets go with no prompt: nothing changed, nothing to put back.
        let two = live.checkpoint().unwrap();
        assert_eq!(two.restore().await.unwrap(), []);
        assert_eq!(restarted.reopened.get(), 0);
        // The next prompt still starts with step one's baseline, not the stopped process's settings.
        restarted.prompt("hello").await.unwrap();
        assert_eq!(restarted.reopened.get(), 1);
        assert_eq!(next.values(), ["sonnet", "medium"]);
    });
}

#[test]
fn ends_the_session_when_the_new_claude_code_does_not_take_the_steps_mode_back() {
    local(async {
        let first = Inert::with_live(&[], Rc::new(Live::default()));
        let refusing = Live::default();
        refusing.refuses_modes.set(true);
        let next = Inert::with_live(&[], Rc::new(refusing));
        let restarted = Restarted::new(&first, &next);
        live_of(&restarted.session).apply(plan(), None).await.unwrap();
        restarted.revoke(Promise::resolved(true));
        first.end();
        restart_failure(restarted.prompt("hello").await, "failed");
        assert_eq!(next.closes.get(), 1);
        assert_eq!(next.prompted(), 0);
    });
}

#[test]
fn uses_the_same_claude_codes_own_checkpoint_when_no_restart_came_between() {
    local(async {
        let controls = Rc::new(Live::default());
        let first = Inert::with_live(&[], controls.clone());
        let restarted = Restarted::new(&first, &Inert::new(&[]));
        let live = live_of(&restarted.session);
        let checkpoint = live.checkpoint().unwrap();
        live.apply(plan(), None).await.unwrap();
        let restored = checkpoint.restore().await.unwrap();
        assert_eq!(kinds(&restored), [LiveSettingKind::PermissionMode]);
        assert_eq!(restored[0].record, "mode back");
        assert_eq!(controls.settings().mode, LivePermissionMode::Default);
    });
}
