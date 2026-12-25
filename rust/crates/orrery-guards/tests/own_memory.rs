//! From packages/agents/test/own-memory-1399.test.ts: the switch Orrery sets for an agent's own memory,
//! and what it records.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{AbortController, json};
use orrery_contracts::acp::Implementation;
use orrery_contracts::agents::{AgentSpec, SessionMeta, SessionMetaContext};
use orrery_guards::own_memory::{
    OWN_MEMORY_ACCEPTANCE_PAIRS, OwnMemoryLaunch, claude_own_memory_settings, codex_own_memory_config,
    own_memory_launch, own_memory_record,
};
use orrery_model::AgentOwnMemoryMode;
use orrery_testkit::local;
use orrery_vectors::Answer;
use serde::Deserialize;
use serde_json::Value;

const CLAUDE: (&str, &str) = ("@agentclientprotocol/claude-agent-acp", "0.109.1");
const CODEX: (&str, &str) = ("@agentclientprotocol/codex-acp", "2.18.0");
const GEMINI: (&str, &str) = ("gemini-cli", "0.40.0");

#[test]
fn the_switches_and_the_record_match_the_typescript() {
    #[derive(Deserialize)]
    struct Mode {
        mode: AgentOwnMemoryMode,
    }
    #[derive(Deserialize)]
    struct Codex {
        base: Option<String>,
        mode: AgentOwnMemoryMode,
    }
    #[derive(Deserialize)]
    struct Record {
        mode: AgentOwnMemoryMode,
        info: Option<Implementation>,
        set: bool,
    }
    orrery_vectors::load("guards/own-memory.claude").check(|case| {
        let Mode { mode } = case.input();
        Answer::json(&claude_own_memory_settings(mode))
    });
    orrery_vectors::load("guards/own-memory.codex").check(|case| {
        let Codex { base, mode } = case.input();
        codex_own_memory_config(base.as_deref(), mode).map_or_else(Answer::undefined, |config| Answer::json(&config))
    });
    orrery_vectors::load("guards/own-memory.record").check(|case| {
        let Record { mode, info, set } = case.input();
        Answer::json(&own_memory_record(mode, info.as_ref(), set))
    });
    orrery_vectors::load("guards/own-memory.pairs").check(|_| {
        let pairs = OWN_MEMORY_ACCEPTANCE_PAIRS
            .map(|pair| json!({ "adapter": pair.adapter, "version": pair.version, "runtime": pair.runtime }));
        Answer::json(&pairs)
    });
}

#[test]
fn a_launch_builds_on_the_sessions_override_then_the_agents_value_then_the_daemons_on_its_own_host() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Given {
        agent: AgentSpec,
        mode: AgentOwnMemoryMode,
        local: bool,
        env: Option<IndexMap<String, String>>,
        daemon_env: Option<IndexMap<String, String>>,
    }
    orrery_vectors::load("guards/own-memory.launch").check(|case| {
        let given: Given = case.input();
        let launch = own_memory_launch(
            &given.agent,
            given.mode,
            given.local,
            given.env.as_ref(),
            given.daemon_env.as_ref(),
        );
        Answer::json(&json!({ "env": launch.env, "record": launch.record() }))
    });
}

fn launch() -> OwnMemoryLaunch {
    let agent = AgentSpec::new("a".to_owned(), Default::default());
    own_memory_launch(&agent, AgentOwnMemoryMode::Off, true, None, Some(&IndexMap::new()))
}

fn answers(meta: Value) -> SessionMeta {
    Rc::new(move |_| {
        let meta = meta.as_object().cloned();
        Box::pin(async move { Ok(meta) })
    })
}

fn says(info: Option<(&str, &str)>) -> SessionMetaContext {
    SessionMetaContext {
        agent_info: info.map(|(name, version)| Implementation {
            name: name.to_owned(),
            title: None,
            version: version.to_owned(),
            meta: None,
        }),
        ext: Rc::new(|_, _| Box::pin(async { Ok(Value::Null) })),
        agent_pid: Some(1),
        signal: AbortController::new().signal(),
    }
}

#[test]
fn claudes_switch_is_added_beside_what_is_already_there() {
    local(async {
        let launch = launch();
        let inner = answers(json!({
            "claudeCode": { "options": { "settingSources": [], "settings": { "hooks": { "PreToolUse": [] } } } },
            "other": 1,
        }));
        let meta = launch.session_meta(Some(inner))(says(Some(CLAUDE)))
            .await
            .expect("no refusal");
        assert_eq!(
            meta.map(Value::Object),
            Some(json!({
                "other": 1,
                "claudeCode": {
                    "options": {
                        "settingSources": [],
                        "settings": {
                            "hooks": { "PreToolUse": [] },
                            "autoMemoryEnabled": false,
                            "env": { "CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1" },
                        },
                    },
                },
            }))
        );
        // The record names the agent once it has said who it is.
        assert_eq!(
            serde_json::to_value(launch.record()).expect("JSON"),
            json!({
                "asked": "off",
                "switch": "claude-code-settings",
                "sent": "off",
                "effect": "unknown",
                "acceptanceCoveredAdapter": true,
                "agentInfo": { "name": CLAUDE.0, "version": CLAUDE.1 },
            })
        );
    });
}

#[test]
fn the_session_is_refused_rather_than_a_setting_another_part_of_orrery_set_dropped() {
    local(async {
        let inner = answers(json!({ "claudeCode": { "options": { "settings": { "env": { "X": "1" } } } } }));
        let error = launch().session_meta(Some(inner))(says(Some(CLAUDE)))
            .await
            .expect_err("a refusal");
        assert!(
            error.message().contains("setting env is set twice"),
            "{}",
            error.message()
        );
    });
}

#[test]
fn claudes_switch_is_not_sent_to_an_agent_that_is_not_claude() {
    local(async {
        let launch = launch();
        for info in [Some(CODEX), Some(GEMINI), None] {
            assert_eq!(launch.session_meta(None)(says(info)).await.expect("no refusal"), None);
        }
        let kept = launch.session_meta(Some(answers(json!({ "keep": true }))))(says(Some(GEMINI))).await;
        assert_eq!(
            kept.expect("no refusal").map(Value::Object),
            Some(json!({ "keep": true }))
        );
    });
}
