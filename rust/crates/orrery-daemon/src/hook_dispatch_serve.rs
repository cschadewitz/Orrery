//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md "What `orrery serve` wires"): live hook
//! dispatch and the hook gates in `orrery serve`, only while the flag is on. With it off nothing here
//! is constructed, nothing is opened and no file is made. From packages/cli/src/hook-dispatch-serve.ts.
//!
//! What it wires, over the same trust store and hook journal the hook reads use:
//!
//! - **The observe dispatcher** (`HookDispatcher`) on the lifecycle bus, recovered from the journal
//!   before it takes a live event, with the `http` effect outbox under the store
//!   (`<store>/hook-effects/`).
//! - **The gates**: `run.admit`, `step.pre` and `prompt.pre` (`HookGates`), `step.completing` and
//!   `memory.admitting` (`HookCompletionGates`), chained after plugins' gates so neither can loosen
//!   the other; `tool.pre` and `permission.request` (`HookToolGate`) per agent session.
//! - **Which hooks**: a run's are those of the generation it was admitted under and its pinned
//!   workflow (`HookRunScopes`); an event outside a run reaches the daemon's hooks of the active
//!   generation. A run whose scope cannot be read fails closed at every gate.
//! - **Writable roots, now**: the configuration roots of the active generation and of the run's
//!   admitted one, and the directories of every agent session this process has open (its working
//!   directory, its additional directories and the roots it reported), registered before the
//!   session is opened and kept until its process is gone (`SessionRoots`).
//! - **Containment**: this host's route, probed once (`hook_containment`). The runner decides: a
//!   command hook starts only inside a route, and its answer is read only from an end that counts: a
//!   pid namespace's, or a Windows Job Object's. Elsewhere command deliveries end `refused` (no route) or
//!   `completion-unverified` (a cgroup leaf), and their gates take their failure decision.
//! - **Secrets**: the daemon owner's `secret.use`, audited (`ServeHookDispatchOptions::authorize`).
//!
//! - **`mcp` and `orrery` hooks** (#1943), each call made with one current credential of the principal
//!   that trusted the hook: `mcp` through `ServeHookMcp`, its observe deliveries through their own
//!   outbox (`<store>/hook-mcp-effects/`); `orrery` through the executor the daemon hands back over its
//!   guarded method table (`operator`). Until it does, and without token authentication, an `orrery`
//!   hook calls nothing and fails (`forbidden`).
//!
//! Not wired, and why:
//!
//! - `hook.ran` for observe deliveries is not appended to the run's log (the run is usually over by
//!   then, and its log has one writer): the journal holds every delivery and `hooks.deliveries.list`
//!   reads it. The tool gates do append `hook.ran`, durably, before their answer is applied.
//!
//! **`hooks.test`** (#1944, protocol 2.133) is offered from here (`test`), over the same runner,
//! containment, process slots, secrets and trust store as a delivery. Its writable roots are a
//! snapshot of the roots this daemon tracks: the active generation's configuration roots, those of
//! every generation a run this process drives (or is admitting) was admitted under, and every open
//! session's directories. A recorded event (`--from-run`) is read back from the run's own log by the
//! same replay the dispatcher recovers with, with the run's context and redaction as a delivery
//! gets them, and its check adds the roots of the generation that run was admitted under, finished
//! or not, as the run's delivery would (`hook_test_source`).

mod admitted_generations;
mod contexts;
mod secret_use;
mod session_roots;
mod test_source;

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_auth::hook_credential::HookServerUseAuthority;
use orrery_base::{
    AbortController, Json, LocalBoxFuture, Logger, Promise, Result, json, node_path as path, system_clock,
};
use orrery_control::hooks_model::HooksTestSource;
use orrery_core::features::feature_enabled;
use orrery_core::hooks::{HOOKS_FLAG, PathFlavour, hook_command_variables, run_hooks};
use orrery_engine::orchestrator::ToolHookSessionScope;
use orrery_hooks::hook_runner::{
    AuthorizeHookSecretUse, HookContainmentChoice, HookHttpSent, HookMcpClient, HookProcessSlots, HookRunnerOptions,
    HookSecrets, hook_containment, run_hook_command,
};
use orrery_hooks::hooks::{
    HOOK_ADMISSION_GATES, HOOK_COMPLETION_GATES, HookBacklogAttention, HookCommandRunner, HookCompletionGates,
    HookDispatchProblem, HookDispatcher, HookDispatcherOptions, HookEnvelopeDaemon, HookEnvelopeRedaction,
    HookEnvelopeRun, HookEnvelopeScope, HookEnvelopeStep, HookGateFailure, HookGates, HookGatesOptions,
    HookHttpEffects, HookHttpSettings, HookMcpEffects, HookOrreryAnswer, HookOrrerySettings, HookSetup,
    HookToolFailure, HookToolGate, HookToolGateOptions,
};
use orrery_hooks::lifecycle::{
    LifecycleBus, LifecycleGateRunner, LifecycleSubscription, RawLifecycleEvent, chain_gate_runners,
};
use orrery_model::{OrreryConfig, WorkspaceProviderConfig};
use orrery_protocol::{HelloResultIdentity, PROTOCOL_VERSION, format_protocol_version};
use orrery_server::OnHookOperator;
use orrery_store::{
    EffectOutbox, HOOK_EFFECT_OUTBOX_DIR, HOOK_MCP_EFFECT_OUTBOX_DIR, HookJournal, HookTrustStore, JsonlDurableInbox,
    JsonlDurableInboxOptions, hook_http_effect_record_schema, hook_mcp_effect_record_schema,
};
use orrery_sys::crypto;

use self::contexts::{HookContexts, allowed_urls, envelope_scope, local_host_id};
use crate::bootstrap::App;
use crate::hook_mcp_serve::{ServeHookMcp, ServeHookMcpOptions};
use crate::hook_trust_serve::DaemonHookTrust;

pub use self::admitted_generations::{AdmittedGenerations, Remembered};
pub use self::secret_use::{hook_server_use, owner_secret_use};
pub use self::session_roots::{SessionRoots, union_writable_roots};
pub use self::test_source::{HookTestRuns, hook_test_source};

/// `HOOK_CONFIG_DEFAULTS.limits.maxConcurrent`.
const MAX_CONCURRENT_DEFAULT: i64 = 16;
/// How long `close` lets what runs finish.
const DRAIN: Duration = Duration::from_secs(5);

pub struct ServeHookDispatchOptions {
    pub store_dir: String,
    pub trust: Rc<HookTrustStore>,
    pub journal: Rc<dyn HookJournal>,
    pub daemon: HookEnvelopeDaemon,
    /// Decides and audits, on the daemon owner's secret grants, each use a hook makes of a secret.
    /// Without it no hook is given one.
    pub authorize: Option<AuthorizeHookSecretUse>,
    /// Decides and audits, on the credentials of the principal that trusted the hook, each use an `mcp`
    /// hook makes of a catalog server. Without it no such hook is available.
    pub servers: Option<HookServerUseAuthority>,
    /// This host's containment route; probed once by default.
    pub containment: Option<HookContainmentChoice>,
}

impl ServeHookDispatchOptions {
    /// Over the store and journal of `trust`, in the daemon that `identity` and `version` name.
    pub fn new(store_dir: &str, trust: &DaemonHookTrust, identity: &HelloResultIdentity, version: &str) -> Self {
        ServeHookDispatchOptions {
            store_dir: store_dir.to_owned(),
            trust: trust.store.clone(),
            journal: trust.journal.clone(),
            daemon: HookEnvelopeDaemon {
                instance_id: identity.instance_id.clone(),
                workspace_id: identity.workspace_id.clone(),
                orrery_version: version.to_owned(),
                protocol: format_protocol_version(&PROTOCOL_VERSION),
            },
            authorize: None,
            servers: None,
            containment: None,
        }
    }
}

pub struct ServeHookDispatch {
    /// The gates `memory.admitting` asks, for the consolidation source: plugins' first, then the hooks'.
    pub admission_gates: Rc<dyn LifecycleGateRunner>,
    /// The route command hooks run in here, or why they are refused.
    pub containment: HookContainmentChoice,
    /// What `hooks.test` runs with here (#1944): the daemon offers the method with it.
    pub test: HooksTestSource,
    bus: LifecycleBus,
    dispatcher: HookDispatcher,
    mcp: Option<ServeHookMcp>,
    executor: Rc<OnceCell<HookOrrerySettings>>,
    stopping: AbortController,
    started: RefCell<Option<Promise<()>>>,
    subscription: RefCell<Option<LifecycleSubscription>>,
}

/// Live dispatch and the hook gates, or `None` with the flag off or without a bus.
pub async fn serve_hook_dispatch(app: &App, options: ServeHookDispatchOptions) -> Result<Option<ServeHookDispatch>> {
    let Some(bus) = app.lifecycle.clone().filter(|_| feature_enabled(HOOKS_FLAG)) else {
        return Ok(None);
    };
    let containment = match options.containment {
        Some(containment) => containment,
        None => hook_containment().await,
    };
    let logger = app.logger.clone();
    let platform = if cfg!(windows) {
        PathFlavour::Win32
    } else {
        PathFlavour::Posix
    };
    let variables = hook_command_variables(&app.config_dir, platform);
    let contexts = Rc::new(HookContexts::new(app, bus.clone(), variables));
    // Hosts, secrets and the workspace are restart-required: the active generation's at start hold.
    let current = contexts.current();
    let config = &current.snapshot.config;
    let limits = config.hooks.as_ref().and_then(|hooks| hooks.limits.as_ref());
    let max_concurrent = limits.and_then(|limits| limits.max_concurrent);
    let slots = HookProcessSlots::new(max_concurrent.unwrap_or(MAX_CONCURRENT_DEFAULT))?;
    let version = options.daemon.orrery_version.clone();
    let mcp = (options.servers).map(|authority| servers(&contexts, authority, &slots, &logger, version));
    let executor: Rc<OnceCell<HookOrrerySettings>> = Rc::default();
    let setup = HookSetup {
        // The owner's secrets only, decided and audited at each use; read on the daemon's own host.
        secrets: options.authorize.map(|authorize| HookSecrets {
            catalog: config.secrets.clone().unwrap_or_default(),
            host_id: local_host_id(config),
            authorize,
            read: None,
        }),
        runner: Some(runner(containment.clone())),
        http: Some(HookHttpSettings::default()),
        mcp: mcp.as_ref().map(ServeHookMcp::settings),
        orrery: Some(late(&executor)),
        ..HookSetup::new(
            options.trust,
            options.daemon,
            workspace_root(config, &app.config_dir),
            slots,
        )
    };

    // Every session the orchestrator opens (each step's, the coordinator's host) is registered.
    let factory = contexts.sessions.wrap(app.orchestrator.session_factory.get());
    app.orchestrator.session_factory.set(factory);

    let dispatcher = dispatcher(&contexts, &setup, &bus, &options.store_dir, options.journal, &logger)?;
    let own = gates(&contexts, &setup, &logger)?;
    let plugins = app.orchestrator.lifecycle_gates.get();
    let admission_gates = chain_gate_runners([plugins, Some(own.clone())]).unwrap_or(own);
    app.orchestrator.lifecycle_gates.set(Some(admission_gates.clone()));
    // The gates are asked from here on, so a run with gate hooks may be driven (#2600).
    app.orchestrator.refuse_run.set(None);
    app.orchestrator.tool_hooks.set({
        let (contexts, setup) = (contexts.clone(), setup.clone());
        Some(Rc::new(move |session| tool_gate(&contexts, &setup, session).map(Some)))
    });

    let stopping = AbortController::new();
    let route = containment.clone();
    let source = HooksTestSource {
        workspace_root: Some(setup.workspace_root.clone()),
        // A tool hook is tested by its deliveries alone.
        setup: HookSetup {
            mcp: None,
            orrery: None,
            ..setup
        },
        roots: None,
        recorded: None,
        containment: Some(Rc::new(move || route.clone())),
        signal: Some(stopping.signal()),
    };
    let route = match &containment {
        Ok(containment) => containment.kind().as_str(),
        Err(refusal) => refusal.code.as_str(),
    };
    logger.info(
        "hooks: live dispatch and gates are on (experimental)",
        json!({ "containment": route }),
    );
    Ok(Some(ServeHookDispatch {
        admission_gates,
        containment,
        test: hook_test_source(source, contexts.clone()),
        bus,
        dispatcher,
        mcp,
        executor,
        stopping,
        started: RefCell::default(),
        subscription: RefCell::default(),
    }))
}

impl ServeHookDispatch {
    /// Take the daemon's executor for `orrery` hooks, once the daemon has built its guarded table.
    pub fn operator(&self) -> OnHookOperator {
        let executor = self.executor.clone();
        Box::new(move |given| _ = executor.set(given))
    }

    /// Recover the journal, then take live events. Resolves once recovery is done.
    pub fn start(&self) -> Result<Promise<()>> {
        if let Some(started) = &*self.started.borrow() {
            return Ok(started.clone());
        }
        // Recovery first: live deliveries wait on it inside the dispatcher, so lanes keep log order.
        let recovered = self.dispatcher.recover(Vec::new());
        let subscription = self.bus.subscribe(self.dispatcher.consumer(), None)?;
        self.subscription.replace(Some(subscription));
        self.started.replace(Some(recovered.clone()));
        Ok(recovered)
    }

    /// Let what runs finish (bounded), then stop: nothing more starts, pending deliveries stay journaled.
    pub async fn close(&self) {
        self.close_within(DRAIN).await;
    }

    pub async fn close_within(&self, drain: Duration) {
        let settled = async {
            self.bus.settled().await;
            self.dispatcher.settled().await;
        };
        _ = tokio::time::timeout(drain, settled).await;
        self.stopping.abort_default();
        if let Some(subscription) = self.subscription.take() {
            subscription.close();
        }
        self.dispatcher.close().await;
        if let Some(mcp) = &self.mcp {
            mcp.settled().await;
        }
    }
}

/// The catalog servers that `mcp` hooks call.
fn servers(
    contexts: &Rc<HookContexts>,
    authority: HookServerUseAuthority,
    slots: &HookProcessSlots,
    logger: &Rc<dyn Logger>,
    version: String,
) -> ServeHookMcp {
    let (current, opened, writable) = (contexts.clone(), contexts.clone(), contexts.clone());
    ServeHookMcp::new(ServeHookMcpOptions {
        generation: Rc::new(move || current.current()),
        session_directories: Rc::new(move || opened.sessions.directories()),
        writable_roots: Rc::new(move |active, run_id| {
            let contexts = writable.clone();
            Box::pin(async move { contexts.server_roots(active, run_id.as_deref()).await })
        }),
        authority,
        slots: slots.clone(),
        logger: logger.clone(),
        client_info: HookMcpClient {
            name: "orrery".to_owned(),
            version,
        },
    })
}

/// The daemon's executor, once there is one: until then an `orrery` hook calls nothing.
fn late(executor: &Rc<OnceCell<HookOrrerySettings>>) -> HookOrrerySettings {
    let executor = executor.clone();
    HookOrrerySettings {
        execute: Rc::new(move |call| match executor.get() {
            Some(given) => (given.execute)(call),
            None => Box::pin(async {
                Ok(HookOrreryAnswer::Refused {
                    code: HookToolFailure::Forbidden,
                    sent: HookHttpSent::No,
                })
            }),
        }),
    }
}

/// `tool.pre` and `permission.request` for one agent session.
fn tool_gate(contexts: &Rc<HookContexts>, setup: &HookSetup, session: ToolHookSessionScope) -> Result<HookToolGate> {
    let rc = session.rc;
    let admitted = contexts.live_generation(&rc.id);
    // Without the run's generation its hooks are those of the active one, and every one fails closed.
    let used = admitted.clone().unwrap_or_else(|| contexts.current());
    let hooks = used.snapshot.config.hooks.as_ref();
    let local = session.host_type == "local";
    let mut setup = setup.clone();
    if local {
        setup.workspace_root.clone_from(&session.cwd);
    }
    HookToolGate::new(HookToolGateOptions {
        setup,
        hooks: run_hooks(hooks, &rc.definition),
        variables: contexts.variables.clone(),
        context: {
            let (contexts, rc) = (contexts.clone(), rc.clone());
            let admitted = admitted.is_some();
            let (agent_id, host_id, step) = (session.agent.id.clone(), session.host_id, session.step);
            Rc::new(move || {
                if !admitted {
                    return None;
                }
                let root_run_id = contexts.live_root(&rc.id)?;
                let step = step();
                let step = HookEnvelopeStep {
                    agent_id: Some(agent_id.clone()),
                    host_id: Some(host_id.clone()),
                    ..HookEnvelopeStep::new(step.id, step.node_id, step.node_type, step.attempt)
                };
                let run = HookEnvelopeRun {
                    id: rc.id.clone(),
                    root_run_id,
                    workflow_id: rc.definition.id.clone(),
                    workflow_version: rc.definition.version.clone(),
                };
                let secrets = rc.clone();
                Some(HookEnvelopeScope {
                    run,
                    step: Some(step),
                    secrets: HookEnvelopeRedaction::new(move |value| secrets.redact_secrets(value)),
                })
            })
        },
        writable_roots: {
            let contexts = contexts.clone();
            Rc::new(move || {
                let roots = contexts.writable_roots(admitted.clone(), false);
                Box::pin(async move { Ok(roots) })
            })
        },
        agent_host: (!local).then_some(session.cwd),
        allowed_urls: allowed_urls(hooks),
        clock: None,
        ran: Rc::new(move |_, payload| {
            let rc = rc.clone();
            Box::pin(async move { rc.emit(payload).await.map(drop) })
        }),
    })
}

fn runner(containment: HookContainmentChoice) -> HookCommandRunner {
    Rc::new(move |request, options| {
        let options = HookRunnerOptions {
            containment: Some(containment.clone()),
            ..options
        };
        Box::pin(run_hook_command(request, options))
    })
}

/// The daemon's workspace root on this host, for an envelope's relative paths.
fn workspace_root(config: &OrreryConfig, config_dir: &str) -> String {
    match &config.workspace {
        WorkspaceProviderConfig::Local(workspace) => {
            path::resolve(&[config_dir, workspace.root.as_deref().unwrap_or(".")])
        }
        WorkspaceProviderConfig::GitWorktree(workspace) => path::resolve(&[config_dir, &workspace.repo]),
        WorkspaceProviderConfig::Kepler(_) => config_dir.to_owned(),
    }
}

/// `ask`, given `contexts` too, as an option that asks about one event.
fn asking<T: 'static, F: Future<Output = T> + 'static>(
    contexts: &Rc<HookContexts>,
    ask: impl Fn(Rc<HookContexts>, RawLifecycleEvent) -> F + 'static,
) -> Rc<dyn Fn(RawLifecycleEvent) -> LocalBoxFuture<'static, T>> {
    let contexts = contexts.clone();
    Rc::new(move |event| Box::pin(ask(contexts.clone(), event)))
}

/// The observe dispatcher.
fn dispatcher(
    contexts: &Rc<HookContexts>,
    setup: &HookSetup,
    bus: &LifecycleBus,
    store_dir: &str,
    journal: Rc<dyn HookJournal>,
    logger: &Rc<dyn Logger>,
) -> Result<HookDispatcher> {
    let clock = system_clock();
    let now: Rc<dyn Fn() -> String> = Rc::new(move || clock.iso_now());
    let inbox = JsonlDurableInbox::new(
        path::resolve(&[store_dir, HOOK_EFFECT_OUTBOX_DIR]),
        hook_http_effect_record_schema,
        JsonlDurableInboxOptions::default(),
    );
    let effects = HookHttpEffects::new(EffectOutbox::new(Rc::new(inbox)), now.clone(), None);
    let inbox = JsonlDurableInbox::new(
        path::resolve(&[store_dir, HOOK_MCP_EFFECT_OUTBOX_DIR]),
        hook_mcp_effect_record_schema,
        JsonlDurableInboxOptions::default(),
    );
    let mcp_effects = HookMcpEffects::new(EffectOutbox::new(Rc::new(inbox)), now, None);
    let bus = bus.clone();
    let (backlogged, failed) = (logger.clone(), logger.clone());
    HookDispatcher::new(HookDispatcherOptions {
        http_effects: Some(effects),
        mcp_effects: Some(mcp_effects),
        attention: Some(Rc::new(move |item: HookBacklogAttention| {
            backlogged.warn("hook deliveries are backlogged", json!({ "hookRef": item.hook_ref }));
        })),
        problem: Some(Rc::new(move |problem: HookDispatchProblem| {
            let mut fields = json!({
                "code": problem.code.as_str(),
                "journalId": problem.journal_id,
                "deliveryId": problem.delivery_id,
                "hookRef": problem.hook_ref,
            });
            if let Json::Object(fields) = &mut fields {
                fields.retain(|_, value| !value.is_null());
            }
            failed.warn("hook dispatch problem", fields);
        })),
        ..HookDispatcherOptions::new(
            setup.clone(),
            journal,
            asking(contexts, async |contexts, event| Ok(contexts.event_scope(event).await)),
            asking(contexts, async |contexts, event| contexts.event_roots(event).await),
            Rc::new(move |log| {
                let bus = bus.clone();
                Box::pin(async move { bus.replay(&log, None).await })
            }),
            crypto::random_uuid(),
        )
    })
}

/// The gates of runs, steps, prompts and memory.
fn gates(
    contexts: &Rc<HookContexts>,
    setup: &HookSetup,
    logger: &Rc<dyn Logger>,
) -> Result<Rc<dyn LifecycleGateRunner>> {
    let logger = logger.clone();
    let shared = HookGatesOptions {
        failed: Some(Rc::new(move |failure: HookGateFailure| {
            logger.warn(
                "hook gate: a hook failed",
                json!({
                    "hookRef": failure.hook_ref,
                    "event": failure.event.as_str(),
                    "reason": failure.reason,
                    "counted": failure.counted.as_str(),
                }),
            );
        })),
        ..HookGatesOptions::new(
            setup.clone(),
            asking(contexts, async |contexts, event| Ok(contexts.gate_scope(event).await)),
            asking(contexts, async |contexts, event| Ok(contexts.gate_roots(event).await)),
        )
    };
    let admission: Rc<dyn LifecycleGateRunner> = Rc::new(HookGates::new(shared.clone(), &HOOK_ADMISSION_GATES)?);
    let completion: Rc<dyn LifecycleGateRunner> = Rc::new(HookCompletionGates::new(shared, &HOOK_COMPLETION_GATES)?);
    Ok(chain_gate_runners([Some(admission), Some(completion)]).expect("two runners are given"))
}
