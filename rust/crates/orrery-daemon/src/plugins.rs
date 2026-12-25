//! JavaScript plugins (`config.plugins`): loading them in the plugin host at start, and doing to the Rust
//! registries what they did to the host's. From the plugin part of `bootstrap` in
//! packages/cli/src/bootstrap.ts, whose other half, the loading itself, runs in the host
//! (packages/cli/src/plugin-loading.ts).
//!
//! The host decides what the registrations mean for later starts (whether they are bound to this process,
//! whether they can be restored, the fingerprint), because only it sees the plugins' objects. Nothing here
//! judges that again.

mod plan_calls;

use std::pin::pin;
use std::rc::Rc;
use std::time::Duration;

use orrery_admission::configuration_generation::RestorePluginExecutors;
use orrery_base::{ErrorCode, Logger, OrreryError, Result, json};
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::WorkflowRegistry;
use orrery_engine::executors::builtin_executors;
use orrery_hooks::generated::plugin::PluginRestorationRecord;
use orrery_hooks::lifecycle::LifecycleRegistry;
use orrery_hooks::plugin_host::registered::{RegisteredAgents, RegisteredExecutor};
use orrery_hooks::plugin_host::{
    PluginAgentHost, PluginExecutor, PluginHost, PluginHumanInput, PluginWorkspaceProvider, Registered, StepCalls,
    register_lifecycle, signal_extractor,
};
use orrery_hooks::plugin_restoration::plugin_restoration_refusal;
use orrery_js::json::{from_value, to_value};
use orrery_memory::{memory_consolidate_executor, memory_evidence_executor};
use orrery_plan::PlanService;
use orrery_run::generation::GenerationSnapshot;
use orrery_run::human_input::HumanInputPort;
use orrery_run::step::NodeExecutorRegistry;
use orrery_run::workspace::WorkspaceProvider;
use orrery_triggers::workflow_nodes::register_feedback_nodes;
use serde::Deserialize;

use crate::config_file::LoadedConfig;
use crate::launch::Launch;
use plan_calls::plan_call;

/// The registries that plugins add to, while they can still be written.
pub struct Registries {
    pub agents: AgentRegistry,
    pub workflows: WorkflowRegistry,
    pub templates: TemplateRegistry,
    pub executors: NodeExecutorRegistry,
    /// Only with the flag `hooks`: a plugin sees no `api.lifecycle` without it.
    pub lifecycle: Option<LifecycleRegistry>,
    pub plan: PlanService,
}

/// The loaded plugins of this process.
#[derive(Clone)]
pub struct Plugins {
    host: PluginHost,
    steps: StepCalls,
    unsupported_restoration: bool,
    /// The port a plugin set, in place of the daemon's own.
    pub human_input: Option<Rc<dyn HumanInputPort>>,
    pub workspace_provider: Option<Rc<dyn WorkspaceProvider>>,
    /// Something that plugins registered lives only as long as this process.
    pub bootstrap_bound: bool,
    pub restoration: Option<Vec<PluginRestorationRecord>>,
    pub runtime_fingerprint: Option<String>,
}

/// The node types this daemon runs itself.
pub fn built_in_executors() -> NodeExecutorRegistry {
    let executors = builtin_executors();
    orrery_plan::executors::register(&executors);
    // Unbound until a daemon with project memory binds them (`bind_memory_consolidation`): they refuse to
    // run, but a workflow naming them validates everywhere. So are the feedback triggers' after them.
    executors
        .register(memory_evidence_executor(None))
        .register(memory_consolidate_executor(None, None));
    register_feedback_nodes(&executors);
    executors
}

impl Plugins {
    /// Load `config.plugins` and add what they registered to `registries`. `None` without plugins: no
    /// process is started. A release that a trusted launcher named is checked in any case, and refused
    /// when it names plugins that the configuration does not.
    pub async fn load(
        loaded: &LoadedConfig,
        launch: &Launch,
        registries: &mut Registries,
        logger: &Rc<dyn Logger>,
    ) -> Result<Option<Plugins>> {
        if loaded.config.plugins.is_empty() && launch.installed_plugin_release.is_none() {
            return Ok(None);
        }
        let program = launch.host.as_ref().ok_or_else(|| {
            let message = "config.plugins are JavaScript modules, which this program cannot run on its own; \
                           start the daemon with 'orrery serve'";
            OrreryError::new(ErrorCode::ConfigInvalid, message)
        })?;
        let host = PluginHost::start(&program.plugin_host_program(), logger.clone()).await?;
        let plugins = Self::load_in(&host, loaded, launch, registries, logger).await;
        if plugins.is_err() {
            host.close().await;
        }
        plugins.map(Some)
    }

    async fn load_in(
        host: &PluginHost,
        loaded: &LoadedConfig,
        launch: &Launch,
        registries: &mut Registries,
        logger: &Rc<dyn Logger>,
    ) -> Result<Plugins> {
        // Before the plugins run: they may call the plan service, and log, as they register.
        let steps = StepCalls::new(host, Rc::new(built_in_executors()), logger.clone());
        let plan = registries.plan.clone();
        host.on_call(
            "plan",
            Rc::new(move |call| {
                let plan = plan.clone();
                Box::pin(async move { plan_call(&plan, call.params).await })
            }),
        );
        let defaults = registries.plan.defaults();
        let mut start = json!({
            "config": to_value(&loaded.config),
            "configDir": loaded.config_dir,
            "lifecycle": registries.lifecycle.is_some(),
            "workflows": registries.workflows.list().map(|workflow| to_value(&**workflow)).collect::<Vec<_>>(),
            "templates": registries.templates.list().map(to_value).collect::<Vec<_>>(),
            "executors": registries.executors.types(),
            "planDefaults": {
                "planKey": defaults.plan_key,
                "planName": defaults.plan_name,
                "policy": to_value(&defaults.policy),
                "riskMatrix": to_value(&defaults.risk_matrix),
            },
        });
        if let Some(release) = &launch.installed_plugin_release {
            start["installedRelease"] = to_value(release);
        }
        let started = told_when_slow(host.call("start", start, None), &**logger).await?;
        let registered = Registered::read(started)?;
        for executor in &registered.executors {
            registries
                .executors
                .register(PluginExecutor::new(host, executor, &steps));
        }
        for template in registered.templates()? {
            registries.templates.register(template);
        }
        for workflow in registered.workflows()? {
            registries.workflows.register(workflow);
        }
        add_agents(host, registered.agents, &registries.agents)?;
        for extractor in 0..registered.signal_extractors {
            registries.plan.add_signal_extractor(signal_extractor(host, extractor));
        }
        if let Some(lifecycle) = &registries.lifecycle {
            register_lifecycle(host, lifecycle, &registered.lifecycle)?;
        }
        let restoration = registered.plugin_restoration.map(|records| from_value(records.into()));
        let restoration = restoration.transpose().map_err(OrreryError::foreign)?;
        Ok(Plugins {
            host: host.clone(),
            steps,
            unsupported_restoration: registered.unsupported_restoration,
            human_input: registered.human_input.map(|port| PluginHumanInput::new(host, port)),
            workspace_provider: registered
                .workspace_provider
                .map(|provider| PluginWorkspaceProvider::new(host, &provider)),
            bootstrap_bound: registered.bootstrap_bound,
            restoration,
            runtime_fingerprint: registered.runtime_fingerprint,
        })
    }

    /// The registries that new runs use from now on. A step with these needs no description of its own.
    pub fn booted(
        &self,
        agents: &Rc<AgentRegistry>,
        workflows: &Rc<WorkflowRegistry>,
        templates: &Rc<TemplateRegistry>,
    ) {
        self.steps.booted(agents, workflows, templates);
    }

    /// The executors of a generation that another process admitted, made again from what it recorded.
    /// They are a registry of their own: nothing registered in this process is changed by it.
    async fn restore(&self, snapshot: &GenerationSnapshot) -> Result<Rc<NodeExecutorRegistry>> {
        #[derive(Deserialize)]
        struct Restored {
            executors: Vec<RegisteredExecutor>,
        }
        if self.unsupported_restoration {
            return Err(plugin_restoration_refusal("unsupported_registration"));
        }
        let records = json!({ "records": snapshot.plugin_restoration });
        let restored = self.host.call("restore", records, None).await?;
        let restored: Restored = from_value(restored.unwrap_or_default()).map_err(OrreryError::foreign)?;
        let executors = built_in_executors();
        for executor in &restored.executors {
            executors.register(PluginExecutor::new(&self.host, executor, &self.steps));
        }
        Ok(Rc::new(executors))
    }

    /// The daemon stops: see [`PluginHost::stopping`].
    pub fn stopping(&self) {
        self.host.stopping();
    }

    /// End the host. Whatever still waits for a plugin gets no answer.
    pub async fn close(&self) {
        self.host.close().await;
    }
}

/// The answer to `start`, however long it takes: a plugin may have much to set up. One whose `register` never
/// settles holds the start for good, so the log says what it waits for.
async fn told_when_slow<T>(started: impl Future<Output = T>, logger: &dyn Logger) -> T {
    const SLOW: Duration = Duration::from_secs(10);
    let mut started = pin!(started);
    if let Ok(answer) = tokio::time::timeout(SLOW, &mut started).await {
        return answer;
    }
    logger.warn(
        "still waiting for the plugins to register",
        json!({ "seconds": SLOW.as_secs() }),
    );
    started.await
}

fn add_agents(host: &PluginHost, registered: RegisteredAgents, agents: &AgentRegistry) -> Result<()> {
    for own in &registered.hosts {
        agents.add_host(PluginAgentHost::new(host, own))?;
    }
    for agent in registered.agents()? {
        agents.add_agent(agent)?;
    }
    for (role, agent) in registered.roles {
        agents.map_role(role, agent)?;
    }
    if let Some(capabilities) = registered.capabilities {
        agents.set_capabilities(Some(capabilities.catalog), capabilities.base_dir)?;
    }
    if let Some(secrets) = registered.secrets {
        agents.set_secrets(Some(secrets))?;
    }
    Ok(())
}

/// How a recorded generation gets its plugins' executors back. Without plugins in this process there is
/// nothing to make them with.
pub fn restore_plugin_executors(plugins: Option<Plugins>) -> RestorePluginExecutors {
    Rc::new(move |snapshot| {
        let plugins = plugins.clone();
        Box::pin(async move {
            match plugins {
                Some(plugins) => plugins.restore(&snapshot).await,
                None => Err(plugin_restoration_refusal("unavailable_plugin")),
            }
        })
    })
}
