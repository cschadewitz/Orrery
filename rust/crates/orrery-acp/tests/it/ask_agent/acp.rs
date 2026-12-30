//! Asking over ACP, against `ask-acp-stand-in.mjs`: the question's last line picks what it plays.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use orrery_acp::ask_agent::{
    AgentAnswer, AgentAskAccount, AgentAskFailure, AgentAskRoute, AgentAskerIdentity, AskOptions, open_agent_asker,
};
use orrery_base::in_flight::settled_within;
use orrery_base::{AbortController, AbortReason, AbortSignal, OrreryError, Promise};
use orrery_contracts::agents::model::AgentSpec;
use orrery_testkit::{TempWorkspace, until};
use serde_json::{Value, json};

use super::{Bench, SYSTEM, YES, ask, bench, bench_in, code, failure, fixture, options, run_again_with, schema_text};
use crate::common::agent;

fn acp_agent(b: &Bench) -> AgentSpec {
    acp_agent_with(b, &[], json!({}))
}

/// The stand-in with `env` beside its log, and what `more` changes of its configuration.
pub(super) fn acp_agent_with(b: &Bench, env: &[(&str, &str)], more: Value) -> AgentSpec {
    let mut spec = json!({
        "id": "other",
        "command": "node",
        "args": [fixture("ask-acp-stand-in.mjs")],
        "env": { "ASK_LOG": b.log() },
    });
    for (name, value) in env {
        spec["env"][name] = (*value).into();
    }
    let more = more.as_object().expect("the fields to change").clone();
    spec.as_object_mut().expect("an agent").extend(more);
    agent(spec)
}

pub(super) fn running(pid: &Value) -> bool {
    orrery_sys::process::alive(pid.as_i64().expect("a pid"))
}

fn exists(path: &Value) -> bool {
    Path::new(path.as_str().expect("a path")).exists()
}

/// What each started agent logged of itself.
pub(super) fn starts(b: &Bench) -> Vec<Value> {
    let mut lines = b.lines();
    lines.retain(|line| !line["env"].is_null());
    lines
}

#[test]
fn answers_each_question_in_a_new_session_that_was_already_running() {
    bench(async |b| {
        let asker = b.open(acp_agent(b)).await;
        assert_eq!(asker.route(), AgentAskRoute::Acp);
        assert!(!asker.own_tools_none());
        let identity = AgentAskerIdentity {
            version: Some("stand-in 1.2.3".to_owned()),
            model: Some("large".to_owned()),
            effort: None,
            account: AgentAskAccount::Unknown,
        };
        assert_eq!(asker.identity(), identity);
        let answer = AgentAnswer {
            text: YES.to_owned(),
            own_tools_none: false,
            warm: true,
            model: Some("large".to_owned()),
            usage: None,
            cost: None,
        };
        assert_eq!(ask(&asker, "first").await.unwrap(), answer);
        asker.ready().await.unwrap();
        let second = ask(&asker, "second").await.unwrap();
        assert_eq!((second.text.as_str(), second.warm), (YES, true));

        let prompts = b.sent("session/prompt");
        let sent: Vec<&str> = prompts
            .iter()
            .map(|params| params["prompt"][0]["text"].as_str().expect("a text"))
            .collect();
        assert_eq!(sent.len(), 2);
        assert!(sent[0].contains(SYSTEM), "{}", sent[0]);
        assert!(sent[0].contains(&schema_text()), "{}", sent[0]);
        assert!(sent[1].ends_with("second"), "{}", sent[1]);
        assert!(!sent[1].contains("first"), "{}", sent[1]);
        // One process a question, each in the asker's own empty directory.
        let pids: HashSet<i64> = b.lines().iter().filter_map(|line| line["pid"].as_i64()).collect();
        assert!(pids.len() >= 2, "{pids:?}");
    });
}

#[test]
fn says_when_a_question_met_no_running_session() {
    bench(async |b| {
        let asker = b.open(acp_agent(b)).await;
        ask(&asker, "first").await.unwrap();
        assert!(!ask(&asker, "at once").await.unwrap().warm);
    });
}

#[test]
fn sends_nothing_when_the_callers_last_check_fails() {
    bench(async |b| {
        let asker = b.open(acp_agent(b)).await;
        let held_back = AskOptions {
            before_send: Some(Box::new(|_| Err(OrreryError::plain("no longer allowed")))),
            ..AskOptions::default()
        };
        let refused = asker.ask("held back", held_back).await;
        assert_eq!(code(refused), AgentAskFailure::AgentFailed);
        assert!(b.sent("session/prompt").is_empty());
        assert_eq!(ask(&asker, "again").await.unwrap().text, YES);
    });
}

#[test]
fn drops_the_answer_of_a_turn_that_used_a_tool() {
    for script in ["tool", "permission", "read"] {
        bench(async |b| {
            let asker = b.open(acp_agent(b)).await;
            let failed = code(ask(&asker, script).await);
            assert_eq!(failed, AgentAskFailure::UsedATool, "{script}");
            // The next question is not spoiled by it.
            assert_eq!(ask(&asker, "again").await.unwrap().text, YES, "{script}");
        });
    }
}

#[test]
fn asks_claude_only_in_the_mode_where_its_tool_calls_come_to_orrery() {
    bench(async |b| {
        let claude = acp_agent_with(b, &[("ASK_CLAUDE_MODES", "auto,default")], json!({}));
        let asker = b.open(claude).await;
        ask(&asker, "first").await.unwrap();
        let mut sent = b.lines();
        sent.retain(|line| line["method"] == "session/set_config_option" || line["method"] == "session/prompt");
        assert_eq!(sent[0]["params"]["configId"], "mode");
        assert_eq!(sent[0]["params"]["value"], "default");
        assert!(sent.iter().any(|line| line["method"] == "session/prompt"));
    });
}

#[test]
fn does_not_ask_a_claude_that_cannot_leave_a_mode_where_it_settles_its_own_calls() {
    bench(async |b| {
        let claude = acp_agent_with(b, &[("ASK_CLAUDE_MODES", "auto")], json!({}));
        assert_eq!(b.refused(claude, |_| {}).await, AgentAskFailure::Unsupported);
        assert!(b.sent("session/prompt").is_empty());
    });
}

#[test]
fn a_turn_that_ends_without_a_whole_answer_has_none() {
    for (script, why) in [
        ("silent", AgentAskFailure::NoAnswer),
        ("cut", AgentAskFailure::Truncated),
        ("refuse", AgentAskFailure::Refused),
    ] {
        bench(async |b| {
            let asker = b.open(acp_agent(b)).await;
            assert_eq!(code(ask(&asker, script).await), why, "{script}");
        });
    }
}

#[test]
fn takes_one_question_at_a_time_and_a_cancelled_one_frees_it() {
    bench(async |b| {
        let asker = b.open(acp_agent(b)).await;
        let stop = AbortController::new();
        let cancellable = AskOptions {
            signal: Some(stop.signal()),
            ..AskOptions::default()
        };
        let first = asker.ask("hang", cancellable);
        assert_eq!(code(ask(&asker, "me too").await), AgentAskFailure::Busy);
        stop.abort_default();
        assert_eq!(code(first.await), AgentAskFailure::Cancelled);
        assert_eq!(ask(&asker, "now").await.unwrap().text, YES);
    });
}

#[test]
fn runs_on_the_model_it_was_given_and_refuses_one_the_agent_does_not_offer() {
    bench(async |b| {
        let asker = b.open_with(acp_agent(b), |o| o.model = Some("small".to_owned())).await;
        assert_eq!(asker.identity().model.as_deref(), Some("small"));
        let answer = ask(&asker, "q").await.unwrap();
        assert_eq!(answer.model.as_deref(), Some("small"));

        let huge = b.try_open(acp_agent(b), |o| o.model = Some("huge".to_owned())).await;
        let hard = b.try_open(acp_agent(b), |o| o.effort = Some("high".to_owned())).await;
        // The judge lab tells these two apart by their reason.
        for (refused, reason) in [(huge, "model-not-offered"), (hard, "effort-not-offered")] {
            let refused = failure(refused);
            assert_eq!(refused.code, AgentAskFailure::Unsupported);
            let cause = refused.cause.expect("what the route failed with");
            assert_eq!(cause.detail("reason"), Some(&json!(reason)));
        }
    });
}

#[test]
fn does_not_hand_the_agent_orrerys_api_keys_but_does_hand_it_the_agents_own() {
    const DAEMONS: [&str; 3] = ["OPENAI_API_KEY", "ANTHROPIC_AUTH_TOKEN", "GEMINI_API_KEY"];
    let given = |name: &str| std::env::var(name).is_ok_and(|value| value == "daemon");
    if !DAEMONS.into_iter().all(given) {
        return run_again_with(
            "ask_agent::acp::does_not_hand_the_agent_orrerys_api_keys_but_does_hand_it_the_agents_own",
            DAEMONS.map(|name| (name, OsStr::new("daemon"))),
        );
    }
    bench(async |b| {
        b.open(acp_agent_with(b, &[("GEMINI_API_KEY", "own")], json!({}))).await;
        let started = starts(b).swap_remove(0);
        let has = |name: &str| started["env"].as_array().expect("names").contains(&json!(name));
        assert!(has("GEMINI_API_KEY"));
        assert!(!has("OPENAI_API_KEY"));
        assert!(!has("ANTHROPIC_AUTH_TOKEN"));
    });
}

#[test]
fn says_why_an_agent_cannot_start() {
    bench(async |b| {
        let signed_out = acp_agent_with(b, &[("ASK_AUTH", "required")], json!({}));
        assert_eq!(b.refused(signed_out, |_| {}).await, AgentAskFailure::NotSignedIn);
        let missing = acp_agent_with(b, &[], json!({ "command": b.dir.join("missing") }));
        assert_eq!(b.refused(missing, |_| {}).await, AgentAskFailure::StartFailed);
        let elsewhere = acp_agent_with(b, &[], json!({ "hostId": "elsewhere" }));
        assert_eq!(b.refused(elsewhere, |_| {}).await, AgentAskFailure::Unsupported);
        let secret = acp_agent_with(b, &[], json!({ "env": { "KEY": { "secret": "k" } } }));
        assert_eq!(b.refused(secret, |_| {}).await, AgentAskFailure::Unsupported);
        let aborted = AbortSignal::aborted_with(AbortReason::Default);
        let cancelled = b.refused(acp_agent(b), |o| o.signal = aborted).await;
        assert_eq!(cancelled, AgentAskFailure::Cancelled);
        let unknown = b.refused(acp_agent(b), |o| o.on_a_plan = true).await;
        assert_eq!(unknown, AgentAskFailure::NotOnAPlan);
    });
}

#[test]
fn gives_each_question_its_own_directory_so_nothing_written_in_one_reaches_the_next() {
    bench(async |b| {
        let asker = b.open(acp_agent(b)).await;
        assert_eq!(code(ask(&asker, "mark").await), AgentAskFailure::UsedATool);
        ask(&asker, "again").await.unwrap();
        // The next one was started while the marker's session was still there, the third after it.
        until(|| starts(b).len() == 3).await;
        let started = starts(b);
        let directories: HashSet<&str> = started.iter().filter_map(|line| line["cwd"].as_str()).collect();
        assert_eq!(directories.len(), 3);
        assert!(started.iter().all(|line| line["files"] == json!([])), "{started:?}");
        // Each directory goes with its session, not only when the asker closes.
        until(|| !exists(&started[0]["cwd"])).await;
    });
}

#[test]
fn stops_a_start_cancelled_while_it_is_being_set_up_before_the_agent_runs() {
    const SCRATCH: &str = "ORRERY_TEST_SCRATCH";
    let Some(scratch) = std::env::var_os(SCRATCH).map(PathBuf::from) else {
        let outside = TempWorkspace::new();
        let scratch = outside.join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        return run_again_with(
            "ask_agent::acp::stops_a_start_cancelled_while_it_is_being_set_up_before_the_agent_runs",
            [SCRATCH, "TMPDIR", "TMP", "TEMP"].map(|name| (name, scratch.as_os_str())),
        );
    };
    // The test's own files go beside the directory it watches, which is this process's temporary one.
    let own = TempWorkspace::within(scratch.parent().expect("its parent"));
    let left = || std::fs::read_dir(&scratch).expect("a directory").count();
    bench_in(own, Duration::from_secs(30), async |b| {
        let stop = AbortController::new();
        let opening = Promise::start(open_agent_asker(options(acp_agent(b), |o| o.signal = stop.signal())));
        // Not aborted when it was called; its directory is still being made.
        stop.abort_default();
        assert_eq!(code(opening.await), AgentAskFailure::Cancelled);
        until(|| left() == 0).await;
        assert!(b.lines().is_empty());
    });
}

#[test]
fn stops_a_start_cancelled_while_the_agent_is_starting() {
    bench(async |b| {
        let stop = AbortController::new();
        let silent = acp_agent_with(b, &[("ASK_AUTH", "silent")], json!({}));
        let opening = Promise::start(open_agent_asker(options(silent, |o| o.signal = stop.signal())));
        until(|| !b.sent("session/new").is_empty()).await;
        stop.abort_default();
        assert_eq!(code(opening.await), AgentAskFailure::Cancelled);
        // Nobody waits for the rest but a daemon that is about to exit.
        assert!(settled_within(Duration::from_secs(2)).await);
        let started = starts(b).swap_remove(0);
        assert!(!running(&started["pid"]), "{started}");
        assert!(!exists(&started["cwd"]), "{started}");
    });
}

#[test]
fn leaves_no_process_and_no_directory_behind() {
    bench(async |b| {
        let asker = b.open(acp_agent(b)).await;
        let asked = asker.ask("hang", AskOptions::default());
        until(|| !b.sent("session/prompt").is_empty()).await;
        asker.close().await;
        assert_eq!(code(asked.await), AgentAskFailure::Cancelled);
        assert_eq!(code(ask(&asker, "late").await), AgentAskFailure::Cancelled);
        assert_eq!(code(asker.ready().await), AgentAskFailure::Cancelled);
        for started in starts(b) {
            assert!(!running(&started["pid"]), "{started}");
            assert!(!exists(&started["cwd"]), "{started}");
        }
    });
}
