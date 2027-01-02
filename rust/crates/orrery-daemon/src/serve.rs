//! `serve`: compose the daemon and run it until it is told to stop, from `serveDaemon` in
//! packages/cli/src/commands/index.ts.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use orrery_auth::bootstrap::{AuthDirectory, bootstrap_local_owner, open_auth_directory};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::transport::{LoopbackAuthOptions, TokenAuthOptions, validate_deployment};
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::in_flight::settled_within;
use orrery_base::{
    ErrorCode, LogLevel, Logger, OrreryError, Result, console_logger, json, node_path as path, system_clock,
};
use orrery_claude::launches::stop_left_claude_code;
use orrery_config::secrets_model::SecretsReadModel;
use orrery_control::maintenance::MaintenanceOptions;
use orrery_core::features::{FeatureContext, feature_enabled};
use orrery_dashboard::host_resources::daemon_host_resource_source;
use orrery_delegation::receipts::ParentActive;
use orrery_guards::agent_sandbox_probe::{AgentSandboxProbeOptions, probe_agent_sandbox};
use orrery_js::json;
use orrery_model::USAGE_LEDGER_FLAG;
use orrery_protocol::generated::handshake::{AGENT_METHODS, CONTROL_METHODS, PLAN_READ_METHODS, READ_METHODS};
use orrery_protocol::tailnet::{TailscaleClient, tailnet_https_enabled};
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION, SUBSCRIPTION_METHODS, format_protocol_version};
use orrery_reads::usage_model::UsageModelOptions;
use orrery_run::live_input::LiveExecution;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl, PeerRunStatus};
use orrery_server::{
    DaemonHandle, DaemonOptions, MethodSources, ProxySocketOptions, RuntimeIdle, TailnetIngressOptions, start_daemon,
};
use orrery_store::{UsageLedger, UsageLedgerOptions, workspace_identity};
use orrery_sys::os;
use orrery_triggers::feedback_profile::FeedbackProfileConfigReader;
use tokio::sync::Notify;

use crate::admissions::{admission_execution_source, admission_retries, continuation_admissions, request_submissions};
use crate::bootstrap::{App, bootstrap, component};
use crate::config_file::{LoadedConfig, load_config, read_config};
use crate::continuation_recovery::{ContinuationRecovery, explicit_recovery};
use crate::coordinator::{coordinator, warn_of_linked_daemons};
use crate::evals::evals_source;
use crate::hook_daemon_records::publish_daemon_lifecycle;
use crate::hook_dispatch_serve::{
    ServeHookDispatch, ServeHookDispatchOptions, hook_server_use, owner_secret_use, serve_hook_dispatch,
};
use crate::hook_trust_serve::daemon_hook_trust;
use crate::hooks::hooks_model;
use crate::judge::{judge_agents, judge_sessions, judge_status_source};
use crate::launcher_watch::{self, EndsWith, LauncherWatch, LauncherWatchOptions, OwnerWatch, port_given_up};
use crate::managed_deployment::launch_deployment;
use crate::memory::{ProjectMemory, attach_lifecycle, project_memory};
use crate::models::{Models, decide_uses, execution_runtime};
use crate::operator_reads::operator_sources;
use crate::peers::Peers;
use crate::program::Context;
use crate::proxy_socket::{proxy_socket_request, start_namespace_preflight};
use crate::revisions::revision_sources;
use crate::serve_dashboard::{announce_dashboard, dashboard_parts, devices_source};
use crate::session_factory::SessionLayout;
use crate::stop_signals::StopSignals;
use crate::store_opening::{StoreOpening, settle_store};
use crate::tailnet_ingress::{HTTPS_WARNING, TailnetIngressRequest, tailnet_ingress_request};
use crate::triggers::{self, TriggerParts};
use crate::update_bootstrap::UpdateBootstrap;

const DEFAULT_PORT: u16 = 6722;
/// How long steps that run, and what else is in flight, may go on once the daemon has stopped serving.
const EXIT_GRACE: Duration = Duration::from_secs(2);

pub async fn serve(context: Rc<Context>) -> Result<()> {
    let flags = &context.args.flags;
    if context.launch.installed_plugin_release.is_some() && flags.on("unauthenticated-loopback") {
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            "Installed plugin serve requires authenticated trusted composition",
        ));
    }
    let update = Rc::new(UpdateBootstrap::new(&context.launch));
    update.assert_closed_command("serve", flags)?;
    enter_update(&context, &update).await?;
    let port = port(flags.text("port"))?;
    let host = flags.text("host").unwrap_or("127.0.0.1");
    let launch = &context.launch;
    // The desktop app's own daemon ends with the app, so a reopened app is the only one on the store.
    let owner = launch.stop_with_owner.then(OwnerWatch::stdin);
    // A managed Windows daemon ends with its scheduled task, and starts once the one before it has.
    let launcher = (launch.ends_with)
        .or_else(|| launch.stop_with_launcher.then(launcher_watch::parent))
        .map(|process| LauncherWatch::new(process, LauncherWatchOptions::default()));
    if let Some(launcher) = launcher.as_ref().filter(|_| launch.stop_with_launcher) {
        let waiting = || {
            context.out(&format!(
                "port {port} is in use; waiting for the daemon before this one to give it up"
            ));
        };
        port_given_up(host, port, waiting).await;
        launcher.look();
    }
    let version = context.launch.version();
    let loaded = load_config(&context.cwd, config_path(&context), &update, version).await?;
    let logger = console_logger(LogLevel::Info);
    let store = settle_store(&loaded, &context.launch, &update, &*logger).await?;
    // The store's registration stays until the process ends, after the last write.
    let ends_with = EndsWith { launcher, owner };
    serve_store(&context, &update, &ends_with, &loaded, &store, logger).await
}

/// An empty `--config` counts as none.
fn config_path(context: &Context) -> Option<&str> {
    context.args.flags.text("config").filter(|file| !file.is_empty())
}

/// This process's slot in every update window around what the command names, before it reads anything
/// there. The configuration may name other directories, which `load_config` enters.
async fn enter_update(context: &Context, update: &UpdateBootstrap) -> Result<()> {
    let config = config_path(context).map(|file| path::resolve(&[file]));
    let home = path::resolve(&[&os::homedir()?, ".orrery"]);
    let mut paths = vec![context.cwd.as_str()];
    paths.extend(config.as_deref().map(path::dirname));
    paths.extend(context.args.flags.text("dir").filter(|dir| !dir.is_empty()));
    paths.push(&home);
    update.enter_command(&paths).await
}

/// Everything that reads or writes the store, from here until it is closed.
async fn serve_store(
    context: &Context,
    update: &Rc<UpdateBootstrap>,
    ends_with: &EndsWith,
    loaded: &LoadedConfig,
    store: &StoreOpening,
    logger: Rc<dyn Logger>,
) -> Result<()> {
    let app = bootstrap(loaded, &context.launch, store, logger).await?;
    let served = serve_app(context, update, ends_with, loaded, store, &app).await;
    app.stopping();
    settled_within(EXIT_GRACE).await;
    app.close().await;
    served
}

async fn serve_app(
    context: &Context,
    update: &Rc<UpdateBootstrap>,
    ends_with: &EndsWith,
    loaded: &LoadedConfig,
    store: &StoreOpening,
    app: &App,
) -> Result<()> {
    let flags = &context.args.flags;
    let host = flags.text("host").unwrap_or("127.0.0.1");
    let read_only = flags.on("read-only");
    let store_dir = loaded.store_dir();
    let models = Models::new(app, loaded, read_only, flags.text("dashboard-tls-key"))?;
    let hook_trust = daemon_hook_trust(app, &store_dir)?;
    let orchestrator: Rc<dyn OrchestratorControl> = app.orchestrator.clone();
    let engine = EngineSource::new(orchestrator.clone());
    let auth_dir = if flags.on("unauthenticated-loopback") {
        None
    } else {
        Some(open_auth_directory(Path::new(&path::resolve(&[
            &loaded.config_dir,
            "auth",
        ])))?)
    };
    let auth = auth_options(context, auth_dir.as_ref(), engine.clone());
    if let Some(hook_trust) = &hook_trust {
        hook_trust.start();
    }
    // Refuse an unsafe bind before rotating the credential local clients already use.
    validate_deployment(Some(&auth), host)?;
    let proxy_socket = proxy_socket_request(flags)?;
    let tailnet_client = TailscaleClient::default();
    let https = tailnet_https_enabled(&FeatureContext::default());
    let tailnet_ingress = tailnet_ingress_request(flags, https, &tailnet_client).await?;
    // Started now so its deadline overlaps start-up.
    let namespace_preflight =
        start_namespace_preflight(
            os::PLATFORM,
            || probe_agent_sandbox(AgentSandboxProbeOptions::default()),
        );
    let dashboard = dashboard_parts(context, loaded, app, auth_dir.as_ref(), tailnet_ingress.as_ref())?;
    decide_uses(app, auth_dir.as_ref(), engine.clone())?;
    let identity = create_daemon_identity(&workspace_identity(&store_dir).await?);
    // Advisory daemon-machine resources (#490): sampled only when a credential holding
    // `host.telemetry.read` asks, never on a timer. Token daemons only; the read refuses others.
    let host_resources = match &auth_dir {
        Some(_) => Some(daemon_host_resource_source(
            &identity.instance_id,
            Path::new(&store_dir),
            Path::new(&loaded.config_dir),
            Path::new(&os::tmpdir()),
        )?),
        None => None,
    };
    warn_of_linked_daemons(loaded, &*app.logger);
    let memory = project_memory(app, auth_dir.as_ref(), &identity.workspace_id)?;
    if let Some(memory) = &memory {
        attach_lifecycle(app, memory);
        memory.serve_steps(app);
    }
    // Claude Code a crashed daemon left running on the Claude Agent SDK route (#1953) is stopped before any
    // run is driven again, so a step that starts over does not share its workspace with it.
    if !read_only {
        stop_left_claude_code(&SessionLayout::of(loaded).claude_launches_dir(), app.logger.clone()).await;
    }
    let peers = Peers::start(app, auth_dir.as_ref(), read_only).await?;
    let judge_agents = judge_agents(context, app);
    // Before the hook dispatcher, which registers every session it opens for the writable-roots check.
    if let Some(auth_dir) = &auth_dir {
        judge_sessions(
            app,
            auth_dir,
            engine.clone(),
            &judge_agents,
            &store_dir,
            &identity.workspace_id,
        );
    }
    // Hooks (#1950, experimental flag `hooks`): live dispatch and the hook gates, only with the flag on
    // and only where this daemon drives runs (never --read-only).
    let hook_dispatch = match &hook_trust {
        Some(trust) if !read_only => {
            let options = ServeHookDispatchOptions {
                authorize: Some(owner_secret_use(app, auth_dir.as_ref())),
                servers: Some(hook_server_use(auth_dir.as_ref())),
                ..ServeHookDispatchOptions::new(&store_dir, trust, &identity, context.launch.version())
            };
            serve_hook_dispatch(app, options).await?
        }
        _ => None,
    };
    let live = match &auth_dir {
        Some(auth_dir) if !read_only => Some(execution_runtime(app, auth_dir, &identity)?),
        _ => None,
    };
    let release = || {
        if let Some(live) = &live {
            live.close();
        }
        if let Some(host_resources) = &host_resources {
            host_resources.close();
        }
    };
    let revision_sources = live.as_ref().map(|live| revision_sources(app, live)).transpose()?;
    let admission_retries = live.as_ref().and_then(|live| admission_retries(app, live)).map(Rc::new);
    let continuations = match &live {
        Some(live) => Some(continuation_admissions(app, &store_dir, live)?),
        None => None,
    };
    // Work that had not ended is taken up again by itself, except where a person has to ask for it.
    let explicit_recovery = explicit_recovery(update.is_closed(), &loaded.config_dir);
    // Start-up may have kept the watch's timer from running: a stopped task's daemon never listens.
    if let Some(launcher) = &ends_with.launcher {
        launcher.look();
    }
    let mut capabilities = vec![
        DaemonCapability::RunsRead,
        DaemonCapability::RunsSubscribe,
        DaemonCapability::WorkflowsValidateInputs,
    ];
    if models.writes.is_some() {
        capabilities.push(DaemonCapability::RunsControl);
    }
    capabilities.push(DaemonCapability::PlanRead);
    if models.writes.is_some() {
        capabilities.push(DaemonCapability::PlanWrite);
    }
    // Feedback triggers (#1852, #2152): off unless their flag is on.
    let trigger_reads = match &auth_dir {
        Some(_) if !read_only => triggers::reads(app, loaded, &identity.workspace_id),
        _ => None,
    };
    let mut sources = MethodSources {
        identity: Some(identity.clone()),
        store_dir: Some(store_dir.clone()),
        store: store.status.clone(),
        deployment: launch_deployment(&|name| std::env::var(name).ok()),
        reads: Some(models.reads.clone()),
        plans: Some(models.plans.clone()),
        plan_control: models.writes.as_ref().map(|writes| writes.plan_control.clone()),
        // `plan.changed` is folded from this process's plan journal, the store's own listener list.
        plan_changes: Some(app.orchestrator.stores().plan.journal.clone()),
        // A closed update start opens no agent.
        agents: (!update.is_closed()).then(|| models.agents.clone()),
        config: Some(models.config.clone()),
        workflow_inputs: Some(models.workflow_inputs.clone()),
        control: models.writes.as_ref().map(|writes| writes.control.clone()),
        admission_execution_source: Some(admission_execution_source(app)),
        remotes: (!read_only).then(|| {
            let (generations, workspace_id) = (app.generations.clone(), identity.workspace_id.clone());
            app.remote_sessions
                .enrolling(generations, workspace_id, store.writer.clone(), parent_active(app))
        }),
        memory: memory.as_ref().map(ProjectMemory::model),
        source: Some(engine.clone()),
        request_submissions: (live.as_ref())
            .and_then(|live| request_submissions(app, live))
            .map(Rc::new),
        admission_retries: admission_retries.clone(),
        revision_sources,
        continuation_admissions: continuations.clone(),
        operator_commands: models.writes.as_ref().map(|writes| writes.operator_commands.clone()),
        submission_workspace_id: Some(identity.workspace_id.clone()),
        live_inputs: live.as_ref().map(|live| live.port().clone() as _),
        ..MethodSources::new(context.launch.version(), capabilities)
    };
    let trigger_control = match (&auth_dir, &trigger_reads) {
        (Some(auth_dir), Some(reads)) => {
            let control = triggers::control(app, loaded, auth_dir, reads);
            triggers::sources(reads, &control).mount(&auth, &mut sources);
            Some(control)
        }
        _ => None,
    };
    let daemon = start_daemon(DaemonOptions {
        host: Some(host.to_owned()),
        port: port(flags.text("port"))?,
        workspace_id: Some(identity.workspace_id.clone()),
        secrets: Some(Rc::new(SecretsReadModel::new({
            let generations = app.generations.clone();
            move || generations.current().agents.clone()
        }))),
        host_resources: host_resources.clone().map(|source| Rc::new(source) as _),
        devices: dashboard.companion.map(devices_source),
        hooks: hook_trust
            .as_ref()
            .map(|trust| hooks_model(trust, hook_dispatch.as_ref(), read_only)),
        // An `orrery` hook's calls (#1943) go through the daemon's own guarded table, handed back here.
        on_hook_operator: hook_dispatch.as_ref().map(ServeHookDispatch::operator),
        judge_status: Some(judge_status_source(app, &store_dir, &identity.workspace_id)),
        operator: Some(operator_sources(
            app,
            &models,
            live.as_ref().map(|live| live.port().clone() as _),
            sources.revision_sources.as_ref(),
        )),
        runtime_idle: live.as_ref().map(|live| RuntimeIdle {
            runtime: live.clone(),
            orchestrator: app.orchestrator.clone(),
        }),
        maintenance: maintenance(update),
        coordinator: coordinator(app, loaded, &identity.workspace_id, memory.as_ref(), read_only),
        proxy_socket: proxy_socket.map(|socket_path| ProxySocketOptions {
            socket_path: socket_path.to_owned(),
        }),
        tailnet_ingress: tailnet_ingress.as_ref().map(|ingress| TailnetIngressOptions {
            socket_path: ingress.socket_path.clone(),
            app_capability: ingress.app_capability.clone(),
        }),
        peers: peers.as_ref().map(|peers| peers.source(app)),
        session_tools: peers.as_ref().map(Peers::session_tools),
        dashboard: dashboard.dashboard.as_ref().map(|serve| serve.option.clone()),
        dashboard_hub: dashboard.hub,
        evals: Some(evals_source(
            context,
            app,
            &store_dir,
            &loaded.config_dir,
            !explicit_recovery,
        )),
        usage: feature_enabled(USAGE_LEDGER_FLAG).then(|| UsageModelOptions {
            orchestrator: app.orchestrator.clone(),
            ledger: UsageLedger::new(
                &store_dir,
                UsageLedgerOptions {
                    logger: Some(app.logger.clone()),
                    ..UsageLedgerOptions::default()
                },
            ),
            logger: app.logger.clone(),
            read_only,
        }),
        ..DaemonOptions::new(sources, auth)
    })
    .await?;
    if let Some(peers) = &peers {
        peers.listening(loopback_endpoint(&daemon.host, daemon.port));
    }
    if let Some(auth_dir) = &auth_dir
        && !update.is_closed()
        && let Err(error) = bootstrap_local_owner(auth_dir).await
    {
        release();
        daemon.close().await?;
        return Err(error);
    }
    let recovery = ContinuationRecovery::start(&daemon, explicit_recovery, app.logger.clone());
    let admission_gates = hook_dispatch.as_ref().map(|dispatch| dispatch.admission_gates.clone());
    let consolidator = (memory.filter(|_| !read_only)).map(|memory| memory.consolidate(app, admission_gates));
    let feedback_triggers = match &auth_dir {
        Some(auth_dir) if !read_only => {
            let parts = TriggerParts {
                loaded,
                auth_dir,
                engine,
                workspace_id: &identity.workspace_id,
                admissions: admission_retries,
                reads: trigger_reads,
                control: trigger_control,
                configuration: configuration(context),
            };
            triggers::start(app, parts).await?
        }
        _ => None,
    };
    // What ended runs left going on a remote that could not be reached then (#2606).
    let delegation_cleanup = (!read_only && !explicit_recovery).then(|| {
        let logger = component(&app.logger, "delegation");
        app.remote_sessions
            .clean_up(app.generations.clone(), parent_active(app), logger)
    });
    // Live dispatch subscribes before `daemon.started` is published, and delivers nothing live until
    // the journal's recovery is done.
    if let Some(hook_dispatch) = &hook_dispatch {
        hook_dispatch.start()?;
    }
    let daemon_records = publish_daemon_lifecycle(app.lifecycle.as_ref(), app.generations.clone(), system_clock());
    announce_listeners(context, &daemon, tailnet_ingress.as_ref());
    // Whether the namespaces agents' sandboxes start from can be made here, so a container whose seccomp or
    // AppArmor profile forbids them says so at start. Advisory only: each route still checks its own sandbox
    // when a session starts and refuses without it.
    if let Some(preflight) = namespace_preflight {
        let said = preflight.await;
        if said.warning {
            context.err(&format!("warning: {}", said.line));
        } else {
            context.out(&said.line);
        }
    }
    let served = dashboard.dashboard.as_ref();
    let announced = announce_dashboard(context, &daemon, served, auth_dir.as_ref(), &tailnet_client);
    let dashboard_status = match announced.await {
        Ok(status) => status,
        Err(error) => {
            release();
            daemon.close().await?;
            return Err(error);
        }
    };
    // Before the last lines: who waits for them may tell this daemon to stop at once.
    let signals = StopSignals::listen(context.launch.ends_with.is_some());
    announce_work(context, loaded, &models, auth_dir.as_ref());
    if update.is_closed() {
        let target = json!({
            "workspaceId": identity.workspace_id,
            "instanceId": identity.instance_id,
            "processId": std::process::id(),
        });
        let receipt = update
            .startup_receipt(&loaded.config_dir, &store_dir, target, async || {
                app.closed_work_state().await
            })
            .await?;
        context.out(&format!("closed update validation: {}", json::stringify(&receipt)));
    }
    if let Some(socket) = &daemon.socket_url {
        context.out(&format!(
            "notifications on {socket}: {}",
            SUBSCRIPTION_METHODS.join(", ")
        ));
    }
    let stopped = stopped(signals, ends_with).await;
    if let Some(daemon_records) = &daemon_records {
        daemon_records.stopping();
    }
    // Let running deliveries finish (bounded), then stop: what is pending stays in the journal.
    if let Some(hook_dispatch) = &hook_dispatch {
        hook_dispatch.close().await;
    }
    if let Some(status) = dashboard_status {
        status.clear();
    }
    let last_recovery = recovery.map(ContinuationRecovery::stop);
    if let Some(triggers) = feedback_triggers {
        triggers.close().await;
    }
    if let Some(cleanup) = delegation_cleanup {
        cleanup.close().await;
    }
    if let Some(consolidator) = consolidator {
        consolidator.close();
    }
    if let Some(peers) = &peers {
        peers.stop().await;
    }
    judge_agents.close().await;
    if let Some(peers) = &peers {
        peers.revoke_tokens();
    }
    if let Some(last_recovery) = last_recovery {
        last_recovery.await;
    }
    daemon.stop_evals().await;
    stopped?;
    release();
    daemon.close().await?;
    if let Some(continuations) = continuations {
        continuations.drain().await;
    }
    Ok(())
}

/// Whether a parent run may still use its delegations: an ended run is never taken up again (#2606).
fn parent_active(app: &App) -> ParentActive {
    let orchestrator = app.orchestrator.clone();
    Rc::new(move |run_id| {
        let (orchestrator, run_id) = (orchestrator.clone(), run_id.to_owned());
        Box::pin(async move { Ok(orchestrator.peer_run_status(&run_id).await? == PeerRunStatus::Live) })
    })
}

/// Reads the configuration that `serve` was started on, as it is now.
fn configuration(context: &Context) -> FeedbackProfileConfigReader {
    let (cwd, file) = (context.cwd.clone(), config_path(context).map(str::to_owned));
    Rc::new(move || {
        let (cwd, file) = (cwd.clone(), file.clone());
        Box::pin(async move { read_config(&cwd, file.as_deref()).await })
    })
}

/// What starts this daemon closed, and what closes it while an update waits to replace it.
fn maintenance(update: &Rc<UpdateBootstrap>) -> MaintenanceOptions {
    let given = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let (new, existing) = (update.clone(), update.clone());
    MaintenanceOptions {
        token: given("ORRERY_MAINTENANCE_TOKEN"),
        admission_file: given("ORRERY_ADMISSION_FILE").map(Into::into),
        new_admission_open: Some(Rc::new(move || Ok(new.admission_open()))),
        existing_work_open: Some(Rc::new(move || Ok(existing.existing_work_open()))),
        ..MaintenanceOptions::default()
    }
}

/// How callers sign in: with a token from the workspace's auth directory, or not at all when the
/// owner asked for that.
fn auth_options(context: &Context, auth_dir: Option<&AuthDirectory>, engine: Rc<EngineSource>) -> DaemonAuthOptions {
    let list = |name| context.args.flags.list(name).unwrap_or_default().to_vec();
    match auth_dir {
        Some(auth_dir) => DaemonAuthOptions::Token(TokenAuthOptions {
            allowed_origins: list("allow-origin"),
            audit: Some(auth_dir.audit.clone()),
            trusted_proxies: list("trusted-proxy"),
            ..TokenAuthOptions::new(auth_dir.credentials.clone(), auth_dir.ownership.clone(), engine)
        }),
        None => DaemonAuthOptions::LoopbackUnauthenticated(LoopbackAuthOptions {
            allowed_origins: list("allow-origin"),
            audit: None,
        }),
    }
}

/// What the daemon says once it listens. The app and the tests read the first line for the address.
fn announce_listeners(context: &Context, daemon: &DaemonHandle, tailnet_ingress: Option<&TailnetIngressRequest>) {
    context.out(&format!(
        "orrery daemon {} listening on {} (protocol {})",
        context.launch.version(),
        daemon.url,
        format_protocol_version(&PROTOCOL_VERSION)
    ));
    match (&daemon.ingress_socket, tailnet_ingress) {
        (Some(socket), Some(ingress)) => {
            context.out(&format!("tailnet ingress listening on {socket}"));
            context.out(&format!(
                "point tailscale serve at it once, as root: {}",
                ingress.serve_command
            ));
            if ingress.cert_domain.is_none() {
                context.err(&format!("warning: {HTTPS_WARNING}"));
            }
        }
        (Some(socket), None) => context.out(&format!(
            "proxy socket listening on {socket}; a TLS sidecar sharing its directory fronts it"
        )),
        (None, _) => {}
    }
}

/// What it serves, and how to sign in.
fn announce_work(context: &Context, loaded: &LoadedConfig, models: &Models, auth_dir: Option<&AuthDirectory>) {
    context.out(&format!(
        "serving {}: {}, {}",
        loaded.store_dir(),
        READ_METHODS.join(", "),
        AGENT_METHODS.join(", ")
    ));
    context.out(&format!("serving the plan: {}", PLAN_READ_METHODS.join(", ")));
    context.out(&match &models.writes {
        Some(_) => format!("driving runs: {}", CONTROL_METHODS.join(", ")),
        None => {
            "read-only: no 'runs.control' capability, and the control methods are absent from this daemon".to_owned()
        }
    });
    context.out(&match auth_dir {
        Some(auth_dir) => format!(
            "authentication: token; local token file: {}",
            auth_dir.token_file.display()
        ),
        None => "authentication: explicit unauthenticated loopback compatibility mode; any local process may call \
                 this daemon"
            .to_owned(),
    });
}

/// Until a signal, or the end of what this daemon ends with.
async fn stopped(signals: Result<StopSignals>, ends_with: &EndsWith) -> Result<()> {
    let signals = signals?;
    let gone = Rc::new(Notify::new());
    let notified = gone.clone();
    ends_with.serving(move || notified.notify_one());
    tokio::select! {
        () = signals.told() => {}
        () = gone.notified() => {}
    }
    Ok(())
}

/// `--port`, read as JavaScript's `Number` reads it.
fn port(given: Option<&str>) -> Result<u16> {
    let Some(text) = given else { return Ok(DEFAULT_PORT) };
    let number = orrery_js::number::from_string(text);
    if number.fract() == 0.0 && (0.0..=65535.0).contains(&number) {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole number in range"
        )]
        return Ok(number as u16);
    }
    Err(OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("--port must be a port number, got '{text}'"),
    ))
}

/// The loopback URL of a listener on `host`, or `None` when it does not listen on loopback.
pub fn loopback_endpoint(host: &str, port: u16) -> Option<String> {
    match host.trim_start_matches('[').trim_end_matches(']') {
        "127.0.0.1" | "localhost" | "0.0.0.0" => Some(format!("http://127.0.0.1:{port}")),
        "::1" | "::" => Some(format!("http://[::1]:{port}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_port_as_javascript_does() {
        for (text, number) in [
            ("0", 0),
            ("65535", 65535),
            ("", 0),
            (" 80 ", 80),
            ("0x10", 16),
            ("8e3", 8000),
            ("-0", 0),
        ] {
            assert_eq!(port(Some(text)).unwrap(), number, "{text:?}");
        }
        assert_eq!(port(None).unwrap(), DEFAULT_PORT);
        for text in ["65536", "-1", "1.5", "x", "NaN", "Infinity"] {
            assert_eq!(
                port(Some(text)).unwrap_err().message(),
                format!("--port must be a port number, got '{text}'")
            );
        }
    }

    #[test]
    fn names_only_loopback_listeners() {
        assert_eq!(loopback_endpoint("0.0.0.0", 1).as_deref(), Some("http://127.0.0.1:1"));
        assert_eq!(loopback_endpoint("[::1]", 2).as_deref(), Some("http://[::1]:2"));
        assert_eq!(loopback_endpoint("192.168.1.4", 3), None);
    }
}
