//! What an agent's configuration takes: packages/core/test/agent-diagnostics-1000.test.ts (`diagnostics`
//! is off unless turned on, and keeps for a bounded time) and claude-sdk-caps-1138.test.ts (hard caps
//! only on the route that enforces them).

use orrery_model::{AGENT_NODE_SCHEMA, AGENT_SPEC_SCHEMA, HOOK_TELEMETRY_LINE_SCHEMA, ORRERY_CONFIG_SCHEMA};
use serde_json::{Value, json};

fn acp(key: &str, value: Value) -> Value {
    json!({ "id": "claude", "command": "claude-agent-acp", key: value })
}

fn sdk(options: Value) -> Value {
    json!({ "id": "claude", "driver": "claude-agent-sdk", "claudeCode": options })
}

mod diagnostics {
    use super::*;

    #[test]
    fn are_absent_by_default_and_keep_nothing_when_only_partly_given() {
        let bare = json!({ "id": "claude", "command": "claude-agent-acp" });
        assert!(
            AGENT_SPEC_SCHEMA
                .safe_parse(&bare)
                .unwrap()
                .get("diagnostics")
                .is_none()
        );
        let partly = AGENT_SPEC_SCHEMA.safe_parse(&acp("diagnostics", json!({}))).unwrap();
        assert_eq!(partly["diagnostics"], json!({ "toolCalls": "off", "retainDays": 30 }));
        let config = json!({ "agents": [acp("diagnostics", json!({ "toolCalls": "keep" }))] });
        let config = ORRERY_CONFIG_SCHEMA.safe_parse(&config).unwrap();
        assert_eq!(
            config["agents"][0]["diagnostics"],
            json!({ "toolCalls": "keep", "retainDays": 30 })
        );
    }

    #[test]
    fn refuse_unknown_options_and_unbounded_retention() {
        for diagnostics in [
            json!({ "toolCalls": "on" }),
            json!({ "retainDays": 0 }),
            json!({ "retainDays": 366 }),
            json!({ "retainDays": 1.5 }),
            json!({ "toolCalls": "keep", "everything": true }),
        ] {
            assert!(
                !AGENT_SPEC_SCHEMA.accepts(&acp("diagnostics", diagnostics.clone())),
                "{diagnostics}"
            );
        }
    }

    #[test]
    fn do_not_apply_to_an_orrery_daemon_agent() {
        let remote = json!({
            "id": "remote",
            "type": "orrery-daemon",
            "profile": "p",
            "workflow": "w",
            "diagnostics": { "toolCalls": "keep" },
        });
        let refused = AGENT_SPEC_SCHEMA.safe_parse(&remote).unwrap_err();
        assert!(refused.to_string().contains("toolCalls"), "{refused}");
    }

    #[test]
    fn a_hook_telemetry_line_is_exactly_version_one() {
        let line = json!({ "v": 1, "at": "2026-11-23T10:00:00Z", "tool": "Bash", "decision": "deny", "latencyMs": 2 });
        assert!(HOOK_TELEMETRY_LINE_SCHEMA.accepts(&line));
        let mut more = line.clone();
        more["sessionId"] = "sess_x".into();
        assert!(!HOOK_TELEMETRY_LINE_SCHEMA.accepts(&more));
        // JSON has no infinity: what a reader finds in its place is `null`.
        let mut endless = line;
        endless["latencyMs"] = Value::Null;
        assert!(!HOOK_TELEMETRY_LINE_SCHEMA.accepts(&endless));
    }
}

mod caps {
    use super::*;

    #[test]
    fn are_taken_on_an_agent_that_the_claude_agent_sdk_drives() {
        let caps = json!({ "maxTurns": 3, "maxBudgetUsd": 0.5 });
        let agent = AGENT_SPEC_SCHEMA.safe_parse(&sdk(caps.clone())).unwrap();
        assert_eq!(agent["claudeCode"], caps);
    }

    #[test]
    fn are_refused_on_any_other_agent_which_would_not_enforce_them() {
        for caps in [json!({ "maxTurns": 3 }), json!({ "maxBudgetUsd": 1 })] {
            let refused = AGENT_SPEC_SCHEMA.safe_parse(&acp("claudeCode", caps)).unwrap_err();
            let message = &refused.issues[0].message;
            assert!(
                message.contains("applies only to driver: claude-agent-sdk"),
                "{message}"
            );
        }
    }

    #[test]
    fn are_refused_when_they_are_not_positive() {
        for caps in [
            json!({ "maxTurns": 0 }),
            json!({ "maxTurns": 1.5 }),
            json!({ "maxBudgetUsd": 0 }),
            json!({ "maxBudgetUsd": -1 }),
        ] {
            assert!(!AGENT_SPEC_SCHEMA.accepts(&sdk(caps.clone())), "{caps}");
        }
    }

    #[test]
    fn of_a_step_are_at_least_one_and_nothing_else() {
        let step =
            |limits: Value| json!({ "type": "agent", "agent": { "role": "coder" }, "prompt": "p", "limits": limits });
        let taken = AGENT_NODE_SCHEMA.safe_parse(&step(json!({ "maxTurns": 2 }))).unwrap();
        assert_eq!(taken["limits"], json!({ "maxTurns": 2 }));
        for limits in [
            json!({}),
            json!({ "maxTurns": 2, "other": 1 }),
            json!({ "maxBudgetUsd": null }),
        ] {
            assert!(!AGENT_NODE_SCHEMA.accepts(&step(limits.clone())), "{limits}");
        }
    }
}
