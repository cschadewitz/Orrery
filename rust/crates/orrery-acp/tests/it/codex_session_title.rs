//! Naming a session of Codex's ACP adapter (#2507), and what closing one clears up (#1068).
//!
//! From packages/agents/test/acp-session.test.ts.

use std::path::PathBuf;
use std::rc::Rc;

use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, LogLevel, OrreryError, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::shell_quote;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PromptOptions};
use orrery_testkit::{Lines, TempWorkspace, local};
use serde_json::{Value, json};

use crate::common::{Here, node_agent, options};

const CODEX: &str = "@agentclientprotocol/codex-acp";

/// What became of opening a session of an agent that claims to be `name`.
struct Named {
    opened: Result<Rc<dyn AgentSession>>,
    lines: Rc<Lines>,
    host: Rc<Here>,
    log: PathBuf,
    _dir: TempWorkspace,
}

/// Opens one, with what `env` tells the agent, `spec` its configuration and `more` the open.
async fn open_as(name: &str, env: &[(&str, &str)], spec: Value, more: impl FnOnce(&mut OpenSessionOptions)) -> Named {
    let dir = TempWorkspace::new();
    let log = dir.join("log");
    let mut all = vec![("LOG", log.to_str().unwrap()), ("NAME", name)];
    all.extend_from_slice(env);
    let host = Here::new();
    let mut options = options(&host, node_agent("cx", "codex-title", &all, spec));
    let lines = Lines::new();
    options.logger = Some(lines.clone());
    more(&mut options);
    let opened = open_acp_session(options).await;
    Named {
        opened,
        lines,
        host,
        log: log.clone(),
        _dir: dir,
    }
}

impl Named {
    fn session(&self) -> &Rc<dyn AgentSession> {
        self.opened.as_ref().expect("a session")
    }

    fn refusal(&self) -> &OrreryError {
        let refused = self.opened.as_ref().err().expect("a refusal");
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        refused
    }

    /// Every request the agent got: its method, its session and its title.
    fn sent(&self) -> Vec<Value> {
        let log = std::fs::read_to_string(&self.log).unwrap();
        log.lines().map(|line| orrery_js::json::parse(line).unwrap()).collect()
    }

    fn methods(&self) -> Vec<String> {
        let method = |sent: &Value| sent[0].as_str().unwrap().to_owned();
        self.sent().iter().map(method).collect()
    }

    fn warned(&self) -> Vec<String> {
        self.lines.at(LogLevel::Warn)
    }

    async fn prompt(&self) -> StopReason {
        let turn = self.session().prompt("go".into(), PromptOptions::default()).await;
        turn.unwrap().stop_reason
    }

    async fn close(&self) {
        self.session().close().await.unwrap();
    }
}

#[test]
fn names_a_new_session_before_its_first_prompt_so_the_adapter_asks_no_model_for_a_title() {
    local(async {
        let named = open_as(CODEX, &[], json!({}), |_| {}).await;
        named.prompt().await;
        assert_eq!(
            named.sent(),
            [
                json!(["initialize", null, null]),
                json!(["session/new", null, null]),
                json!(["session/set_title", "s1", "Orrery: cx"]),
                json!(["session/prompt", "s1", null]),
            ]
        );
        named.close().await;
    });
}

#[test]
fn names_a_loaded_session_too() {
    local(async {
        let resumed = |options: &mut OpenSessionOptions| options.resume_session_id = Some("old".to_owned());
        let named = open_as(CODEX, &[], json!({}), resumed).await;
        assert_eq!(
            named.sent()[1..],
            [
                json!(["session/load", "old", null]),
                json!(["session/set_title", "old", "Orrery: cx"]),
            ]
        );
        named.close().await;
    });
}

#[test]
fn sends_the_request_to_no_other_agent() {
    local(async {
        let named = open_as("another-agent", &[], json!({}), |_| {}).await;
        assert_eq!(named.methods(), ["initialize", "session/new"]);
        named.close().await;
    });
}

#[test]
fn goes_on_and_says_so_when_the_adapter_does_not_take_the_name_and_nothing_depends_on_it() {
    local(async {
        let named = open_as(CODEX, &[("REFUSE", "1")], json!({}), |_| {}).await;
        assert_eq!(
            named.warned(),
            ["the Codex adapter did not take a session title, so it may ask a model for one"]
        );
        assert_eq!(named.prompt().await, StopReason::EndTurn);
        named.close().await;
    });
}

#[test]
fn refuses_the_session_before_any_prompt_when_codexs_memories_are_to_stay_off_with_no_hook_asked_for() {
    local(async {
        // The adapter has no such request, and the adapter never answers it.
        for (env, timeout, cause) in [
            (("REFUSE", "1"), None, "no such method"),
            (("SILENT", "1"), Some(1_000), "session/set_title timed out after 1000ms"),
        ] {
            let named = open_as(CODEX, &[env], json!({}), |options| {
                options.handshake_timeout_ms = timeout;
                options.codex_own_memory_off = true;
            })
            .await;
            let refused = named.refusal();
            assert_eq!(
                refused.message(),
                "agent cx: this version of Codex's ACP adapter did not take a session title (session/set_title), so \
                 it would ask a model for one in a thread of its own, and Orrery cannot promise that Codex's own \
                 memories stay off (`ownMemory: off`). Install a version Orrery supports (docs/agent-support.md)"
            );
            assert_eq!(refused.detail("agentId"), Some(&json!("cx")));
            assert_eq!(refused.detail("reason"), Some(&json!("codex-session-title")));
            assert_eq!(refused.detail("cause").unwrap()["message"], cause);
            assert_eq!(named.methods(), ["initialize", "session/new", "session/set_title"]);
        }
    });
}

#[test]
fn opens_with_codexs_memories_off_once_the_adapter_took_the_name_and_asks_nothing_of_another_agent() {
    local(async {
        for (name, env) in [(CODEX, &[][..]), ("another-agent", &[("REFUSE", "1")][..])] {
            let named = open_as(name, env, json!({}), |options| options.codex_own_memory_off = true).await;
            assert_eq!(named.warned(), [""; 0]);
            named.close().await;
        }
    });
}

#[test]
fn refuses_the_session_then_when_it_promises_orrerys_hook_which_the_title_request_would_run_without() {
    local(async {
        let hooked = json!({ "nativeToolHook": "experimental" });
        let named = open_as(CODEX, &[("REFUSE", "1")], hooked, |options| {
            options.session_meta = Some(Rc::new(|_| Box::pin(async { Ok(None) })));
        })
        .await;
        let told = "Orrery cannot promise that every call passes Orrery's hook (`nativeToolHook`)";
        assert!(named.refusal().message().contains(told), "{}", named.refusal());
        assert!(!named.methods().contains(&"session/prompt".to_owned()));
    });
}

/// What is then removed is for `orrery_guards::codex_sandbox_leftovers` to test.
#[test]
fn looks_once_for_what_a_stopped_commands_sandbox_left_when_the_adapter_is_gone() {
    local(async {
        let codex = open_as(CODEX, &[], json!({}), |_| {}).await;
        codex.prompt().await;
        assert!(codex.host.cleared.borrow().is_empty());
        codex.close().await;
        codex.close().await;
        let cwd = std::env::current_dir().unwrap();
        let command = format!("bash -s -- {} /tmp", shell_quote(cwd.to_str().unwrap()));
        // Only Linux has that sandbox, so nothing is looked for on another system.
        let looks: Vec<_> = cfg!(target_os = "linux")
            .then_some((command, true))
            .into_iter()
            .collect();
        assert_eq!(*codex.host.cleared.borrow(), looks);

        let other = open_as("another-agent", &[], json!({}), |_| {}).await;
        other.prompt().await;
        other.close().await;
        assert!(other.host.cleared.borrow().is_empty());
    });
}
