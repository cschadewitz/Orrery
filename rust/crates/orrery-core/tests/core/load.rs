//! packages/core/test/load.test.ts

use orrery_core::config::parse_orrery_config;
use orrery_core::template::load_templates;
use orrery_core::util::glob::expand_patterns;
use orrery_core::util::yaml;
use orrery_core::workflow::{WorkflowRegistry, load_workflows};
use orrery_model::{AgentSpec, OrreryConfig};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::support::{TempTree, repo_file, repo_root};

fn workflow(id: &str) -> String {
    format!("id: {id}\nname: {id}\nstart: s\nnodes:\n  s: {{ type: start, next: e }}\n  e: {{ type: end }}\n")
}

fn ids(registry: &WorkflowRegistry) -> Vec<&str> {
    let mut ids: Vec<&str> = registry.list().map(|definition| definition.id.as_str()).collect();
    ids.sort_unstable();
    ids
}

fn defaults() -> OrreryConfig {
    parse_orrery_config(&json!({})).unwrap()
}

#[test]
fn picks_up_yml_and_nested_workflows_not_just_top_level_yaml() {
    let dir = TempTree::new();
    dir.write("workflows/top.yaml", workflow("top"));
    dir.write("workflows/alt.yml", workflow("alt"));
    dir.write("workflows/nested/deep.yaml", workflow("deep"));
    let registry = load_workflows(&defaults().workflows, dir.as_str()).unwrap();
    assert_eq!(ids(&registry), ["alt", "deep", "top"]);
}

#[test]
fn loads_the_shipped_workflows_and_templates_with_the_default_patterns() {
    let config = defaults();
    let registry = load_workflows(&config.workflows, &repo_root()).unwrap();
    assert_eq!(
        ids(&registry),
        [
            "address-feedback",
            "ai-sdlc",
            "memory-consolidate",
            "plan-resume",
            "program"
        ]
    );
    assert!(load_templates(&config.templates, &repo_root()).unwrap().list().len() > 0);
}

/// The example is what a person copies into a real repo, so it has to parse, and what it parses to has
/// to be only what it says (#140). Parsing no longer injects `DEFAULT_PERMISSION_POLICY`'s rules: they
/// are a layer added at evaluation time, after the sidecar, and a config that claimed them as its own
/// would put them ahead of it.
#[test]
fn parses_the_shipped_example_configuration_policy_and_all() {
    let raw = yaml::parse(&repo_file("examples/orrery.config.yaml")).unwrap();
    let config = parse_orrery_config(&raw).unwrap();
    let by_id = |id: &str| -> &AgentSpec { config.agents.iter().find(|agent| agent.id == id).unwrap() };
    // No `permissions:` block is no configured rules and no chosen fallthrough: `default` absent, which
    // is what opts the agent in to `DEFAULT_PERMISSION_POLICY` at evaluation.
    assert_eq!(json!(by_id("codex-remote").permissions), json!({ "rules": [] }));
    assert!(by_id("codex-remote").permissions.default.is_none());
    // Rules but no `default:`, so the example's own agent keeps the #140 default layer too: an example
    // that opted itself out of it by accident would teach the wrong thing.
    assert!(by_id("claude-local").permissions.default.is_none());
    assert_eq!(
        json!(by_id("claude-local").permissions.rules),
        json!([
            { "match": { "kind": "execute", "titlePattern": "rm -rf|git push --force" }, "decision": "deny" },
            { "match": { "pathPrefix": "/etc" }, "decision": "deny" },
        ])
    );
}

#[test]
fn keeps_literal_patterns_and_resolves_absolute_ones() {
    let dir = TempTree::new();
    dir.write("one.yaml", workflow("one"));
    let one = dir.join("one.yaml");
    let expand = |pattern: &str, base: &str| expand_patterns(&[pattern.to_owned()], base).unwrap();
    assert_eq!(expand("one.yaml", dir.as_str()), [one.as_str()]);
    assert_eq!(expand(&dir.join("*.yaml"), "/nowhere"), [one]);
}
