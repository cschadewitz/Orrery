//! Which hooks an event reaches, the run context their envelopes carry, and every directory agents
//! can write now.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::Result;
use orrery_core::hooks::{
    HookCommandVariables, HookRefusedRoot, HookRefusedRootsOptions, daemon_hooks, hook_events, hook_refused_roots,
    hook_sources,
};
use orrery_engine::orchestrator::Orchestrator;
use orrery_hooks::hooks::{
    HookEnvelopeScope, HookEnvelopeStep, HookEventScope, HookGateScope, HookRunScope, HookRunScopes,
};
use orrery_hooks::lifecycle::{LifecycleBus, LifecycleDelivery, LifecycleLog, RawLifecycleEvent};
use orrery_model::{HookSource, HooksConfig, OrreryConfig};
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::Orchestrator as _;

use super::admitted_generations::{AdmittedGenerations, unavailable};
use super::session_roots::{SessionRoots, union_writable_roots};
use super::test_source::HookTestRuns;
use crate::bootstrap::App;

/// How far a live parent chain is followed to its root.
const MAX_DEPTH: usize = 64;

/// `hooks.http.allowedUrls`.
pub(super) fn allowed_urls(hooks: Option<&HooksConfig>) -> Option<Vec<String>> {
    hooks?.http.as_ref()?.allowed_urls.clone()
}

/// `hooks.limits.queuePerHook`.
fn queue_per_hook(hooks: Option<&HooksConfig>) -> Option<usize> {
    usize::try_from(hooks?.limits.as_ref()?.queue_per_hook?).ok()
}

/// The run and step an envelope is about, and the run's redaction.
pub(super) fn envelope_scope(scope: &HookRunScope, step: Option<HookEnvelopeStep>) -> HookEnvelopeScope {
    HookEnvelopeScope {
        run: scope.run.clone(),
        step,
        secrets: scope.redaction.clone(),
    }
}

/// What this daemon knows about the runs and sessions that hooks are asked about. The orchestrator
/// holds the gates made over it, so both live as long as the process.
pub(super) struct HookContexts {
    config_dir: String,
    pub variables: HookCommandVariables,
    orchestrator: Rc<Orchestrator>,
    generations: Rc<ConfigurationGenerations>,
    bus: LifecycleBus,
    pub scopes: HookRunScopes,
    pub sessions: SessionRoots,
    admitted: AdmittedGenerations<Rc<GenerationMaterial>>,
}

impl HookContexts {
    pub fn new(app: &App, bus: LifecycleBus, variables: HookCommandVariables) -> Self {
        HookContexts {
            config_dir: app.config_dir.clone(),
            variables,
            orchestrator: app.orchestrator.clone(),
            generations: app.generations.clone(),
            bus,
            scopes: HookRunScopes::new(app.orchestrator.clone(), app.generations.clone()),
            sessions: SessionRoots::default(),
            admitted: AdmittedGenerations::default(),
        }
    }

    pub fn current(&self) -> Rc<GenerationMaterial> {
        self.generations.current()
    }

    fn roots_of(&self, generation: &GenerationMaterial) -> Vec<HookRefusedRoot> {
        let inputs = generation.snapshot.workspace_inputs.as_ref();
        let options = HookRefusedRootsOptions {
            kepler_task_dir: inputs.and_then(|inputs| inputs.kepler_task_dir.as_deref()),
            ..HookRefusedRootsOptions::new(inputs.map_or(&self.config_dir, |inputs| &inputs.config_dir))
        };
        hook_refused_roots(&generation.snapshot.config, &options)
    }

    /// Every directory agents can write now: both generations' roots and every open session's. With
    /// `every_run`, the roots of every generation a live or admitting run was admitted under as well,
    /// for a test, which is outside any run (#1944).
    pub fn writable_roots(&self, admitted: Option<Rc<GenerationMaterial>>, every_run: bool) -> Vec<HookRefusedRoot> {
        self.writable_roots_with(self.current(), admitted, every_run)
    }

    fn writable_roots_with(
        &self,
        active: Rc<GenerationMaterial>,
        admitted: Option<Rc<GenerationMaterial>>,
        every_run: bool,
    ) -> Vec<HookRefusedRoot> {
        let mut generations = vec![active];
        generations.extend(admitted);
        if every_run {
            generations.extend(self.orchestrator.hook_generations());
        }
        let roots_of = |generation: &GenerationMaterial| self.roots_of(generation);
        union_writable_roots(generations, roots_of, &self.sessions.directories())
    }

    /// Every directory agents can write now, with `active`'s configuration: what an `mcp` hook's server
    /// must lie outside. For a run's event, under its admitted generation too.
    pub async fn server_roots(
        &self,
        active: Rc<GenerationMaterial>,
        run_id: Option<&str>,
    ) -> Result<Vec<HookRefusedRoot>> {
        let admitted = match run_id {
            Some(run_id) => Some(self.scopes.run(run_id).await.ok_or_else(unavailable)?.generation),
            None => None,
        };
        Ok(self.writable_roots_with(active, admitted, false))
    }

    /// The hooks and context of the event's run, with the step's when the event names one and a hook
    /// could take it.
    async fn run_context(&self, event: &RawLifecycleEvent) -> Option<(HookRunScope, HookEnvelopeScope)> {
        let run_id = event.run_id.as_deref()?;
        let scope = self.scopes.run(run_id).await?;
        // Its events, not its matcher.
        let named = |hook: &orrery_core::hooks::DeclaredHook| hook_events(&hook.definition).contains(&event.name);
        let step = match &event.step_run_id {
            Some(step_run_id) if scope.hooks.iter().any(named) => Some(self.scopes.step(run_id, step_run_id).await?),
            _ => None,
        };
        let envelope = envelope_scope(&scope, step);
        Some((scope, envelope))
    }

    fn daemon_scope(&self) -> HookEventScope {
        let current = self.current();
        let hooks = current.snapshot.config.hooks.as_ref();
        HookEventScope {
            hooks: if hook_sources(hooks).contains(&HookSource::Daemon) {
                daemon_hooks(hooks)
            } else {
                Vec::new()
            },
            variables: self.variables.clone(),
            run: None,
            queue_per_hook: queue_per_hook(hooks),
            allowed_urls: allowed_urls(hooks),
        }
    }

    /// The dispatcher's `scope`.
    pub async fn event_scope(&self, event: RawLifecycleEvent) -> Option<HookEventScope> {
        if event.run_id.is_none() {
            return Some(self.daemon_scope());
        }
        let (scope, mut run) = self.run_context(&event).await?;
        let remembered = self.admitted.remember(&event, scope.generation.clone());
        run.secrets = remembered.with(run.secrets);
        let hooks = scope.config().hooks.as_ref();
        Some(HookEventScope {
            queue_per_hook: queue_per_hook(hooks),
            allowed_urls: allowed_urls(hooks),
            hooks: scope.hooks,
            variables: self.variables.clone(),
            run: Some(run),
        })
    }

    /// The dispatcher's `writable_roots`.
    pub async fn event_roots(&self, event: RawLifecycleEvent) -> Result<Vec<HookRefusedRoot>> {
        let Some(run_id) = &event.run_id else {
            return Ok(self.writable_roots(None, false));
        };
        let resolve = async || Some(self.scopes.run(run_id).await?.generation);
        let admitted = self.admitted.admitted(&event, resolve).await?;
        Ok(self.writable_roots(Some(admitted), false))
    }

    /// The gates' `scope`.
    pub async fn gate_scope(&self, event: RawLifecycleEvent) -> Option<HookGateScope> {
        let (scope, run) = self.run_context(&event).await?;
        Some(HookGateScope {
            allowed_urls: allowed_urls(scope.config().hooks.as_ref()),
            hooks: scope.hooks,
            variables: self.variables.clone(),
            run: Some(run),
        })
    }

    /// The gates' `writable_roots`.
    pub async fn gate_roots(&self, event: RawLifecycleEvent) -> Vec<HookRefusedRoot> {
        let scope = match &event.run_id {
            Some(run_id) => self.scopes.run(run_id).await,
            None => None,
        };
        self.writable_roots(scope.map(|scope| scope.generation), false)
    }

    /// The generation of a run this process drives or is admitting.
    pub fn live_generation(&self, run_id: &str) -> Option<Rc<GenerationMaterial>> {
        self.orchestrator.hook_run(run_id)?.generation
    }

    /// The root of a run this process drives, by its live parent chain; `None` past one it does not.
    pub fn live_root(&self, run_id: &str) -> Option<String> {
        let mut at = run_id.to_owned();
        for _ in 0..MAX_DEPTH {
            match self.orchestrator.hook_run(&at)?.parent_run_id {
                Some(parent) => at = parent,
                None => return Some(at),
            }
        }
        None
    }
}

#[async_trait(?Send)]
impl HookTestRuns for HookContexts {
    async fn roots(&self, admitted: Option<Rc<GenerationMaterial>>) -> Result<Vec<HookRefusedRoot>> {
        Ok(self.writable_roots(admitted, true))
    }

    async fn replay(&self, run_id: &str) -> Result<Vec<LifecycleDelivery>> {
        self.bus.replay(&LifecycleLog::run(run_id), None).await
    }

    async fn scope(&self, run_id: &str) -> Option<HookRunScope> {
        self.scopes.run(run_id).await
    }

    async fn step(&self, run_id: &str, step_run_id: &str) -> Option<HookEnvelopeStep> {
        self.scopes.step(run_id, step_run_id).await
    }
}

/// The local host's id, where the owner's secrets are read.
pub(super) fn local_host_id(config: &OrreryConfig) -> String {
    let local = config.hosts.iter().find(|host| host.r#type() == "local");
    local.map_or("local", |host| host.id()).to_owned()
}
