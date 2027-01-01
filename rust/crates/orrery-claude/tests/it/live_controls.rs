//! Live controls and diagnostics of a Claude Agent SDK session (#1144): switch the model (in a running turn
//! too), the permission mode (never one Orrery does not offer), stop a background task, reconnect or turn off
//! one of Orrery's MCP servers, and read what Claude Code reports, all with none of the CLI's text. From
//! packages/agents/test/claude-sdk-live-controls-1144.test.ts.
//!
//! A mode Orrery does not offer (`bypassPermissions`, …) is no [`LivePermissionMode`] here, so it cannot be
//! asked for.

use orrery_base::json;
use orrery_claude::live_controls::{LiveTaskSet, live_commands, live_context_usage, live_mcp_servers};
use orrery_js::json::to_value;
use pretty_assertions::assert_eq;
use serde_json::Value;

#[cfg(unix)]
mod session {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use async_trait::async_trait;
    use orrery_base::{ErrorCode, OrreryError, Result};
    use orrery_claude::refusal_fallback::{ClaudeSdkFallbackOfferSetting, ClaudeSdkFallbackOfferState};
    use orrery_claude::session::ClaudeSdkSessionOptions;
    use orrery_contracts::acp::StopReason;
    use orrery_contracts::agents::model::LocalHost as LocalSpec;
    use orrery_contracts::agents::{
        AgentSession, LiveControlScope, LivePermissionMode, LiveSessionControl, LiveSessionControls,
    };
    use orrery_hosts::LocalHost;
    use orrery_mcp::RelayedMcpServer;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::stand::{SENTINEL, Stand, answer, begin, currents, failure, shown, stand, turn};

    /// A session given one MCP server by Orrery; the stand-in never calls it, so it never starts.
    fn with_server(o: &mut ClaudeSdkSessionOptions) {
        o.host = Some(Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))));
        o.mcp_servers = vec![RelayedMcpServer {
            name: "tools".to_owned(),
            command: "node".to_owned(),
            args: vec!["-e".to_owned(), String::new()],
            env: Default::default(),
        }];
    }

    type Opened = (Rc<dyn AgentSession>, Rc<dyn LiveSessionControls>);

    async fn open_with(s: &Stand, env: &[(&str, &str)], change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Opened {
        let session = s.open_with(env, change).await;
        let live = session.live_controls().expect("live controls");
        (session, live)
    }

    async fn open(s: &Stand, env: &[(&str, &str)]) -> Opened {
        open_with(s, env, |_| {}).await
    }

    fn model(model: &str) -> LiveSessionControl {
        LiveSessionControl::Model {
            model: model.to_owned(),
        }
    }

    fn plan() -> LiveSessionControl {
        LiveSessionControl::PermissionMode {
            mode: LivePermissionMode::Plan,
        }
    }

    fn default_mode() -> LiveSessionControl {
        LiveSessionControl::PermissionMode {
            mode: LivePermissionMode::Default,
        }
    }

    fn stop_task(id: &str) -> LiveSessionControl {
        LiveSessionControl::StopTask { task_id: id.to_owned() }
    }

    fn reconnect(server: &str) -> LiveSessionControl {
        LiveSessionControl::McpReconnect {
            server: server.to_owned(),
        }
    }

    fn turn_off(server: &str) -> LiveSessionControl {
        LiveSessionControl::McpEnabled {
            server: server.to_owned(),
            enabled: false,
        }
    }

    async fn applied(live: &Rc<dyn LiveSessionControls>, control: LiveSessionControl) -> String {
        live.apply(control, None).await.unwrap().record
    }

    #[track_caller]
    fn refusal<T>(result: Result<T>, code: ErrorCode) -> OrreryError {
        let error = failure(result);
        assert!(!shown(&error).contains(SENTINEL), "{error:?}");
        assert!(error.is(code), "{error:?}");
        error
    }

    async fn refused(live: &Rc<dyn LiveSessionControls>, control: LiveSessionControl, code: ErrorCode) -> OrreryError {
        refusal(live.apply(control, None).await, code)
    }

    async fn mode_of(live: &Rc<dyn LiveSessionControls>) -> Option<String> {
        live.diagnostics().await.unwrap().permission_mode
    }

    #[test]
    fn reports_models_commands_context_its_own_mcp_servers_and_background_tasks_cleaned() {
        stand(async |s| {
            let (session, live) = open_with(s, &[], with_server).await;
            assert_eq!(
                to_value(&live.kinds()),
                json!(["model", "permission-mode", "stop-task", "mcp-reconnect", "mcp-enabled"])
            );
            turn(&session, "bg").await.unwrap();
            let d = to_value(&live.diagnostics().await.unwrap());
            assert_eq!(
                (&d["model"], &d["permissionMode"]),
                (&json!("default"), &json!("default"))
            );
            assert_eq!(d["permissionModes"], json!(["default", "plan"]));
            assert_eq!(d["turnRunning"], false);
            let models = d["models"].as_array().unwrap().iter().map(|m| m["value"].clone());
            assert_eq!(models.collect::<Vec<_>>(), ["default", "sonnet", "old-model"]);
            assert_eq!(
                d["commands"],
                json!([{ "name": "review", "description": "Review  a change", "argumentHint": "<pr>" }])
            );
            assert_eq!(
                d["context"],
                json!({
                    "totalTokens": 1200,
                    "maxTokens": 200_000,
                    "percentage": 0.6,
                    "categories": [
                        { "id": "system_prompt", "name": "System  prompt", "tokens": 800, "kind": "used" },
                        { "name": "Messages", "tokens": 400, "kind": "used" },
                    ],
                })
            );
            // Only Orrery's server, and none of its error text.
            assert_eq!(
                d["mcpServers"],
                json!([{ "name": "tools", "status": "connected", "tools": 2 }])
            );
            assert_eq!(
                d["tasks"],
                json!([{ "taskId": "task-1", "type": "local_bash", "description": "npm test" }])
            );
            assert_eq!(d["unavailable"], json!([]));
            let text = d.to_string();
            assert!(!text.contains(SENTINEL) && !text.contains("/secret/"), "{text}");
        });
    }

    #[test]
    fn offers_no_mcp_controls_to_a_session_without_orrerys_servers() {
        stand(async |s| {
            let (_, live) = open(s, &[]).await;
            assert_eq!(
                to_value(&live.kinds()),
                json!(["model", "permission-mode", "stop-task"])
            );
            assert_eq!(live.diagnostics().await.unwrap().mcp_servers, []);
            refused(&live, reconnect("foreign"), ErrorCode::AgentProtocol).await;
        });
    }

    #[test]
    fn switches_the_model_in_a_running_turn_and_the_next_turn_runs_on_it() {
        stand(async |s| {
            let (session, live) = open(s, &[]).await;
            let slow = begin(&session, "slow");
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(live.diagnostics().await.unwrap().turn_running);
            assert_eq!(
                applied(&live, model("sonnet")).await,
                "model switched to sonnet (was default)"
            );
            assert_eq!(currents(&session)[0], "sonnet");
            session.cancel().await.unwrap();
            slow.await.unwrap();
            assert_eq!(answer(&session, "live").await["model"], "sonnet");
        });
    }

    #[test]
    fn refuses_a_model_it_does_not_offer_and_claude_codes_refusal_with_none_of_its_text() {
        stand(async |s| {
            let (_, live) = open(s, &[("STAND_IN_REFUSE_SET_MODEL", "1")]).await;
            refused(&live, model("opus-made-up"), ErrorCode::AgentProtocol).await;
            refused(&live, model("sonnet"), ErrorCode::AgentProtocol).await;
            assert_eq!(live.diagnostics().await.unwrap().model.as_deref(), Some("default"));
        });
    }

    #[test]
    fn sets_plan_and_default() {
        stand(async |s| {
            let (session, live) = open(s, &[]).await;
            assert_eq!(
                applied(&live, plan()).await,
                "permission mode set to plan (was default)"
            );
            assert_eq!(mode_of(&live).await.as_deref(), Some("plan"));
            assert_eq!(answer(&session, "live").await["mode"], "plan");
        });
    }

    /// Claude Code answers a change to `asked` with `answer`, and Orrery's put-back with `recovery`.
    async fn answering(s: &Stand, answer: &str, recovery: &str) -> Opened {
        open(
            s,
            &[("STAND_IN_MODE_ANSWER", answer), ("STAND_IN_MODE_RECOVERY", recovery)],
        )
        .await
    }

    #[test]
    fn goes_on_only_once_claude_code_confirms_default_after_an_answer_that_is_not_the_mode_asked_for() {
        // A mode Orrery does not offer, and no mode at all.
        for answered in ["bypassPermissions", "none"] {
            stand(async |s| {
                let (session, live) = answering(s, answered, "confirm").await;
                refused(&live, plan(), ErrorCode::AgentProtocol).await;
                assert_eq!(mode_of(&live).await.as_deref(), Some("default"));
                assert_eq!(answer(&session, "live").await["mode"], "default");
            });
        }
    }

    #[test]
    fn stops_the_session_when_claude_codes_answer_to_default_is_no_mode_or_another() {
        for (answered, recovery) in [
            ("bypassPermissions", "none"),
            ("bypassPermissions", "acceptEdits"),
            ("none", "none"),
        ] {
            stand(async |s| {
                let (session, live) = answering(s, answered, recovery).await;
                refused(&live, plan(), ErrorCode::AgentTransport).await;
                // No later turn reaches Claude Code.
                refusal(turn(&session, "hello there").await, ErrorCode::AgentTransport);
                session.closed().await;
                refusal(live.diagnostics().await, ErrorCode::AgentTransport);
            });
        }
    }

    #[test]
    fn records_the_allowed_mode_claude_code_names_and_refuses_when_it_is_not_the_one_asked_for() {
        stand(async |s| {
            let (session, live) = open(s, &[("STAND_IN_MODE_ANSWER", "default")]).await;
            refused(&live, plan(), ErrorCode::AgentProtocol).await;
            assert_eq!(mode_of(&live).await.as_deref(), Some("default"));
            assert_eq!(answer(&session, "live").await["mode"], "default");
        });
    }

    #[test]
    fn interrupts_a_running_turn_while_it_puts_a_disallowed_mode_back() {
        stand(async |s| {
            let (session, live) = answering(s, "bypassPermissions", "confirm").await;
            let slow = begin(&session, "slow");
            tokio::time::sleep(Duration::from_millis(200)).await;
            refused(&live, plan(), ErrorCode::AgentProtocol).await;
            assert_eq!(slow.await.unwrap().stop_reason, StopReason::Cancelled);
            assert_eq!(answer(&session, "live").await["mode"], "default");
        });
    }

    #[test]
    fn stops_a_background_task_it_reported_and_only_such_a_task() {
        stand(async |s| {
            let (session, live) = open(s, &[]).await;
            turn(&session, "bg").await.unwrap();
            refused(&live, stop_task("watch-1"), ErrorCode::AgentProtocol).await;
            refused(&live, stop_task("task-9"), ErrorCode::AgentProtocol).await;
            assert_eq!(
                applied(&live, stop_task("task-1")).await,
                "background task task-1 stopped"
            );
            assert_eq!(answer(&session, "live").await["stopped"], json!(["task-1"]));
            assert_eq!(live.diagnostics().await.unwrap().tasks, []);
        });
    }

    #[test]
    fn reconnects_and_turns_off_only_orrerys_own_mcp_servers() {
        stand(async |s| {
            let (session, live) = open_with(s, &[], with_server).await;
            refused(&live, turn_off("foreign"), ErrorCode::AgentProtocol).await;
            assert_eq!(applied(&live, turn_off("tools")).await, "MCP server tools turned off");
            assert_eq!(
                to_value(&live.diagnostics().await.unwrap().mcp_servers),
                json!([{ "name": "tools", "status": "disabled" }])
            );
            assert_eq!(applied(&live, reconnect("tools")).await, "MCP server tools reconnected");
            let seen = answer(&session, "live").await;
            assert_eq!(seen["toggled"], json!({ "tools": false }));
            assert_eq!(seen["reconnected"], json!(["tools"]));
        });
    }

    #[test]
    fn reports_claude_codes_refusal_of_a_change_without_its_text() {
        stand(async |s| {
            let (session, live) = open_with(s, &[("STAND_IN_REFUSE_LIVE", "1")], with_server).await;
            turn(&session, "bg").await.unwrap();
            refused(&live, stop_task("task-1"), ErrorCode::AgentProtocol).await;
            refused(&live, reconnect("tools"), ErrorCode::AgentProtocol).await;
            let tasks = live.diagnostics().await.unwrap().tasks;
            assert!(tasks.iter().any(|task| task.task_id == "task-1"));
            // A mode change Claude Code answers with an error may have happened all the same: its put-back is
            // refused too, so the session stops (#1144 review).
            refused(&live, plan(), ErrorCode::AgentTransport).await;
            refusal(turn(&session, "hello there").await, ErrorCode::AgentTransport);
        });
    }

    #[test]
    fn puts_the_steps_mode_back_when_claude_code_answers_a_mode_change_with_an_error() {
        stand(async |s| {
            // The stand-in takes plan and then answers with an error: the change happened, unanswered.
            let (session, live) = answering(s, "error", "confirm").await;
            let checkpoint = live.checkpoint().unwrap();
            let error = refused(&live, plan(), ErrorCode::AgentProtocol).await;
            assert!(
                error.message().contains("it confirmed it is back to default"),
                "{error:?}"
            );
            assert_eq!(mode_of(&live).await.as_deref(), Some("default"));
            // The next prompt runs in the mode the step had; nothing is left for the handoff.
            assert_eq!(answer(&session, "live").await["mode"], "default");
            assert_eq!(checkpoint.restore().await.unwrap(), []);
        });
    }

    #[test]
    fn stops_the_session_when_a_mode_change_answered_with_an_error_is_not_put_back() {
        for recovery in ["error", "none", "plan"] {
            stand(async |s| {
                let (session, live) = answering(s, "error", recovery).await;
                refused(&live, plan(), ErrorCode::AgentTransport).await;
                refusal(turn(&session, "hello there").await, ErrorCode::AgentTransport);
            });
        }
    }

    #[test]
    fn puts_the_steps_mode_back_when_claude_code_names_another_mode_orrery_offers() {
        stand(async |s| {
            let (session, live) = answering(s, "plan", "confirm").await;
            let checkpoint = live.checkpoint().unwrap();
            let error = refused(&live, default_mode(), ErrorCode::AgentProtocol).await;
            let says = "with plan; it confirmed it is back to default";
            assert!(error.message().contains(says), "{error:?}");
            assert_eq!(mode_of(&live).await.as_deref(), Some("default"));
            assert_eq!(answer(&session, "live").await["mode"], "default");
            assert_eq!(checkpoint.restore().await.unwrap(), []);
        });
    }

    #[test]
    fn stops_the_session_when_another_mode_claude_code_named_is_not_put_back() {
        stand(async |s| {
            let (session, live) = answering(s, "plan", "none").await;
            refused(&live, default_mode(), ErrorCode::AgentTransport).await;
            refusal(turn(&session, "hello there").await, ErrorCode::AgentTransport);
        });
    }

    #[test]
    fn takes_secret_values_out_of_what_it_reports() {
        stand(async |s| {
            let (session, live) = open_with(s, &[], |o| o.secret_values = vec!["npm test".to_owned()]).await;
            turn(&session, "bg").await.unwrap();
            let shown = to_value(&live.diagnostics().await.unwrap());
            assert_eq!(shown["tasks"].as_array().unwrap().len(), 1);
            assert!(!shown.to_string().contains("npm test"), "{shown}");
        });
    }

    #[test]
    fn still_reports_when_a_secret_equals_one_of_its_own_fixed_words() {
        stand(async |s| {
            let words = ["npm test", "default", "plan", "connected"].map(str::to_owned);
            let (session, live) = open_with(s, &[], |o| o.secret_values = words.to_vec()).await;
            turn(&session, "bg").await.unwrap();
            let shown = to_value(&live.diagnostics().await.unwrap());
            assert_eq!(shown["permissionMode"], "[REDACTED]");
            let modes = shown["permissionModes"].as_array().unwrap();
            assert!(
                modes.contains(&json!("default")) && modes.contains(&json!("plan")),
                "{shown}"
            );
            assert!(!shown.to_string().contains("npm test"), "{shown}");
        });
    }

    struct AlwaysOn;

    #[async_trait(?Send)]
    impl ClaudeSdkFallbackOfferSetting for AlwaysOn {
        async fn state(&self) -> Result<ClaudeSdkFallbackOfferState> {
            Ok(ClaudeSdkFallbackOfferState::On)
        }
        async fn answered(&self, _enabled: bool) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn refuses_a_model_switch_while_claude_codes_retry_offer_is_put_to_a_person() {
        stand(async |s| {
            let controls: Rc<RefCell<Option<Rc<dyn LiveSessionControls>>>> = Rc::default();
            let refused: Rc<RefCell<Option<OrreryError>>> = Rc::default();
            let (asked, into) = (controls.clone(), refused.clone());
            let (session, live) = open_with(s, &[], |o| {
                o.model_fallback_offer = Some(Rc::new(AlwaysOn));
                o.ask_elicitation = Some(Rc::new(move |_, _, _| {
                    let (live, into) = (asked.borrow().clone().unwrap(), into.clone());
                    Box::pin(async move {
                        into.replace(live.apply(model("sonnet"), None).await.err());
                        Ok(None)
                    })
                }));
            })
            .await;
            controls.replace(Some(live.clone()));
            let end = turn(&session, "refuse").await.unwrap();
            assert_eq!(end.stop_reason, StopReason::Refusal);
            let refused = refused.take().expect("the switch to be refused");
            assert!(refused.is(ErrorCode::RunState), "{refused:?}");
            assert_eq!(live.diagnostics().await.unwrap().model.as_deref(), Some("default"));
            // Once the offer is answered, a switch goes through.
            assert!(applied(&live, model("sonnet")).await.contains("sonnet"));
            controls.replace(None);
        });
    }

    #[test]
    fn changes_nothing_for_a_step_that_let_go_of_the_session() {
        stand(async |s| {
            let (session, live) = open_with(s, &[], with_server).await;
            for control in [model("sonnet"), plan(), turn_off("tools")] {
                let gone = LiveControlScope {
                    held: Rc::new(|| false),
                };
                refusal(live.apply(control, Some(gone)).await, ErrorCode::RunState);
            }
            let seen = answer(&session, "live").await;
            assert_eq!([&seen["model"], &seen["mode"]], [&Value::Null, &Value::Null]);
            assert_eq!(seen["toggled"], json!({}));
        });
    }

    #[test]
    fn puts_back_what_a_steps_controls_changed_when_the_step_lets_go() {
        stand(async |s| {
            let (session, live) = open_with(s, &[], with_server).await;
            let checkpoint = live.checkpoint().unwrap();
            for control in [model("sonnet"), plan(), turn_off("tools")] {
                applied(&live, control).await;
            }
            let restored = to_value(&checkpoint.restore().await.unwrap());
            let kinds = restored.as_array().unwrap().iter().map(|r| r["kind"].clone());
            assert_eq!(kinds.collect::<Vec<_>>(), ["model", "permission-mode", "mcp-enabled"]);
            assert_eq!(
                restored[0]["record"],
                "model put back to default (was sonnet) as its step ended"
            );
            let d = live.diagnostics().await.unwrap();
            assert_eq!([d.model.unwrap(), d.permission_mode.unwrap()], ["default", "default"]);
            let seen = answer(&session, "live").await;
            assert_eq!([&seen["model"], &seen["mode"]], ["default", "default"]);
            assert_eq!(seen["toggled"], json!({ "tools": true }));
            // Nothing changed since: nothing to put back.
            assert_eq!(live.checkpoint().unwrap().restore().await.unwrap(), []);
        });
    }

    #[test]
    fn stops_the_session_when_a_steps_change_cannot_be_put_back_with_claude_codes_confirmation() {
        stand(async |s| {
            let (session, live) = open(s, &[("STAND_IN_MODE_RECOVERY", "none")]).await;
            let checkpoint = live.checkpoint().unwrap();
            applied(&live, plan()).await;
            checkpoint.restore().await.unwrap();
            refusal(turn(&session, "hello there").await, ErrorCode::AgentTransport);
        });
    }

    #[test]
    fn refuses_every_control_once_the_session_has_ended() {
        stand(async |s| {
            let (session, live) = open(s, &[]).await;
            session.close().await.unwrap();
            refusal(live.diagnostics().await, ErrorCode::AgentTransport);
            refused(&live, model("sonnet"), ErrorCode::AgentTransport).await;
        });
    }
}

#[test]
fn leaves_out_rows_it_cannot_use_and_caps_what_it_keeps() {
    assert_eq!(live_commands(Some(&json!("nope"))), []);
    let rows = json!([{ "name": "a", "description": "\u{202e}b" }, { "name": "a" }, null, { "name": "" }]);
    assert_eq!(
        to_value(&live_commands(Some(&rows))),
        json!([{ "name": "a", "description": "b" }])
    );
    let many: Vec<Value> = (0..300).map(|i| json!({ "name": format!("c{i}") })).collect();
    assert_eq!(live_commands(Some(&json!(many))).len(), 200);
    assert_eq!(live_context_usage(None), None);
    assert_eq!(
        live_context_usage(Some(&json!({ "totalTokens": "x", "maxTokens": 1 }))),
        None
    );
    let half = live_context_usage(Some(&json!({ "totalTokens": 50, "maxTokens": 100, "categories": [] })));
    assert_eq!(to_value(&half)["percentage"], 50);
    let servers = live_mcp_servers(Some(&json!([{ "name": "x", "status": "weird" }])), ["x", "y"]);
    assert_eq!(
        to_value(&servers),
        json!([{ "name": "x", "status": "pending" }, { "name": "y", "status": "pending" }])
    );
}

#[test]
fn tracks_background_tasks_from_claude_codes_level_signal() {
    let mut tasks = LiveTaskSet::default();
    let changed = |list: Value| json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": list });
    tasks.handle(&changed(json!([
        { "task_id": "a", "task_type": "local_bash", "description": "x" },
        { "task_id": "bad id", "task_type": "t", "description": "y" },
        { "task_id": "w", "task_type": "monitor", "description": "z", "ambient": true },
    ])));
    let ids = tasks.list().into_iter().map(|task| task.task_id);
    assert_eq!(ids.collect::<Vec<_>>(), ["a"]);
    tasks.handle(&json!({
        "type": "system", "subtype": "task_notification", "task_id": "a", "status": "completed",
    }));
    assert!(!tasks.has("a"));
    let many: Vec<Value> = (0..100)
        .map(|i| json!({ "task_id": format!("t{i}"), "task_type": "x", "description": "" }))
        .collect();
    tasks.handle(&changed(json!(many)));
    assert_eq!(tasks.list().len(), 64);
}
