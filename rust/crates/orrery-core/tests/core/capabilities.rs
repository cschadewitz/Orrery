//! packages/core/test/capabilities.test.ts. Scoped capabilities (#335): the one resolver,
//! table-driven over every scope.

use std::cell::RefCell;

use orrery_js::json::from_value;
use orrery_js::regexp::RegExp;
use orrery_model::capabilities::{
    AgentCapabilities, CapabilityIssue, NarrowingScope, ResolveCapabilitiesInput, ResolveCapabilitiesResult,
    resolve_capabilities,
};
use orrery_model::{AuthorityCapabilityScope, CapabilitiesConfig, CapabilityScope, McpServerConfig};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn catalog() -> Value {
    let server = |command: &str| json!({ "command": command, "args": [], "env": {} });
    json!({
        "mcpServers": { "github": server("gh-mcp"), "docs": server("docs-mcp"), "db": server("db-mcp") },
        "skills": { "review": { "path": "skills/review", "version": "2" }, "style": { "path": "skills/style.md" } },
    })
}

/// The catalog with a workspace scope.
fn ws(workspace: Value) -> Value {
    let mut catalog = catalog();
    catalog["workspace"] = workspace;
    catalog
}

fn legacy() -> Value {
    json!({ "name": "inline", "command": "inline-mcp", "args": ["--x"], "env": { "A": "1" } })
}

/// One row of the table. What stays `None` is not looked at.
#[derive(Default)]
struct Case {
    name: &'static str,
    catalog: Option<Value>,
    servers: Vec<Value>,
    agent: Option<Value>,
    workflow: Option<Value>,
    node: Option<Value>,
    mcp: Option<Vec<(&'static str, &'static str)>>,
    skills: Option<Vec<(&'static str, &'static str)>>,
    errors: Vec<(&'static str, &'static str)>,
    warnings: Vec<&'static str>,
}

fn run(case: &Case) -> ResolveCapabilitiesResult {
    let catalog: CapabilitiesConfig = from_value(case.catalog.clone().unwrap_or_else(catalog)).unwrap();
    let servers: Vec<McpServerConfig> = from_value(json!(case.servers)).unwrap();
    let agent: Option<AuthorityCapabilityScope> = case.agent.clone().map(|scope| from_value(scope).unwrap());
    let narrowing = |scope: &Option<Value>| scope.clone().map(|scope| from_value::<CapabilityScope>(scope).unwrap());
    let (workflow, node) = (narrowing(&case.workflow), narrowing(&case.node));
    resolve_capabilities(ResolveCapabilitiesInput {
        catalog: Some(&catalog),
        agent: AgentCapabilities {
            id: "claude",
            mcp_servers: &servers,
            capabilities: agent.as_ref(),
        },
        workflow: workflow
            .as_ref()
            .map(|scope| NarrowingScope::workflow("workflow", Some(scope))),
        node: node.as_ref().map(|scope| NarrowingScope {
            path: "workflow.nodes.n",
            source: "workflow.nodes.n.capabilities",
            scope: Some(scope),
        }),
        skill_digest: None,
    })
}

fn matches(pattern: &str, text: &str) -> bool {
    RegExp::new(pattern, "").unwrap().test(text)
}

#[test]
fn resolves_every_scope() {
    let cases = vec![
        Case {
            name: "nothing configured gives nothing",
            mcp: Some(vec![]),
            skills: Some(vec![]),
            ..Case::default()
        },
        Case {
            name: "legacy inline servers stay on, unchanged",
            servers: vec![legacy()],
            mcp: Some(vec![("inline", "agents.claude.mcpServers")]),
            ..Case::default()
        },
        Case {
            name: "workspace scope is inherited by the agent",
            catalog: Some(ws(
                json!({ "mcpServers": { "enable": ["github"] }, "skills": { "enable": ["review"] } }),
            )),
            mcp: Some(vec![("github", "config.capabilities.workspace")]),
            skills: Some(vec![("review", "config.capabilities.workspace")]),
            ..Case::default()
        },
        Case {
            name: "agent narrows the workspace",
            catalog: Some(ws(json!({ "mcpServers": { "enable": ["github", "docs"] } }))),
            agent: Some(json!({ "mcpServers": { "disable": ["docs"] } })),
            mcp: Some(vec![("github", "config.capabilities.workspace")]),
            ..Case::default()
        },
        Case {
            name: "agent replaces the workspace",
            catalog: Some(ws(json!({ "mcpServers": { "enable": ["github", "docs"] } }))),
            agent: Some(json!({ "mcpServers": { "replace": ["db"] } })),
            mcp: Some(vec![("db", "agents.claude.capabilities")]),
            ..Case::default()
        },
        Case {
            name: "workflow narrows, node narrows further",
            agent: Some(json!({ "mcpServers": { "enable": ["github", "docs", "db"] } })),
            workflow: Some(json!({ "mcpServers": { "disable": ["db"] } })),
            node: Some(json!({ "mcpServers": { "disable": ["docs"] } })),
            mcp: Some(vec![("github", "agents.claude.capabilities")]),
            ..Case::default()
        },
        Case {
            name: "node replaces within the permitted set, and records itself as the source",
            agent: Some(json!({ "mcpServers": { "enable": ["github", "docs"] } })),
            node: Some(json!({ "mcpServers": { "replace": ["docs"] } })),
            mcp: Some(vec![("docs", "workflow.nodes.n.capabilities")]),
            ..Case::default()
        },
        Case {
            name: "node may replace with an empty set",
            servers: vec![legacy()],
            node: Some(json!({ "mcpServers": { "replace": [] } })),
            mcp: Some(vec![]),
            ..Case::default()
        },
        Case {
            name: "workflow opts in to what the agent lists as available",
            agent: Some(json!({ "mcpServers": { "available": ["db"] }, "skills": { "available": ["style"] } })),
            workflow: Some(json!({ "mcpServers": { "enable": ["db"] }, "skills": { "enable": ["style"] } })),
            mcp: Some(vec![("db", "workflow.capabilities")]),
            skills: Some(vec![("style", "workflow.capabilities")]),
            ..Case::default()
        },
        Case {
            name: "workspace 'available' is permitted too",
            catalog: Some(ws(json!({ "mcpServers": { "available": ["docs"] } }))),
            node: Some(json!({ "mcpServers": { "enable": ["docs"] } })),
            mcp: Some(vec![("docs", "workflow.nodes.n.capabilities")]),
            ..Case::default()
        },
        Case {
            name: "a node may disable a legacy inline server",
            servers: vec![legacy()],
            node: Some(json!({ "mcpServers": { "disable": ["inline"] } })),
            mcp: Some(vec![]),
            ..Case::default()
        },
        Case {
            name: "a workflow cannot turn on a catalog entry the agent was not given",
            workflow: Some(json!({ "mcpServers": { "enable": ["github"] } })),
            mcp: Some(vec![]),
            errors: vec![("workflow.capabilities.mcpServers.enable[0]", "not permitted")],
            ..Case::default()
        },
        Case {
            name: "a node cannot replace its way to more than the agent permits",
            agent: Some(json!({ "mcpServers": { "enable": ["github"] } })),
            node: Some(json!({ "mcpServers": { "replace": ["github", "db"] } })),
            mcp: Some(vec![("github", "agents.claude.capabilities")]),
            errors: vec![(
                "workflow.nodes.n.capabilities.mcpServers.replace[1]",
                "'db'.*not permitted",
            )],
            ..Case::default()
        },
        Case {
            name: "an agent's disable takes the workspace permission away",
            catalog: Some(ws(json!({ "mcpServers": { "enable": ["github"] } }))),
            agent: Some(json!({ "mcpServers": { "disable": ["github"] } })),
            workflow: Some(json!({ "mcpServers": { "enable": ["github"] } })),
            mcp: Some(vec![]),
            errors: vec![("workflow.capabilities.mcpServers.enable[0]", "not permitted")],
            ..Case::default()
        },
        Case {
            name: "an agent's replace drops the workspace's 'available' entries",
            catalog: Some(ws(json!({ "mcpServers": { "available": ["docs"] } }))),
            agent: Some(json!({ "mcpServers": { "replace": ["github"] } })),
            node: Some(json!({ "mcpServers": { "enable": ["docs"] } })),
            mcp: Some(vec![("github", "agents.claude.capabilities")]),
            errors: vec![("workflow.nodes.n.capabilities.mcpServers.enable[0]", "not permitted")],
            ..Case::default()
        },
        Case {
            name: "unknown references are refused with the field that names them",
            catalog: Some(ws(json!({ "skills": { "enable": ["nope"] } }))),
            node: Some(json!({ "mcpServers": { "disable": ["missing"] } })),
            errors: vec![
                (
                    "capabilities.workspace.skills.enable[0]",
                    "no skill 'nope' is defined in capabilities.skills",
                ),
                (
                    "workflow.nodes.n.capabilities.mcpServers.disable[0]",
                    "no MCP server 'missing'",
                ),
            ],
            ..Case::default()
        },
        Case {
            name: "duplicate references in one list",
            agent: Some(json!({ "mcpServers": { "enable": ["github", "github"] } })),
            mcp: Some(vec![]),
            errors: vec![("agents.claude.capabilities.mcpServers.enable[1]", "twice")],
            ..Case::default()
        },
        Case {
            name: "conflicting enable and disable in one scope",
            agent: Some(json!({ "skills": { "enable": ["review"], "disable": ["review"] } })),
            skills: Some(vec![]),
            errors: vec![(
                "agents.claude.capabilities.skills.disable",
                "both in 'enable' and 'disable'",
            )],
            ..Case::default()
        },
        Case {
            name: "replace cannot be combined with enable",
            agent: Some(json!({ "mcpServers": { "enable": ["github"] } })),
            workflow: Some(json!({ "mcpServers": { "replace": ["github"], "enable": ["github"] } })),
            mcp: Some(vec![("github", "agents.claude.capabilities")]),
            errors: vec![("workflow.capabilities.mcpServers", "cannot be combined")],
            ..Case::default()
        },
        Case {
            name: "an inline server named like a catalog entry is ambiguous",
            servers: vec![json!({ "name": "github", "command": "inline-mcp", "args": ["--x"], "env": { "A": "1" } })],
            mcp: Some(vec![]),
            errors: vec![("agents.claude.mcpServers[0]", "ambiguous")],
            ..Case::default()
        },
        Case {
            name: "two inline servers with one name",
            servers: vec![legacy(), legacy()],
            mcp: Some(vec![("inline", "agents.claude.mcpServers")]),
            errors: vec![("agents.claude.mcpServers[1]", "two MCP servers")],
            ..Case::default()
        },
        Case {
            name: "disabling something not enabled is a warning, not an error",
            agent: Some(json!({ "mcpServers": { "available": ["db"] } })),
            node: Some(json!({ "mcpServers": { "disable": ["db"] } })),
            mcp: Some(vec![]),
            warnings: vec!["'db' is not enabled at this point"],
            ..Case::default()
        },
    ];
    for case in &cases {
        let name = case.name;
        let ResolveCapabilitiesResult {
            manifest,
            errors,
            warnings,
        } = run(case);
        if let Some(want) = &case.mcp {
            let got: Vec<_> = manifest.mcp_servers.iter().map(|m| (&*m.id, &*m.source)).collect();
            assert_eq!(&got, want, "{name}");
        }
        if let Some(want) = &case.skills {
            let got: Vec<_> = manifest.skills.iter().map(|s| (&*s.id, &*s.source)).collect();
            assert_eq!(&got, want, "{name}");
        }
        assert_eq!(errors.len(), case.errors.len(), "{name}: {errors:?}");
        for (got, (path, message)) in errors.iter().zip(&case.errors) {
            assert_eq!(got.path, *path, "{name}");
            assert!(matches(message, &got.message), "{name}: {}", got.message);
        }
        assert_eq!(warnings.len(), case.warnings.len(), "{name}: {warnings:?}");
        for (got, message) in warnings.iter().zip(&case.warnings) {
            assert!(matches(message, &got.message), "{name}: {}", got.message);
        }
    }
}

#[test]
fn hands_legacy_and_catalog_servers_over_in_session_new_shape() {
    let result = run(&Case {
        catalog: Some(ws(json!({ "mcpServers": { "enable": ["github"] } }))),
        servers: vec![legacy()],
        ..Case::default()
    });
    let servers: Vec<_> = result.manifest.mcp_servers.iter().map(|m| &m.server).collect();
    assert_eq!(
        json!(servers),
        json!([{ "name": "github", "command": "gh-mcp", "args": [], "env": {} }, legacy()])
    );
}

fn with_skills(
    catalog: Value,
    enable: &[&str],
    digest: &dyn Fn(&str, &orrery_model::SkillDefinition) -> Result<String, String>,
) -> ResolveCapabilitiesResult {
    let catalog: CapabilitiesConfig = from_value(catalog).unwrap();
    let scope: AuthorityCapabilityScope = from_value(json!({ "skills": { "enable": enable } })).unwrap();
    resolve_capabilities(ResolveCapabilitiesInput {
        catalog: Some(&catalog),
        agent: AgentCapabilities {
            id: "claude",
            mcp_servers: &[],
            capabilities: Some(&scope),
        },
        skill_digest: Some(digest),
        ..ResolveCapabilitiesInput::default()
    })
}

#[test]
fn digests_the_selected_skills_only_and_refuses_a_digest_that_no_longer_matches_its_pin() {
    let asked = RefCell::new(Vec::new());
    let mut catalog = catalog();
    catalog["skills"]["style"] = json!({ "path": "s", "digest": format!("sha256:{}", "a".repeat(64)) });
    let found = format!("sha256:{}", "b".repeat(64));
    let result = with_skills(catalog, &["review", "style"], &|id, _| {
        asked.borrow_mut().push(id.to_owned());
        Ok(found.clone())
    });
    assert_eq!(*asked.borrow(), ["review", "style"]);
    let review = &result.manifest.skills[0];
    assert_eq!((&*review.id, review.version.as_deref()), ("review", Some("2")));
    assert_eq!(review.digest.as_ref(), Some(&found));
    let [CapabilityIssue { path, message }] = &*result.errors else {
        panic!("{:?}", result.errors)
    };
    assert_eq!(path, "capabilities.skills.style.digest");
    assert!(message.contains("pinned digest is sha256:a"), "{message}");
}

#[test]
fn reports_a_skill_that_cannot_be_read_under_the_catalog_entry() {
    let result = with_skills(catalog(), &["review"], &|_, _| {
        Err("skill path 'skills/review' does not exist".to_owned())
    });
    let [CapabilityIssue { path, message }] = &*result.errors else {
        panic!("{:?}", result.errors)
    };
    assert_eq!(path, "capabilities.skills.review");
    assert!(message.contains("not exist"), "{message}");
}

mod in_config_and_workflows {
    use std::rc::Rc;

    use orrery_core::config::parse_orrery_config;
    use orrery_core::workflow::{CapabilityCheck, Issues, ValidationContext, parse_workflow, validate_workflow};
    use orrery_model::workflow::ValidationIssue;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn parses_the_catalog_scopes_and_legacy_servers_together() {
        let config = parse_orrery_config(&json!({
            "capabilities": {
                "mcpServers": { "github": { "command": "gh-mcp" } },
                "skills": { "review": { "path": "skills/review" } },
                "workspace": { "mcpServers": { "enable": ["github"] } },
            },
            "agents": [{
                "id": "claude",
                "command": "x",
                "mcpServers": [legacy()],
                "capabilities": { "skills": { "available": ["review"] } },
            }],
        }))
        .unwrap();
        assert_eq!(
            json!(config.capabilities.unwrap().mcp_servers["github"]),
            json!({ "command": "gh-mcp", "args": [], "env": {} })
        );
        assert_eq!(
            json!(config.agents[0].capabilities),
            json!({ "skills": { "available": ["review"] } })
        );
    }

    #[test]
    fn refuses_a_config_whose_own_scopes_name_an_unknown_entry() {
        let error = parse_orrery_config(&json!({
            "capabilities": { "workspace": { "mcpServers": { "enable": ["github"] } } },
            "agents": [{ "id": "claude", "command": "x", "capabilities": { "skills": { "enable": ["nope"] } } }],
        }))
        .unwrap_err();
        let message = error.message();
        assert!(
            matches(r"no MCP server 'github'[\s\S]*no skill 'nope'", message),
            "{message}"
        );
    }

    #[test]
    fn refuses_unknown_keys_in_a_selection_rather_than_ignoring_them() {
        let error = parse_orrery_config(&json!({
            "agents": [{ "id": "claude", "command": "x", "capabilities": { "mcpServers": { "enabled": [] } } }],
        }))
        .unwrap_err();
        assert!(error.message().contains("Unrecognized key: \\\"enabled\\\""), "{error}");
        let error = parse_workflow(
            "
id: w
name: W
capabilities: { mcpServers: { available: [x] } }
start: s
nodes: { s: { type: start }, e: { type: end } }
edges: [{ from: s, to: e }]
",
            "<inline>",
        )
        .unwrap_err();
        assert_eq!(
            error.details().unwrap()["issues"],
            json!([{ "path": "capabilities.mcpServers", "message": "Unrecognized key: \"available\"" }])
        );
    }

    #[test]
    fn validates_each_agent_step_with_its_own_path_and_the_workflows_scope() {
        let definition = parse_workflow(
            "
id: w
name: W
capabilities: { mcpServers: { disable: [github] } }
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: claude, prompt: hi, capabilities: { skills: { enable: [review] } } }
  loop:
    type: loop
    mode: until
    condition: 'true'
    maxIterations: 1
    body:
      graph:
        start: s
        nodes:
          s: { type: start }
          b: { type: agent, agent: claude, prompt: hi }
          e: { type: end }
        edges: [{ from: s, to: b }, { from: b, to: e }]
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: loop }, { from: loop, to: e }]
",
            "<inline>",
        )
        .unwrap();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let same = || ValidationIssue::new("workflow(w).capabilities.mcpServers", "same for every step");
        let context = ValidationContext {
            check_capabilities: Some(Rc::new({
                let seen = seen.clone();
                move |check: &CapabilityCheck<'_>| {
                    seen.borrow_mut().push(json!({
                        "nodeId": check.node_id,
                        "nodePath": check.node_path,
                        "workflow": check.workflow,
                        "node": check.node,
                    }));
                    Issues {
                        errors: vec![same()],
                        warnings: vec![],
                    }
                }
            })),
            ..ValidationContext::default()
        };
        let result = validate_workflow(&definition, &context);
        assert_eq!(
            json!(*seen.borrow()),
            json!([
                {
                    "nodeId": "a",
                    "nodePath": "workflow(w).nodes.a",
                    "workflow": { "mcpServers": { "disable": ["github"] } },
                    "node": { "skills": { "enable": ["review"] } },
                },
                {
                    "nodeId": "b",
                    "nodePath": "workflow(w).nodes.loop.body.nodes.b",
                    "workflow": { "mcpServers": { "disable": ["github"] } },
                    "node": null,
                },
            ])
        );
        // A workflow-scope problem found at every step is reported once.
        assert_eq!(result.errors, [same()]);
    }
}
