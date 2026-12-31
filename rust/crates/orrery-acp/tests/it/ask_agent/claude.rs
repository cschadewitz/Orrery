//! Asking through the Claude Agent SDK, against `claude-sdk-stand-in.mjs` behind a script that also answers
//! `--version` and `auth status`.

use std::ffi::OsStr;

use orrery_acp::ask_agent::{AgentAnswer, AgentAskAccount, AgentAskFailure, AgentAskRoute, AgentAskUsage};
use orrery_contracts::agents::model::AgentSpec;
use orrery_js::json::{quote, stringify};
use serde_json::{Value, json};

use super::{Bench, SYSTEM, ask, bench, code, fixture, run_again_with, schema_text};
use crate::common::agent;

/// How the stand-in's person is signed in.
#[derive(Clone, Copy)]
enum SignedIn {
    Plan,
    Key,
    No,
}

impl SignedIn {
    /// What `claude auth status` answers, and its exit code.
    fn status(self) -> (&'static str, u8) {
        match self {
            Self::Plan => (
                r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty"}"#,
                0,
            ),
            Self::Key => (
                r#"{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty"}"#,
                0,
            ),
            Self::No => (
                r#"{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}"#,
                1,
            ),
        }
    }
}

fn claude(b: &Bench) -> AgentSpec {
    claude_with(b, &[], SignedIn::Plan)
}

fn claude_with(b: &Bench, env: &[(&str, &str)], signed_in: SignedIn) -> AgentSpec {
    let (status, exit) = signed_in.status();
    let script = format!(
        r#"case "$1" in
  --version) echo "2.1.357 (Claude Code)"; exit 0;;
  auth) echo '{status}'; exit {exit};;
esac
exec node "{}" "$@""#,
        fixture("claude-sdk-stand-in.mjs")
    );
    let mut spec = json!({
        "id": "claude",
        "driver": "claude-agent-sdk",
        "command": b.dir.script("claude", &script),
        "env": { "STAND_IN_LOG": b.log(), "STAND_IN_INIT_SDK": "1" },
    });
    for (name, value) in env {
        spec["env"][name] = (*value).into();
    }
    agent(spec)
}

#[test]
fn asks_a_claude_with_no_tools_only_the_callers_instructions_and_no_transcript() {
    bench(async |b| {
        let asker = b.open(claude(b)).await;
        assert_eq!(asker.route(), AgentAskRoute::ClaudeAgentSdk);
        assert!(asker.own_tools_none());
        let identity = asker.identity();
        assert_eq!(identity.version.as_deref(), Some("2.1.357"));
        assert_eq!(identity.account, AgentAskAccount::Plan);
        let answer = AgentAnswer {
            text: "you said: hello there".to_owned(),
            own_tools_none: true,
            warm: true,
            model: Some("stand-in".to_owned()),
            usage: None,
            cost: None,
        };
        assert_eq!(ask(&asker, "hello there").await.unwrap(), answer);

        let lines = b.lines();
        let argv = lines.iter().find_map(|line| line["argv"].as_array()).expect("a start");
        for flag in ["--tools=", "--setting-sources=", "--no-session-persistence"] {
            assert!(argv.contains(&json!(flag)), "{flag} in {argv:?}");
        }
        let requests = lines.iter().map(|line| &line["in"]["request"]);
        let initialize: &Value = requests
            .into_iter()
            .find(|request| request["subtype"] == "initialize")
            .expect("its first request");
        let instructions = stringify(&initialize["systemPrompt"]);
        assert!(instructions.contains(SYSTEM), "{instructions}");
        let schema = quote(&schema_text());
        assert!(instructions.contains(schema.trim_matches('"')), "{instructions}");
        // Without a title of its own Claude Code would ask a model for one, with the question in it.
        assert_eq!(initialize["title"], "Orrery question");
    });
}

#[test]
fn reports_the_tokens_the_answer_took_cached_ones_included() {
    bench(async |b| {
        let asker = b.open(claude(b)).await;
        let answer = ask(&asker, "usage").await.unwrap();
        assert_eq!(answer.model.as_deref(), Some("claude-stand-in"));
        let usage = AgentAskUsage {
            input_tokens: 31_700,
            output_tokens: 300,
        };
        assert_eq!(answer.usage, Some(usage));
    });
}

#[test]
fn a_turn_that_goes_wrong_says_how() {
    for (script, why) in [
        ("tools /etc/hostname", AgentAskFailure::UsedATool),
        ("limit", AgentAskFailure::UsageLimit),
        ("throttle", AgentAskFailure::UsageLimit),
        ("refuse", AgentAskFailure::Refused),
        ("fail", AgentAskFailure::AgentFailed),
        ("die", AgentAskFailure::AgentFailed),
    ] {
        bench(async |b| {
            let asker = b.open(claude(b)).await;
            assert_eq!(code(ask(&asker, script).await), why, "{script}");
        });
    }
}

#[test]
fn refuses_a_claude_code_that_reports_a_tool_or_a_plugin_of_its_own() {
    for reported in [
        ("STAND_IN_INIT_TOOLS", r#"["Read"]"#),
        ("STAND_IN_INIT_PLUGINS", r#"[{"name":"new"}]"#),
    ] {
        bench(async |b| {
            let asker = b.open(claude_with(b, &[reported], SignedIn::Plan)).await;
            let refused = code(ask(&asker, "hello").await);
            assert_eq!(refused, AgentAskFailure::Unsupported, "{reported:?}");
        });
    }
}

#[test]
fn knows_an_api_key_from_a_plan_and_a_claude_nobody_signed_in_to() {
    bench(async |b| {
        let on_a_key = b.open(claude_with(b, &[], SignedIn::Key)).await;
        assert_eq!(on_a_key.identity().account, AgentAskAccount::ApiKey);
        let signed_out = b.refused(claude_with(b, &[], SignedIn::No), |_| {}).await;
        assert_eq!(signed_out, AgentAskFailure::NotSignedIn);
        let not_a_plan = b
            .refused(claude_with(b, &[], SignedIn::Key), |o| o.on_a_plan = true)
            .await;
        assert_eq!(not_a_plan, AgentAskFailure::NotOnAPlan);
    });
}

/// Only in Rust, where the process that holds the SDK is the caller's to give.
#[test]
fn an_asker_without_the_sdks_process_is_refused() {
    bench(async |b| {
        let refused = b.refused(claude(b), |o| o.claude_adapter = None).await;
        assert_eq!(refused, AgentAskFailure::Unsupported);
        assert!(b.lines().is_empty());
    });
}

/// Only in Rust: the TypeScript asks this of an ACP agent alone, and Claude Code is started another way.
#[test]
fn does_not_hand_claude_code_orrerys_api_keys_but_does_hand_it_the_agents_own() {
    const DAEMONS: [&str; 3] = ["OPENAI_API_KEY", "ANTHROPIC_AUTH_TOKEN", "GEMINI_API_KEY"];
    let given = |name: &str| std::env::var(name).is_ok_and(|value| value == "daemon");
    if !DAEMONS.into_iter().all(given) {
        return run_again_with(
            "ask_agent::claude::does_not_hand_claude_code_orrerys_api_keys_but_does_hand_it_the_agents_own",
            DAEMONS.map(|name| (name, OsStr::new("daemon"))),
        );
    }
    bench(async |b| {
        b.open(claude_with(b, &[("GEMINI_API_KEY", "own")], SignedIn::Plan))
            .await;
        let lines = b.lines();
        let env = lines.iter().find_map(|line| line["env"].as_object()).expect("a start");
        assert_eq!(env["GEMINI_API_KEY"], "own");
        assert!(!env.contains_key("OPENAI_API_KEY"));
        assert!(!env.contains_key("ANTHROPIC_AUTH_TOKEN"));
    });
}
