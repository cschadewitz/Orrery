//! What a run records about the configuration it was launched under, from
//! packages/engine/src/configuration-provenance.ts. Build metadata only: all input values are
//! withheld, including artifact references.

use std::collections::HashSet;
use std::sync::LazyLock;

use indexmap::IndexSet;
use orrery_base::{Json, JsonObject, Result};
use orrery_core::template::{PromptTemplate, TemplateRegistry, template_references};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::workflow_revision;
use orrery_js::buffer::from_base64;
use orrery_js::json::stringify;
use orrery_js::regexp::RegExp;
use orrery_js::uri::{Url, decode_component, encode_component};
use orrery_model::capabilities::redact_capability_manifest;
use orrery_model::generated::model_run_provenance::{
    Choice, RunProvenance, RunProvenanceInputs, RunProvenanceInputsSource, RunProvenanceSelections,
    RunProvenanceSelectionsTemplate, RunProvenanceSelectionsTemplatePartials, RunProvenanceWorkflow,
};
use orrery_model::secrets::literal_env;
use orrery_model::{AgentSelector, CapabilityScope, Env, RunOverrides, RunOverridesModel, WorkflowDefinition};
use orrery_peers::collaboration::{collaboration_provenance, workflow_collaboration};
use orrery_run::generation::GenerationMaterial;

use crate::capabilities::{NodeCapabilityInput, agent_instructions, resolve_node_capabilities};

fn choice(value: impl Into<String>, source: &str) -> Choice {
    Choice {
        value: value.into(),
        source: source.to_owned(),
    }
}

/// The part of `text` that a JavaScript condition takes: not the empty one.
fn given(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

/// `vars` are the run's resolved inputs, `supplied` those its caller gave.
/// `item_workflow_from_config` says that the item workflow in them is the configuration's.
pub fn launch_provenance(
    material: &GenerationMaterial,
    definition: &WorkflowDefinition,
    vars: &JsonObject,
    supplied: &JsonObject,
    overrides: Option<&RunOverrides>,
    item_workflow_from_config: bool,
) -> Result<RunProvenance> {
    let config = &material.snapshot.config;
    let agents = material.agents.with_overrides(overrides);
    let template_pack = overrides.and_then(|overrides| given(overrides.template_pack.as_ref()));
    // Every agent instruction, nested inline graphs included (#335): a nested step is reported
    // under its qualified id (`loop::build`), which is how the child run that executes it is named.
    let mut selections = Vec::new();
    let scope = definition.capabilities.as_ref().map(CapabilityScope::from);
    for instruction in agent_instructions(definition) {
        let resolved = agents.resolve(instruction.agent)?;
        let agent = &resolved.agent;
        let role = match instruction.agent {
            AgentSelector::Role(selector) => Some(selector.role.as_str()),
            AgentSelector::String(_) | AgentSelector::Id(_) => None,
        };
        // The same resolution the launch preflight checked and the session open will repeat (#335).
        let capabilities = resolve_node_capabilities(NodeCapabilityInput {
            registry: &agents,
            agent,
            workflow: scope.as_ref(),
            node_id: instruction.node_id,
            node: instruction.scope,
            node_path: None,
            workflow_path: None,
            digests: true,
        });
        let mut selection = RunProvenanceSelections::new(
            instruction.qualified_id,
            choice(&agent.id, agent_source(material, overrides, role)),
            choice(resolved.host.id(), "agent.hostId"),
        );
        selection.role = role.filter(|role| !role.is_empty()).map(str::to_owned);
        selection.model = match overrides.and_then(|overrides| overrides.model.as_ref()) {
            Some(RunOverridesModel::String(model)) => Some(model),
            Some(RunOverridesModel::Map(models)) => models.get(&agent.id),
            None => None,
        }
        .map_or_else(
            || given(agent.default_model.as_ref()).map(|model| choice(model, "agent.defaultModel")),
            |model| (!model.is_empty()).then(|| choice(model, "run.overrides.model")),
        );
        if let Some(id) = instruction.template.filter(|id| !id.is_empty()) {
            let template = material.templates.get_in_pack(id, template_pack)?;
            let source = if template.id == id {
                "workflow.template"
            } else {
                "run.overrides.templatePack"
            };
            let mut recorded = RunProvenanceSelectionsTemplate::new(template.id.clone(), source.to_owned());
            recorded.revision = Some(sha256(&stringify(template)));
            recorded.partials = Some(partials(&material.templates, template)?);
            selection.template = Some(recorded);
        }
        // Always present on new records, even empty: absent means a record from before #335.
        selection.capabilities = Some(redact_capability_manifest(&capabilities.manifest));
        selections.push(selection);
    }
    let workflow = RunProvenanceWorkflow {
        id: definition.id.clone(),
        version: definition.version.clone(),
        revision: workflow_revision(definition),
    };
    let inputs = vars.keys().map(|name| RunProvenanceInputs {
        name: name.clone(),
        source: if supplied.contains_key(name) {
            RunProvenanceInputsSource::Caller
        } else {
            RunProvenanceInputsSource::Workflow
        },
    });
    let mut provenance = RunProvenance::new(material.snapshot.id.clone(), workflow, inputs.collect(), selections);
    let overridden = overrides.and_then(|overrides| overrides.item_workflow.as_deref());
    let item_workflow = overridden.or_else(|| vars.get("itemWorkflow").and_then(Json::as_str));
    provenance.item_workflow = item_workflow.map(|id| {
        let source = if overridden.is_some_and(|id| !id.is_empty()) {
            "run.overrides.itemWorkflow"
        } else if item_workflow_from_config {
            "config.program.itemWorkflow"
        } else if supplied.contains_key("itemWorkflow") {
            "caller.vars.itemWorkflow"
        } else {
            "workflow.vars.itemWorkflow"
        };
        choice(id, source)
    });
    provenance.template_pack = template_pack.map(|pack| choice(pack, "run.overrides.templatePack"));
    // Peer collaboration (#373): the one resolver's answer and its digest, only where a node
    // collaborates.
    let collaboration = workflow_collaboration(definition, config.collaboration.as_ref())?;
    provenance.collaboration = collaboration.as_ref().map(collaboration_provenance);
    Ok(provenance)
}

fn agent_source(material: &GenerationMaterial, overrides: Option<&RunOverrides>, role: Option<&str>) -> &'static str {
    let Some(role) = role.filter(|role| !role.is_empty()) else {
        return "workflow.agent";
    };
    let snapshot = &material.snapshot;
    let configured = snapshot.config.roles.get(role);
    let overridden = overrides.and_then(|overrides| overrides.roles.as_ref()?.get(role));
    let effective = snapshot.effective_roles.as_ref().and_then(|roles| roles.get(role));
    if given(overridden).is_some() {
        "run.overrides.roles"
    } else if given(effective).is_some() && effective != configured {
        "plugin.roles"
    } else if given(configured).is_some() {
        "config.roles"
    } else {
        "agent.roles"
    }
}

/// The templates that `template` includes, and those they include, each once.
fn partials(
    templates: &TemplateRegistry,
    template: &PromptTemplate,
) -> Result<Vec<RunProvenanceSelectionsTemplatePartials>> {
    fn capture(
        templates: &TemplateRegistry,
        asset: &PromptTemplate,
        seen: &mut HashSet<String>,
        out: &mut Vec<RunProvenanceSelectionsTemplatePartials>,
    ) -> Result<()> {
        if !seen.insert(asset.id.clone()) {
            return Ok(());
        }
        for id in template_references(&asset.body)? {
            let Some(partial) = templates.find(&id) else { continue };
            if !seen.contains(&id) {
                let revision = sha256(&stringify(partial));
                out.push(RunProvenanceSelectionsTemplatePartials { id, revision });
            }
            capture(templates, partial, seen, out)?;
        }
        Ok(())
    }
    let mut out = Vec::new();
    capture(templates, template, &mut HashSet::new(), &mut out)?;
    Ok(out)
}

/// Defense-in-depth needles for identifiable configured credentials. A command argument or env value
/// is not inherently secret: treating `acp`, `mcp` or FORCE_COLOR=1 as a needle destroys unrelated
/// public history. Explicit sensitive workflow inputs are collected with a run's inputs separately;
/// all config bytes stay in protected generation storage. This is not arbitrary-secret discovery or
/// taint tracking. Credential-named fields/options and recognizable credential syntax cover
/// configured literals without guessing by entropy.
pub fn configured_generation_secrets(material: &GenerationMaterial) -> Vec<String> {
    let mut secrets = Needles::default();
    let catalog = material.agents.capabilities().catalog;
    for agent in material.agents.list_agents() {
        secrets.command(&agent.env, &agent.args);
        for server in &agent.mcp_servers {
            secrets.command(&server.env, &server.args);
        }
        for server in catalog.mcp_servers.values() {
            secrets.command(&server.env, &server.args);
        }
    }
    secrets.0.into_iter().collect()
}

fn pattern(source: &str, flags: &str) -> RegExp {
    match RegExp::new(source, flags) {
        Ok(pattern) => pattern,
        Err(error) => panic!("{source} is not a pattern: {error}"),
    }
}

/// Common standalone credential formats, including a literal supplied positionally.
static CREDENTIALS: LazyLock<RegExp> = LazyLock::new(|| {
    let formats = "(?:sk-(?:proj-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|eyJ[A-Za-z0-9_-]+\\.eyJ[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+)";
    pattern(formats, "g")
});
/// Standalone authorization values or a named header, not prose containing "basic worker".
static AUTHORIZATION: LazyLock<RegExp> =
    LazyLock::new(|| pattern("^(?:Authorization:\\s*)?(Bearer|Basic)\\s+([A-Za-z0-9._~+/-]+=*)$", "i"));
static HEADER: LazyLock<RegExp> = LazyLock::new(|| pattern("^([^:]+):\\s*(.+)$", ""));
static ASSIGNMENT: LazyLock<RegExp> = LazyLock::new(|| pattern("^([^=]+)=(.*)$", "s"));
static CAMEL: LazyLock<RegExp> = LazyLock::new(|| pattern("([a-z])([A-Z])", "g"));
/// These names describe credential configuration, not a credential value.
static DESCRIBES: LazyLock<RegExp> =
    LazyLock::new(|| pattern("^--?no[-_]|(?:^|[-_])(?:file|path|mode|prompt|enabled|disabled)$", "i"));
static CREDENTIAL_KEY: LazyLock<RegExp> = LazyLock::new(|| {
    let names = "(?:^|[^a-z0-9])(?:api[-_]?key|access[-_]?key|private[-_]?key|client[-_]?secret|token|secret|password|passwd|pass|pwd|credential|credentials|authorization|auth|bearer)(?:$|[^a-z0-9])";
    pattern(names, "i")
});

/// Whether `key` names a credential. A value whose name only describes one is still inspected for
/// recognizable token syntax; short or path-shaped values of actual password/token fields count.
fn credential_key(key: &str) -> bool {
    let normalized = CAMEL.replace(key, "$1_$2");
    !DESCRIBES.test(&normalized) && CREDENTIAL_KEY.test(&normalized)
}

#[derive(Default)]
struct Needles(IndexSet<String>);

impl Needles {
    fn add(&mut self, value: impl Into<String>) {
        let value = value.into();
        if !value.is_empty() {
            self.0.insert(value);
        }
    }

    fn command(&mut self, env: &Env, args: &[String]) {
        for (key, value) in literal_env(env) {
            if credential_key(&key) {
                self.add(value.as_str());
            }
            self.inspect(&value);
        }
        for (index, value) in args.iter().enumerate() {
            let assignment = ASSIGNMENT.exec(value);
            let assigned = assignment
                .as_ref()
                .and_then(|found| Some((found.get(1)?, found.get(2)?)));
            if let Some((_, assigned)) = assigned.filter(|(key, _)| credential_key(key)) {
                self.add(assigned);
            } else if value.starts_with('-')
                && credential_key(value)
                && let Some(next) = args.get(index + 1)
            {
                self.add(next.as_str());
            }
            self.inspect(value);
        }
    }

    fn inspect(&mut self, value: &str) {
        for found in CREDENTIALS.match_all(value) {
            self.add(found.text());
        }
        // Basic credentials encode a user/password pair separated by ':'.
        if let Some(found) = AUTHORIZATION.exec(value)
            && let (Some(scheme), Some(token)) = (found.get(1), found.get(2))
            && (scheme.eq_ignore_ascii_case("bearer") || from_base64(token).contains(&b':'))
        {
            self.add(token);
        }
        if let Some(found) = HEADER.exec(value)
            && let (Some(name), Some(content)) = (found.get(1), found.get(2))
            && credential_key(name)
        {
            self.add(content);
        }
        // Most command arguments are not URLs.
        if let Ok(url) = Url::parse(value) {
            self.address(value, &url);
        }
    }

    fn address(&mut self, value: &str, url: &Url) {
        if let Some(password) = url.password().filter(|password| !password.is_empty()) {
            self.add(value);
            self.add(password);
            // As written, it ends the reading of this address.
            let Some(decoded) = decode_component(password) else {
                return;
            };
            self.add(decoded);
        }
        for (key, item) in url.query_pairs() {
            if credential_key(&key) {
                self.add(value);
                self.add(&*item);
                self.add(encode_component(&item));
            }
        }
    }
}
