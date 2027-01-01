//! The checks of a launch and of a session open: what each agent step resolves to, what cannot be
//! given to it, and the secrets it names.

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_contracts::agents::AgentRegistry;
use orrery_core::workflow::{CapabilityCheck, Issues};
use orrery_model::capabilities::{
    AgentCapabilities, CapabilityIssue, NarrowingScope, ResolveCapabilitiesInput, ResolveCapabilitiesResult,
    resolve_capabilities,
};
use orrery_model::secrets::secret_refs;
use orrery_model::workflow::{Graph, ValidationIssue};
use orrery_model::{
    AgentSelector, AgentSpec, AgentType, CapabilityScope, DecisionSource, NodeDef, SecretsConfig, SubworkflowRef,
    WorkflowDefinition,
};

use super::skills::skill_digest;

/// The `capabilities` field of the agent instruction a node carries, if it has one, and where in the
/// node that instruction is.
pub fn node_capability_scope(node: Option<&NodeDef>) -> (Option<&CapabilityScope>, &'static str) {
    match node {
        Some(NodeDef::Agent(node)) => (node.capabilities.as_ref(), ""),
        Some(NodeDef::Decision(node)) => match &node.source {
            DecisionSource::Agent(source) => (source.capabilities.as_ref(), ".source"),
            _ => (None, ""),
        },
        _ => (None, ""),
    }
}

/// One agent step, as the configuration and the workflow have it.
#[derive(Clone, Copy)]
pub struct NodeCapabilityInput<'a> {
    pub registry: &'a AgentRegistry,
    pub agent: &'a AgentSpec,
    pub workflow: Option<&'a CapabilityScope>,
    pub node_id: &'a str,
    pub node: Option<&'a CapabilityScope>,
    /// Prefix for the node's issue paths; `workflow.nodes.<id>` by default.
    pub node_path: Option<&'a str>,
    /// `workflow` by default.
    pub workflow_path: Option<&'a str>,
    /// Hash selected skills (true everywhere a run is involved).
    pub digests: bool,
}

/// Resolve one agent step. The single entry point all callers share.
pub fn resolve_node_capabilities(input: NodeCapabilityInput<'_>) -> ResolveCapabilitiesResult {
    let from = input.registry.capabilities();
    let own_path = format!("workflow.nodes.{}", input.node_id);
    // The source names the node, not the path validation printed, so every caller records the same one.
    let source = format!("{own_path}.capabilities");
    let digest = |_: &str, skill: &orrery_model::SkillDefinition| {
        skill_digest(&skill.path, from.base_dir.as_deref()).map_err(|refusal| refusal.error)
    };
    resolve_capabilities(ResolveCapabilitiesInput {
        catalog: Some(&from.catalog),
        agent: AgentCapabilities {
            id: &input.agent.id,
            mcp_servers: &input.agent.mcp_servers,
            capabilities: input.agent.capabilities.as_ref(),
        },
        workflow: Some(NarrowingScope::workflow(
            input.workflow_path.unwrap_or("workflow"),
            input.workflow,
        )),
        node: Some(NarrowingScope {
            path: input.node_path.unwrap_or(&own_path),
            source: &source,
            scope: input.node,
        }),
        skill_digest: if input.digests { Some(&digest) } else { None },
    })
}

/// What a step's resolved set needs that this orchestrator cannot give a session.
///
/// Catalog MCP servers and skills (#337) are given to a session only through the server-verified use
/// decision (the run owner's `capabilities` grant). A caller with no such decision (`catalog` false)
/// refuses them. Whether the host has each server's command, and whether the agent accepts skills, is
/// checked when the session opens.
///
/// The agent's own legacy inline `mcpServers` need neither: config authority put them on it.
pub fn delivery_issues(result: &ResolveCapabilitiesResult, node_path: &str, catalog: bool) -> Vec<CapabilityIssue> {
    if catalog {
        return Vec::new();
    }
    let mut issues = Vec::new();
    let servers: Vec<&str> = result
        .manifest
        .mcp_servers
        .iter()
        .filter(|server| server.catalog)
        .map(|server| server.id.as_str())
        .collect();
    if !servers.is_empty() {
        let (s, them) = plural(&servers);
        issues.push(CapabilityIssue {
            path: format!("{node_path}.capabilities.mcpServers"),
            message: format!(
                "selects catalog MCP server{s} {}, and this daemon has no server-verified use check to give {them} to a session with. Run it through a daemon or an admitted run, or define the server inline on the agent",
                quoted(&servers)
            ),
        });
    }
    let skills: Vec<&str> = result.manifest.skills.iter().map(|skill| skill.id.as_str()).collect();
    if !skills.is_empty() {
        let (s, them) = plural(&skills);
        issues.push(CapabilityIssue {
            path: format!("{node_path}.capabilities.skills"),
            message: format!(
                "selects skill{s} {}, and this daemon has no server-verified use check to give {them} to a session with. Run it through a daemon or an admitted run",
                quoted(&skills)
            ),
        });
    }
    issues
}

fn quoted(ids: &[&str]) -> String {
    let quoted: Vec<String> = ids.iter().map(|id| format!("'{id}'")).collect();
    quoted.join(", ")
}

fn plural(ids: &[&str]) -> (&'static str, &'static str) {
    if ids.len() > 1 { ("s", "them") } else { ("", "it") }
}

/// The refusal a launch or a session open gives for a step whose capabilities do not resolve.
pub fn capability_refusal(node_id: &str, issues: &[CapabilityIssue]) -> OrreryError {
    let listed: Vec<String> = issues
        .iter()
        .take(3)
        .map(|issue| format!("{}: {}", issue.path, issue.message))
        .collect();
    let more = match issues.len().saturating_sub(3) {
        0 => String::new(),
        more => format!("; and {more} more"),
    };
    let message = format!(
        "capabilities for step '{node_id}' do not resolve: {}{more}",
        listed.join("; ")
    );
    OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(json!({ "nodeId": node_id, "errors": issues }))
}

/// `ValidationContext::check_capabilities` over a registry: a step that cannot run is a warning at
/// load.
pub fn capability_checker(registry: &AgentRegistry) -> impl Fn(&CapabilityCheck<'_>) -> Issues + '_ {
    |check| {
        let Ok(resolved) = registry.resolve(check.agent) else {
            return Issues::default();
        };
        let result = resolve_node_capabilities(NodeCapabilityInput {
            registry,
            agent: &resolved.agent,
            workflow: check.workflow,
            node_id: check.node_id,
            node: check.node,
            node_path: Some(check.node_path),
            workflow_path: Some(check.workflow_path),
            digests: true,
        });
        let secrets = catalog_secret_host_issues(&result, &registry.secrets(), resolved.host.id(), check.node_path);
        let undelivered = delivery_issues(&result, check.node_path, true);
        let issues = |list: Vec<CapabilityIssue>, more: Vec<CapabilityIssue>| {
            list.into_iter()
                .chain(more)
                .map(|issue| ValidationIssue::new(issue.path, issue.message))
                .collect()
        };
        Issues {
            errors: issues(result.errors, secrets),
            warnings: issues(result.warnings, undelivered),
        }
    }
}

/// A catalog MCP server runs wherever the agent given it runs, so config validation cannot say
/// whether its secret references can be read there (`validate_secret_references` checks only that
/// each names a secret). Once a step puts the server on an agent, the host is known: a reference to a
/// secret bound to another host would refuse the session when the step opens it (#336), so say so
/// where the step selects it. Ids only: a secret's value is never read here.
pub fn catalog_secret_host_issues(
    result: &ResolveCapabilitiesResult,
    secrets: &SecretsConfig,
    host_id: &str,
    node_path: &str,
) -> Vec<CapabilityIssue> {
    let mut issues = Vec::new();
    for entry in result.manifest.mcp_servers.iter().filter(|entry| entry.catalog) {
        for (name, reference) in secret_refs(&entry.server.env) {
            let Some(bound) = secrets.get(&reference.secret).map(|secret| secret.host()) else {
                continue;
            };
            if bound == host_id {
                continue;
            }
            issues.push(CapabilityIssue {
                path: format!("{node_path}.capabilities.mcpServers"),
                message: format!(
                    "MCP server '{}' reads secret '{}' ({name}), which is bound to host '{bound}', but this step's agent runs on '{host_id}'. A secret is only ever read on its own host",
                    entry.id, reference.secret
                ),
            });
        }
    }
    issues
}

/// One agent instruction (an agent node, or an agent decision's source) anywhere in a definition.
#[derive(Clone, Debug)]
pub struct AgentInstruction<'a> {
    /// The node's id inside its own graph: what the step runs as.
    pub node_id: &'a str,
    /// Unique across the definition: the node id, prefixed for a nested graph by the inline path a
    /// child run's workflow id carries (`loop::build`, `fan::branch::review`).
    pub qualified_id: String,
    pub node_path: String,
    pub agent: &'a AgentSelector,
    pub template: Option<&'a str>,
    pub scope: Option<&'a CapabilityScope>,
    /// An agent node's `secretEnv` (#363): environment variable to `secret` launch input.
    pub secret_env: Option<&'a indexmap::IndexMap<String, String>>,
}

/// Every agent instruction in a definition, nested inline graphs included (not subworkflow refs).
pub fn agent_instructions<'a>(graph: impl Into<Graph<'a>>) -> Vec<AgentInstruction<'a>> {
    let mut out = Vec::new();
    collect(graph.into(), "workflow", "", &mut out);
    out
}

fn collect<'a>(graph: Graph<'a>, prefix: &str, inline: &str, out: &mut Vec<AgentInstruction<'a>>) {
    for (node_id, node) in graph.nodes {
        let path = format!("{prefix}.nodes.{node_id}");
        let qualified_id = if inline.is_empty() {
            node_id.clone()
        } else {
            [inline, node_id].join(orrery_core::INLINE_SEP)
        };
        match node {
            NodeDef::Agent(node) => out.push(AgentInstruction {
                node_id,
                qualified_id,
                node_path: path,
                agent: &node.agent,
                template: node.template.as_deref(),
                scope: node.capabilities.as_ref(),
                secret_env: node.secret_env.as_ref(),
            }),
            NodeDef::Decision(node) => {
                if let DecisionSource::Agent(source) = &node.source {
                    out.push(AgentInstruction {
                        node_id,
                        qualified_id,
                        node_path: format!("{path}.source"),
                        agent: &source.agent,
                        template: source.template.as_deref(),
                        scope: source.capabilities.as_ref(),
                        secret_env: None,
                    });
                }
            }
            NodeDef::Loop(node) => {
                if let SubworkflowRef::Graph(body) = &node.body {
                    collect((&body.graph).into(), &format!("{path}.body"), &qualified_id, out);
                }
            }
            NodeDef::Parallel(node) => {
                if let Some(SubworkflowRef::Graph(body)) = node.for_each.as_ref().and_then(|each| each.body.as_ref()) {
                    let path = format!("{path}.forEach.body");
                    collect((&body.graph).into(), &path, &qualified_id, out);
                }
                for (branch, reference) in node.branches.iter().flatten() {
                    if let SubworkflowRef::Graph(body) = reference {
                        let path = format!("{path}.branches.{branch}");
                        let inline = [qualified_id.as_str(), branch].join(orrery_core::INLINE_SEP);
                        collect((&body.graph).into(), &path, &inline, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Launch preflight: every agent step in the definition, under the run's role overrides, must resolve
/// and be deliverable. Fails with the first step's refusal, naming its fields.
pub fn preflight_capabilities(registry: &AgentRegistry, def: &WorkflowDefinition, catalog: bool) -> Result<()> {
    let workflow = def.capabilities.as_ref().map(CapabilityScope::from);
    for step in agent_instructions(def) {
        if !registry.can_resolve(step.agent) {
            continue;
        }
        let resolved = registry.resolve(step.agent)?;
        let result = resolve_node_capabilities(NodeCapabilityInput {
            registry,
            agent: &resolved.agent,
            workflow: workflow.as_ref(),
            node_id: step.node_id,
            node: step.scope,
            node_path: Some(&step.node_path),
            workflow_path: None,
            digests: true,
        });
        let mut issues = delivery_issues(&result, &step.node_path, catalog);
        issues.splice(0..0, result.errors);
        if !issues.is_empty() {
            return Err(capability_refusal(step.node_id, &issues));
        }
    }
    Ok(())
}

/// Before anything is written (#363): every step's `secretEnv` names a `secret` launch input whose
/// value is a configured secret, bound to the host that step's agent runs on, with a use check to
/// deliver it under, and an agent that starts a session here (not one that delegates to another
/// daemon). Metadata only: nothing is read.
pub fn preflight_secret_inputs(
    registry: &AgentRegistry,
    def: &WorkflowDefinition,
    vars: &JsonObject,
    has_use_check: bool,
) -> Result<()> {
    let catalog = registry.secrets();
    for step in agent_instructions(def) {
        let Some(secret_env) = step.secret_env else { continue };
        if !registry.can_resolve(step.agent) {
            continue;
        }
        let agent = registry.resolve(step.agent)?.agent;
        let refuse = |message: String, variable: &str, more: Json| {
            let mut details = json!({ "nodeId": step.node_id, "variable": variable });
            if let (Json::Object(details), Json::Object(more)) = (&mut details, more) {
                details.extend(more);
            }
            Err(
                OrreryError::new(ErrorCode::ConfigInvalid, format!("step '{}' {message}", step.node_id))
                    .with_details(details),
            )
        };
        for (name, input) in secret_env {
            if agent.r#type == AgentType::OrreryDaemon {
                return refuse(
                    "hands its agent secret environment variables, which a step delegated to another daemon cannot take"
                        .to_owned(),
                    name,
                    json!({ "reason": "unsupported" }),
                );
            }
            let Some(id) = vars.get(input).and_then(Json::as_str) else {
                return refuse(
                    format!("maps {name} to launch input '{input}', which names no secret"),
                    name,
                    json!({ "input": input, "reason": "missing" }),
                );
            };
            let because = |reason: &str| json!({ "input": input, "secret": id, "reason": reason });
            let Some(definition) = catalog.get(id) else {
                return refuse(
                    format!("maps {name} to secret '{id}', which is not configured"),
                    name,
                    because("not-found"),
                );
            };
            if definition.host() != agent.host_id {
                return refuse(
                    format!(
                        "maps {name} to secret '{id}', which is bound to host '{}', but agent '{}' runs on '{}'",
                        definition.host(),
                        agent.id,
                        agent.host_id
                    ),
                    name,
                    because("wrong-host"),
                );
            }
            if !has_use_check {
                return refuse(
                    format!(
                        "maps {name} to secret '{id}', and this daemon has no server-verified use check to deliver it with yet"
                    ),
                    name,
                    because("unauthorized"),
                );
            }
        }
    }
    Ok(())
}

/// Launch preflight without a secret use check (#336): an agent step whose agent (its own env or an
/// inline MCP server's) uses a secret reference cannot be given it, so the launch is refused, naming
/// the step and the references, rather than failing at the step.
pub fn preflight_secret_references(registry: &AgentRegistry, def: &WorkflowDefinition) -> Result<()> {
    for step in agent_instructions(def) {
        if !registry.can_resolve(step.agent) {
            continue;
        }
        let agent = registry.resolve(step.agent)?.agent;
        let envs = std::iter::once(&agent.env).chain(agent.mcp_servers.iter().map(|server| &server.env));
        let mut ids: Vec<&str> = Vec::new();
        for (_, reference) in envs.flat_map(secret_refs) {
            if !ids.contains(&reference.secret.as_str()) {
                ids.push(&reference.secret);
            }
        }
        if ids.is_empty() {
            continue;
        }
        let (s, them) = plural(&ids);
        let message = format!(
            "step '{}' runs agent '{}', which uses secret reference{s} {}, and this daemon has no server-verified use check to deliver {them} with yet",
            step.node_id,
            agent.id,
            quoted(&ids)
        );
        return Err(OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(json!({
            "nodeId": step.node_id, "agentId": agent.id, "secrets": ids, "reason": "unauthorized",
        })));
    }
    Ok(())
}
