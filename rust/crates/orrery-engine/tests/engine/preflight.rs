//! What a launch refuses before any run is written: a step's scoped capabilities (#335). From
//! packages/engine/test/capabilities.test.ts; the cases without an orchestrator are in
//! orrery-admission.

use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentRegistryConfig};
use orrery_core::config::parse_orrery_config;
use orrery_model::RunOverrides;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_testkit::agents::ScriptedHost;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Engine, starting, workflow};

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

/// The agents and the catalog of a configuration, on a host that runs nothing.
pub fn registry(config: &Json) -> Rc<AgentRegistry> {
    let config = parse_orrery_config(config).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        roles: config.roles,
        capabilities: config.capabilities,
        secrets: config.secrets,
    };
    let host = |_| -> Rc<dyn orrery_contracts::agents::AgentHost> { ScriptedHost::new(async |_| {}) };
    Rc::new(AgentRegistry::from_config(config, system_clock(), None, host).unwrap())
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

/// The agent `claude` of the test file's `setup`: its own servers, and the catalog's permitted.
fn claude() -> Json {
    json!({
        "id": "claude",
        "command": "unused",
        "roles": ["planner"],
        "sessionMode": "per-step",
        "mcpServers": inline_servers(),
        "capabilities": { "mcpServers": { "available": ["github", "db"] } },
    })
}

fn engine(config: &Json, source: &str) -> Engine {
    let agents = registry(config);
    Engine::with([workflow(source)], |options| options.agents = agents)
}

/// The refusal of a launch, which leaves no run behind.
async fn refused(engine: &Engine) -> OrreryError {
    let error = engine
        .orchestrator
        .start_run(starting("flow", json!({})), None)
        .await
        .unwrap_err();
    assert_eq!(engine.orchestrator.list_runs().await.unwrap(), Vec::<String>::new());
    assert_eq!(*error.code(), ErrorCode::ConfigInvalid);
    error
}

/// That `text` has each of `parts`, one after another.
#[track_caller]
fn assert_reads(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        let Some(at) = rest.find(part) else {
            panic!("{part:?} is not where it should be in {text:?}")
        };
        rest = &rest[at + part.len()..];
    }
}

#[test]
fn refuses_a_step_that_reaches_outside_the_agents_permitted_set_writing_nothing() {
    local(async {
        let agent = json!({ "id": "claude", "command": "x", "roles": ["planner"], "mcpServers": inline_servers() });
        let config = json!({ "capabilities": catalog(), "agents": [agent] });
        let engine = engine(&config, &FLOW.replace("enable: [files]", "enable: [github]"));
        let path = "workflow.nodes.build.capabilities.mcpServers.enable[0]";
        assert_reads(
            refused(&engine).await.message(),
            &["step 'build'", path, "not permitted"],
        );
    });
}

#[test]
fn refuses_a_permitted_catalog_server_where_there_is_no_use_decision_and_names_it() {
    local(async {
        let config = json!({ "capabilities": catalog(), "agents": [claude()] });
        let engine = engine(&config, &FLOW.replace("enable: [files]", "enable: [github]"));
        let selects = "workflow.nodes.build.capabilities.mcpServers: selects catalog MCP server 'github'";
        assert_reads(
            refused(&engine).await.message(),
            &[selects, "no server-verified use check"],
        );
    });
}

#[test]
fn refuses_a_step_that_selects_a_skill_where_there_is_no_use_decision_and_names_it() {
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.md");
        std::fs::write(&path, "review carefully").unwrap();
        let mut catalog = catalog();
        catalog["skills"] = json!({ "review": { "path": path, "version": "1" } });
        let config = json!({
            "capabilities": catalog,
            "agents": [{
                "id": "claude",
                "command": "x",
                "roles": ["planner"],
                "capabilities": { "skills": { "enable": ["review"] } },
            }],
        });
        let engine = engine(&config, FLOW);
        // The workflow turns `files` off, which this agent never had: that is not what is refused.
        let selects = "selects skill 'review', and this daemon has no server-verified use check";
        assert_reads(refused(&engine).await.message(), &[selects]);
    });
}

#[test]
fn decides_permission_by_the_agent_a_role_override_selects() {
    local(async {
        let mut claude = claude();
        claude["capabilities"] = json!({ "mcpServers": { "available": ["github"] } });
        let codex = json!({ "id": "codex", "command": "y", "mcpServers": inline_servers() });
        let config = json!({ "capabilities": catalog(), "agents": [claude, codex] });
        let engine = engine(&config, &FLOW.replace("enable: [files]", "enable: [github]"));
        let validate = async |options: StartRunOptions| {
            let validated = engine.orchestrator.validate_start_run(&options, None).await;
            validated.err().expect("a refusal").message().to_owned()
        };
        // claude permits github (refused only because this orchestrator has no use decision)...
        let message = validate(starting("flow", json!({}))).await;
        assert_reads(&message, &["no server-verified use check"]);
        // ...while a caller who overrides the role to codex gets codex's ceiling, which does not.
        let overrides = RunOverrides {
            roles: Some([("planner".to_owned(), "codex".to_owned())].into_iter().collect()),
            ..RunOverrides::default()
        };
        let overridden = StartRunOptions {
            overrides: Some(overrides),
            ..starting("flow", json!({}))
        };
        assert_reads(&validate(overridden).await, &["agent 'codex' is not permitted"]);
    });
}
