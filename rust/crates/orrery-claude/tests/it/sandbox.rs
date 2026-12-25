//! Claude Code's command sandbox, configured per agent on the Claude Agent SDK route (#1136): the
//! rules an agent may give, what Claude Code gets of them beside Orrery's protected paths, a session
//! refused before anything starts, and Claude Code's network asks, which nobody is asked about.
//!
//! From packages/agents/test/claude-sdk-sandbox-1136.test.ts. Three of its cases are tests of
//! `orrery-guards` (`tests/claude_code_options.rs`): write paths that touch a protected path, links
//! followed, what the sandbox needs on Linux, and the platforms it is refused on. The tests at the
//! end hold the same rules on a whole session, which the TypeScript shows only of its parts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, json, silent_logger};
use orrery_claude::permission_bridge::{
    CLAUDE_SANDBOX_NETWORK_ASK, ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions, denials,
};
use orrery_contracts::agents::ProtectedPaths;
use orrery_guards::claude_code_options::{
    ClaudeSdkSettingsWhere, claude_code_options, claude_sandbox_requested, claude_sandbox_settings,
    claude_sdk_setting_options,
};
use orrery_js::json::from_value;
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec, AgentSpecClaudeCode, ClaudeSandboxRules};
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::stand::{Stand, settings_of, stand, turn};
use crate::support::agent;

fn guards() -> ProtectedPaths {
    ProtectedPaths {
        read_only: vec!["/cfg/orrery.config.yaml".into(), "/cfg/.orrery".into()],
        no_access: vec!["/cfg/auth".into()],
        agent_areas: Some(vec!["/cfg/.orrery/work".into()]),
    }
}

fn spec(claude_code: &Value) -> Value {
    json!({ "id": "c", "driver": "claude-agent-sdk", "command": "claude", "claudeCode": claude_code })
}

fn accepted(claude_code: &Value) -> bool {
    AGENT_SPEC_SCHEMA.safe_parse(&spec(claude_code)).is_ok()
}

/// Whether config takes these rules, with `settingSources: []` as they need.
fn takes(rules: &Value) -> bool {
    accepted(&json!({ "settingSources": [], "sandbox": rules }))
}

fn config(claude_code: Value) -> AgentSpecClaudeCode {
    from_value(claude_code).unwrap()
}

fn rules(rules: Value) -> ClaudeSandboxRules {
    from_value(rules).unwrap()
}

/// The `sandbox` option Claude Code gets on this route.
fn sent(sandbox: &Value) -> Value {
    let config = config(json!({ "settingSources": [], "sandbox": sandbox }));
    let options = claude_sdk_setting_options(Some(&config), Some(&guards()), ClaudeSdkSettingsWhere::default());
    let options = options.unwrap();
    assert!(options.setting_sources.is_empty());
    options.sandbox.unwrap()
}

#[test]
fn rules_are_accepted_in_config_and_turn_the_sandbox_on_with_no_setting_sources() {
    let rules = json!({
        "writePaths": ["/var/cache/build"],
        "network": { "allowedDomains": ["registry.npmjs.org", "*.github.com"] },
    });
    let read = AGENT_SPEC_SCHEMA.safe_parse(&spec(&json!({ "settingSources": [], "sandbox": rules })));
    let read: AgentSpec = from_value(read.unwrap()).unwrap();
    assert!(claude_sandbox_requested(read.claude_code.as_ref()));
    // Settings files would merge their own exceptions in, as for `sandbox: on`.
    assert!(!accepted(&json!({ "sandbox": rules })));
    assert!(!accepted(&json!({ "settingSources": ["user"], "sandbox": rules })));
    assert!(!claude_sandbox_requested(Some(&config(json!({ "sandbox": "off" })))));
}

#[test]
fn rules_take_hosts_only_no_scheme_port_path_upper_case_or_bare_wildcard() {
    let host = |host: &str| takes(&json!({ "network": { "allowedDomains": [host] } }));
    for refused in [
        "https://a.com",
        "a.com:443",
        "a.com/x",
        "A.com",
        "*",
        "*.",
        "a..com",
        "",
    ] {
        assert!(!host(refused), "{refused}");
    }
    for taken in ["a.com", "*.a.com", "localhost", "10.0.0.1"] {
        assert!(host(taken), "{taken}");
    }
    assert!(!takes(&json!({ "writePaths": ["relative/dir"] })));
    assert!(!takes(&json!({ "network": { "anything": true } })));
    // There is no "ask" to choose: who may allow a host is not the sandbox rules' to say.
    assert!(!takes(&json!({ "network": { "unknownHosts": "ask" } })));
}

#[test]
fn rules_reach_claude_codes_sandbox_beside_the_protected_paths_every_command_still_asked() {
    let given = json!({
        "writePaths": ["/var/cache/build"],
        "network": {
            "allowedDomains": ["registry.npmjs.org"],
            "allowUnixSockets": ["/var/run/docker.sock"],
        },
    });
    assert_eq!(
        claude_sandbox_settings(Some(&guards()), Some(&rules(given)), true),
        json!({
            "enabled": true,
            "failIfUnavailable": true,
            "autoAllowBashIfSandboxed": false,
            "allowUnsandboxedCommands": false,
            "filesystem": {
                "allowWrite": ["/var/cache/build"],
                "denyRead": ["/cfg/auth"],
                "denyWrite": ["/cfg/orrery.config.yaml", "/cfg/.orrery", "/cfg/auth"],
            },
            "network": {
                "allowedDomains": ["registry.npmjs.org"],
                "strictAllowlist": true,
                "allowUnixSockets": ["/var/run/docker.sock"],
            },
        })
    );
}

#[test]
fn every_other_host_is_refused_unasked_with_rules_or_with_the_sandbox_on_alone() {
    let one_host = json!({ "network": { "allowedDomains": ["a.com"] } });
    let strict = claude_sandbox_settings(Some(&guards()), Some(&rules(one_host.clone())), true);
    assert_eq!(sent(&one_host), strict);
    assert_eq!(sent(&json!("on"))["network"], json!({ "strictAllowlist": true }));
}

#[test]
fn the_acp_route_refuses_rules_rather_than_drop_them_and_its_sandbox_on_is_unchanged() {
    let acp = |sandbox: Value| {
        let config = config(json!({ "settingSources": [], "sandbox": sandbox }));
        claude_code_options(Some(&config), Some(&guards()))
    };
    let refused = acp(json!({ "writePaths": ["/tmp/x"] })).unwrap_err();
    assert!(
        refused.message().contains("need driver: claude-agent-sdk"),
        "{refused:?}"
    );
    let plain = claude_sandbox_settings(Some(&guards()), None, false);
    assert_eq!(plain.get("network"), None, "no network settings of Orrery's");
    let options = acp(json!("on")).unwrap().unwrap();
    assert_eq!(options["settings"], json!({ "sandbox": plain }));
}

/// A bridge whose policy allows every fetch and whose person would allow whatever they are asked.
fn allowing_bridge(s: &Stand, asked: &Rc<Cell<u32>>) -> Rc<ClaudeSdkPermissionBridge> {
    let live = Rc::new(|| {
        Some(ClaudeSdkLiveTurn {
            id: "turn-1".into(),
            signal: AbortSignal::never(),
            step: None,
        })
    });
    let mut o = ClaudeSdkPermissionBridgeOptions::new("claude-sdk", "sess_x", s.dir.path(), live, silent_logger());
    let allow_fetch = json!({ "match": { "kind": "fetch" }, "decision": "allow" });
    o.permissions = from_value(json!({ "default": "allow", "rules": [allow_fetch] })).unwrap();
    o.protected_paths = Some(guards());
    let asked = asked.clone();
    o.ask_permission = Some(Rc::new(move |_, _, _| {
        asked.set(asked.get() + 1);
        Box::pin(async { Ok(Some("allow".to_owned())) })
    }));
    ClaudeSdkPermissionBridge::new(o)
}

#[test]
fn denies_a_host_ask_unasked_whatever_a_rule_or_the_answerer_would_say() {
    stand(async |s| {
        let asked = Rc::default();
        let bridge = allowing_bridge(s, &asked);
        let input = json!({ "host": "a.com" });
        let context = json!({ "toolUseID": "n1" });
        let said = bridge
            .can_use_tool(CLAUDE_SANDBOX_NETWORK_ASK, &input, &context, &AbortSignal::never())
            .await;
        assert_eq!(
            said,
            json!({ "behavior": "deny", "message": denials::SANDBOX_NETWORK, "toolUseID": "n1" })
        );
        assert_eq!(asked.get(), 0);
    });
}

/// An agent whose commands run in the sandbox.
fn sandboxed(sandbox: Value) -> AgentSpec {
    agent(json!({ "cancelGraceMs": 2_000, "claudeCode": { "settingSources": [], "sandbox": sandbox } }))
}

/// A `PATH` with what the sandbox needs on Linux in front.
fn path_with_the_sandbox(s: &Stand) -> String {
    s.dir.script("bin/bwrap", "exit 0");
    s.dir.script("bin/socat", "exit 0");
    format!("{}:{}", s.dir.join("bin"), std::env::var("PATH").unwrap())
}

#[test]
fn a_session_starts_claude_code_with_the_agents_rules_and_no_settings_files() {
    stand(async |s| {
        let path = path_with_the_sandbox(s);
        let log = s.dir.join("log");
        let given = json!({ "writePaths": ["/var/cache/build"], "network": { "allowedDomains": ["a.com"] } });
        let session = s
            .open_with(&[("PATH", &path), ("STAND_IN_LOG", &log)], |o| {
                o.agent = sandboxed(given.clone());
                o.protected_paths = Some(guards());
            })
            .await;
        turn(&session, "hello").await.unwrap();
        let argv = s.argv("log").remove(0);
        let expected = claude_sandbox_settings(Some(&guards()), Some(&rules(given)), true);
        assert_eq!(settings_of(&argv).unwrap()["sandbox"], expected);
        assert!(argv.iter().any(|word| word == "--setting-sources="), "{argv:?}");
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_session_whose_sandbox_cannot_start_here_is_refused_before_anything_starts() {
    stand(async |s| {
        let log = s.dir.join("log");
        let empty = s.dir.join("empty");
        let refused = s
            .refused(&[("PATH", &empty), ("STAND_IN_LOG", &log)], |o| {
                o.agent = sandboxed(json!("on"));
            })
            .await;
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        assert!(refused.message().contains("needs bwrap and socat"), "{refused:?}");
        assert_eq!(refused.detail("agentId"), Some(&json!("claude-sdk")));
        assert_eq!(refused.detail("platform"), Some(&json!("linux")));
        assert!(s.log("log").is_empty());
    });
}

#[test]
fn a_session_whose_write_paths_touch_a_protected_path_is_refused_before_anything_starts() {
    stand(async |s| {
        let log = s.dir.join("log");
        let refused = s
            .refused(&[("STAND_IN_LOG", &log)], |o| {
                o.agent = sandboxed(json!({ "writePaths": ["/cfg/.orrery/work"] }));
                o.protected_paths = Some(guards());
            })
            .await;
        assert!(refused.is(ErrorCode::ConfigInvalid), "{refused:?}");
        assert!(refused.message().contains("protected path"), "{refused:?}");
        assert!(s.log("log").is_empty());
    });
}
