//! The Claude Agent SDK session driver (#1120): one streaming `query()` per session, turns that settle on
//! `result`, interrupt and close, ACP-shaped updates. From
//! packages/agents/test/claude-sdk-session-1120.test.ts.
//!
//! `claude` here is a stand-in (fixtures/claude-sdk-stand-in.mjs) that speaks the SDK's control protocol, so
//! no account and no model are involved.

use std::collections::HashMap;
use std::slice;
use std::time::{Duration, Instant};

use orrery_base::{AbortController, AbortSignal, ErrorCode, json};
use orrery_claude::attestation::CLAUDE_AGENT_SDK_VERSION;
use orrery_claude::config_options::{claude_model_choices, claude_sdk_config_options};
use orrery_claude::refusal_fallback::claude_refusal_settings;
use orrery_claude::session::{claude_content, session_updates};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::model::SessionConfigOption;
use orrery_contracts::agents::{
    AgentMediaItem, AgentOwnMemoryMode, ConfigOptionValue, PromptInput, PromptOptions, ProtectedPaths,
    SessionPromptCapabilities, SessionUpdateEvent, startup_termination,
};
use orrery_js::buffer::to_base64;
use orrery_js::json::{from_value, to_value};
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::stand::{Heard, SENTINEL, choices, current, currents, fails_as, failure, settings_of, shown, stand, values};
use crate::support::alive;
use orrery_testkit::until;

fn plain() -> PromptOptions {
    PromptOptions::default()
}

fn kill(pid: i32) {
    let _gone = orrery_sys::process::kill(pid, 9);
}

#[test]
fn runs_turns_over_one_claude_with_the_fixed_launch_flags_and_no_mcp() {
    stand(async |s| {
        let session = s.open(&[("STAND_IN_LOG", &s.dir.join("log.jsonl"))]).await;
        let heard = Heard::of(&session);
        let first = session.prompt("hello there".into(), plain()).await.unwrap();
        assert_eq!(first.stop_reason, StopReason::EndTurn);
        let again: PromptInput =
            PromptInput::Blocks(from_value(json!([{ "type": "text", "text": "hello again" }])).unwrap());
        assert_eq!(
            session.prompt(again, plain()).await.unwrap().stop_reason,
            StopReason::EndTurn
        );
        assert_eq!(heard.texts(), ["you said: hello there", "you said: hello again"]);
        assert!(!heard.summaries("agent_thought_chunk").is_empty());
        let ids = |option: &SessionConfigOption| to_value(option)["id"].clone();
        assert_eq!(
            session.config_options().iter().map(ids).collect::<Vec<_>>(),
            ["model", "effort"]
        );
        assert_eq!(
            session.prompt_capabilities(),
            Some(SessionPromptCapabilities {
                embedded_context: false
            })
        );

        let starts = s.argv("log.jsonl");
        assert_eq!(starts.len(), 1, "one process for every turn");
        let own_id = format!("--session-id={}", session.acp_session_id());
        for word in [
            "--input-format",
            "stream-json",
            "--setting-sources=",
            "--permission-mode=default",
            "--strict-mcp-config",
            &own_id,
        ] {
            assert!(starts[0].iter().any(|arg| arg == word), "{word} in {:?}", starts[0]);
        }
        // Claude Code keeps the transcript, so the session can be resumed (#1121).
        assert!(!starts[0].iter().any(|arg| arg == "--no-session-persistence"));
        assert_eq!(s.logged("log.jsonl", "cwd"), [json!(s.dir.path())]);
        let init = &s.requests("log.jsonl", "initialize")[0];
        assert_eq!(init["hooks"]["PreToolUse"][0]["onFailure"], "block");
    });
}

#[test]
fn switches_claude_codes_own_memory_in_its_settings_layer_and_records_it_only_when_asked() {
    stand(async |s| {
        let session = s.open(&[("STAND_IN_LOG", &s.dir.join("plain.jsonl"))]).await;
        assert_eq!(session.own_memory(), None);
        // Only the setting that keeps a refused turn refused (#1135), and no memory switch.
        let refusals = json!(claude_refusal_settings());
        assert_eq!(settings_of(&s.argv("plain.jsonl")[0]), Some(refusals.clone()));

        for (mode, word) in [(AgentOwnMemoryMode::Off, "off"), (AgentOwnMemoryMode::On, "on")] {
            let log = format!("{word}.jsonl");
            let session = s
                .open_with(&[("STAND_IN_LOG", &s.dir.join(&log))], |o| o.own_memory = Some(mode))
                .await;
            let on = word == "on";
            let mut settings = refusals.clone();
            settings["autoMemoryEnabled"] = json!(on);
            settings["env"] = json!({ "CLAUDE_CODE_DISABLE_AUTO_MEMORY": if on { "0" } else { "1" } });
            assert_eq!(settings_of(&s.argv(&log)[0]), Some(settings));
            assert_eq!(
                to_value(&session.own_memory()),
                json!({
                    "asked": word,
                    "switch": "claude-code-settings",
                    "sent": word,
                    "effect": "unknown",
                    "acceptanceCoveredAdapter": true,
                    "agentInfo": { "name": "@anthropic-ai/claude-agent-sdk", "version": CLAUDE_AGENT_SDK_VERSION },
                })
            );
        }
    });
}

#[test]
fn offers_claude_codes_models_and_effort_levels_and_applies_a_choice_through_the_sdk() {
    stand(async |s| {
        let session = s.open(&[]).await;
        let heard = Heard::of(&session);
        let [model, effort] = &session.config_options()[..] else {
            panic!("two options")
        };
        let shape = |option: &SessionConfigOption| {
            let option = to_value(option);
            ["id", "category", "type", "currentValue"].map(|key| option[key].clone())
        };
        assert_eq!(shape(model), ["model", "model", "select", "default"]);
        assert_eq!(values(model), ["default", "sonnet", "old-model"]);
        // The control character is taken out.
        assert_eq!(choices(model)[1].name, "Sonnet  stand-in");
        let long = choices(model)[2].description.clone().unwrap();
        assert!(orrery_js::string::len(&long) <= 200);
        assert_eq!(shape(effort), ["effort", "thought_level", "select", "default"]);
        assert_eq!(values(effort), ["default", "low", "medium", "high", "xhigh", "max"]);

        // The engine's model selection (#187) goes through the `category: "model"` option.
        session.set_config_option("effort", "max".into()).await.unwrap();
        let options = session.set_config_option("model", "sonnet".into()).await.unwrap();
        assert_eq!(current(&options[0]), "sonnet");
        // max is not a sonnet effort here, so it went back to the default.
        assert_eq!(current(&options[1]), "default");
        assert_eq!(values(&options[1]), ["default", "low", "high"]);
        let options = session.set_config_option("effort", "high".into()).await.unwrap();
        assert_eq!(current(&options[1]), "high");
        session.prompt("config".into(), plain()).await.unwrap();
        assert_eq!(heard.last_json(), json!({ "model": "sonnet", "effort": "high" }));

        // A model without effort levels has no effort option; back to default effort.
        let options = session.set_config_option("model", "old-model".into()).await.unwrap();
        assert_eq!(options.len(), 1);
        assert_eq!(shape(&options[0])[0], "model");
        session.prompt("config".into(), plain()).await.unwrap();
        assert_eq!(heard.last_json(), json!({ "model": "old-model", "effort": null }));

        let refused = fails_as(
            session.set_config_option("model", "opus".into()).await,
            ErrorCode::AgentProtocol,
            "",
        );
        assert_eq!(
            refused.detail("available"),
            Some(&json!(["default", "sonnet", "old-model"]))
        );
        let refused = session.set_config_option("effort", "high".into()).await;
        fails_as(refused, ErrorCode::AgentProtocol, "no such option");
        let refused = session
            .set_config_option("model", ConfigOptionValue::Switch(true))
            .await;
        fails_as(refused, ErrorCode::AgentProtocol, "takes a value from its list");
        assert_eq!(currents(&session), ["old-model"]);
    });
}

#[test]
fn keeps_the_options_as_they_were_when_claude_code_refuses_a_change_with_none_of_its_text() {
    stand(async |s| {
        let session = s.open(&[("STAND_IN_REFUSE_CONFIG", SENTINEL)]).await;
        let refused = session.set_config_option("model", "sonnet".into()).await;
        let refused = fails_as(refused, ErrorCode::AgentProtocol, "");
        assert!(!shown(&refused).contains(SENTINEL), "{refused:?}");
        assert_eq!(currents(&session)[0], "default");
    });
}

#[test]
fn undoes_the_effort_reset_when_the_model_change_is_refused_and_changes_nothing() {
    stand(async |s| {
        let session = s.open(&[("STAND_IN_REFUSE_SET_MODEL", "1")]).await;
        let heard = Heard::of(&session);
        session.set_config_option("effort", "max".into()).await.unwrap();
        // sonnet does not take max: the reset to default goes first, then the model is refused.
        let refused = session.set_config_option("model", "sonnet".into()).await;
        fails_as(refused, ErrorCode::AgentProtocol, "");
        assert_eq!(currents(&session), ["default", "max"]);
        session.prompt("config".into(), plain()).await.unwrap();
        assert_eq!(heard.last_json(), json!({ "model": null, "effort": "max" }));
    });
}

#[test]
fn changes_nothing_when_the_effort_reset_itself_is_refused() {
    stand(async |s| {
        let session = s.open(&[("STAND_IN_FLAGS_OK", "1")]).await;
        let heard = Heard::of(&session);
        session.set_config_option("effort", "max".into()).await.unwrap();
        let refused = session.set_config_option("model", "sonnet".into()).await;
        fails_as(refused, ErrorCode::AgentProtocol, "");
        assert_eq!(currents(&session), ["default", "max"]);
        session.prompt("config".into(), plain()).await.unwrap();
        assert_eq!(heard.last_json(), json!({ "model": null, "effort": "max" }));
    });
}

#[test]
fn stops_the_session_when_a_partial_change_cannot_be_undone() {
    stand(async |s| {
        // max (ok), the reset to default (ok), the model (refused), putting max back (refused).
        let session = s
            .open(&[("STAND_IN_REFUSE_SET_MODEL", "1"), ("STAND_IN_FLAGS_OK", "2")])
            .await;
        session.set_config_option("effort", "max".into()).await.unwrap();
        let refused = session.set_config_option("model", "sonnet".into()).await;
        let refused = fails_as(
            refused,
            ErrorCode::AgentTransport,
            "refused to undo it; the session was stopped",
        );
        assert!(!shown(&refused).contains(SENTINEL));
        session.closed().await;
        session.terminated().unwrap().await.unwrap();
        let over = failure(session.prompt("hello".into(), plain()).await);
        assert!(over.message().contains("session has ended"), "{over:?}");
    });
}

#[test]
fn starts_no_turn_while_a_change_is_applied_and_no_change_while_a_turn_runs() {
    stand(async |s| {
        let session = s.open(&[("STAND_IN_CONFIG_DELAY_MS", "300")]).await;
        let heard = Heard::of(&session);
        let change = async { session.set_config_option("model", "sonnet".into()).await.unwrap() };
        let early = async {
            tokio::task::yield_now().await;
            fails_as(session.prompt("config".into(), plain()).await, ErrorCode::RunState, "");
        };
        tokio::join!(change, early);
        session.prompt("config".into(), plain()).await.unwrap();
        assert_eq!(heard.last_json()["model"], "sonnet");

        let turn = async { session.prompt("slow".into(), plain()).await.unwrap() };
        let change = async {
            heard.said("working", 1).await;
            let refused = session.set_config_option("effort", "low".into()).await;
            fails_as(refused, ErrorCode::RunState, "");
            session.cancel().await.unwrap();
        };
        tokio::join!(turn, change);
        let options = session.set_config_option("effort", "low".into()).await.unwrap();
        assert_eq!(current(&options[1]), "low");
    });
}

#[test]
fn gives_claude_only_the_environment_it_was_handed_not_the_daemons() {
    stand(async |s| {
        // Cargo sets this one for every test, as the daemon's environment has its own.
        assert!(std::env::var("CARGO_MANIFEST_DIR").is_ok());
        let session = s.open(&[("ORRERY_TEST_AGENT_VALUE", "kept")]).await;
        let heard = Heard::of(&session);
        session.prompt("env".into(), plain()).await.unwrap();
        let env = heard.last_json();
        assert_eq!(env["ORRERY_TEST_AGENT_VALUE"], "kept");
        let names = env.as_object().unwrap().keys();
        let others = names.filter(|name| name.starts_with("ANTHROPIC_") || *name == "CARGO_MANIFEST_DIR");
        assert_eq!(others.count(), 0);
    });
}

#[test]
fn maps_tool_calls_and_plans_and_with_nobody_to_answer_an_asked_call_is_denied() {
    stand(async |s| {
        let session = s.open(&[]).await;
        let heard = Heard::of(&session);
        let notes = s.dir.join("notes.txt");
        session.prompt(format!("tools {notes}").into(), plain()).await.unwrap();
        // The read is Orrery's default allow, Bash is asked and nobody answers, Grep is never run.
        assert_eq!(
            heard.last_json(),
            json!({ "read": "ran", "bash": "deny", "grep": "denied", "todo": "ran" })
        );
        let calls = heard.summaries("tool_call");
        let shapes = calls
            .iter()
            .map(|c| (c.title.as_deref().unwrap(), c.tool_kind.as_deref().unwrap()));
        assert_eq!(
            shapes.collect::<Vec<_>>(),
            [
                ("Read", "read"),
                ("Bash", "execute"),
                ("Grep", "search"),
                ("TodoWrite", "think")
            ]
        );
        assert_eq!(calls[0].locations, Some(vec![notes]));
        let updates = heard.summaries("tool_call_update");
        let ends = updates
            .iter()
            .map(|u| (u.tool_call_id.as_deref().unwrap(), u.status.as_deref().unwrap()));
        assert_eq!(
            ends.collect::<Vec<_>>(),
            [
                ("t1", "completed"),
                ("t2", "failed"),
                ("t2g", "failed"),
                ("t3", "completed")
            ]
        );
        assert_eq!(
            to_value(&heard.summaries("plan")[0].plan_entries),
            json!([
                { "content": "look", "status": "completed", "priority": "medium" },
                { "content": "write", "status": "in_progress", "priority": "medium" },
            ])
        );

        // A read of a path Orrery protects is denied too.
        let secret = s.dir.join("secret");
        let guarded = s
            .open_with(&[], |o| {
                o.protected_paths = Some(ProtectedPaths {
                    no_access: vec![secret.clone()],
                    ..ProtectedPaths::default()
                });
            })
            .await;
        let heard = Heard::of(&guarded);
        guarded
            .prompt(format!("tools {secret}/key").into(), plain())
            .await
            .unwrap();
        assert_eq!(heard.last_json()["read"], "denied");

        // An ask Claude's own rules raise is answered no.
        let asker = s.open(&[]).await;
        let heard = Heard::of(&asker);
        asker.prompt("ask".into(), plain()).await.unwrap();
        assert_eq!(heard.last(), "deny");
    });
}

#[test]
fn ends_a_turn_as_cancelled_on_cancel_a_prompt_signal_or_a_timeout_and_the_session_goes_on() {
    stand(async |s| {
        let session = s.open(&[]).await;
        let heard = Heard::of(&session);
        let cancel = async {
            heard.said("working", 1).await;
            session.cancel().await.unwrap();
        };
        let (turn, ()) = tokio::join!(session.prompt("slow".into(), plain()), cancel);
        assert_eq!(turn.unwrap().stop_reason, StopReason::Cancelled);

        let stop = AbortController::new();
        let signalled = PromptOptions {
            signal: Some(stop.signal().clone()),
            ..plain()
        };
        let abort = async {
            heard.said("working", 2).await;
            stop.abort("stop");
        };
        let (turn, ()) = tokio::join!(session.prompt("slow".into(), signalled), abort);
        let turn = turn.unwrap();
        assert_eq!((turn.stop_reason, turn.timed_out), (StopReason::Cancelled, false));

        let timed = PromptOptions {
            timeout_ms: Some(200),
            ..plain()
        };
        let turn = session.prompt("slow".into(), timed).await.unwrap();
        assert_eq!((turn.stop_reason, turn.timed_out), (StopReason::Cancelled, true));
        let turn = session.prompt("hello".into(), plain()).await.unwrap();
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        let stopped = PromptOptions {
            signal: Some(AbortSignal::aborted_with("stop")),
            ..plain()
        };
        fails_as(session.prompt("hello".into(), stopped).await, ErrorCode::Cancelled, "");
    });
}

#[test]
fn fails_a_turn_that_does_not_end_after_the_interrupt_and_stops_claude() {
    stand(async |s| {
        let session = s.open_with(&[], |o| o.cancel_grace_ms = Some(300)).await;
        let heard = Heard::of(&session);
        let cancel = async {
            heard.said("working", 1).await;
            session.cancel().await.unwrap();
        };
        let (turn, ()) = tokio::join!(session.prompt("wedge".into(), plain()), cancel);
        let stuck = failure(turn);
        assert!(
            stuck
                .message()
                .contains("did not end its turn within 300ms of an interrupt"),
            "{stuck:?}"
        );
        session.terminated().unwrap().await.unwrap();
        session.closed().await;
        let over = failure(session.prompt("hello".into(), plain()).await);
        assert!(over.message().contains("session has ended"), "{over:?}");
    });
}

#[test]
fn refuses_a_second_turn_while_one_runs() {
    stand(async |s| {
        let session = s.open(&[]).await;
        let heard = Heard::of(&session);
        let second = async {
            heard.said("working", 1).await;
            fails_as(session.prompt("hello".into(), plain()).await, ErrorCode::RunState, "");
            session.cancel().await.unwrap();
        };
        let (turn, ()) = tokio::join!(session.prompt("slow".into(), plain()), second);
        turn.unwrap();
    });
}

#[test]
fn maps_result_errors_without_any_cli_text_and_max_turns_to_max_turn_requests() {
    stand(async |s| {
        let session = s.open(&[]).await;
        let failed = session.prompt(format!("fail {SENTINEL}").into(), plain()).await;
        let failed = fails_as(failed, ErrorCode::AgentProtocol, "");
        assert!(!shown(&failed).contains(SENTINEL), "{failed:?}");
        let turn = session.prompt("maxturns".into(), plain()).await.unwrap();
        assert_eq!(turn.stop_reason, StopReason::MaxTurnRequests);
    });
}

#[test]
fn fails_the_turn_when_claude_exits_during_it_and_ends_the_session() {
    stand(async |s| {
        let session = s.open(&[]).await;
        fails_as(
            session.prompt("die".into(), plain()).await,
            ErrorCode::AgentTransport,
            "",
        );
        session.closed().await;
        session.terminated().unwrap().await.unwrap();
    });
}

/// A command the stand-in started in its group, killed at the end whatever happened.
struct Started(i32);

impl Started {
    fn said_by(heard: &Heard) -> Self {
        let started = Started(heard.last().parse().unwrap());
        assert!(alive(started.0));
        started
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        kill(self.0);
    }
}

#[test]
fn close_stops_claude_and_leaves_what_it_started_running() {
    stand(async |s| {
        let session = s.open(&[]).await;
        let heard = Heard::of(&session);
        session.prompt("grandchild".into(), plain()).await.unwrap();
        let started = Started::said_by(&heard);
        session.close().await.unwrap();
        // Claude Code's exit was observed; the command it started in its group was not touched.
        session.terminated().unwrap().await.unwrap();
        assert!(alive(started.0));
    });
}

#[test]
fn stops_the_whole_process_group_when_a_turn_does_not_end_after_the_interrupt() {
    stand(async |s| {
        let session = s.open_with(&[], |o| o.cancel_grace_ms = Some(300)).await;
        let heard = Heard::of(&session);
        session.prompt("grandchild".into(), plain()).await.unwrap();
        let started = Started::said_by(&heard);
        let cancel = async {
            heard.said("working", 1).await;
            session.cancel().await.unwrap();
        };
        let (turn, ()) = tokio::join!(session.prompt("wedge".into(), plain()), cancel);
        let stuck = failure(turn);
        assert!(
            stuck
                .message()
                .contains("did not end its turn within 300ms of an interrupt")
        );
        session.closed().await;
        until(|| !alive(started.0)).await;
    });
}

#[test]
fn stops_the_whole_process_group_when_claude_fails_exiting_with_an_error() {
    stand(async |s| {
        let session = s.open(&[]).await;
        let heard = Heard::of(&session);
        session.prompt("grandchild".into(), plain()).await.unwrap();
        let started = Started::said_by(&heard);
        let failed = failure(session.prompt("die".into(), plain()).await);
        assert!(failed.message().contains("session failed"), "{failed:?}");
        session.closed().await;
        until(|| !alive(started.0)).await;
    });
}

#[test]
fn stops_the_whole_process_group_when_the_stream_ends_under_a_running_turn() {
    stand(async |s| {
        let session = s.open(&[]).await;
        let heard = Heard::of(&session);
        session.prompt("grandchild".into(), plain()).await.unwrap();
        let started = Started::said_by(&heard);
        // A clean exit mid-turn: the stream ends without a result and without an error, which is a dead
        // session, not a close.
        fails_as(
            session.prompt("eof".into(), plain()).await,
            ErrorCode::AgentTransport,
            "",
        );
        session.closed().await;
        until(|| !alive(started.0)).await;
    });
}

/// A Claude Code that ignores the end of its input is told to stop, and what it started is left alone.
fn stops_a_stubborn_claude(stubborn: &str) {
    stand(async |s| {
        let log = s.dir.join("log.jsonl");
        let env = [("STAND_IN_STUBBORN", stubborn), ("STAND_IN_LOG", &log)];
        let session = s.open_with(&env, |o| o.exit_grace_ms = 300).await;
        let heard = Heard::of(&session);
        session.prompt("grandchild".into(), plain()).await.unwrap();
        let descendant = Started::said_by(&heard);
        let claude = s.logged("log.jsonl", "pid")[0].clone();
        let began = Instant::now();
        session.close().await.unwrap();
        session.terminated().unwrap().await.unwrap();
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(s.logged("log.jsonl", "sigterm"), slice::from_ref(&claude));
        assert!(!alive(from_value(claude).unwrap()));
        assert!(alive(descendant.0));
    });
}

#[test]
fn sends_sigterm_to_a_claude_that_outlives_the_end_of_its_input_and_sigkill_if_it_stays() {
    // It ignores the SIGTERM, so only the SIGKILL that follows stops it; nothing else is.
    stops_a_stubborn_claude("1");
}

#[test]
fn stops_a_claude_that_exits_on_sigterm_with_that_and_leaves_what_it_started() {
    stops_a_stubborn_claude("term");
}

#[test]
fn fails_the_open_with_nothing_left_running_when_claude_does_not_start_a_session() {
    stand(async |s| {
        let silent = s
            .refused(&[("STAND_IN_STARTUP", "silent")], |o| o.startup_timeout_ms = 300)
            .await;
        assert!(silent.is(ErrorCode::AgentTransport));
        assert!(silent.message().contains("did not answer in time"), "{silent:?}");
        startup_termination(&silent).unwrap().await.unwrap();

        let exits = s.refused(&[("STAND_IN_STARTUP", "exit")], |_| {}).await;
        assert!(
            exits.message().contains("exited before it answered")
                || exits.message().contains("refused to start a session"),
            "{exits:?}"
        );
        startup_termination(&exits).unwrap().await.unwrap();

        let old = s.refused(&[("STAND_IN_STARTUP", "old")], |_| {}).await;
        assert!(old.message().contains("refused to start a session"), "{old:?}");
        assert!(!shown(&old).contains("onFailure"), "{old:?}");
        startup_termination(&old).unwrap().await.unwrap();

        let stop = AbortController::new();
        let opening = s.refused(&[("STAND_IN_STARTUP", "silent")], |o| o.signal = stop.signal().clone());
        let abort = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.abort_default();
        };
        let (stopped, ()) = tokio::join!(opening, abort);
        assert!(stopped.is(ErrorCode::Cancelled), "{stopped:?}");
        let never = s.refused(&[], |o| o.signal = AbortSignal::aborted_with("stop")).await;
        assert!(never.is(ErrorCode::Cancelled), "{never:?}");
    });
}

/// On a busy machine the exit of a Claude Code that the SDK ended can be seen before the SDK's own word on it.
#[test]
fn a_refused_open_says_why_when_claude_is_gone_before_the_sdk_says_so() {
    // The adapter itself, which waits before it sends an answer and whatever follows.
    const LATE_ANSWERS: &str = "data:text/javascript,const write=process.stdout.write.bind(process.stdout);\
         let late=Promise.resolve(),held=false;process.stdout.write=(chunk,...rest)=>{\
         if(String(chunk).includes('\"op\":\"result\"')){held=true;\
         late=late.then(()=>new Promise((go)=>setTimeout(go,500)));}\
         if(!held)return write(chunk,...rest);late=late.then(()=>{write(chunk,...rest);});return true;};";
    stand(async |s| {
        let refused = s.refused(&[("STAND_IN_STARTUP", "old")], |o| {
            o.program
                .args
                .splice(0..0, ["--import".to_owned(), LATE_ANSWERS.to_owned()]);
        });
        let refused = refused.await;
        assert!(refused.message().contains("refused to start a session"), "{refused:?}");
        startup_termination(&refused).unwrap().await.unwrap();
    });
}

#[test]
fn turns_orrery_prompt_blocks_into_claude_content_and_refuses_what_it_cannot_carry() {
    let content = |blocks: Value| claude_content(PromptInput::Blocks(from_value(blocks).unwrap()));
    assert_eq!(
        json!(claude_content("hi".into()).unwrap()),
        json!([{ "type": "text", "text": "hi" }])
    );
    assert_eq!(
        json!(
            content(json!([
                { "type": "text", "text": "a" },
                { "type": "image", "mimeType": "image/png", "data": "AAAA" },
                { "type": "resource_link", "name": "spec", "uri": "file:///w/spec.md" },
            ]))
            .unwrap()
        ),
        json!([
            { "type": "text", "text": "a" },
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } },
            { "type": "text", "text": "[spec](file:///w/spec.md)" },
        ])
    );
    let tiff = failure(content(
        json!([{ "type": "image", "mimeType": "image/tiff", "data": "" }]),
    ));
    assert!(tiff.message().contains("image/tiff"), "{tiff:?}");
    let resource = json!([{ "type": "resource", "resource": { "uri": "file:///x", "text": "x" } }]);
    let resource = failure(content(resource));
    assert!(resource.message().contains("resource block"), "{resource:?}");
}

#[test]
fn reports_a_tool_result_only_for_a_tool_call_it_saw() {
    let stray = json!({
        "type": "user",
        "parent_tool_use_id": null,
        "session_id": "s",
        "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "nope", "content": "x" }] },
    });
    assert_eq!(session_updates(&stray, &mut HashMap::new()), []);
}

#[test]
fn hands_over_a_picture_a_tool_returned_beside_an_update_that_only_notes_it() {
    // #2536
    stand(async |s| {
        let data = to_base64(b"a picture, told apart by nothing here");
        let session = s.open(&[]).await;
        let heard = Heard::of(&session);
        let prompt = format!("picture {data}");
        session.prompt(prompt.as_str().into(), plain()).await.unwrap();
        let events = heard.events();
        let done = events.iter().find(|event| event.summary.kind == "tool_call_update");
        let done = done.unwrap();
        assert_eq!(*done.media, [media(&data)]);
        let result = &done.summary.result.as_ref().unwrap().text;
        assert!(result.contains("the picture") && result.contains("[image]"), "{result}");
        for event in &events {
            assert!(!to_value(&event.summary).to_string().contains(&data));
        }
    });
}

fn media(data: &str) -> AgentMediaItem {
    AgentMediaItem {
        data: data.to_owned(),
        media_type: "image/png".to_owned(),
        name: None,
    }
}

/// The update for one tool result with this content (packages/agents/test/update-media-2536.test.ts).
fn of_result(content: Value) -> SessionUpdateEvent {
    let result = json!({ "type": "tool_result", "tool_use_id": "t1", "content": content });
    let message = json!({
        "type": "user",
        "parent_tool_use_id": null,
        "session_id": "s",
        "message": { "role": "user", "content": [result] },
    });
    let mut tools = HashMap::from([("t1".to_owned(), "Read".to_owned())]);
    let mut updates = session_updates(&message, &mut tools);
    assert_eq!(updates.len(), 1);
    SessionUpdateEvent::new("s", updates.remove(0), 1)
}

fn text_blocks(texts: &[&str]) -> Value {
    let block = |text: &&str| json!({ "type": "content", "content": { "type": "text", "text": text } });
    texts.iter().map(block).collect()
}

#[test]
fn keeps_a_tool_results_pictures_between_its_text_in_order() {
    let source = |data: &str| json!({ "type": "base64", "media_type": "image/png", "data": data });
    let event = of_result(json!([
        { "type": "text", "text": "one" },
        { "type": "text", "text": "two" },
        { "type": "image", "source": source("cGljdHVyZQ==") },
        { "type": "image", "source": source("b3RoZXI=") },
        { "type": "text", "text": "three" },
    ]));
    assert_eq!(*event.media, [media("cGljdHVyZQ=="), media("b3RoZXI=")]);
    let shown = text_blocks(&["one\ntwo", "[image]", "[image]", "three"]);
    let kinds = to_value(&event.raw)["content"].clone();
    let kinds = kinds.as_array().unwrap().iter();
    let kinds: Vec<_> = kinds.map(|block| block["content"]["type"].clone()).collect();
    assert_eq!(kinds, ["text", "image", "image", "text"]);
    assert_eq!(to_value(&event.raw)["content"][0], shown[0]);
    let result = event.summary.result.unwrap().text;
    assert!(result.contains(r"one\ntwo"), "{result}");
}

#[test]
fn leaves_a_note_for_a_picture_given_by_address_or_file_id_and_fetches_nothing() {
    let event = of_result(json!([
        { "type": "image", "source": { "type": "url", "url": "https://example.test/a.png" } },
        { "type": "image", "source": { "type": "file", "file_id": "file_1" } },
        { "type": "image" },
    ]));
    assert_eq!(
        to_value(&event.raw)["content"],
        text_blocks(&["[image]\n[image]\n[image]"])
    );
    assert!(event.media.is_empty());
}

#[test]
fn logs_a_result_that_is_only_text_exactly_as_before() {
    assert_eq!(
        to_value(&of_result(json!("plain")).raw)["content"],
        text_blocks(&["plain"])
    );
    let two = json!([{ "type": "text", "text": "a" }, null, { "type": "text", "text": "b" }]);
    assert_eq!(to_value(&of_result(two).raw)["content"], text_blocks(&["a\nb"]));
    for none in [
        json!(""),
        json!([]),
        json!([{ "type": "text", "text": "" }]),
        Value::Null,
    ] {
        assert_eq!(to_value(&of_result(none).raw).get("content"), None);
    }
}

#[test]
fn leaves_out_models_it_cannot_offer_and_caps_what_it_shows() {
    let rows = json!([
        { "value": "a", "displayName": "A", "supportsEffort": true, "supportedEffortLevels": ["high", "turbo"] },
        { "value": "", "displayName": "empty" },
        { "value": "x".repeat(200) },
        { "value": "../../etc", "displayName": "path" },
        null,
        "sonnet",
        { "value": "b", "displayName": "\u{202e}evil", "description": 7 },
    ]);
    let choices = claude_model_choices(Some(&rows));
    let shapes = choices.iter().map(|c| {
        (
            c.value.as_str(),
            c.name.as_str(),
            c.description.as_deref(),
            c.efforts.len(),
        )
    });
    assert_eq!(
        shapes.collect::<Vec<_>>(),
        [("a", "A", None, 1), ("b", "evil", None, 0)]
    );
    assert!(claude_model_choices(None).is_empty());
    assert_eq!(claude_sdk_config_options(&[], None, "default"), []);
}
