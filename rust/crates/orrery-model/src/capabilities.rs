//! Scoped capabilities (#335): which outbound MCP servers and skills an agent session gets.
//!
//! Definitions live in one catalog, `capabilities.mcpServers` and `capabilities.skills` in
//! `orrery.config.yaml`. Four scopes then select from it, each one applied over the last:
//!
//! - workspace: `capabilities.workspace`, config authority
//! - agent: `agents[].capabilities`, config authority (legacy `agents[].mcpServers` too)
//! - workflow: `capabilities` on a workflow, narrows, or opts in to what the agent permits
//! - node: `capabilities` on a node, the same, for one agent step or agent decision
//!
//! A selection is `replace`, or `enable` and/or `disable`. The two config scopes may also list
//! `available`: entries an agent does not get by default but a workflow or node may turn on. Workflow
//! and node scopes can never reach outside that permitted set, so a workflow file cannot grant an agent
//! anything the config owner did not.
//!
//! [`resolve_capabilities`] is the one resolver. Validation, launch preflight, launch provenance and
//! session open all call it with the same inputs, so they cannot disagree. It is pure: a skill's
//! content digest is computed by whoever can read the file (`skill_digest`).
//!
//! Availability is not permission: a selected MCP server's tool calls still go through the agent's
//! permission policy like any other tool call.

use std::collections::HashSet;
use std::fmt;

use indexmap::IndexMap;
use orrery_js::json;
use serde::Serialize;
use serde_json::json;

use crate::{
    AuthorityCapabilityScope, AuthorityCapabilitySelection, CapabilitiesConfig, CapabilityScope, CapabilitySelection,
    McpServerConfig, OrreryConfig, RedactedCapabilityManifest, RedactedCapabilityManifestMcpServers,
    RedactedCapabilityManifestSkills, SkillDefinition,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityKind {
    McpServers,
    Skills,
}

impl CapabilityKind {
    pub const ALL: [Self; 2] = [Self::McpServers, Self::Skills];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::McpServers => "mcpServers",
            Self::Skills => "skills",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::McpServers => "MCP server",
            Self::Skills => "skill",
        }
    }
}

impl fmt::Display for CapabilityKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct CapabilityIssue {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ResolvedMcpServer {
    pub id: String,
    /// The scope that decided this entry is in the set, e.g. `workflow.nodes.review.capabilities`.
    pub source: String,
    /// The `session/new` shape, which legacy `agents[].mcpServers` entries already have. Secret
    /// references stay references here; they are read at session open (#336).
    pub server: McpServerConfig,
    /// From the shared catalog, rather than the agent's own legacy inline `mcpServers`.
    pub catalog: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResolvedSkill {
    pub id: String,
    pub source: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityManifest {
    pub mcp_servers: Vec<ResolvedMcpServer>,
    pub skills: Vec<ResolvedSkill>,
}

/// What provenance, previews and events may carry: identities and sources, never definitions.
pub fn redact_capability_manifest(manifest: &CapabilityManifest) -> RedactedCapabilityManifest {
    RedactedCapabilityManifest {
        mcp_servers: manifest
            .mcp_servers
            .iter()
            .map(|server| RedactedCapabilityManifestMcpServers {
                id: server.id.clone(),
                source: server.source.clone(),
            })
            .collect(),
        skills: manifest
            .skills
            .iter()
            .map(|skill| RedactedCapabilityManifestSkills {
                id: skill.id.clone(),
                source: skill.source.clone(),
                version: skill.version.clone(),
                digest: skill.digest.clone(),
            })
            .collect(),
    }
}

/// Stable comparison key for two redacted manifests (a pooled session, a launch record).
pub fn capability_manifest_key(manifest: &RedactedCapabilityManifest) -> String {
    let servers: Vec<&str> = manifest.mcp_servers.iter().map(|server| server.id.as_str()).collect();
    let skills: Vec<_> = manifest
        .skills
        .iter()
        .map(|skill| json!([skill.id, skill.digest]))
        .collect();
    json::stringify(&json!([servers, skills]))
}

/// A scope of a workflow or a node.
#[derive(Clone, Copy, Debug)]
pub struct NarrowingScope<'a> {
    /// Prefixes error paths.
    pub path: &'a str,
    /// What a manifest entry records.
    pub source: &'a str,
    pub scope: Option<&'a CapabilityScope>,
}

impl<'a> NarrowingScope<'a> {
    /// A workflow's scope, recorded as `workflow.capabilities`.
    pub fn workflow(path: &'a str, scope: Option<&'a CapabilityScope>) -> Self {
        Self {
            path,
            source: "workflow.capabilities",
            scope,
        }
    }
}

/// What a skill's files hash to, or why they cannot be read.
pub type SkillDigester<'a> = &'a dyn Fn(&str, &SkillDefinition) -> Result<String, String>;

#[derive(Clone, Copy, Default)]
pub struct ResolveCapabilitiesInput<'a> {
    pub catalog: Option<&'a CapabilitiesConfig>,
    pub agent: AgentCapabilities<'a>,
    pub workflow: Option<NarrowingScope<'a>>,
    pub node: Option<NarrowingScope<'a>>,
    /// Digest a selected skill's content. `None`: skills resolve without a digest (static checks).
    pub skill_digest: Option<SkillDigester<'a>>,
}

/// What an agent's own configuration says of its capabilities.
#[derive(Clone, Copy, Debug, Default)]
pub struct AgentCapabilities<'a> {
    pub id: &'a str,
    pub mcp_servers: &'a [McpServerConfig],
    pub capabilities: Option<&'a AuthorityCapabilityScope>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolveCapabilitiesResult {
    pub manifest: CapabilityManifest,
    pub errors: Vec<CapabilityIssue>,
    pub warnings: Vec<CapabilityIssue>,
}

/// The lists of a selection, whichever scope wrote it.
#[derive(Clone, Copy, Default)]
struct Selection<'a> {
    replace: Option<&'a [String]>,
    enable: Option<&'a [String]>,
    disable: Option<&'a [String]>,
    available: Option<&'a [String]>,
}

impl<'a> From<&'a CapabilitySelection> for Selection<'a> {
    fn from(selection: &'a CapabilitySelection) -> Self {
        Self {
            replace: selection.replace.as_deref(),
            enable: selection.enable.as_deref(),
            disable: selection.disable.as_deref(),
            available: None,
        }
    }
}

impl<'a> From<&'a AuthorityCapabilitySelection> for Selection<'a> {
    fn from(selection: &'a AuthorityCapabilitySelection) -> Self {
        Self {
            replace: selection.replace.as_deref(),
            enable: selection.enable.as_deref(),
            disable: selection.disable.as_deref(),
            available: selection.available.as_deref(),
        }
    }
}

struct Where<'a> {
    path: &'a str,
    source: &'a str,
    authority: bool,
    agent_local: bool,
    label: &'a str,
}

#[derive(Default)]
struct Selected {
    /// Entry id to the scope that turned it on, in the order they were turned on.
    active: IndexMap<String, String>,
    permitted: HashSet<String>,
}

struct Resolver<'a> {
    catalog: &'a CapabilitiesConfig,
    agent: &'a str,
    /// Legacy inline servers are agent-local catalog entries named by `name`.
    legacy: IndexMap<&'a str, &'a McpServerConfig>,
    mcp_servers: Selected,
    skills: Selected,
    errors: Vec<CapabilityIssue>,
    warnings: Vec<CapabilityIssue>,
}

impl Resolver<'_> {
    fn selected(&mut self, kind: CapabilityKind) -> &mut Selected {
        match kind {
            CapabilityKind::McpServers => &mut self.mcp_servers,
            CapabilityKind::Skills => &mut self.skills,
        }
    }

    fn known(&self, kind: CapabilityKind, id: &str, agent_local: bool) -> bool {
        match kind {
            CapabilityKind::McpServers => {
                self.catalog.mcp_servers.contains_key(id) || (agent_local && self.legacy.contains_key(id))
            }
            CapabilityKind::Skills => self.catalog.skills.contains_key(id),
        }
    }

    fn error(&mut self, path: String, message: String) {
        self.errors.push(CapabilityIssue { path, message });
    }

    fn apply(&mut self, kind: CapabilityKind, selection: Selection<'_>, at: &Where<'_>) {
        let agent = self.agent;
        let noun = kind.noun();
        let base = format!("{}.{kind}", at.path);
        let before = self.errors.len();

        for (op, ids) in [
            ("replace", selection.replace),
            ("enable", selection.enable),
            ("disable", selection.disable),
            ("available", selection.available),
        ] {
            let mut seen = HashSet::new();
            for (i, id) in ids.unwrap_or_default().iter().enumerate() {
                if !seen.insert(id) {
                    self.error(format!("{base}.{op}[{i}]"), format!("lists {noun} '{id}' twice"));
                }
                if !self.known(kind, id, at.agent_local) {
                    let or_agent = if kind == CapabilityKind::McpServers && at.agent_local {
                        format!(" or on agent '{agent}'")
                    } else {
                        String::new()
                    };
                    self.error(
                        format!("{base}.{op}[{i}]"),
                        format!("no {noun} '{id}' is defined in capabilities.{kind}{or_agent}"),
                    );
                }
            }
        }
        if selection.replace.is_some() && (selection.enable.is_some() || selection.disable.is_some()) {
            self.error(
                base.clone(),
                "'replace' cannot be combined with 'enable' or 'disable'".to_owned(),
            );
        }
        let disabled = selection.disable.unwrap_or_default();
        for (op, ids) in [("enable", selection.enable), ("available", selection.available)] {
            for id in ids.unwrap_or_default() {
                if disabled.contains(id) {
                    self.error(
                        format!("{base}.disable"),
                        format!("{noun} '{id}' is both in '{op}' and 'disable'"),
                    );
                }
            }
        }
        if !at.authority {
            for (op, ids) in [("replace", selection.replace), ("enable", selection.enable)] {
                for (i, id) in ids.unwrap_or_default().iter().enumerate() {
                    if !self.known(kind, id, at.agent_local) || self.selected(kind).permitted.contains(id) {
                        continue;
                    }
                    self.error(
                        format!("{base}.{op}[{i}]"),
                        format!(
                            "{} cannot turn on {noun} '{id}': agent '{agent}' is not permitted to use it. Enable it, or list it under 'available', in agents[].capabilities.{kind} or capabilities.workspace.{kind}",
                            at.label
                        ),
                    );
                }
            }
        }
        if self.errors.len() > before {
            return;
        }

        let mut unchanged = Vec::new();
        let Selected { active, permitted } = self.selected(kind);
        if let Some(ids) = selection.replace {
            active.clear();
            active.extend(ids.iter().map(|id| (id.clone(), at.source.to_owned())));
            if at.authority {
                permitted.clear();
                permitted.extend(ids.iter().cloned());
            }
        }
        for id in selection.enable.unwrap_or_default() {
            active.insert(id.clone(), at.source.to_owned());
            if at.authority {
                permitted.insert(id.clone());
            }
        }
        for id in disabled {
            if !active.contains_key(id) && !(at.authority && permitted.contains(id)) {
                unchanged.push(CapabilityIssue {
                    path: format!("{base}.disable"),
                    message: format!("{noun} '{id}' is not enabled at this point, so disabling it changes nothing"),
                });
            }
            active.shift_remove(id);
            if at.authority {
                permitted.remove(id);
            }
        }
        if at.authority {
            permitted.extend(selection.available.unwrap_or_default().iter().cloned());
        }
        self.warnings.append(&mut unchanged);
    }

    fn apply_authority(&mut self, scope: Option<&AuthorityCapabilityScope>, at: &Where<'_>) {
        let Some(scope) = scope else { return };
        if let Some(selection) = &scope.mcp_servers {
            self.apply(CapabilityKind::McpServers, selection.into(), at);
        }
        if let Some(selection) = &scope.skills {
            self.apply(CapabilityKind::Skills, selection.into(), at);
        }
    }

    fn apply_narrowing(&mut self, narrowing: Option<NarrowingScope<'_>>, label: &str) {
        let Some(NarrowingScope {
            path,
            source,
            scope: Some(scope),
        }) = narrowing
        else {
            return;
        };
        let at = Where {
            path: &format!("{path}.capabilities"),
            source,
            authority: false,
            agent_local: true,
            label,
        };
        if let Some(selection) = &scope.mcp_servers {
            self.apply(CapabilityKind::McpServers, selection.into(), &at);
        }
        if let Some(selection) = &scope.skills {
            self.apply(CapabilityKind::Skills, selection.into(), &at);
        }
    }
}

/// Resolve one agent session's capabilities: workspace, then the agent (legacy inline MCP servers
/// first, then `agents[].capabilities`), then the workflow, then the node.
///
/// Every problem is reported, not just the first, each under the field that caused it: unknown,
/// duplicate, conflicting and ambiguous references, and any workflow or node attempt to turn on
/// something outside the agent's permitted set. A result with errors must not be used to start a
/// session.
pub fn resolve_capabilities(input: ResolveCapabilitiesInput<'_>) -> ResolveCapabilitiesResult {
    let empty = CapabilitiesConfig::default();
    let catalog = input.catalog.unwrap_or(&empty);
    let agent = input.agent.id;
    let agent_path = format!("agents.{agent}");
    let mut resolver = Resolver {
        catalog,
        agent,
        legacy: IndexMap::new(),
        mcp_servers: Selected::default(),
        skills: Selected::default(),
        errors: Vec::new(),
        warnings: Vec::new(),
    };

    for (index, server) in input.agent.mcp_servers.iter().enumerate() {
        let name = server.name.as_str();
        let path = format!("{agent_path}.mcpServers[{index}]");
        if resolver.legacy.contains_key(name) {
            resolver.error(path, format!("two MCP servers on agent '{agent}' are named '{name}'"));
        } else if catalog.mcp_servers.contains_key(name) {
            resolver.error(
                path,
                format!(
                    "'{name}' is ambiguous: it names both this inline server and capabilities.mcpServers.{name}. Rename one, or move the inline server into the catalog"
                ),
            );
        } else {
            resolver.legacy.insert(name, server);
        }
    }

    resolver.apply_authority(
        catalog.workspace.as_ref(),
        &Where {
            path: "capabilities.workspace",
            source: "config.capabilities.workspace",
            authority: true,
            agent_local: false,
            label: "capabilities.workspace",
        },
    );
    for name in resolver.legacy.keys() {
        let name = (*name).to_owned();
        resolver
            .mcp_servers
            .active
            .insert(name.clone(), format!("{agent_path}.mcpServers"));
        resolver.mcp_servers.permitted.insert(name);
    }
    let agent_scope = format!("{agent_path}.capabilities");
    resolver.apply_authority(
        input.agent.capabilities,
        &Where {
            path: &agent_scope,
            source: &agent_scope,
            authority: true,
            agent_local: true,
            label: &format!("agent '{agent}'"),
        },
    );
    resolver.apply_narrowing(input.workflow, "the workflow");
    resolver.apply_narrowing(input.node, "this node");

    let Resolver {
        legacy,
        mcp_servers,
        skills,
        mut errors,
        warnings,
        ..
    } = resolver;
    let mut manifest = CapabilityManifest::default();
    for (id, source) in mcp_servers.active {
        let inline = legacy.get(id.as_str());
        let (command, args, env) = match (inline, catalog.mcp_servers.get(&id)) {
            (Some(server), _) => (&server.command, &server.args, &server.env),
            (None, Some(server)) => (&server.command, &server.args, &server.env),
            (None, None) => continue,
        };
        manifest.mcp_servers.push(ResolvedMcpServer {
            server: McpServerConfig {
                name: id.clone(),
                command: command.clone(),
                args: args.clone(),
                env: env.clone(),
            },
            catalog: inline.is_none(),
            id,
            source,
        });
    }
    for (id, source) in skills.active {
        let Some(skill) = catalog.skills.get(&id) else {
            continue;
        };
        let mut digest = None;
        let pinned = skill.digest.as_ref().filter(|digest| !digest.is_empty());
        match (input.skill_digest.map(|digest_of| digest_of(&id, skill)), pinned) {
            (None, pinned) => digest = pinned.cloned(),
            (Some(Err(message)), _) => errors.push(CapabilityIssue {
                path: format!("capabilities.skills.{id}"),
                message,
            }),
            (Some(Ok(found)), Some(pinned)) if *pinned != found => errors.push(CapabilityIssue {
                path: format!("capabilities.skills.{id}.digest"),
                message: format!(
                    "skill '{id}' content is {found}, but its pinned digest is {pinned}. Review the change, then update the pin"
                ),
            }),
            (Some(Ok(found)), _) => digest = Some(found),
        }
        manifest.skills.push(ResolvedSkill {
            id,
            source,
            path: skill.path.clone(),
            version: skill.version.clone(),
            digest,
        });
    }
    ResolveCapabilitiesResult {
        manifest,
        errors,
        warnings,
    }
}

/// Static checks for the config scopes alone: catalog references in `capabilities.workspace` and every
/// agent's `capabilities` and inline servers. Workflow and node scopes are checked when the workflow is
/// validated. The errors, then the warnings.
pub fn validate_capabilities_config(config: &OrreryConfig) -> (Vec<CapabilityIssue>, Vec<CapabilityIssue>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut seen = HashSet::new();
    let mut check = |agent: AgentCapabilities<'_>| {
        let result = resolve_capabilities(ResolveCapabilitiesInput {
            catalog: config.capabilities.as_ref(),
            agent,
            ..ResolveCapabilitiesInput::default()
        });
        // One set for both, as in the TypeScript: a text that is an error already is no warning too.
        for (issues, into) in [(result.errors, &mut errors), (result.warnings, &mut warnings)] {
            for issue in issues {
                if seen.insert(issue.clone()) {
                    into.push(issue);
                }
            }
        }
    };
    if config.agents.is_empty() {
        check(AgentCapabilities {
            id: "(any)",
            ..AgentCapabilities::default()
        });
    }
    for agent in &config.agents {
        check(AgentCapabilities {
            id: &agent.id,
            mcp_servers: &agent.mcp_servers,
            capabilities: agent.capabilities.as_ref(),
        });
    }
    (errors, warnings)
}
