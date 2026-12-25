//! What a workflow's steps resolve to, checked against a registry alone. From
//! packages/engine/test/capabilities.test.ts.

use std::rc::Rc;

use orrery_admission::capabilities::capability_checker;
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_base::{Json, JsonObject, json};
use orrery_contracts::agents::{AgentRegistry, AgentRegistryConfig};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{ValidationContext, ValidationResult, WorkflowRegistry, parse_workflow, validate_workflow};
use orrery_js::json::{stringify, to_value};
use orrery_model::{OrreryConfig, RunOverrides, WorkflowDefinition};
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot};
use pretty_assertions::assert_eq;

const FLOW: &str = "
id: flow
name: Flow
capabilities: { mcpServers: { disable: [files] } }
start: s
nodes:
  s: { type: start }
  plan: { type: agent, agent: { role: planner }, prompt: plan }
  build:
    type: agent
    agent: { role: planner }
    prompt: build
    capabilities: { mcpServers: { enable: [files] } }
  e: { type: end }
edges: [{ from: s, to: plan }, { from: plan, to: build }, { from: build, to: e }]
";

fn workflow(source: &str) -> WorkflowDefinition {
    parse_workflow(source, "workflow").unwrap()
}

fn registry(config: &OrreryConfig, config_dir: Option<String>) -> Rc<AgentRegistry> {
    let config = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    let clock = orrery_base::system_clock();
    Rc::new(AgentRegistry::from_config(config, clock, config_dir, orrery_hosts::create_host).unwrap())
}

/// The configuration of the test file's `setup`, with `workspace` as the catalog's.
fn material(workspace: Option<Json>) -> GenerationMaterial {
    let mut raw = json!({
        "capabilities": {
            "mcpServers": {
                "github": { "command": "gh-mcp", "env": { "GITHUB_TOKEN": "ghp_secretsecretsecretsecret" } },
                "db": { "command": "db-mcp" },
            },
            "skills": {},
        },
        "agents": [{
            "id": "claude",
            "command": "unused",
            "roles": ["planner"],
            "sessionMode": "per-step",
            "mcpServers": [
                { "name": "notes", "command": "notes-mcp", "env": { "NOTES_TOKEN": "notes-credential" } },
                { "name": "files", "command": "files-mcp" },
                { "name": "shell", "command": "shell-mcp" },
            ],
            "capabilities": { "mcpServers": { "available": ["github", "db"] } },
        }],
    });
    if let Some(workspace) = workspace {
        raw["capabilities"]["workspace"] = workspace;
    }
    let config = parse_orrery_config(&raw).unwrap();
    let agents = registry(&config, None);
    let mut workflows = WorkflowRegistry::default();
    workflows.register(workflow(FLOW));
    let snapshot = GenerationSnapshot {
        id: "gen".to_owned(),
        saved_revision: "rev".to_owned(),
        config,
        workflows: Vec::new(),
        workflow_definitions: None,
        templates: Vec::new(),
        workspace_inputs: None,
        runtime_binding: None,
        runtime_fingerprint: None,
        runtime_bootstrap_bound: None,
        runtime_hosts: None,
        effective_agents: None,
        effective_roles: None,
        plugin_restoration: None,
    };
    GenerationMaterial {
        snapshot: Rc::new(snapshot),
        agents,
        workflows: Rc::new(workflows),
        templates: Rc::new(TemplateRegistry::default()),
        executors: None,
    }
}

/// The step `a` of agent `claude`, with this `capabilities` field, as validation sees it.
fn validated(registry: &AgentRegistry, capabilities: &str) -> ValidationResult {
    let definition = workflow(&format!(
        "
id: w
name: W
start: s
nodes:
  s: {{ type: start }}
  a: {{ type: agent, agent: claude, prompt: hi, capabilities: {capabilities} }}
  e: {{ type: end }}
edges: [{{ from: s, to: a }}, {{ from: a, to: e }}]
"
    ));
    let context = ValidationContext {
        check_capabilities: Some(Rc::new(capability_checker(registry))),
        ..ValidationContext::default()
    };
    validate_workflow(&definition, &context)
}

#[test]
fn validates_a_workflow_against_the_registry_with_errors_under_the_node_and_no_warning_for_a_resolvable_skill() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("review.md"), "review carefully").unwrap();
    let config = parse_orrery_config(&json!({
        "capabilities": { "skills": { "review": { "path": "review.md" } } },
        "agents": [{ "id": "claude", "command": "x", "capabilities": { "skills": { "available": ["review"] } } }],
    }))
    .unwrap();
    let registry = registry(&config, Some(dir.path().to_str().unwrap().to_owned()));
    let result = validated(
        &registry,
        "{ skills: { enable: [review] }, mcpServers: { enable: [ghost] } }",
    );
    assert_eq!(result.errors.len(), 1, "{:?}", result.errors);
    let error = &result.errors[0];
    assert_eq!(error.path, "workflow(w).nodes.a.capabilities.mcpServers.enable[0]");
    assert!(error.message.contains("no MCP server 'ghost'"), "{}", error.message);
    // Whether a run may be given it, and whether its agent accepts it, is decided at session open.
    assert_eq!(result.warnings, []);
}

#[test]
fn names_a_reference_to_a_secret_bound_to_another_host_where_the_step_selects_the_server_by_id_only() {
    let config = parse_orrery_config(&json!({
        "hosts": [
            { "id": "local", "type": "local" },
            { "id": "box", "type": "ssh", "host": "box.example" },
        ],
        "secrets": {
            "here": { "host": "local", "provider": "env", "name": "HERE_TOKEN" },
            "there": { "host": "box", "provider": "env", "name": "THERE_TOKEN" },
        },
        "capabilities": {
            "mcpServers": {
                "near": { "command": "near-mcp", "env": { "TOKEN": { "secret": "here" } } },
                "far": { "command": "far-mcp", "env": { "TOKEN": { "secret": "there" }, "MODE": "plain" } },
            },
        },
        "agents": [{
            "id": "claude",
            "command": "x",
            "capabilities": { "mcpServers": { "available": ["near", "far"] } },
        }],
    }))
    .unwrap();
    let result = validated(&registry(&config, None), "{ mcpServers: { enable: [near, far] } }");
    let errors: Vec<_> = result
        .errors
        .iter()
        .map(|e| (e.path.as_str(), e.message.as_str()))
        .collect();
    assert_eq!(
        errors,
        [(
            "workflow(w).nodes.a.capabilities.mcpServers",
            "MCP server 'far' reads secret 'there' (TOKEN), which is bound to host 'box', but this step's agent runs on 'local'. A secret is only ever read on its own host"
        )]
    );
}

#[test]
fn provenance_records_ids_and_sources_per_step_and_never_a_command_argument_or_environment_value() {
    let made = material(Some(json!({ "mcpServers": { "enable": ["github"] } })));
    let flow = made.workflows.get("flow").unwrap();
    let none = JsonObject::new();
    let provenance = launch_provenance(&made, flow, &none, &none, None, false).unwrap();
    let selected: Vec<Json> = provenance
        .selections
        .iter()
        .map(|s| json!([s.node_id, to_value(&s.capabilities)]))
        .collect();
    let inherited = [
        json!({ "id": "github", "source": "config.capabilities.workspace" }),
        json!({ "id": "notes", "source": "agents.claude.mcpServers" }),
        json!({ "id": "shell", "source": "agents.claude.mcpServers" }),
    ];
    let mut build = inherited.to_vec();
    build.push(json!({ "id": "files", "source": "workflow.nodes.build.capabilities" }));
    assert_eq!(
        selected,
        [
            json!(["plan", { "mcpServers": inherited, "skills": [] }]),
            json!(["build", { "mcpServers": build, "skills": [] }]),
        ]
    );
    let text = stringify(&to_value(&provenance));
    for leak in ["gh-mcp", "ghp_secret", "GITHUB_TOKEN", "notes-mcp", "notes-credential"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
}

#[test]
fn a_preview_shows_a_catalog_server_that_a_launch_would_refuse_with_the_scope_that_chose_it() {
    let made = material(None);
    let flow = workflow(&FLOW.replace("enable: [files]", "enable: [github]"));
    let none = JsonObject::new();
    let preview = launch_provenance(&made, &flow, &none, &none, None, false).unwrap();
    let build = preview.selections.iter().find(|s| s.node_id == "build").unwrap();
    let servers = &build.capabilities.as_ref().unwrap().mcp_servers;
    let github = servers.iter().find(|server| server.id == "github").unwrap();
    assert_eq!(github.source, "workflow.nodes.build.capabilities");
}

#[test]
fn catalog_server_credentials_are_configured_secrets_to_redact() {
    let secrets = configured_generation_secrets(&material(None));
    assert!(
        secrets.contains(&"ghp_secretsecretsecretsecret".to_owned()),
        "{secrets:?}"
    );
}

#[test]
fn a_role_override_view_keeps_the_agents_catalog() {
    let registry = material(None).agents;
    let overrides = RunOverrides {
        roles: Some([("planner".to_owned(), "claude".to_owned())].into_iter().collect()),
        ..RunOverrides::default()
    };
    let view = registry.with_overrides(Some(&overrides));
    assert!(Rc::ptr_eq(
        &view.capabilities().catalog,
        &registry.capabilities().catalog
    ));
}
