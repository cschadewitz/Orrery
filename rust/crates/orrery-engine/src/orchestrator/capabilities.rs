//! What a step's session is given: its MCP servers, skills, secrets and caps.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_admission::capabilities::skills::{
    DeliveredSkill, DeliveredSkillFile, SKILL_DELIVERY_MAX_BYTES, SKILL_DELIVERY_MAX_FILES, SkillDeliveryBudget,
    SkillRefusal, read_skill_for_delivery, skill_resource_uri,
};
use orrery_admission::capabilities::{
    NodeCapabilityInput, capability_refusal, delivery_issues, node_capability_scope, resolve_node_capabilities,
};
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::acp::{ContentBlock, EmbeddedResource, EmbeddedResourceContents};
use orrery_contracts::agents::{AgentHost, AgentRegistry};
use orrery_guards::capability_use::{
    CapabilityUse, McpServerContext, McpServerUnavailable, McpServerUse, SkillUse, is_absolute_command,
    mcp_server_definition_digest, resolve_mcp_server_command,
};
use orrery_guards::secrets::secret_host_binding;
use orrery_js::regexp;
use orrery_js::string::compare;
use orrery_model::capabilities::{
    CapabilityIssue, CapabilityManifest, ResolveCapabilitiesResult, ResolvedMcpServer, ResolvedSkill,
    capability_manifest_key, redact_capability_manifest,
};
use orrery_model::{
    AgentDriver, AgentNode, AgentSpec, AgentSpecClaudeCode, CapabilityScope, DAEMON_AGENT_TYPE, McpServerConfig,
    NodeDef, SecretRef, StepLimits,
};
use orrery_run::run_context::RunContext;

use super::Orchestrator;

/// `stepCapabilities`' answer.
pub(super) struct StepCapabilities {
    pub mcp_servers: Vec<McpServerConfig>,
    pub catalog: Vec<ResolvedMcpServer>,
    pub skills: Vec<ResolvedSkill>,
    pub key: String,
}

/// Asks the use decision for a session's catalog capabilities again.
pub(super) type Authorize = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

/// `deliverCatalog`'s answer.
pub(super) struct Delivered {
    pub mcp_servers: Vec<McpServerConfig>,
    /// By id.
    pub skills: IndexMap<String, DeliveredSkill>,
    pub authorize: Option<Authorize>,
}

fn invalid(message: String, details: Json) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(details)
}

/// The agent node a step runs, if it runs one.
fn agent_node<'a>(rc: &'a RunContext, node_id: &str) -> Option<&'a AgentNode> {
    match rc.definition.nodes.get(node_id) {
        Some(NodeDef::Agent(node)) => Some(node),
        _ => None,
    }
}

/// The lower of two caps; an absent one leaves the other.
fn lower<T: PartialOrd>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b < a { b } else { a }),
        (a, b) => a.or(b),
    }
}

/// Two sets of step caps (#1138) as one, the lower of each holding.
fn lower_limits(a: Option<&StepLimits>, b: &StepLimits) -> StepLimits {
    StepLimits {
        max_turns: lower(a.and_then(|a| a.max_turns), b.max_turns),
        max_budget_usd: lower(a.and_then(|a| a.max_budget_usd), b.max_budget_usd),
    }
}

/// The refusal for a step whose agent cannot be given its skills (#337).
pub(super) fn embedded_context_refusal(
    node_id: &str,
    agent_id: &str,
    skills: &IndexMap<String, DeliveredSkill>,
) -> OrreryError {
    let s = if skills.len() > 1 { "s" } else { "" };
    let ids: Vec<String> = skills.keys().map(|id| format!("'{id}'")).collect();
    let issue = CapabilityIssue {
        path: format!("workflow.nodes.{node_id}.capabilities.skills"),
        message: format!(
            "agent '{agent_id}' does not accept embedded context in its prompts (ACP promptCapabilities.embeddedContext), so Orrery cannot give it skill{s} {}. Remove them from the selection, or use an agent that accepts them",
            ids.join(", ")
        ),
    };
    capability_refusal(node_id, &[issue])
}

/// Each skill file as an ACP `resource` block, named by the skill, the file and the digest.
pub(super) fn skill_blocks(skills: &IndexMap<String, DeliveredSkill>) -> Vec<ContentBlock> {
    let files = skills
        .iter()
        .flat_map(|(id, skill)| skill.files.iter().map(move |file| (id, skill, file)));
    let block = |(id, skill, DeliveredSkillFile { rel, text }): (&String, &DeliveredSkill, &DeliveredSkillFile)| {
        let mime_type = if rel.ends_with(".md") {
            "text/markdown"
        } else {
            "text/plain"
        };
        ContentBlock::Resource(EmbeddedResource {
            resource: EmbeddedResourceContents::Text {
                uri: skill_resource_uri(id, rel, &skill.digest),
                mime_type: Some(mime_type.to_owned()),
                text: text.clone(),
                meta: None,
            },
            annotations: None,
            meta: None,
        })
    };
    files.map(block).collect()
}

/// What a session is about to be given, as the use decision is asked about it.
fn uses(
    servers: &[ResolvedMcpServer],
    skills: &IndexMap<String, DeliveredSkill>,
    host: &dyn AgentHost,
    trusted: impl Fn(&ResolvedMcpServer) -> bool,
) -> Vec<CapabilityUse> {
    let host_binding = secret_host_binding(host.spec());
    let servers = servers.iter().map(|m| {
        CapabilityUse::McpServer(McpServerUse {
            id: m.id.clone(),
            host_id: host.spec().id().to_owned(),
            host_binding: host_binding.clone(),
            definition: mcp_server_definition_digest(&m.server.command, &m.server.args, &m.server.env),
            trusted_executable: trusted(m),
        })
    });
    let skills = skills.iter().map(|(id, skill)| {
        CapabilityUse::Skill(SkillUse {
            id: id.clone(),
            digest: skill.digest.clone(),
        })
    });
    servers.chain(skills).collect()
}

impl Orchestrator {
    /// The agents and the catalog a run's steps resolve against: its pinned generation's.
    pub(super) fn step_registry(&self, rc: &RunContext) -> Rc<AgentRegistry> {
        let generation = rc.generation.borrow();
        generation
            .as_ref()
            .map_or(&self.agents, |pinned| &pinned.agents)
            .clone()
    }

    /// The output schema of a step that asks for a typed result (#1137), if it does.
    pub(super) fn step_output_schema(&self, rc: &RunContext, node_id: &str) -> Option<JsonObject> {
        let output = agent_node(rc, node_id)?.output.as_ref()?;
        Some(output.schema.clone().into_iter().collect())
    }

    /// The agent's `claudeCode` with a step's `limits` (#1138) folded in, the lower cap winning,
    /// or `None` for a step that sets none. Only Claude Code on the SDK route enforces caps,
    /// so a capped step for any other agent is refused before anything starts, never run uncapped.
    pub(super) fn step_caps(
        &self,
        rc: &RunContext,
        node_id: &str,
        agent: &AgentSpec,
        orrery: Option<&StepLimits>,
    ) -> Result<Option<AgentSpecClaudeCode>> {
        let own = agent_node(rc, node_id).and_then(|node| node.limits.as_ref());
        let limits = match orrery {
            Some(orrery) => Some(lower_limits(own, orrery)),
            None => own.cloned(),
        };
        let Some(limits) = limits else { return Ok(None) };
        if agent.driver != Some(AgentDriver::ClaudeAgentSdk) {
            return Err(invalid(
                format!(
                    "step '{node_id}' sets limits, which only an agent with driver: claude-agent-sdk enforces; agent {} cannot",
                    agent.id
                ),
                json!({ "nodeId": node_id, "agentId": agent.id, "reason": "unsupported" }),
            ));
        }
        let mut capped = agent.claude_code.clone().unwrap_or_default();
        capped.max_turns = lower(capped.max_turns, limits.max_turns);
        capped.max_budget_usd = lower(capped.max_budget_usd, limits.max_budget_usd);
        Ok(Some(capped))
    }

    /// The environment a step's `secretEnv` adds (#363): each variable as a reference to the
    /// secret its `secret` launch input names, sorted by variable. Never a value: the reference is
    /// read on the agent's host at session open, under the run owner's grant. A step whose input
    /// names no secret, or whose agent delegates to another daemon, is refused before anything starts.
    pub(super) fn step_secret_env(
        &self,
        rc: &RunContext,
        node_id: &str,
        agent: &AgentSpec,
    ) -> Result<Option<IndexMap<String, SecretRef>>> {
        let mapping = agent_node(rc, node_id).and_then(|node| node.secret_env.as_ref());
        let Some(mapping) = mapping.filter(|mapping| !mapping.is_empty()) else {
            return Ok(None);
        };
        if agent.r#type == DAEMON_AGENT_TYPE {
            return Err(invalid(
                format!(
                    "step '{node_id}' hands its agent secret environment variables, which a step delegated to another daemon cannot take"
                ),
                json!({ "nodeId": node_id, "reason": "unsupported" }),
            ));
        }
        let mut sorted: Vec<(&String, &String)> = mapping.iter().collect();
        sorted.sort_by(|(a, _), (b, _)| compare(a, b));
        let mut env = IndexMap::new();
        for (name, input) in sorted {
            // The selection recorded with the launch, in the private execution store: never the run's
            // working vars, which steps may change after the launch was checked.
            match rc.launch_var(input) {
                Some(Json::String(id)) if regexp!("^[A-Za-z0-9][A-Za-z0-9._-]*$").test(&id) => {
                    env.insert(name.clone(), SecretRef { secret: id });
                }
                _ => {
                    return Err(invalid(
                        format!("step '{node_id}' maps {name} to launch input '{input}', which names no secret"),
                        json!({ "nodeId": node_id, "variable": name, "input": input, "reason": "missing" }),
                    ));
                }
            }
        }
        Ok(Some(env))
    }

    /// The step's MCP servers and skills (#335), resolved the way the launch preflight and the
    /// launch record did. A step that no longer resolves, or whose skills no longer hash to what
    /// the launch recorded, is refused before any process starts: a run is pinned to its config
    /// generation, so only skill files on disk can change under it.
    pub(super) fn step_capabilities(
        &self,
        rc: &RunContext,
        node_id: &str,
        agent: &AgentSpec,
    ) -> Result<StepCapabilities> {
        let registry = self.step_registry(rc);
        let workflow = rc.definition.capabilities.as_ref().map(CapabilityScope::from);
        let resolved = resolve_node_capabilities(NodeCapabilityInput {
            registry: &registry,
            agent,
            workflow: workflow.as_ref(),
            node_id,
            node: node_capability_scope(rc.definition.nodes.get(node_id)).0,
            node_path: None,
            workflow_path: None,
            digests: true,
        });
        let undelivered = delivery_issues(
            &resolved,
            &format!("workflow.nodes.{node_id}"),
            self.capability_use.get().is_some(),
        );
        let ResolveCapabilitiesResult { manifest, errors, .. } = resolved;
        let issues: Vec<CapabilityIssue> = errors.into_iter().chain(undelivered).collect();
        if !issues.is_empty() {
            return Err(capability_refusal(node_id, &issues));
        }
        let redacted = redact_capability_manifest(&manifest);
        let key = capability_manifest_key(&redacted);
        let state = rc.state.borrow();
        let provenance = state.run.provenance.as_ref();
        let recorded = provenance.and_then(|launched| launched.selections.iter().find(|s| s.node_id == node_id));
        // Records from before #335 carry no manifest, and nothing to compare.
        if let Some(launched) = recorded.and_then(|recorded| recorded.capabilities.as_ref())
            && capability_manifest_key(launched) != key
        {
            return Err(invalid(
                format!(
                    "capabilities for step '{node_id}' changed since the run was launched; a skill's files were edited. Start a new run to use the edited skill"
                ),
                json!({ "nodeId": node_id, "launched": launched, "now": redacted }),
            ));
        }
        let CapabilityManifest { mcp_servers, skills } = manifest;
        Ok(StepCapabilities {
            mcp_servers: mcp_servers.iter().map(|m| m.server.clone()).collect(),
            catalog: mcp_servers.into_iter().filter(|m| m.catalog).collect(),
            skills,
            key,
        })
    }

    /// Before a session is given catalog capabilities (#337): the run's owner must hold one
    /// current credential granting the whole selected set (each server as defined now, on this
    /// agent's host and endpoint; each skill with exactly its content). Then each server's
    /// command is resolved on that host to the executable the agent is handed, so the agent
    /// starts exactly what was checked and does not search again, and each skill is read once
    /// from the daemon's disk for delivery, hashed over the bytes that will be sent. Any failure
    /// refuses the step before anything is spawned, naming the step and the entry. Nothing is
    /// installed, and no other host is tried.
    ///
    /// Only a server whose command is a trusted executable there (`TRUSTED_EXECUTABLE_POLICY`)
    /// is covered by a grant naming it.
    ///
    /// The first decision, before the host is probed, takes an absolute command at its word, so
    /// a run with no grant at all never probes anything. It is not the one that counts: the
    /// returned `authorize` asks again with what the probe found, and is asked again at every
    /// point where the capabilities are delivered or used (after the slot wait, immediately
    /// before `session/new`, before each prompt), so authority revoked during any wait stops them.
    ///
    /// Returns the session's servers with each catalog server's command replaced by that path,
    /// the skills' content to deliver, and `authorize`.
    pub(super) async fn deliver_catalog(
        &self,
        rc: &RunContext,
        node_id: &str,
        agent: &AgentSpec,
        host: &Rc<dyn AgentHost>,
        capabilities: &StepCapabilities,
    ) -> Result<Delivered> {
        let servers = &capabilities.catalog;
        let selected = &capabilities.skills;
        if servers.is_empty() && selected.is_empty() {
            return Ok(Delivered {
                mcp_servers: capabilities.mcp_servers.clone(),
                skills: IndexMap::new(),
                authorize: None,
            });
        }
        let node_path = format!("workflow.nodes.{node_id}");
        let Some(check) = self.capability_use.get() else {
            let given = ResolveCapabilitiesResult {
                manifest: CapabilityManifest {
                    mcp_servers: servers.clone(),
                    skills: selected.clone(),
                },
                errors: Vec::new(),
                warnings: Vec::new(),
            };
            return Err(capability_refusal(node_id, &delivery_issues(&given, &node_path, false)));
        };
        // Read each skill first, so the decision is about exactly the content that will be sent.
        let skills = self.read_skills(rc, node_id, selected)?;
        let host_spec = host.spec();
        let host_id = host_spec.id();
        let absolute = uses(servers, &skills, &**host, |m| {
            is_absolute_command(&m.server.command, host_spec)
        });
        check(rc.id.clone(), absolute).await?;
        let cwd = rc.workspace().cwd;
        let mut unavailable = Vec::new();
        let mut resolved = IndexMap::new();
        for ResolvedMcpServer { id, server, .. } in servers {
            let context = McpServerContext {
                cwd: &cwd,
                agent_env: &agent.env,
            };
            let message = match resolve_mcp_server_command(&**host, &server.command, &server.env, context).await {
                Ok(found) => {
                    resolved.insert(id.clone(), found);
                    continue;
                }
                Err(McpServerUnavailable::Missing) => format!(
                    "MCP server '{id}' cannot start on host '{host_id}': command '{}' was not found there as an executable file. Install it on that host or remove the server from the selection",
                    server.command
                ),
                Err(McpServerUnavailable::Unreachable) => {
                    format!("MCP server '{id}' could not be checked on host '{host_id}': the host did not answer")
                }
            };
            unavailable.push(CapabilityIssue {
                path: format!("{node_path}.capabilities.mcpServers"),
                message,
            });
        }
        if !unavailable.is_empty() {
            return Err(capability_refusal(node_id, &unavailable));
        }
        let verified = uses(servers, &skills, &**host, |m| resolved[&m.id].trusted);
        let run_id = rc.id.clone();
        let authorize: Authorize = Rc::new(move || check(run_id.clone(), verified.clone()));
        authorize().await?;
        // A server is named by its id, and an agent's own server never has a catalog server's.
        let mut mcp_servers = capabilities.mcp_servers.clone();
        for server in &mut mcp_servers {
            if let Some(found) = resolved.shift_remove(&server.name) {
                server.command = found.path;
            }
        }
        Ok(Delivered {
            mcp_servers,
            skills,
            authorize: Some(authorize),
        })
    }

    /// Each selected skill as it will be sent, or the refusal naming every one that cannot be.
    fn read_skills(
        &self,
        rc: &RunContext,
        node_id: &str,
        selected: &[ResolvedSkill],
    ) -> Result<IndexMap<String, DeliveredSkill>> {
        let from = self.step_registry(rc).capabilities();
        let mut skills = IndexMap::new();
        let mut unreadable = Vec::new();
        // One budget for the whole step, bytes (names included) and files: each read is bounded
        // by what is left of it, not checked after.
        let mut budget = SkillDeliveryBudget::default();
        for ResolvedSkill { id, digest, .. } in selected {
            let mut refuse = |message: String| {
                unreadable.push(CapabilityIssue {
                    path: format!("workflow.nodes.{node_id}.capabilities.skills"),
                    message,
                });
            };
            let Some(definition) = from.catalog.skills.get(id) else {
                refuse(format!("skill '{id}' is no longer in the catalog"));
                continue;
            };
            let base_dir = from.base_dir.as_deref();
            match read_skill_for_delivery(id, &definition.path, base_dir, digest.as_deref(), &mut budget) {
                Ok(read) => {
                    skills.insert(id.clone(), read);
                }
                Err(SkillRefusal { too_large: true, .. }) => {
                    refuse(format!(
                        "the selected skills are more than a step may carry in its prompts: {SKILL_DELIVERY_MAX_BYTES} bytes, names included, and {SKILL_DELIVERY_MAX_FILES} files and directories, together"
                    ));
                    break;
                }
                Err(SkillRefusal { error, .. }) => refuse(error),
            }
        }
        if unreadable.is_empty() {
            Ok(skills)
        } else {
            Err(capability_refusal(node_id, &unreadable))
        }
    }
}
