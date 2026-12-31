//! `config.get`'s effective policy lists each agent's plain-language rules apart from its typed ones
//! (protocol 2.12, #701), named as the judged lane names them: `config:N` and `sidecar:N`, by index as
//! written with typed rules counted. An expired saved rule is left out.
//!
//! Ported from packages/daemon/test/effective-judged-rules-701.test.ts.

use std::path::Path;
use std::rc::Rc;

use orrery_base::{FakeClock, Json, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::ConfigGetResult;
use orrery_schema::Parse;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

const CONFIG: &str = r#"version: 1
agents:
  - id: claude
    command: claude-code
    permissions:
      default: ask
      rules:
        - match: { kind: edit }
          decision: deny
        - match: { kind: search, scope: workspace }
          judge: { criterion: "Searching the repository for code and docs." }
"#;

/// The policy that `config.get` gives for claude at `now`, as it is on the wire.
async fn policy_at(dir: &TempWorkspace, now: &str) -> Json {
    let text = |path: &Path| path.to_str().expect("a path").to_owned();
    let model = ConfigModel::new(ConfigModelOptions {
        config_dir: text(dir.path()),
        config_file: Some(text(&dir.join("orrery.config.yaml"))),
        clock: Some(Rc::new(FakeClock::at(orrery_js::date::parse(now).expect("a date")))),
        ..Default::default()
    });
    let result = to_value(&model.get(None, true).await.expect("the configuration"));
    let result = ConfigGetResult::parse(&result).expect("what the protocol promises");
    to_value(&result.effective.agents["claude"])
}

#[test]
fn lists_configured_and_saved_judged_rules_apart_from_the_typed_ones_without_an_expired_one() {
    local(async {
        let dir = TempWorkspace::with_config(CONFIG);
        let sidecar = json!({
            "version": 4,
            "agents": {
                "claude": {
                    "rules": [
                        {
                            "match": { "kind": "read", "path": "README.md" },
                            "decision": "allow",
                            "addedAt": "2026-11-01T00:00:00.000Z",
                        },
                        {
                            "match": { "kind": "read", "pathPrefix": "docs" },
                            "judge": { "criterion": "Reading the docs." },
                            "addedAt": "2026-11-20T00:00:00.000Z",
                            "expiresAt": "2026-12-20T00:00:00.000Z",
                        },
                        {
                            "match": { "kind": "read", "pathPrefix": "old" },
                            "judge": { "criterion": "Reading old notes." },
                            "expiresAt": "2026-11-01T00:00:00.000Z",
                        },
                    ],
                },
            },
        });
        dir.write("orrery.permissions.json", &stringify(&sidecar));
        let policy = policy_at(&dir, "2026-11-23T12:00:00.000Z").await;
        // The typed rules alone are in the first-match order.
        let rules = policy["rules"].as_array().expect("the typed rules");
        for source in ["config", "permissions"] {
            assert!(rules.iter().any(|rule| rule["source"] == source), "{source}: {rules:?}");
        }
        assert!(rules.iter().all(|rule| rule.get("decision").is_some()), "{rules:?}");
        assert_eq!(
            policy["judged"],
            json!([
                {
                    "ruleId": "config:1",
                    "source": "config",
                    "match": { "kind": "search", "scope": "workspace" },
                    "criterion": "Searching the repository for code and docs.",
                },
                {
                    "ruleId": "sidecar:1",
                    "source": "permissions",
                    "match": { "kind": "read", "pathPrefix": "docs" },
                    "criterion": "Reading the docs.",
                    "addedAt": "2026-11-20T00:00:00.000Z",
                    "expiresAt": "2026-12-20T00:00:00.000Z",
                },
            ])
        );
    });
}

/// #701 experimental class.
#[test]
fn lists_an_mcp_tool_rule_with_its_server_tool_and_shown_arguments() {
    local(async {
        let rule = r#"        - mcp: { server: notes, tool: search, arguments: [query] }
          match: {}
          judge: { criterion: "Searching notes." }
"#;
        let dir = TempWorkspace::with_config(&format!("{CONFIG}{rule}"));
        let policy = policy_at(&dir, "2026-11-23T00:00:00.000Z").await;
        assert_eq!(
            policy["judged"][1],
            json!({
                "ruleId": "config:2",
                "source": "config",
                "match": {},
                "criterion": "Searching notes.",
                "mcp": { "server": "notes", "tool": "search", "arguments": ["query"] },
            })
        );
    });
}
