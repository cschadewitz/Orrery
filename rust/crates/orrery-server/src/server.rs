//! The daemon's HTTP surface: `POST /rpc` takes one request envelope and answers with one response
//! envelope; `GET /health` is for process supervisors.
//!
//! Notifications need a connection the daemon can push on, which HTTP has not got, so an engine feed
//! also brings up a WebSocket endpoint on `/socket` (socket.rs). That is strictly additive: `hello`
//! and every read method still work over `/rpc` with no socket in sight.
//!
//! Both endpoints authenticate before anything else happens (#328, `orrery_auth`): `start_daemon`
//! refuses to start without an explicit `auth` policy, a request is admitted on its headers before
//! its body is read, and every method runs behind the guard. `GET /health` is the one unauthenticated
//! answer, and all it ever says is `{ "ok": true }`.
//!
//! With the experimental `daemon-dashboard` flag on, a token-mode daemon also answers the workspace
//! proof without a credential (`POST /link/proof`, #2011, link_proof.rs), on its TCP listener only, to
//! a loopback peer only, and at most `LINK_PROOF_ANSWERS_PER_MINUTE` a minute: a keyed value that says
//! nothing to a caller who does not already hold one of its credentials.

mod coordinator;
mod dashboard;
pub(crate) mod dispatch;
mod evals;
mod host_resources;
mod mobile;
mod operator;
mod operator_reads;
mod peers;
mod routes;
mod runtime_idle;
mod views;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use async_trait::async_trait;
use futures_util::future::{join, join_all, join3};
use orrery_auth::audit::{AuditRecord, AuditSink};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::link_proof::LINK_PROOF_ANSWERS_PER_MINUTE;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::resources::{PlanName, ResourceResolver, RunFacts};
use orrery_auth::transport::{TailnetIngressProfile, security_error, validate_deployment, validate_ingress};
use orrery_auth::{
    Authorizer, AuthorizerOptions, DaemonAuthOptions, MethodContext, MethodTable, Permission, TransportGate, holds,
    principal_of,
};
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, system_clock};
use orrery_config::SecretsReadModel;
use orrery_control::admission_retry::AdmissionRetryModel;
use orrery_control::evals::{EvalsService, EvalsSource};
use orrery_control::hooks_model::{HookActor, HooksModel};
use orrery_control::maintenance::{Maintenance, MaintenanceOptions};
use orrery_coordinator::relay_credential::RelayCredentialSource;
use orrery_coordinator::service::CoordinatorService;
use orrery_core::features::feature_enabled;
use orrery_core::hooks::HOOKS_FLAG;
use orrery_dashboard::dashboard::daemon::DashboardDaemon;
use orrery_dashboard::dashboard::hub::DashboardHubOptions;
use orrery_dashboard::dashboard::options::{DASHBOARD_FLAG, DashboardOptions};
use orrery_dashboard::dashboard::rate_limit::ReadLimiter;
use orrery_dashboard::mobile_outbox::MobileOutbox;
use orrery_dashboard::operator_host_resources::HostResourceReadSource;
use orrery_hooks::hooks::HookOrrerySettings;
use orrery_protocol::{HelloResultIdentity, socket_url_for};
use orrery_reads::usage_model::{UsageModel, UsageModelOptions};
use orrery_ui::view_service::UiViewServiceOptions;

use crate::callers::Callers;
use crate::hook_operator::HookOperator;
use crate::http::{Acceptor, HttpServer, listen_error_at, listen_tcp};
use crate::methods::{
    ActingOnHooks, CurrentPrincipal, HookMethods, JudgeStatusRead, JudgeStatusSource, MethodSources, SecretsRead,
    methods_for,
};
use crate::session_rpc::SessionRpcOptions;
use crate::socket::{SocketEndpoint, SocketOptions};
use crate::tailnet_ingress::{IngressSocketChecks, prepare_ingress_socket};

use coordinator::{Admitting, MountedCoordinator};
pub use coordinator::{
    CoordinatorMemorySource, CoordinatorSection, CoordinatorServiceSource, CoordinatorSource, OneOffLaunch,
};
use dashboard::GuardedDispatch;
use dispatch::Pending;
pub use dispatch::{AuthorizeOperation, Refusal, dispatch, published, refusal_of};
pub use mobile::{DevicePush, DevicesSource};
use operator::{Composition, LateTable};
pub use operator_reads::OperatorSources;
pub use peers::{PeerPrincipalSource, PeersSource};
use routes::{LinkProofRoute, Listener, Routes};
pub use runtime_idle::RuntimeIdle;
use views::MountedViews;

/// How `start_daemon` is told what to serve. Make one with [`DaemonOptions::new`] and set the rest.
pub struct DaemonOptions {
    /// What the methods answer from, and what `hello` says. Its `identity` and `process_id` are the
    /// server's to fill in when they are not given.
    pub sources: MethodSources,
    /// How callers are authenticated. There is no default: `start_daemon` refuses to start without it,
    /// and `LoopbackUnauthenticated` has to be asked for, and is refused off loopback.
    /// `docs/daemon-security.md` has both modes.
    pub auth: Option<DaemonAuthOptions>,
    /// Persistent store identity initialized by the owner at bootstrap.
    pub workspace_id: Option<String>,
    /// Default `127.0.0.1`.
    pub host: Option<String>,
    /// `0` (the default) picks a free port; read the real one from `DaemonHandle::port`.
    pub port: u16,
    /// The opt-in tailnet ingress listener (#1644): a second listener on a Unix socket that only
    /// `tailscale serve` is configured to reach. Linux and token mode only; the socket's directory must
    /// be the daemon user's private directory. The caller decides whether the host's Tailscale version is
    /// vetted (#1645) and leaves this unset otherwise.
    pub tailnet_ingress: Option<TailnetIngressOptions>,
    /// The proxy socket (#1863): the same second listener, for a TLS-terminating sidecar in front of a
    /// containerized daemon. The same socket and request rules as `tailnet_ingress`, without the app
    /// capability gate and without the Tailscale release check, which is the caller's. One or the other,
    /// never both.
    pub proxy_socket: Option<ProxySocketOptions>,
    /// The session toolset endpoint (#1855, `POST /session-rpc`): the token store and each toolset's
    /// server side. Absent when no toolset is wired; then the path is not found.
    pub session_tools: Option<SessionRpcOptions>,
    /// `secrets.list` and `secrets.check` (#336): the references the active configuration defines.
    pub secrets: Option<Rc<SecretsReadModel>>,
    /// The hooks (#1938) and `hooks.changed`: served only while the `hooks` flag is on, whatever is given
    /// here. The owner's acts (#1944) also need `control`.
    pub hooks: Option<Rc<HooksModel>>,
    /// Is handed the executor that an `orrery` hook's call goes through (#1943), over this daemon's own
    /// guarded table: only with `hooks`, beside `control` and with token authentication, whose credentials
    /// the call is bound to.
    pub on_hook_operator: Option<OnHookOperator>,
    /// `judge.status` (#701): where the plain-language rule judge's setup stands.
    pub judge_status: Option<JudgeStatusSource>,
    /// What drives runs here, for the proof that this process is idle (`daemon.runtime*`). With token
    /// authentication only.
    pub runtime_idle: Option<RuntimeIdle>,
    /// What starts the daemon closed, and what holds it closed while it is updated.
    pub maintenance: MaintenanceOptions,
    /// What the operator reads (`operator.*`) answer from: mounted only with token authentication and a
    /// workspace identity.
    pub operator: Option<OperatorSources>,
    /// Advisory readings of this machine (#490), for a credential that holds `host.telemetry.read`: mounted
    /// only with token authentication and a workspace identity.
    pub host_resources: Option<Rc<dyn HostResourceReadSource>>,
    /// Device pairing and the phone's side (#472): served only with token authentication and a workspace
    /// identity.
    pub devices: Option<DevicesSource>,
    /// The coordinator (#1880): mounted only while the `coordinator` flag is on.
    pub coordinator: Option<CoordinatorSource>,
    /// Where a person's agent-designed views are kept (#1967), read only while the `agent-ui` flag is on.
    /// Absent, a daemon with a store keeps them in it (`<store>/ui-views/`); a test gives an in-memory
    /// journal.
    pub ui_views: Option<UiViewServiceOptions>,
    /// Peer collaboration (#373): mounted only while the experimental `peer-collaboration` flag is on.
    pub peers: Option<PeersSource>,
    /// Serve the daemon dashboard under `/dashboard/` (#2003, docs/adr/0015-daemon-dashboard.md): the
    /// listeners that carry it, the page's files and the local network listener's settings. Nothing is
    /// mounted unless the experimental `daemon-dashboard` flag is on, this is given and it lists a
    /// listener.
    pub dashboard: Option<DashboardOptions>,
    /// The dashboard hub (#2012): the members this daemon reads for `dashboard.fleet`. Used only when the
    /// dashboard's reads are mounted (the `daemon-dashboard` flag on, token authentication, an identity).
    pub dashboard_hub: Option<DashboardHubOptions>,
    /// What experiments are run with (#2474): used only while the `evals` flag is on. Without `control`
    /// (`--read-only`) they can be read, and none is run.
    pub evals: Option<EvalsSource>,
    /// The usage ledger (#345): given only while the `usage-ledger` flag is on.
    pub usage: Option<UsageModelOptions>,
    /// Instead of the table made from `sources`.
    pub methods: Option<MethodTable>,
    /// Overridable so a test can close the agent-output batch window by hand.
    pub batch_ms: Option<u64>,
    /// The `mobile.invalidated` coalescing window, for a test. Default one second.
    pub mobile_interval_ms: Option<u64>,
}

pub type OnHookOperator = Box<dyn FnOnce(HookOrrerySettings)>;

#[derive(Clone, Debug)]
pub struct TailnetIngressOptions {
    pub socket_path: String,
    pub app_capability: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ProxySocketOptions {
    pub socket_path: String,
}

impl DaemonOptions {
    pub fn new(sources: MethodSources, auth: DaemonAuthOptions) -> Self {
        DaemonOptions {
            sources,
            auth: Some(auth),
            workspace_id: None,
            host: None,
            port: 0,
            tailnet_ingress: None,
            proxy_socket: None,
            session_tools: None,
            secrets: None,
            hooks: None,
            on_hook_operator: None,
            judge_status: None,
            operator: None,
            host_resources: None,
            devices: None,
            runtime_idle: None,
            coordinator: None,
            peers: None,
            ui_views: None,
            maintenance: MaintenanceOptions::default(),
            dashboard: None,
            dashboard_hub: None,
            evals: None,
            usage: None,
            methods: None,
            batch_ms: None,
            mobile_interval_ms: None,
        }
    }
}

/// A daemon that is serving.
pub struct DaemonHandle {
    pub host: String,
    pub port: u16,
    pub url: String,
    /// The WebSocket URL, when this daemon was given an engine feed to subscribe to.
    pub socket_url: Option<String>,
    /// The ingress socket's path, when `tailnet_ingress` or `proxy_socket` was given.
    pub ingress_socket: Option<String>,
    /// The dashboard's local network listener (#2015), when it is open.
    pub dashboard_lan: Option<DashboardLan>,
    /// One bounded sweep of the continuations that an earlier daemon left. Each goes on with the sealed
    /// credential that asked for it, never with a process owner's.
    pub recover_continuations: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>>,
    /// The attention outbox (#475), when a push provider was given. Stopped by `close`.
    pub mobile_outbox: Option<Rc<MobileOutbox>>,
    running: Rc<Running>,
}

/// Where a browser opens the dashboard's local network listener, the SHA-256 fingerprint of the
/// certificate it serves, and the peer ranges it admits.
#[derive(Clone, Debug, PartialEq)]
pub struct DashboardLan {
    pub url: String,
    pub fingerprint: String,
    pub peers: Vec<String>,
}

/// What `close` has to stop.
struct Running {
    servers: Vec<HttpServer>,
    sockets: Vec<Rc<SocketEndpoint>>,
    /// Set only where runs are admitted.
    admissions: Option<Rc<AdmissionRetryModel>>,
    coordinator: Option<CoordinatorService>,
    views: MountedViews,
    dashboard: Option<Rc<DashboardDaemon>>,
    /// What sends the phones their alerts (#475).
    outbox: Option<Rc<MobileOutbox>>,
    evals: Option<EvalsService>,
    usage: Option<Rc<UsageModel>>,
    pending: Rc<Pending>,
    closed: RefCell<Option<Promise<Result<()>>>>,
}

impl DaemonHandle {
    /// Stop transports and await dispatched method handlers, including disconnected callers. Every call
    /// waits for the same closing.
    pub async fn close(&self) -> Result<()> {
        let closing = self
            .running
            .closed
            .borrow_mut()
            .get_or_insert_with(|| {
                self.running.stop();
                Promise::spawn(close(self.running.clone()))
            })
            .clone();
        closing.await
    }

    /// Start no more eval trials and let go of those under way (#2474), where experiments are served.
    /// `close` does it too; call it first when their execution authority ends before that.
    pub async fn stop_evals(&self) {
        if let Some(evals) = &self.running.evals {
            evals.close().await;
        }
    }
}

impl Running {
    /// From this moment no call is let in, and no connection becomes a WebSocket: one that did while
    /// the open ones are being closed would be left over.
    fn stop(&self) {
        self.pending.close();
        for socket in &self.sockets {
            socket.detach();
        }
    }
}

async fn close(running: Rc<Running>) -> Result<()> {
    running.stop();
    // Automatic admission attachment verifies durable receipts outside the RPC handler. Fence it now and
    // retain its reads through settlement.
    let admissions = running.admissions.as_ref().map(|model| model.close());
    let evals = running.evals.clone();
    let evals = evals.map(|evals| Promise::start(async move { evals.close().await }));
    // The dashboard hears of it first: no watch and no read of a member outlives this. Its members' links
    // may take longer to close than the rest.
    let dashboard = async {
        if let Some(dashboard) = &running.dashboard {
            dashboard.close().await;
        }
    };
    // The alerts stop here too, and the pass that runs now is waited for.
    let outbox = async {
        if let Some(outbox) = &running.outbox {
            outbox.close().await;
        }
    };
    join3(outbox, dashboard, close_transports(&running)).await;
    if let Some(admissions) = admissions {
        admissions.await;
    }
    if let Some(evals) = evals {
        evals.await;
    }
    if let Some(usage) = &running.usage {
        usage.close().await;
    }
    Ok(())
}

async fn close_transports(running: &Running) {
    // Every listener stops accepting at once. An open socket is not one of the server's connections any
    // more, so each needs its own closing.
    let servers = join_all(running.servers.iter().map(HttpServer::close));
    let sockets = join_all(running.sockets.iter().map(|socket| socket.close()));
    join(servers, sockets).await;
    // Every coordinator turn ends and every coordinator session closes with the daemon.
    if let Some(coordinator) = &running.coordinator {
        coordinator.shutdown().await;
    }
    // Handler rejection still settles its work. Dispatch retains the original error.
    running.pending.settled().await;
    running.views.close().await;
}

/// The loopback mode's principal sees everything, so it never resolves a resource.
struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        false
    }
    async fn plan(&self, _id_or_key: &str) -> Result<Option<PlanName>> {
        Ok(None)
    }
}

/// The caller as its credential says it is now, when it still holds the permission.
fn current_principal(auth: DaemonAuthOptions) -> CurrentPrincipal {
    Rc::new(move |ctx, permission| {
        let bound = &principal_of(ctx).ok_or_else(auth_required)?.principal;
        let Some(token) = auth.token() else {
            return Ok(bound.clone());
        };
        let credential_id = bound.credential_id.as_deref().ok_or_else(auth_required)?;
        let latest = token.credentials.current(credential_id).map_err(|_| auth_invalid())?;
        if latest.id != bound.id || !holds(&latest, permission) {
            return Err(auth_forbidden());
        }
        Ok(latest)
    })
}

/// Who acts on a hook (#1944). The caller is taken as it is now: a revoked or narrowed credential stops
/// acting.
fn acting_on_hooks(auth: &DaemonAuthOptions) -> ActingOnHooks {
    let current = current_principal(auth.clone());
    let audit = auth.audit().cloned().unwrap_or_else(|| Rc::new(NoAudit));
    Rc::new(move |ctx| {
        let transport = principal_of(ctx).ok_or_else(auth_required)?.meta.transport;
        let principal = current(ctx, Permission::HooksTrust)?;
        if !holds(&principal, Permission::HooksTrust) {
            return Err(auth_forbidden());
        }
        Ok(HookActor {
            principal,
            audit: audit.clone(),
            transport,
        })
    })
}

/// For a daemon that keeps no audit log.
struct NoAudit;

impl AuditSink for NoAudit {
    fn record(&self, _entry: AuditRecord) {}
}

fn authorizer_for(auth: &DaemonAuthOptions) -> Rc<Authorizer> {
    let options = match auth {
        DaemonAuthOptions::Token(token) => {
            let credentials = token.credentials.clone();
            AuthorizerOptions {
                current_principal: Some(Rc::new(move |principal| {
                    let id = principal.credential_id.as_deref().ok_or_else(auth_required)?;
                    credentials.current(id).map_err(|_| auth_invalid())
                })),
                audit: token.audit.clone(),
                ..AuthorizerOptions::new(token.resolver.clone(), token.ownership.clone())
            }
        }
        DaemonAuthOptions::LoopbackUnauthenticated(loopback) => AuthorizerOptions {
            current_principal: Some(Rc::new(|principal| Ok(principal.clone()))),
            audit: loopback.audit.clone(),
            ..AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory())
        },
    };
    Authorizer::new(options)
}

pub async fn start_daemon(options: DaemonOptions) -> Result<DaemonHandle> {
    let host = options.host.clone().unwrap_or_else(|| "127.0.0.1".to_owned());
    // Before anything is built: an unsafe or absent policy is a refusal to start, not a warning.
    let auth = validate_deployment(options.auth.as_ref(), &host)?.clone();
    if options.tailnet_ingress.is_some() && options.proxy_socket.is_some() {
        return Err(security_error(
            "the tailnet ingress and the proxy socket are one listener: give one of them",
        ));
    }

    let ingress = ingress_options(&options);
    if let Some((_, profile)) = &ingress {
        validate_ingress(&auth, profile)?;
    }
    let mount = dashboard::mounted(
        options.dashboard.as_ref(),
        &auth,
        &host,
        options.tailnet_ingress.is_some(),
    )?;

    let mut sources = options.sources;
    if sources.identity.is_none()
        && let Some(workspace_id) = &options.workspace_id
    {
        sources.identity = Some(create_daemon_identity(workspace_id));
    }
    if let (Some(identity), Some(workspace_id)) = (&sources.identity, &options.workspace_id)
        && identity.workspace_id != *workspace_id
    {
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            "daemon identity does not match its workspace",
        ));
    }
    sources.process_id = Some(std::process::id());
    let runtime = options.runtime_idle.filter(|_| auth.token().is_some());
    let proof = runtime.as_ref().zip(sources.identity.as_ref());
    let proof = proof.and_then(|(runtime, identity)| runtime.proof(identity));
    let runtime = runtime.filter(|_| proof.is_some());
    let maintenance = Maintenance::new(MaintenanceOptions {
        runtime: proof,
        ..options.maintenance
    });
    sources.maintenance = Some(maintenance.clone());
    let current = current_principal(auth.clone());
    sources.judge_status = options.judge_status.map(|source| JudgeStatusRead {
        source,
        current: current.clone(),
        secrets: options.secrets.clone(),
        credentials: auth.token().map(|token| token.credentials.clone()),
    });
    if let Some(model) = options.secrets {
        sources.secrets = Some(SecretsRead { model, current });
    }
    if let Some(model) = options.hooks.filter(|_| feature_enabled(HOOKS_FLAG)) {
        let actor = Some(acting_on_hooks(&auth));
        sources.hooks = Some(HookMethods { model, actor });
    }
    let threads = match &options.coordinator {
        Some(CoordinatorSource::Service(service)) => Some(service.journal.clone()),
        _ => None,
    };
    let authorizer = authorizer_for(&auth);
    let admitting = Admitting {
        auth: &auth,
        authorizer: &authorizer,
    };
    let coordinator = MountedCoordinator::mount(options.coordinator, &sources, admitting);
    sources.coordinator.clone_from(&coordinator.model);
    sources.coordinator_relays.clone_from(&coordinator.relays);
    peers::mount(options.peers, &mut sources, threads);
    // The app relay's credential (#1903): the desktop app obtains, with its own credential, the
    // coordinator credential its relay carries for a remote coordinator. Only with token authentication
    // and a workspace identity, and with both the `coordinator` and the incubating `coordinator-remote`
    // flags on (#1908); `methods_for` mounts it only where the daemon writes.
    if feature_enabled("coordinator")
        && feature_enabled("coordinator-remote")
        && let (Some(token), Some(identity)) = (auth.token(), &sources.identity)
    {
        sources.coordinator_relay_credentials = Some(RelayCredentialSource {
            credentials: token.credentials.clone(),
            workspace_id: identity.workspace_id.clone(),
            clock: system_clock(),
        });
    }
    let table = LateTable::default();
    bind_callers(&mut sources, &auth, &authorizer, &table);
    sources.host_resource_read = host_resources::mount(options.host_resources, &sources, &auth, &authorizer);
    let outbox = mobile::mount(
        options.devices,
        options.operator.as_ref(),
        &mut sources,
        &auth,
        &authorizer,
    );
    sources.operator_reads = operator_reads::operator_reads(options.operator, &sources, &table);
    sources.usage = options.usage.map(UsageModel::new);
    evals::mount(options.evals, &mut sources, &auth, &authorizer, &maintenance);
    let gate = Rc::new(TransportGate::new(auth.clone(), &host, authorizer.clone())?);
    let views = MountedViews::mount(options.ui_views, &mut sources, &auth, &authorizer);
    let dashboard = dashboard::dashboard_of(
        mount,
        options.dashboard_hub,
        &auth,
        &authorizer,
        &sources,
        gate.revalidate_ms(),
    )?;
    sources.dashboard = dashboard
        .as_ref()
        .map(|dashboard| dashboard::methods_of(dashboard, &sources));
    let sources = Rc::new(sources);
    if let Some(runtime) = &runtime {
        runtime.bind(&auth, &sources)?;
    }

    // The guard is outermost: a caller is authorized before maintenance admission is consulted, so an
    // unauthorized caller cannot even learn that an update is in progress.
    let answered = match options.methods {
        Some(table) => maintenance.wrap(&table),
        None => methods_for(&sources),
    };
    let pending = Rc::<Pending>::default();
    let methods = Rc::new(pending.wrap(authorizer.guard(&answered)));
    table.bind(&methods);
    views.start(&methods);
    coordinator.start(&auth, &authorizer, &methods);

    let ctx = MethodContext::default();
    // An `orrery` hook's calls (#1943): through the same guarded, drained table as every transport.
    if let Some(on_operator) = options.on_hook_operator
        && let (Some(_), Some(_), Some(token)) = (&sources.hooks, &sources.control, auth.token())
    {
        let credentials = token.credentials.clone();
        let operator = HookOperator {
            methods: Rc::downgrade(&methods),
            ctx: ctx.clone(),
            principals: Rc::new(move |id| credentials.current_for_principal(id)),
            authorizer: authorizer.clone(),
        };
        on_operator(operator.settings());
    }
    if let Some(dashboard) = &dashboard {
        let dispatch = GuardedDispatch {
            methods: methods.clone(),
            ctx: ctx.clone(),
            authorizer: authorizer.clone(),
        };
        dashboard.serve(methods.clone(), Rc::new(dispatch));
    }
    let sign_ins = dashboard.as_ref().and_then(|dashboard| dashboard.sign_in_changes());
    let endpoint = |gate: &Rc<TransportGate>| {
        let source = sources.source.clone()?;
        Some(SocketEndpoint::new(SocketOptions {
            methods: methods.clone(),
            ctx: ctx.clone(),
            source,
            gate: gate.clone(),
            authorizer: authorizer.clone(),
            models: sources.clone(),
            dashboard_watches: dashboard.as_ref().and_then(|dashboard| dashboard.watches()),
            dashboard_sign_ins: sign_ins.clone(),
            batch_ms: options.batch_ms,
            mobile_interval_ms: options.mobile_interval_ms,
        }))
    };
    let routes = Rc::new(Routes {
        methods: methods.clone(),
        ctx: ctx.clone(),
        authorizer: authorizer.clone(),
        session_tools: options.session_tools.clone(),
        link_proof: link_proof_route(&auth, sources.identity.as_ref()),
        dashboard: dashboard.clone(),
    });
    let acceptor = Acceptor::Tcp(listen_tcp(&host, options.port).await?);
    let port = acceptor.port().unwrap_or(options.port);
    let url = format!("http://{host}:{port}");
    let socket = endpoint(&gate);
    let handler = routes.clone().handler(gate, Listener::Main, socket.clone());
    let mut running = Running {
        servers: vec![HttpServer::serve(acceptor, handler)],
        sockets: socket.iter().cloned().collect(),
        admissions: sources.admission_retries.clone(),
        coordinator: coordinator.service,
        views,
        dashboard: dashboard.clone(),
        outbox: outbox.clone(),
        evals: sources.evals.as_ref().map(|evals| evals.service.clone()),
        usage: sources.usage.clone(),
        pending,
        closed: RefCell::new(None),
    };

    let mut ingress_socket = None;
    if let Some((socket_path, profile)) = ingress {
        let label = profile.label.clone();
        let gate = TransportGate::with(auth.clone(), &host, authorizer.clone(), Some(profile), None);
        let listening = async {
            let gate = Rc::new(gate?);
            let (path, listener) = listen_ingress(&socket_path, label.as_deref()).await?;
            Ok((path, listener, gate))
        };
        match listening.await {
            Ok((path, listener, gate)) => {
                let socket = endpoint(&gate);
                running.sockets.extend(socket.clone());
                let handler = routes.clone().handler(gate, Listener::TailnetIngress, socket);
                running.servers.push(HttpServer::serve(listener, handler));
                ingress_socket = Some(path);
            }
            // A daemon that reports a failed start leaves nothing serving.
            Err(error) => {
                close(Rc::new(running)).await?;
                return Err(error);
            }
        }
    }

    let mut dashboard_lan = None;
    if let Some(dashboard) = &dashboard
        && let Some(profile) = dashboard.lan_profile()
    {
        let gate = TransportGate::with(auth, &host, authorizer, None, Some(profile));
        let listening = async { Ok((Rc::new(gate?), listen_lan(dashboard).await?)) };
        match listening.await {
            Ok((gate, listener)) => {
                dashboard.lan_listening(listener.port().unwrap_or_default());
                let handler = routes.handler(gate, Listener::Lan, None);
                running.servers.push(HttpServer::serve(listener, handler));
                dashboard_lan = dashboard.lan().map(|lan| DashboardLan {
                    url: lan.url(),
                    fingerprint: lan.fingerprint.clone(),
                    peers: lan.peers.clone(),
                });
            }
            Err(error) => {
                close(Rc::new(running)).await?;
                return Err(error);
            }
        }
    }
    // Only once the daemon is up: a failed start leaves no timer behind.
    if let Some(outbox) = &running.outbox {
        outbox.start();
    }
    if let Some(evals) = &running.evals {
        evals.start();
    }
    if let Some(dashboard) = &dashboard {
        // An IPv6 loopback in brackets, so the dashboard's URL parses.
        if host.contains(':') && !host.starts_with('[') {
            dashboard.main_listening(&format!("http://[{host}]:{port}"));
        } else {
            dashboard.main_listening(&url);
        }
        // Members are read once this daemon serves: the first read of each now.
        dashboard.start();
    }

    Ok(DaemonHandle {
        socket_url: socket.is_some().then(|| socket_url_for(&url)),
        url,
        host,
        port,
        ingress_socket,
        dashboard_lan,
        recover_continuations: recover_continuations(&sources),
        mobile_outbox: outbox,
        running: Rc::new(running),
    })
}

fn recover_continuations(sources: &Rc<MethodSources>) -> Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>> {
    let (model, callers) = sources.continuations()?;
    let (model, maintenance) = (model.clone(), sources.maintenance.clone());
    Some(Rc::new(move || {
        let (model, callers, maintenance) = (model.clone(), callers.clone(), maintenance.clone());
        Box::pin(async move {
            // Existing continuations may drain; the full idle fence still refuses timer entry.
            if let Some(maintenance) = maintenance
                && maintenance.existing_work_closed()?
            {
                return Ok(());
            }
            model
                .recover_batch(async |entry| callers.recovering(&entry).await)
                .await
        })
    }))
}

/// The dashboard's local network listener (#2015): its own TLS listener, only when the mount resolved one
/// (the flag on, `lan` listed and its settings checked).
async fn listen_lan(dashboard: &DashboardDaemon) -> Result<Acceptor> {
    let Some(lan) = dashboard.lan() else {
        return Err(security_error("the dashboard has no local network listener"));
    };
    let config = lan.tls.server_config()?;
    let port = lan.port.get();
    let listener = lan
        .platform
        .listen(&lan.bind_host, port)
        .await
        .map_err(|error| listen_error_at(&error, &lan.bind_host, port))?;
    Ok(Acceptor::Tls(listener, config))
}

/// What admits work or answers for a credential works with token authentication alone.
fn bind_callers(sources: &mut MethodSources, auth: &DaemonAuthOptions, authorizer: &Rc<Authorizer>, table: &LateTable) {
    let callers = auth.token().map(|token| {
        Rc::new(Callers {
            credentials: token.credentials.clone(),
            authorizer: authorizer.clone(),
        })
    });
    sources.operator_mutations = callers.clone().filter(|_| sources.identity.is_some()).map(|callers| {
        let table = table.clone();
        Rc::new(Composition { callers, table }) as _
    });
    sources.callers = callers;
}

/// The workspace proof (#2011): answered under the same three conditions as the reads a hub makes of
/// a member, and by nothing else. With the flag off the path is not found.
fn link_proof_route(auth: &DaemonAuthOptions, identity: Option<&HelloResultIdentity>) -> Option<LinkProofRoute> {
    let (token, identity) = (auth.token()?, identity?);
    if !feature_enabled(DASHBOARD_FLAG) {
        return None;
    }
    let started = Instant::now();
    let monotonic_ms = Rc::new(move || started.elapsed().as_secs_f64() * 1000.0);
    Some(LinkProofRoute {
        prover: token.credentials.clone(),
        workspace_id: identity.workspace_id.clone(),
        limit: ReadLimiter::with(monotonic_ms, LINK_PROOF_ANSWERS_PER_MINUTE, 60_000),
    })
}

/// The second listener's socket path and rules. The caller has checked that only one of the two
/// options is given.
fn ingress_options(options: &DaemonOptions) -> Option<(String, TailnetIngressProfile)> {
    if let Some(ingress) = &options.tailnet_ingress {
        let profile = TailnetIngressProfile {
            label: None,
            app_capability: ingress.app_capability.clone(),
        };
        return Some((ingress.socket_path.clone(), profile));
    }
    let proxy = options.proxy_socket.as_ref()?;
    let profile = TailnetIngressProfile {
        label: Some("proxy socket".to_owned()),
        app_capability: None,
    };
    Some((proxy.socket_path.clone(), profile))
}

/// Listen on the ingress socket, once its directory and what is left there have been checked.
#[cfg(unix)]
async fn listen_ingress(socket_path: &str, label: Option<&str>) -> Result<(String, Acceptor)> {
    let checks = IngressSocketChecks {
        label,
        ..IngressSocketChecks::default()
    };
    let path = prepare_ingress_socket(socket_path, checks).await?;
    let listener = crate::http::listen_unix(&path)?;
    // The directory is private, so the umask window before this chmod exposes nothing.
    orrery_sys::fs::chmod(&path, 0o600).await?;
    Ok((path, Acceptor::Unix(listener)))
}

/// Windows has no such socket: the check refuses it.
#[cfg(not(unix))]
async fn listen_ingress(socket_path: &str, label: Option<&str>) -> Result<(String, Acceptor)> {
    let checks = IngressSocketChecks {
        label,
        ..IngressSocketChecks::default()
    };
    prepare_ingress_socket(socket_path, checks).await?;
    Err(security_error("the ingress listener is available on Linux hosts only"))
}
