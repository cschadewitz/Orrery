//! From packages/agents/test/acp-session.test.ts.
//!
//! Cancellation is only a notification in ACP. A wedged agent (deadlocked, or behind a stalled
//! transport) never answers it, so the session must stop waiting on its own: after `cancel_grace_ms`
//! the prompt fails and the process is killed, escalating to SIGKILL when SIGTERM is ignored.
//!
//! Session config options (#185): what `session/new` advertises is kept and normalised, a
//! `session/set_config_option` replaces it with the full list the agent returns, and an unsolicited
//! `config_option_update` lands in the same cache.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_acp::open_acp_session;
use orrery_base::{AbortController, ErrorCode, OrreryError, Result, spawn};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, PromptOptions};
use orrery_testkit::scripted_agent::ScriptedAgent;
use orrery_testkit::{TempWorkspace, local};
use serde_json::{Value, json};

use crate::common::{Here, json_of, node_agent, open, options, settled, sleep, typed};

async fn wedged(
    env: &[(&str, &str)],
    cancel_grace_ms: i64,
    exit_grace_ms: Option<i64>,
) -> (Rc<dyn AgentSession>, Rc<Here>) {
    let host = Here::new();
    let agent = node_agent("wedged", "wedged", env, json!({ "cancelGraceMs": cancel_grace_ms }));
    let mut options = options(&host, agent);
    options.exit_grace_ms = exit_grace_ms;
    (open(options).await, host)
}

fn within(timeout_ms: i64) -> PromptOptions {
    PromptOptions {
        timeout_ms: Some(timeout_ms),
        ..PromptOptions::default()
    }
}

#[test]
fn kills_an_agent_that_ignores_session_cancel_after_the_turn_timeout() {
    local(async {
        let (session, host) = wedged(&[], 200, None).await;
        let started = Instant::now();
        let error = session.prompt("go".into(), within(50)).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
        assert!(error.message().contains("turn timed out after 50ms"), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(2));
        session.closed().await;
        assert!(settled(1_000, host.process().exited()).await.is_some());
        // The session is unusable afterwards, and says so instead of hanging.
        assert!(session.prompt("again".into(), PromptOptions::default()).await.is_err());
        session.close().await.unwrap();
    });
}

#[test]
fn kills_an_agent_that_ignores_session_cancel_after_an_abort() {
    local(async {
        let (session, host) = wedged(&[], 200, None).await;
        let abort = AbortController::new();
        let prompted = session.clone();
        let options = PromptOptions {
            signal: Some(abort.signal()),
            ..PromptOptions::default()
        };
        let turn = spawn(async move { prompted.prompt("go".into(), options).await });
        sleep(30).await;
        abort.abort("operator cancelled");
        let error = turn.await.unwrap().unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
        assert!(error.message().contains("aborted: operator cancelled"), "{error:?}");
        assert!(settled(1_000, host.process().exited()).await.is_some());
        // The failed turn is over: close() must not wait on anything.
        assert!(settled(500, session.close()).await.is_some());
    });
}

#[cfg(unix)]
#[test]
fn escalates_to_sigkill_when_the_wedged_agent_ignores_sigterm_too() {
    local(async {
        // The handshake only completes after the agent has run its top level, so its SIGTERM handler is in
        // place by the time the turn times out; the short grace then ends the SIGTERM wait.
        let (session, host) = wedged(&[("IGNORE_TERM", "1")], 200, Some(200)).await;
        let error = session.prompt("go".into(), within(50)).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
        let exit = settled(5_000, host.process().exited())
            .await
            .expect("it exits")
            .unwrap();
        assert_eq!(exit.signal.map(|signal| signal.as_str()), Some("SIGKILL"));
        session.close().await.unwrap();
    });
}

#[test]
fn leaves_a_cooperative_agent_alone_once_it_ends_the_cancelled_turn() {
    local(async {
        let (session, host) = wedged(&[("COOPERATIVE", "1")], 200, None).await;
        let turn = session.prompt("go".into(), within(20)).await.unwrap();
        assert_eq!(turn.stop_reason, StopReason::Cancelled);
        // The grace timer was cleared: the process is still there well after `cancel_grace_ms`.
        assert!(settled(400, host.process().exited()).await.is_none());
        assert!(settled(100, session.closed()).await.is_none());
        session.close().await.unwrap();
    });
}

#[test]
fn cancel_itself_is_enforced_not_just_the_timeout_and_the_signal() {
    local(async {
        let (session, host) = wedged(&[], 200, None).await;
        let prompted = session.clone();
        let turn = spawn(async move { prompted.prompt("go".into(), PromptOptions::default()).await });
        sleep(30).await;
        session.cancel().await.unwrap();
        let error = turn.await.unwrap().unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
        assert!(error.message().contains("cancel requested"), "{error:?}");
        assert!(settled(1_000, host.process().exited()).await.is_some());
        session.close().await.unwrap();
    });
}

fn model_option(current: &str) -> Value {
    json!({
        "type": "select",
        "id": "model",
        "name": "Model",
        "category": "model",
        "currentValue": current,
        "options": [
            { "value": "sonnet", "name": "Sonnet" },
            { "value": "opus", "name": "Opus", "description": "Most capable" },
        ],
    })
}

fn thinking_option(current: bool) -> Value {
    json!({
        "type": "boolean",
        "id": "thinking",
        "name": "Extended thinking",
        "category": "thought_level",
        "currentValue": current,
    })
}

/// An agent that advertises what `CONFIG` and `MODES` say in `session/new`, and on every prompt sends
/// an unsolicited `config_option_update` carrying `UPDATE` before ending the turn.
async fn config_agent(dir: &TempWorkspace, env: &[(&str, &str)]) -> (Rc<dyn AgentSession>, PathBuf) {
    let log = dir.join("init.json");
    let mut all = vec![("INIT_LOG", log.to_str().unwrap()), ("UPDATE", "[]")];
    all.retain(|(name, _)| !env.iter().any(|(given, _)| given == name));
    all.extend_from_slice(env);
    let agent = node_agent("cfg", "config-options", &all, json!({}));
    (open(options(&Here::new(), agent)).await, log.clone())
}

fn lines(log: &str) -> Vec<Value> {
    log.lines().map(|line| orrery_js::json::parse(line).unwrap()).collect()
}

#[test]
fn keeps_a_model_select_sets_it_and_takes_the_full_list_the_agent_returns() {
    local(async {
        let dir = TempWorkspace::new();
        let log = dir.join("prompts.jsonl");
        let config = json!([model_option("sonnet"), thinking_option(false)]);
        let agent = ScriptedAgent {
            prompt_log: Some(log),
            config_options: Some(typed(config.clone())),
            ..ScriptedAgent::default()
        };
        let mut options = options(&Here::new(), agent.spec());
        options.cwd = dir.path().to_str().unwrap().to_owned();
        let session = open(options).await;
        assert_eq!(json_of(&session.config_options()), config);

        let after = session.set_config_option("model", "opus".into()).await.unwrap();
        // The full list comes back, not just the option that changed.
        assert_eq!(json_of(&after), json!([model_option("opus"), thinking_option(false)]));
        assert_eq!(session.config_options(), after);

        session.set_config_option("thinking", true.into()).await.unwrap();
        let now = json!([model_option("opus"), thinking_option(true)]);
        assert_eq!(json_of(&session.config_options()), now);

        let id = session.acp_session_id();
        assert_eq!(
            lines(&dir.read("prompts.jsonl")),
            [
                json!({ "sessionId": id, "configId": "model", "value": "opus" }),
                json!({ "sessionId": id, "configId": "thinking", "value": true }),
            ]
        );

        // A value the select does not offer is the agent's to refuse, and the cache is left alone.
        let error = session.set_config_option("model", "gpt-9".into()).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentProtocol), "{error:?}");
        assert_eq!(json_of(&session.config_options()), now);
        session.close().await.unwrap();
    });
}

#[test]
fn lands_an_unsolicited_config_option_update_in_the_cache_and_emits_it_as_an_update() {
    local(async {
        let grouped = json!([{
            "type": "select",
            "id": "model",
            "name": "Model",
            "category": "model",
            "currentValue": "opus",
            "options": [{
                "group": "anthropic",
                "name": "Anthropic",
                "options": [{ "value": "opus", "name": "Opus" }],
            }],
        }]);
        let config = json!([model_option("sonnet")]);
        let dir = TempWorkspace::new();
        let env = [("CONFIG", &*config.to_string()), ("UPDATE", &*grouped.to_string())];
        let (session, log) = config_agent(&dir, &env).await;
        assert_eq!(json_of(&session.config_options()), config);
        // Orrery says it can set boolean options too.
        let init: Value = orrery_js::json::parse(&std::fs::read_to_string(log).unwrap()).unwrap();
        assert_eq!(
            init["clientCapabilities"]["session"],
            json!({ "configOptions": { "boolean": {} } })
        );

        let seen = Rc::new(RefCell::new(Vec::new()));
        let heard = seen.clone();
        let _hears = session.on_update(Box::new(move |event| heard.borrow_mut().push(event.summary.clone())));
        session.prompt("go".into(), PromptOptions::default()).await.unwrap();
        assert_eq!(json_of(&session.config_options()), grouped);
        let seen = seen.borrow().clone();
        let update = seen
            .iter()
            .find(|summary| summary.kind == "config_option_update")
            .unwrap();
        assert_eq!(update.text.as_deref(), Some("config options: model=opus"));
        session.close().await.unwrap();
    });
}

#[test]
fn normalises_legacy_modes_into_one_select_and_prefers_config_options_when_both_are_sent() {
    local(async {
        let modes = json!({
            "currentModeId": "ask",
            "availableModes": [
                { "id": "ask", "name": "Ask" },
                { "id": "code", "name": "Code", "description": "Edits files" },
            ],
        })
        .to_string();
        let config = json!([model_option("sonnet")]);
        let given = config.to_string();
        let (legacy, both) = (TempWorkspace::new(), TempWorkspace::new());
        let env = [("MODES", &*modes), ("CONFIG", &*given)];
        let (legacy, both) = tokio::join!(config_agent(&legacy, &env[..1]), config_agent(&both, &env));
        assert_eq!(
            json_of(&legacy.0.config_options()),
            json!([{
                "type": "select",
                "id": "mode",
                "name": "Mode",
                "category": "mode",
                "currentValue": "ask",
                "options": [
                    { "value": "ask", "name": "Ask" },
                    { "value": "code", "name": "Code", "description": "Edits files" },
                ],
            }])
        );
        assert_eq!(json_of(&both.0.config_options()), config);
        legacy.0.close().await.unwrap();
        both.0.close().await.unwrap();
    });
}

#[test]
fn opens_an_agent_that_advertises_nothing_unchanged() {
    local(async {
        let dir = TempWorkspace::new();
        let (session, _) = config_agent(&dir, &[]).await;
        assert_eq!(session.config_options(), []);
        let turn = session.prompt("go".into(), PromptOptions::default()).await.unwrap();
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        // An empty update keeps the cache empty rather than failing.
        assert_eq!(session.config_options(), []);
        session.close().await.unwrap();
    });
}

/// Catalog capability delivery (#337): an agent that writes each method it is sent to a log before
/// answering it.
struct Logged {
    dir: TempWorkspace,
    host: Rc<Here>,
    /// The methods the agent had been sent at each check of the authority to deliver.
    seen: Rc<RefCell<Vec<Vec<String>>>>,
}

impl Logged {
    fn new() -> Self {
        Logged {
            dir: TempWorkspace::new(),
            host: Here::new(),
            seen: Rc::default(),
        }
    }

    fn methods(&self) -> Vec<String> {
        methods(&self.dir.join("methods"))
    }

    /// Opens a session whose check number `denied` (from 1) refuses.
    async fn open(&self, denied: Option<(usize, OrreryError)>, resume: Option<&str>) -> Result<Rc<dyn AgentSession>> {
        let log = self.dir.join("methods");
        let env = [("METHOD_LOG", log.to_str().unwrap())];
        let agent = node_agent("logged", "logging", &env, json!({}));
        let mut options = options(&self.host, agent);
        options.resume_session_id = resume.map(str::to_owned);
        let (seen, calls) = (self.seen.clone(), Cell::new(0));
        options.authorize_capability_delivery = Some(Rc::new(move || {
            calls.set(calls.get() + 1);
            seen.borrow_mut().push(methods(&log));
            let refusal = denied.clone().filter(|(nth, _)| *nth == calls.get());
            Box::pin(async move { refusal.map_or(Ok(()), |(_, error)| Err(error)) })
        }));
        open_acp_session(options).await
    }

    /// The open fails with the denial itself, and the agent is gone.
    async fn denied(&self, nth: usize, resume: Option<&str>) {
        let denial =
            OrreryError::new(ErrorCode::ConfigInvalid, "not granted").with_details(json!({ "reason": "unauthorized" }));
        let error = self.open(Some((nth, denial)), resume).await.err().expect("a refusal");
        assert!(error.is(ErrorCode::ConfigInvalid), "{error:?}");
        assert_eq!(error.message(), "not granted");
        assert_eq!(json_of(&error.details()), json!({ "reason": "unauthorized" }));
        self.host.process().exited().await.unwrap();
    }
}

fn methods(log: &std::path::Path) -> Vec<String> {
    let log = std::fs::read_to_string(log).unwrap_or_default();
    log.lines().map(str::to_owned).collect()
}

#[test]
fn asks_after_initialize_and_immediately_before_session_new() {
    local(async {
        let agent = Logged::new();
        let session = agent.open(None, None).await.unwrap();
        assert_eq!(*agent.seen.borrow(), [["initialize"]]);
        assert_eq!(agent.methods(), ["initialize", "session/new"]);
        session.close().await.unwrap();
    });
}

#[test]
fn delivers_nothing_and_stops_the_agent_when_authority_is_gone_by_then() {
    local(async {
        let agent = Logged::new();
        agent.denied(1, None).await;
        assert_eq!(agent.methods(), ["initialize"]);
    });
}

#[test]
fn asks_again_before_the_session_new_that_follows_a_failed_session_load() {
    local(async {
        let agent = Logged::new();
        let session = agent.open(None, Some("earlier")).await.unwrap();
        assert_eq!(
            *agent.seen.borrow(),
            [vec!["initialize"], vec!["initialize", "session/load"]]
        );
        assert_eq!(agent.methods(), ["initialize", "session/load", "session/new"]);
        session.close().await.unwrap();
    });
}

#[test]
fn delivers_nothing_more_when_authority_expires_during_session_load() {
    local(async {
        let agent = Logged::new();
        agent.denied(2, Some("earlier")).await;
        assert_eq!(agent.methods(), ["initialize", "session/load"]);
    });
}

#[test]
fn does_not_take_a_denial_before_session_load_for_a_failed_load_to_fall_back_from() {
    local(async {
        let agent = Logged::new();
        agent.denied(1, Some("earlier")).await;
        assert_eq!(agent.methods(), ["initialize"]);
    });
}
