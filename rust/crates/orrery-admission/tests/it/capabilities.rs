//! From packages/engine/test/capabilities.test.ts: scoped capabilities (#335) in validation, launch
//! preflight and launch provenance. Its cases about skill files are in skills.rs.

use std::fs;
use std::rc::Rc;

use orrery_admission::capabilities::{capability_checker, preflight_capabilities};
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, json};
use orrery_contracts::agents::{AgentRegistry, AgentRegistryConfig};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{ValidationContext, WorkflowRegistry, parse_workflow, validate_workflow};
use orrery_js::json::{from_value, to_value};
use orrery_model::{OrreryConfig, RunOverrides, RunProvenance, WorkflowDefinition};
use orrery_run::generation::GenerationMaterial;
use orrery_testkit::TempWorkspace;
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

/// A nested graph is part of its workflow's file; a registered child workflow is not.
const NESTED: &str = "
id: nested
name: Nested
capabilities: { mcpServers: { disable: [files] } }
start: s
nodes:
  s: { type: start }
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
          a: { type: agent, agent: claude, prompt: a }
          g: { type: gate, question: go on? }
          b: { type: agent, agent: claude, prompt: b, capabilities: { mcpServers: { disable: [shell] } } }
          e: { type: end }
        edges: [{ from: s, to: a }, { from: a, to: g }, { from: g, to: b }, { from: b, to: e }]
  sub: { type: subworkflow, workflow: plain }
  e: { type: end }
edges: [{ from: s, to: loop }, { from: loop, to: sub }, { from: sub, to: e }]
";

fn workflow(yaml: &str) -> WorkflowDefinition {
    parse_workflow(yaml, "<inline>").unwrap()
}

fn flow_enabling(server: &str) -> WorkflowDefinition {
    workflow(&FLOW.replace("enable: [files]", &format!("enable: [{server}]")))
}

fn catalog() -> Json {
    json!({
        "mcpServers": {
            "github": { "command": "gh-mcp", "env": { "GITHUB_TOKEN": "ghp_secretsecretsecretsecret" } },
            "db": { "command": "db-mcp" },
        },
        "skills": {},
    })
}

fn inline_servers() -> Json {
    json!([
        { "name": "notes", "command": "notes-mcp", "env": { "NOTES_TOKEN": "notes-credential" } },
        { "name": "files", "command": "files-mcp" },
        { "name": "shell", "command": "shell-mcp" },
    ])
}

/// The configuration most cases use, with `changes` over it.
fn config(changes: Json) -> OrreryConfig {
    let mut raw = json!({
        "capabilities": catalog(),
        "agents": [{
            "id": "claude",
            "command": "unused",
            "roles": ["planner"],
            "sessionMode": "per-step",
            "mcpServers": inline_servers(),
            "capabilities": { "mcpServers": { "available": ["github", "db"] } },
        }],
    });
    for (field, value) in changes.as_object().unwrap() {
        raw[field] = value.clone();
    }
    parse_orrery_config(&raw).unwrap()
}

fn registry_in(config: &OrreryConfig, dir: Option<String>) -> Rc<AgentRegistry> {
    let config = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    let clock = orrery_base::system_clock();
    Rc::new(AgentRegistry::from_config(config, clock, dir, orrery_hosts::create_host).unwrap())
}

fn registry(config: &OrreryConfig) -> Rc<AgentRegistry> {
    registry_in(config, None)
}

fn material(config: OrreryConfig) -> GenerationMaterial {
    let snapshot = json!({
        "id": "gen", "savedRevision": "rev", "config": to_value(&config), "workflows": [], "templates": [],
    });
    GenerationMaterial {
        snapshot: Rc::new(from_value(snapshot).unwrap()),
        agents: registry(&config),
        workflows: Rc::new(WorkflowRegistry::default()),
        templates: Rc::new(TemplateRegistry::default()),
        executors: None,
    }
}

fn provenance(config: OrreryConfig, definition: &WorkflowDefinition) -> RunProvenance {
    let nothing = JsonObject::new();
    launch_provenance(&material(config), definition, &nothing, &nothing, None, false).unwrap()
}

/// What a launch without a use decision for catalog servers and skills answers.
fn refusal(registry: &AgentRegistry, definition: &WorkflowDefinition) -> OrreryError {
    let refused = preflight_capabilities(registry, definition, false).unwrap_err();
    assert_eq!(*refused.code(), ErrorCode::ConfigInvalid);
    refused
}

/// Whether the message holds the parts, in their order.
#[track_caller]
fn assert_mentions(message: &str, parts: &[&str]) {
    let mut rest = message;
    for part in parts {
        let Some((_, after)) = rest.split_once(part) else {
            panic!("no {part:?} in its place in {message:?}");
        };
        rest = after;
    }
}

#[test]
fn refuses_a_step_that_reaches_outside_the_agents_permitted_set() {
    let config = config(json!({
        "agents": [{ "id": "claude", "command": "x", "roles": ["planner"], "mcpServers": inline_servers() }],
    }));
    let refused = refusal(&registry(&config), &flow_enabling("github"));
    assert_mentions(
        refused.message(),
        &[
            "step 'build'",
            "workflow.nodes.build.capabilities.mcpServers.enable[0]",
            "not permitted",
        ],
    );
}

#[test]
fn refuses_a_permitted_catalog_server_where_there_is_no_use_decision_and_names_it() {
    let config = config(json!({}));
    let definition = flow_enabling("github");
    let refused = refusal(&registry(&config), &definition);
    assert_mentions(
        refused.message(),
        &[
            "workflow.nodes.build.capabilities.mcpServers: selects catalog MCP server 'github'",
            "no server-verified use check",
        ],
    );
    // The preview still shows what it would be, with the scope that chose it.
    let preview = provenance(config, &definition);
    let build = preview.selections.iter().find(|step| step.node_id == "build").unwrap();
    let servers = to_value(&build.capabilities.as_ref().unwrap().mcp_servers);
    let github = json!({ "id": "github", "source": "workflow.nodes.build.capabilities" });
    assert!(servers.as_array().unwrap().contains(&github), "{servers}");
}

#[test]
fn refuses_a_step_that_selects_a_skill_where_there_is_no_use_decision_and_names_it() {
    let dir = TempWorkspace::new();
    let skill = dir.write("review.md", "review carefully");
    let mut capabilities = catalog();
    capabilities["skills"] = json!({ "review": { "path": skill.to_str(), "version": "1" } });
    let config = config(json!({
        "capabilities": capabilities,
        "agents": [{
            "id": "claude",
            "command": "x",
            "roles": ["planner"],
            "capabilities": { "skills": { "enable": ["review"] } },
        }],
    }));
    let refused = refusal(&registry(&config), &workflow(FLOW));
    assert_mentions(
        refused.message(),
        &["selects skill 'review', and this daemon has no server-verified use check"],
    );
}

#[test]
fn decides_permission_by_the_agent_a_role_override_selects() {
    let config = config(json!({
        "agents": [
            {
                "id": "claude",
                "command": "x",
                "roles": ["planner"],
                "mcpServers": inline_servers(),
                "capabilities": { "mcpServers": { "available": ["github"] } },
            },
            { "id": "codex", "command": "y", "mcpServers": inline_servers() },
        ],
    }));
    let registry = registry(&config);
    let definition = flow_enabling("github");
    // claude permits github (refused only because there is no use decision)...
    let refused = refusal(&registry, &definition);
    assert_mentions(refused.message(), &["no server-verified use check"]);
    // ...while a caller who overrides the role to codex gets codex's ceiling, which does not.
    let overrides = RunOverrides {
        roles: Some([("planner".to_owned(), "codex".to_owned())].into_iter().collect()),
        ..RunOverrides::default()
    };
    let refused = refusal(&registry.with_overrides(Some(&overrides)), &definition);
    assert_mentions(refused.message(), &["agent 'codex' is not permitted"]);
}

#[test]
fn validates_a_workflow_against_the_registry() {
    let dir = TempWorkspace::new();
    fs::write(dir.join("review.md"), "review carefully").unwrap();
    let config = parse_orrery_config(&json!({
        "capabilities": { "skills": { "review": { "path": "review.md" } } },
        "agents": [{
            "id": "claude",
            "command": "x",
            "capabilities": { "skills": { "available": ["review"] } },
        }],
    }));
    let registry = registry_in(&config.unwrap(), dir.path().to_str().map(str::to_owned));
    let definition = workflow(
            "
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: claude, prompt: hi, capabilities: { skills: { enable: [review] }, mcpServers: { enable: [ghost] } } }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
",
        );
    let context = ValidationContext {
        check_capabilities: Some(Rc::new(capability_checker(&registry))),
        ..ValidationContext::default()
    };
    let result = validate_workflow(&definition, &context);
    let [error] = &result.errors[..] else {
        panic!("{:?}", result.errors);
    };
    assert_eq!(error.path, "workflow(w).nodes.a.capabilities.mcpServers.enable[0]");
    assert_mentions(&error.message, &["no MCP server 'ghost'"]);
    // Whether a run may be given it, and whether its agent accepts it, is decided at session open.
    assert_eq!(result.warnings, []);
}

/// #182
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
    }));
    let registry = registry(&config.unwrap());
    let definition = workflow(
        "
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: claude, prompt: hi, capabilities: { mcpServers: { enable: [near, far] } } }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
",
    );
    let context = ValidationContext {
        check_capabilities: Some(Rc::new(capability_checker(&registry))),
        ..ValidationContext::default()
    };
    let errors: Vec<_> = validate_workflow(&definition, &context)
        .errors
        .into_iter()
        .map(|error| (error.path, error.message))
        .collect();
    let message = "MCP server 'far' reads secret 'there' (TOKEN), which is bound to host 'box', but this step's agent runs on 'local'. A secret is only ever read on its own host";
    assert_eq!(
        errors,
        [("workflow(w).nodes.a.capabilities.mcpServers".into(), message.into())]
    );
}

#[test]
fn previews_nested_steps_under_qualified_ids() {
    let preview: Vec<_> = provenance(config(json!({})), &workflow(NESTED))
        .selections
        .into_iter()
        .map(|step| {
            let servers = step.capabilities.unwrap().mcp_servers;
            (step.node_id, servers.into_iter().map(|server| server.id).collect())
        })
        .collect::<Vec<(String, Vec<String>)>>();
    let expected = [("loop::a", vec!["notes", "shell"]), ("loop::b", vec!["notes"])];
    assert_eq!(to_value(&preview), to_value(&expected));
}

#[test]
fn records_ids_and_sources_per_step_and_never_a_command_argument_or_environment_value() {
    let mut capabilities = catalog();
    capabilities["workspace"] = json!({ "mcpServers": { "enable": ["github"] } });
    let provenance = provenance(config(json!({ "capabilities": capabilities })), &workflow(FLOW));
    let selections: Vec<_> = provenance
        .selections
        .iter()
        .map(|step| json!([step.node_id, to_value(&step.capabilities)]))
        .collect();
    let shared = [
        json!({ "id": "github", "source": "config.capabilities.workspace" }),
        json!({ "id": "notes", "source": "agents.claude.mcpServers" }),
        json!({ "id": "shell", "source": "agents.claude.mcpServers" }),
    ];
    let own = json!({ "id": "files", "source": "workflow.nodes.build.capabilities" });
    let build: Vec<_> = shared.iter().cloned().chain([own]).collect();
    assert_eq!(
        selections,
        [
            json!(["plan", { "mcpServers": shared, "skills": [] }]),
            json!(["build", { "mcpServers": build, "skills": [] }]),
        ]
    );
    let text = orrery_js::json::stringify(&provenance);
    for leak in ["gh-mcp", "ghp_secret", "GITHUB_TOKEN", "notes-mcp", "notes-credential"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
}

#[test]
fn treats_catalog_server_credentials_as_configured_secrets_to_redact() {
    let secrets = configured_generation_secrets(&material(config(json!({}))));
    assert!(
        secrets.iter().any(|secret| secret == "ghp_secretsecretsecretsecret"),
        "{secrets:?}"
    );
}

#[test]
fn keeps_the_agents_registry_catalog_on_a_role_override_view() {
    let registry = registry(&config(json!({})));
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
