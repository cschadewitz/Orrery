//! What would stop a daemon from starting with a configuration that has not been saved yet (#2603), from
//! packages/engine/src/configuration-start.ts.
//!
//! A change that waits for a restart is not activated here, so nothing checked the workflows and templates it
//! would start with, and a feature turned off under a workflow that uses it left a daemon that could not start.
//! This makes the checks a start makes (the bootstrap's, then `ConfigurationGenerations::boot`'s), with the
//! opt-ins the configuration itself has, and changes nothing. No plugin is run: with plugins, what one could
//! register is not judged.
//!
//! It also names what a daemon would start with and never get done (#2688).
//!
//! The messages carry ids and paths only. A parser's own words can hold bytes of the file.

use std::rc::Rc;

use orrery_base::{Json, OrreryError, Result, node_path, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentRegistryConfig};
use orrery_core::hooks::{HookLoadInput, daemon_hooks, hook_load_issues, workflow_hooks};
use orrery_core::release_assets::release_assets;
use orrery_core::template::{TemplateRegistry, parse_prompt_template};
use orrery_core::util::fs::read_text;
use orrery_core::util::glob::expand_patterns;
use orrery_core::workflow::{ValidationContext, WorkflowRegistry, parse_workflow, validate_workflow};
use orrery_js::json::to_value;
use orrery_model::features::{experimental_opt_ins, feature_enabled, with_process_opt_ins};
use orrery_model::hooks::HOOKS_FLAG_OFF_MESSAGE;
use orrery_model::{OrreryConfig, PEER_COLLABORATION_FLAG, RemoteDaemonSpec, START_PROBLEM, WorkflowDefinition};
use orrery_peers::collaboration::check_node_collaboration;
use orrery_protocol::generated::config::ConfigValidationError;

use crate::capabilities::capability_checker;
use crate::configuration_generation::ValidateCustomNode;

#[derive(Clone, Default)]
pub struct StartInputs {
    pub config_dir: String,
    pub kepler_task_dir: Option<String>,
    /// What is wrong with the configured remotes, one line each; asked for one remote at a time.
    pub validate_remotes: Option<fn(&[RemoteDaemonSpec]) -> Vec<String>>,
    /// Checks a `custom:*` node as a daemon without plugins would.
    pub validate_custom_node: Option<ValidateCustomNode>,
}

fn problem(path: impl Into<String>, reason: &str) -> ConfigValidationError {
    ConfigValidationError {
        path: path.into(),
        message: format!("{START_PROBLEM}{reason}"),
    }
}

struct Assets {
    workflows: WorkflowRegistry,
    templates: TemplateRegistry,
}

/// The first reason a daemon could not start with `config`; `None` when the checks find none.
pub async fn configuration_start_problem(
    config: &OrreryConfig,
    inputs: &StartInputs,
) -> Result<Option<ConfigValidationError>> {
    let opt_ins = experimental_opt_ins(&to_value(config));
    let assets = match with_process_opt_ins(&opt_ins, || load(config, &inputs.config_dir))? {
        Ok(assets) => assets,
        Err(found) => return Ok(Some(found)),
    };
    let Ok(agents) = agent_registry(config, &inputs.config_dir) else {
        return Ok(Some(problem(
            "agents",
            "its hosts, agents and roles do not fit together.",
        )));
    };
    let found = with_process_opt_ins(&opt_ins, || {
        workflow_problem(config, inputs, &assets, &agents)
            .or_else(|| remote_problem(config, inputs))
            .or_else(|| learning_problem(config, &assets))
    });
    if found.is_some() {
        return Ok(found);
    }
    let workflows: Vec<&WorkflowDefinition> = assets.workflows.list().map(|workflow| &**workflow).collect();
    let of_a_workflow = || workflows.iter().any(|workflow| !workflow_hooks(workflow).is_empty());
    if daemon_hooks(config.hooks.as_ref()).is_empty() && !of_a_workflow() {
        return Ok(None);
    }
    let input = HookLoadInput {
        kepler_task_dir: inputs.kepler_task_dir.as_deref(),
        ..HookLoadInput::new(config, &workflows, &inputs.config_dir)
    };
    let first = hook_load_issues(&input).await?.into_iter().next();
    Ok(first.map(|issue| {
        let reason = format!("a hook cannot be used ({}): {}", issue.path, issue.message);
        problem(issue.path, &reason)
    }))
}

/// The templates, then the workflows, as a start reads them.
fn load(config: &OrreryConfig, config_dir: &str) -> Result<std::result::Result<Assets, ConfigValidationError>> {
    let Ok(paths) = release_assets(&config.templates, &config.workflows) else {
        return Ok(Err(problem(
            "workflows",
            "its workflow and template folders name a release this daemon does not have.",
        )));
    };
    let name = |file: &str| node_path::relative(config_dir, file);
    let mut templates = TemplateRegistry::default();
    for file in expand_patterns(&paths.templates, config_dir)? {
        let refused = |why: &str| problem("templates", &format!("the prompt template file {} {why}.", name(&file)));
        let Ok(text) = read_text(&file) else {
            return Ok(Err(refused("cannot be read")));
        };
        match parse_prompt_template(&text, Some(&file)) {
            Ok(template) => templates.register(template),
            Err(_) => return Ok(Err(refused("is not valid"))),
        };
    }
    let mut workflows = WorkflowRegistry::default();
    for file in expand_patterns(&paths.workflows, config_dir)? {
        let refused = |why: &str| problem("workflows", &format!("the workflow file {} {why}.", name(&file)));
        let Ok(text) = read_text(&file) else {
            return Ok(Err(refused("cannot be read")));
        };
        match parse_workflow(&text, &file) {
            Ok(definition) => workflows.register(definition),
            Err(error) if hooks_off(&error) => {
                return Ok(Err(refused("has hooks, and the hooks feature is off")));
            }
            Err(_) => return Ok(Err(refused("is not valid"))),
        };
    }
    Ok(Ok(Assets { workflows, templates }))
}

fn agent_registry(config: &OrreryConfig, config_dir: &str) -> Result<AgentRegistry> {
    let config = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    let config_dir = Some(config_dir.to_owned());
    AgentRegistry::from_config(config, system_clock(), config_dir, orrery_hosts::create_host)
}

fn workflow_problem(
    config: &OrreryConfig,
    inputs: &StartInputs,
    assets: &Assets,
    agents: &AgentRegistry,
) -> Option<ConfigValidationError> {
    let mut context = ValidationContext {
        check_collaboration: Some(Rc::new(|check| {
            check_node_collaboration(config.collaboration.as_ref(), check)
        })),
        ..ValidationContext::default()
    };
    if config.plugins.is_empty() {
        context.has_template = Some(Rc::new(|id| assets.templates.has(id)));
        context.has_workflow = Some(Rc::new(|id| assets.workflows.has(id)));
        context.has_agent = Some(Rc::new(|selector| agents.can_resolve(selector)));
        context.check_capabilities = Some(Rc::new(|check| capability_checker(agents)(check)));
        context.validate_custom_node = inputs.validate_custom_node.clone().map(|check| check as _);
    }
    assets.workflows.list().find_map(|definition| {
        let first = validate_workflow(definition, &context).errors.into_iter().next()?;
        let (id, at) = (&definition.id, &first.path);
        let peers_off = at.ends_with(".collaboration") && !feature_enabled(PEER_COLLABORATION_FLAG);
        let reason = if peers_off {
            format!("workflow '{id}' uses peer collaboration, and the {PEER_COLLABORATION_FLAG} feature is off ({at}).")
        } else {
            format!("workflow '{id}' is not valid with it ({at}).")
        };
        Some(problem(format!("workflows.{id}"), &reason))
    })
}

fn remote_problem(config: &OrreryConfig, inputs: &StartInputs) -> Option<ConfigValidationError> {
    let validate = inputs.validate_remotes?;
    let remote = config
        .remotes
        .iter()
        .find(|remote| !validate(std::slice::from_ref(remote)).is_empty())?;
    let id = &remote.id;
    let reason = if remote.tailnet.is_some() && !feature_enabled("tailnet-hosts") {
        format!("the remote '{id}' is reached over a tailnet, and the tailnet-hosts feature is off.")
    } else {
        format!("the remote '{id}' is not valid.")
    };
    Some(problem("remotes", &reason))
}

/// The consolidation that the configuration turns on, when no workflow could run it.
fn learning_problem(config: &OrreryConfig, assets: &Assets) -> Option<ConfigValidationError> {
    let learning = &config.memory.as_ref()?.consolidate;
    let workflow = &learning.workflow;
    if !learning.enabled
        || !config.plugins.is_empty()
        || assets.workflows.has(workflow)
        || !feature_enabled("project-memory")
    {
        return None;
    }
    Some(ConfigValidationError {
        path: "memory.consolidate.workflow".to_owned(),
        message: format!(
            "Learning from finished requests runs a workflow that the configuration lists under workflows, and \
             '{workflow}' is not one of them. Orrery's own is memory-consolidate.yaml; docs/PROJECT-MEMORY.md says how \
             to add it."
        ),
    })
}

fn hooks_off(error: &OrreryError) -> bool {
    let issues = error.details().and_then(|details| details.get("issues"));
    issues.and_then(Json::as_array).is_some_and(|issues| {
        issues
            .iter()
            .any(|issue| issue["message"].as_str() == Some(HOOKS_FLAG_OFF_MESSAGE))
    })
}
