//! Making a generation, from what a loader gives or from what was recorded.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use futures_util::future::try_join_all;
use orrery_base::{Json, OrreryError, Result};
use orrery_contracts::agents::{AgentRegistry, AgentRegistryConfig};
use orrery_core::hooks::{HookLoadInput, daemon_hooks, hook_load_issues, workflow_hooks};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{
    NodeIssue, NodeValidation, OneOffCheckContext, ValidationContext, WorkflowRegistry, validate_workflow,
    workflow_revision,
};
use orrery_hooks::generated::plugin::PLUGIN_RESTORATION_RECORDS_SCHEMA;
use orrery_hooks::plugin_restoration::plugin_restoration_refusal;
use orrery_js::json::to_value;
use orrery_js::string::compare;
use orrery_model::{AgentSelector, AgentSpec, NodeDef, OrreryConfig, WorkflowDefinition};
use orrery_peers::collaboration::check_node_collaboration;
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot, WorkflowIdentity};
use orrery_run::step::NodeExecutorRegistry;
use orrery_sys::crypto::random_uuid;

use super::changes::candidate_invalid;
use super::{ConfigurationGenerations, GenerationAssets, GenerationOptions, ValidateCustomNode, unavailable};
use crate::capabilities::capability_checker;
use crate::generated::configuration_generation::GENERATION_SNAPSHOT_SCHEMA;

pub(super) struct Runtime {
    pub options: GenerationOptions,
    boot: Option<Rc<GenerationSnapshot>>,
    /// The hosts behind each binding made in this process.
    bindings: RefCell<HashMap<String, Rc<AgentRegistry>>>,
    executors: RefCell<HashMap<String, Rc<NodeExecutorRegistry>>>,
}

/// What a generation's workflows are checked against.
pub(super) fn validation_context(
    material: &Rc<GenerationMaterial>,
    custom: Option<ValidateCustomNode>,
) -> ValidationContext<'static> {
    let [workflows, templates, agents, capabilities, collaboration] = std::array::from_fn(|_| material.clone());
    ValidationContext {
        has_workflow: Some(Rc::new(move |id| workflows.workflows.has(id))),
        has_template: Some(Rc::new(move |id| templates.templates.has(id))),
        has_agent: Some(Rc::new(move |selector| agents.agents.can_resolve(selector))),
        validate_custom_node: custom.map(|custom| custom as Rc<dyn Fn(&NodeDef) -> Option<NodeValidation>>),
        check_capabilities: Some(Rc::new(move |check| capability_checker(&capabilities.agents)(check))),
        check_collaboration: Some(Rc::new(move |check| {
            let config = collaboration.snapshot.config.collaboration.as_ref();
            check_node_collaboration(config, check)
        })),
    }
}

/// The same for a one-off graph, which needs the published workflows themselves.
pub(super) fn one_off_context(
    material: &Rc<GenerationMaterial>,
    custom: Option<ValidateCustomNode>,
) -> OneOffCheckContext<'static> {
    let [workflows, templates, agents] = std::array::from_fn(|_| material.clone());
    let general = validation_context(material, custom);
    OneOffCheckContext {
        validate_custom_node: general.validate_custom_node,
        check_capabilities: general.check_capabilities,
        check_collaboration: general.check_collaboration,
        ..OneOffCheckContext::new(
            move |id| workflows.workflows.get(id).ok().cloned(),
            move |id| templates.templates.has(id),
            move |selector| agents.agents.can_resolve(selector),
        )
    }
}

fn identity(definition: &WorkflowDefinition) -> WorkflowIdentity {
    WorkflowIdentity {
        id: definition.id.clone(),
        version: definition.version.clone(),
        revision: workflow_revision(definition),
    }
}

fn from_config(config: &OrreryConfig) -> Result<AgentRegistry> {
    let config = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    AgentRegistry::from_config(config, orrery_base::system_clock(), None, orrery_hosts::create_host)
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort_by(|a, b| compare(a, b));
    ids
}

fn legacy() -> OrreryError {
    plugin_restoration_refusal("legacy_generation")
}

/// A generation as the store keeps it; `None` for anything else.
pub fn read_snapshot(raw: &Json) -> Option<GenerationSnapshot> {
    GENERATION_SNAPSHOT_SCHEMA.read(raw).ok()
}

impl Runtime {
    pub fn new(options: GenerationOptions) -> Self {
        Runtime {
            options,
            boot: None,
            bindings: RefCell::default(),
            executors: RefCell::default(),
        }
    }

    pub fn booted(&mut self, snapshot: Rc<GenerationSnapshot>) {
        self.boot = Some(snapshot);
    }

    pub async fn persist(&self, material: &GenerationMaterial) -> Result<()> {
        let snapshot = &*material.snapshot;
        self.options
            .store
            .put_generation(&snapshot.id, to_value(snapshot))
            .await
    }

    pub async fn restore(&self, id: &str) -> Result<Rc<GenerationMaterial>> {
        let raw = self.options.store.get_generation(id).await?;
        let snapshot = raw.as_ref().and_then(read_snapshot);
        let snapshot = snapshot.filter(|snapshot| snapshot.id == id).ok_or_else(unavailable)?;
        let definitions = self.definitions(&snapshot).await?;
        let bound = |binding: &String| self.bindings.borrow().contains_key(binding);
        if snapshot.plugin_restoration.is_none() || snapshot.runtime_binding.as_ref().is_some_and(bound) {
            return self.material(snapshot, definitions, None);
        }
        // A partially validated descriptor must never reach a restoration factory.
        let restore = self.options.restore_plugin_executors.as_ref();
        let restore = restore
            .filter(|_| describes_its_plugins(&snapshot))
            .ok_or_else(unavailable)?;
        let executors = restore(Rc::new(snapshot.clone())).await?;
        let candidate = self.material(snapshot, definitions, Some(executors.clone()))?;
        let known = Rc::new(move |node: &NodeDef| match executors.get(node.r#type()) {
            Some(_) => executors.validate_node(node),
            None => Some(NodeValidation {
                errors: vec![NodeIssue {
                    path: None,
                    message: "recorded custom executor is unavailable".to_owned(),
                }],
                ..NodeValidation::default()
            }),
        });
        let context = ValidationContext {
            check_capabilities: None,
            check_collaboration: None,
            ..validation_context(&candidate, Some(known))
        };
        for definition in candidate.workflows.list() {
            if !validate_workflow(definition, &context).ok {
                return Err(unavailable());
            }
        }
        Ok(candidate)
    }

    /// The workflows a snapshot names, each with the content it had.
    async fn definitions(&self, snapshot: &GenerationSnapshot) -> Result<Vec<Arc<WorkflowDefinition>>> {
        let recorded = snapshot.workflow_definitions.as_ref();
        if recorded.is_some_and(|recorded| recorded.len() != snapshot.workflows.len()) {
            return Err(unavailable());
        }
        let find = async |index: usize, wanted: &WorkflowIdentity| {
            let found = match recorded.and_then(|recorded| recorded.get(index)) {
                Some(definition) => Some(definition.clone()),
                None => self.options.workflows.get(&wanted.id, &wanted.version).await?,
            };
            let found = found.filter(|definition| identity(definition) == *wanted);
            found.map(Arc::new).ok_or_else(unavailable)
        };
        let definitions = snapshot.workflows.iter().enumerate();
        let definitions = try_join_all(definitions.map(|(index, wanted)| find(index, wanted))).await?;
        let ids: HashSet<&str> = definitions.iter().map(|definition| definition.id.as_str()).collect();
        if ids.len() != definitions.len() {
            return Err(unavailable());
        }
        Ok(definitions)
    }

    /// Legacy declarative compatibility. A binding from this provider's lifetime is used as is.
    /// Another provider's binding is restored onto this boot's hosts only when the loader reported
    /// the same runtime digest and the plugin list, configured hosts and host ids all match; agent
    /// specs and role mappings still come from the recorded snapshot. Anything else is not
    /// restorable.
    fn runtime_agents(&self, snapshot: &GenerationSnapshot, binding: &str) -> Option<Rc<AgentRegistry>> {
        if let Some(own) = self.bindings.borrow().get(binding) {
            return Some(own.clone());
        }
        let boot = self.boot.as_ref()?;
        let current = boot.runtime_binding.as_ref()?;
        let fingerprint = boot.runtime_fingerprint.as_ref().filter(|digest| !digest.is_empty())?;
        let alike = boot.runtime_hosts.is_some()
            && snapshot.runtime_fingerprint.as_ref() == Some(fingerprint)
            && snapshot.runtime_hosts == boot.runtime_hosts
            && snapshot.config.plugins == boot.config.plugins
            && snapshot.config.hosts == boot.config.hosts;
        let bindings = self.bindings.borrow();
        bindings.get(current).filter(|_| alike).cloned()
    }

    fn material(
        &self,
        snapshot: GenerationSnapshot,
        definitions: Vec<Arc<WorkflowDefinition>>,
        restored: Option<Rc<NodeExecutorRegistry>>,
    ) -> Result<Rc<GenerationMaterial>> {
        // Compatibility is symmetric: an older unbound generation must not pick up newly installed
        // executors, host mutations or plan callbacks from the current bootstrap.
        let bound = self
            .boot
            .as_ref()
            .filter(|boot| boot.runtime_bootstrap_bound == Some(true));
        if restored.is_none() && bound.is_some_and(|boot| boot.runtime_binding != snapshot.runtime_binding) {
            return Err(legacy());
        }
        let config = &snapshot.config;
        let agents = match &snapshot.runtime_binding {
            None if !config.plugins.is_empty() => return Err(unavailable()),
            None => from_config(config)?,
            Some(binding) => {
                let runtime = match &restored {
                    Some(_) => Some(Rc::new(from_config(config)?)),
                    None => self.runtime_agents(&snapshot, binding),
                };
                let (Some(runtime), Some(specs), Some(roles)) =
                    (runtime, &snapshot.effective_agents, &snapshot.effective_roles)
                else {
                    return Err(legacy());
                };
                let agents = AgentRegistry::default();
                for host in runtime.list_hosts() {
                    agents.add_host(host)?;
                }
                for agent in specs {
                    agents.add_agent(agent.clone())?;
                }
                for (role, id) in roles {
                    agents.map_role(role.clone(), id.clone())?;
                }
                agents
            }
        };
        let inputs = snapshot.workspace_inputs.as_ref();
        agents.set_capabilities(
            config.capabilities.clone(),
            inputs.map(|inputs| inputs.config_dir.clone()),
        )?;
        agents.set_secrets(config.secrets.clone())?;
        let mut workflows = WorkflowRegistry::default();
        for definition in definitions {
            workflows.register(definition);
        }
        let mut templates = TemplateRegistry::default();
        for template in &snapshot.templates {
            templates.register(template.clone());
        }
        let own = |binding: &String| self.executors.borrow().get(binding).cloned();
        let executors = restored.or_else(|| snapshot.runtime_binding.as_ref().and_then(own));
        Ok(Rc::new(GenerationMaterial {
            snapshot: Rc::new(snapshot),
            agents: Rc::new(agents.sealed()),
            workflows: Rc::new(workflows),
            templates: Rc::new(templates),
            executors,
        }))
    }

    /// Makes a generation of `config` and checks it. `replaced` is what holds the active one: its
    /// workflows' versions cannot be used again for other content. A boot checks no versions, so a
    /// daemon starts with a workflow that was edited in place.
    pub async fn prepare(
        &self,
        config: OrreryConfig,
        saved_revision: &str,
        supplied: Option<GenerationAssets>,
        replaced: Option<&ConfigurationGenerations>,
    ) -> Result<Rc<GenerationMaterial>> {
        let loaded = match supplied {
            Some(assets) => assets,
            None => (self.options.load_assets)(config.clone()).await?,
        };
        let restoration = loaded.plugin_restoration.as_ref().map(|records| {
            let records = PLUGIN_RESTORATION_RECORDS_SCHEMA.read::<Vec<Json>>(&to_value(records));
            records.map_err(|_| plugin_restoration_refusal("invalid_descriptor"))
        });
        let mut snapshot = GenerationSnapshot {
            id: random_uuid(),
            saved_revision: saved_revision.to_owned(),
            config,
            workflows: loaded.workflows.iter().map(identity).collect(),
            workflow_definitions: Some(loaded.workflows.clone()),
            templates: loaded.templates,
            workspace_inputs: loaded.workspace_inputs,
            runtime_binding: None,
            runtime_fingerprint: None,
            runtime_bootstrap_bound: None,
            runtime_hosts: None,
            effective_agents: None,
            effective_roles: None,
            plugin_restoration: restoration.transpose()?,
        };
        if let Some(agents) = &loaded.agents {
            let hosts = agents.list_hosts();
            let binding = random_uuid();
            snapshot.runtime_binding = Some(binding.clone());
            snapshot.runtime_fingerprint = loaded.runtime_fingerprint.filter(|digest| !digest.is_empty());
            snapshot.runtime_bootstrap_bound = loaded.runtime_bootstrap_bound.then_some(true);
            snapshot.runtime_hosts = Some(sorted(hosts.iter().map(|host| host.id().to_owned()).collect()));
            snapshot.effective_agents = Some(
                agents
                    .list_agents()
                    .iter()
                    .map(|agent| AgentSpec::clone(agent))
                    .collect(),
            );
            snapshot.effective_roles = Some(agents.list_roles());
            let runtime = AgentRegistry::default();
            for host in hosts {
                runtime.add_host(host)?;
            }
            self.bindings.borrow_mut().insert(binding.clone(), Rc::new(runtime));
            if let Some(executors) = loaded.executors {
                self.executors.borrow_mut().insert(binding, executors);
            }
        }
        let definitions = loaded.workflows.into_iter().map(Arc::new).collect();
        let material = self.material(snapshot, definitions, None)?;
        self.check(&material, replaced).await?;
        Ok(material)
    }

    async fn check(
        &self,
        material: &Rc<GenerationMaterial>,
        replaced: Option<&ConfigurationGenerations>,
    ) -> Result<()> {
        let config = &material.snapshot.config;
        for (role, id) in &config.roles {
            if !material.agents.can_resolve(&AgentSelector::String(id.clone())) {
                let path = format!("roles.{role}");
                return Err(candidate_invalid(&path, "selected agent or host is not configured"));
            }
        }
        let context = validation_context(material, self.options.validate_custom_node.clone());
        // The list a loader gave, not the registry: two definitions can share an id there.
        for definition in material.snapshot.workflow_definitions.iter().flatten() {
            let kept = self.options.workflows.get(&definition.id, &definition.version).await?;
            if let Some(replaced) = replaced {
                let active = replaced.current();
                let active = active.workflows.get(&definition.id).ok();
                let active = active.filter(|active| active.version == definition.version);
                let revision = workflow_revision(definition);
                let differs = |other: &WorkflowDefinition| workflow_revision(other) != revision;
                if kept.as_ref().is_some_and(differs) || active.is_some_and(|active| differs(active)) {
                    let path = format!("workflows.{}.version", definition.id);
                    return Err(candidate_invalid(
                        &path,
                        "recorded workflow version has different content; bump its version",
                    ));
                }
            }
            let validation = validate_workflow(definition, &context);
            if !validation.ok {
                let first = validation.errors.into_iter().next().map(|issue| issue.path);
                let path = first.unwrap_or_else(|| format!("workflows.{}", definition.id));
                return Err(candidate_invalid(&path, "workflow graph or reference is invalid"));
            }
        }
        self.check_hooks(&material.snapshot).await
    }

    /// Hooks (#1933): secret references across files and program locations, which no one file shows.
    async fn check_hooks(&self, snapshot: &GenerationSnapshot) -> Result<()> {
        let config = &snapshot.config;
        let workflows: Vec<&WorkflowDefinition> = snapshot.workflow_definitions.iter().flatten().collect();
        let of_a_workflow = || workflows.iter().any(|workflow| !workflow_hooks(workflow).is_empty());
        if daemon_hooks(config.hooks.as_ref()).is_empty() && !of_a_workflow() {
            return Ok(());
        }
        let Some(inputs) = &snapshot.workspace_inputs else {
            return Err(candidate_invalid(
                "hooks",
                "hook programs cannot be checked without the configuration's directory",
            ));
        };
        let input = HookLoadInput {
            kepler_task_dir: inputs.kepler_task_dir.as_deref(),
            ..HookLoadInput::new(config, &workflows, &inputs.config_dir)
        };
        match hook_load_issues(&input).await?.into_iter().next() {
            Some(issue) => Err(candidate_invalid(&issue.path, &issue.message)),
            None => Ok(()),
        }
    }
}

/// Whether a snapshot says enough about its plugins to make their executors again.
fn describes_its_plugins(snapshot: &GenerationSnapshot) -> bool {
    let config = &snapshot.config;
    let hosts = config.hosts.iter().map(|host| host.id().to_owned()).collect();
    let mut specs = snapshot
        .plugin_restoration
        .iter()
        .flatten()
        .map(|record| record["spec"].as_str());
    snapshot.runtime_binding.is_some()
        && snapshot.effective_agents.is_some()
        && snapshot.effective_roles.is_some()
        && snapshot.runtime_hosts.clone().map(sorted) == Some(sorted(hosts))
        && config.plugins.iter().all(|plugin| specs.next() == Some(Some(plugin)))
        && specs.next().is_none()
}
