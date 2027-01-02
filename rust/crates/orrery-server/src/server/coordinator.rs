//! The coordinator in the daemon (#1880, #1881): the model its methods answer from, and what its
//! gateway may do on a person's behalf.
//!
//! The gateway calls the daemon's own guarded method table, as the current credential of the person it
//! works for: narrowed to the coordinator's reads for a read (#1881), and as it is for an action that
//! person approved (#1885). The table is built after the coordinator, so the calls go through
//! [`Behalf`], which is bound once the table exists. Nothing about a credential is ever cached: each
//! question reads it again.

use std::cell::OnceCell;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_auth::audit::AuditTransport;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::errors::{auth_forbidden, auth_invalid};
use orrery_auth::guard::CoordinatorCall;
use orrery_auth::principal::{Grant, Permission};
use orrery_auth::{
    Authorizer, DaemonAuthOptions, Method, MethodContext, MethodTable, Principal, RequestMeta, SubscriptionSource,
    bind_principal, holds,
};
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, Subscription, json, system_clock};
use orrery_control::admission_retry::new_admission_fence;
use orrery_coordinator::coordinator_model::CoordinatorModel;
use orrery_coordinator::gateway::{
    COORDINATOR_DRAFT_BOUND_METHODS, COORDINATOR_DRAFT_CHECKED_METHODS, COORDINATOR_PEER_PERMISSIONS,
    COORDINATOR_READ_PERMISSIONS, COORDINATOR_SCOPED_READ_GRANTS, CoordinatorApprovals, CoordinatorDispatchLapsed,
    CoordinatorExecution, CoordinatorGateway, CoordinatorGatewayOptions, CoordinatorInvocation,
    CoordinatorLinkedRoutes, SessionWork, coordinator_read_grants,
};
use orrery_coordinator::host::{CoordinatorHost, CoordinatorHostOptions};
use orrery_coordinator::linked_daemons::{LinkedDaemons, LinkedDaemonsOptions};
use orrery_coordinator::memory::{
    CoordinatorMemory, CoordinatorMemoryOptions, CoordinatorMemoryPermission, CoordinatorMemoryService,
};
use orrery_coordinator::one_off::{CoordinatorOneOff, CoordinatorOneOffSource, StartOneOff};
use orrery_coordinator::one_off_start::{OneOffStart, OneOffStartOptions};
use orrery_coordinator::relay::{CoordinatorRelays, CoordinatorRelaysOptions};
use orrery_coordinator::service::{CoordinatorService, CoordinatorServiceConfig, CoordinatorServiceOptions};
use orrery_coordinator::watches::{CoordinatorWatchSource, LINKED_WATCH_POLL_MS};
use orrery_core::features::feature_enabled;
use orrery_js::json::stringify;
use orrery_memory::MemoryBriefConfig;
use orrery_model::features::FeatureContext;
use orrery_model::one_off::one_off_workflows_enabled;
use orrery_model::{ActorVia, MutationActor, OrreryEvent};
use orrery_protocol::{CoordinatorDaemonView, LINKED_DAEMONS_MAX, UI_VIEWS_SAVE_METHOD};
use orrery_store::{CoordinatorJournal, WorkflowVersionStore};

use crate::methods::MethodSources;

/// Where the coordinator's methods and notifications come from (#1880). Either is mounted only while the
/// `coordinator` flag is on.
pub enum CoordinatorSource {
    /// A model an embedder or a test supplies, such as `StubCoordinatorModel` over the thread journal.
    Model(Rc<dyn CoordinatorModel>),
    Service(Box<CoordinatorServiceSource>),
}

/// The `coordinator:` section in force, with its approvals.
#[derive(Clone)]
pub struct CoordinatorSection {
    pub service: CoordinatorServiceConfig,
    pub approvals: Option<CoordinatorApprovals>,
}

/// This daemon's project memory for the coordinator (#1905). The daemon adds the credential check.
#[derive(Clone)]
pub struct CoordinatorMemorySource {
    pub service: Rc<dyn CoordinatorMemoryService>,
    /// The workspace identity: the brief's and every proposal's place.
    pub workspace: String,
    /// The live `memory:` settings.
    pub settings: Rc<dyn Fn() -> Option<MemoryBriefConfig>>,
    /// Secret values a proposal is redacted with: the active configuration's.
    pub secrets: Option<Rc<dyn Fn() -> Vec<String>>>,
}

/// What the daemon's own start of an approved one-off workflow (#2444) captures and records with.
#[derive(Clone)]
pub struct OneOffLaunch {
    pub generations: Rc<ConfigurationGenerations>,
    pub workflows: Rc<dyn WorkflowVersionStore>,
}

/// The coordinator service's parts (#1881) a daemon's embedder supplies; the daemon adds the gateway's
/// on-behalf invocation over its own guarded method table.
pub struct CoordinatorServiceSource {
    pub journal: Rc<dyn CoordinatorJournal>,
    pub config: Rc<dyn Fn() -> Option<CoordinatorSection>>,
    /// How sessions are opened. Absent: no agent, so a message starts no turn.
    pub host: Option<CoordinatorHostOptions>,
    pub update_interval_ms: Option<u64>,
    pub cancel_grace_ms: Option<u64>,
    /// Purge closed threads past `coordinator.retentionDays`. False on a `--read-only` daemon.
    pub retention: bool,
    /// Run watches and the turns they start (#1895) over this daemon's run-log feed. False on a
    /// `--read-only` daemon.
    pub watches: bool,
    pub retention_sweep_ms: Option<u64>,
    pub summary_timeout_ms: Option<u64>,
    /// How often a watch on a linked daemon polls it (#1900).
    pub linked_watch_poll_ms: i64,
    /// The service's clock: deadlines, expiries and mandates are read against it.
    pub clock: Rc<dyn Clock>,
    /// Set only when the `project-memory` flag constructed the memory service.
    pub memory: Option<CoordinatorMemorySource>,
    /// One-off workflows (#2440): what a graph is checked against and how an approved one is started.
    /// Used only with the incubating `one-off-workflows` flag on. The daemon adds the credential check.
    pub one_off: Option<CoordinatorOneOffSource>,
    /// For the daemon's own start of an approved graph. It is admitted through
    /// `MethodSources::admission_retries`, so without that, or without token authentication, graphs can
    /// be checked and not run. `one_off.start` overrides it.
    pub one_off_launch: Option<OneOffLaunch>,
    /// The linked daemons the coordinator reaches (#1898): `coordinator.linkedDaemons`, each a remote
    /// enrolled for the coordinator. Absent, or the incubating `coordinator-remote` flag off (#1908):
    /// this daemon alone.
    pub linked_daemons: Option<LinkedDaemonsOptions>,
}

impl CoordinatorServiceSource {
    pub fn new(journal: Rc<dyn CoordinatorJournal>, config: Rc<dyn Fn() -> Option<CoordinatorSection>>) -> Self {
        CoordinatorServiceSource {
            journal,
            config,
            host: None,
            update_interval_ms: None,
            cancel_grace_ms: None,
            retention: true,
            watches: true,
            retention_sweep_ms: None,
            summary_timeout_ms: None,
            linked_watch_poll_ms: LINKED_WATCH_POLL_MS,
            clock: system_clock(),
            memory: None,
            one_off: None,
            one_off_launch: None,
            linked_daemons: None,
        }
    }
}

/// The coordinator as the daemon has mounted it.
#[derive(Default)]
pub(super) struct MountedCoordinator {
    pub model: Option<Rc<dyn CoordinatorModel>>,
    pub relays: Option<CoordinatorRelays>,
    /// The service, when the daemon runs one: what `close` shuts down.
    pub service: Option<CoordinatorService>,
    behalf: Behalf,
}

impl MountedCoordinator {
    /// `source` with the `coordinator` flag on; nothing without.
    pub fn mount(source: Option<CoordinatorSource>, sources: &MethodSources, daemon: Admitting<'_>) -> Self {
        let Some(source) = source.filter(|_| feature_enabled("coordinator")) else {
            return MountedCoordinator::default();
        };
        match source {
            CoordinatorSource::Model(model) => MountedCoordinator {
                model: Some(model),
                ..MountedCoordinator::default()
            },
            CoordinatorSource::Service(source) => MountedCoordinator::service(*source, sources, daemon),
        }
    }

    fn service(source: CoordinatorServiceSource, sources: &MethodSources, daemon: Admitting<'_>) -> Self {
        let behalf = Behalf::default();
        let feed = sources.source.clone();
        // Project memory (#1905): this daemon's own service only, under the owner's current credential.
        let memory = source
            .memory
            .filter(|_| feature_enabled("project-memory"))
            .map(|memory| {
                let behalf = behalf.clone();
                Rc::new(CoordinatorMemory::new(CoordinatorMemoryOptions {
                    service: memory.service,
                    workspace: memory.workspace,
                    settings: memory.settings,
                    secrets: memory.secrets,
                    holds: Rc::new(move |actor, permission| behalf.memory_holds(actor, permission)),
                }))
            });
        let launch = source.one_off_launch;
        let one_off = source
            .one_off
            .filter(|_| one_off_workflows_enabled(&FeatureContext::default()))
            .map(|mut one_off| {
                let own = || behalf.one_off_start(launch?, sources, daemon);
                one_off.start = one_off.start.or_else(own);
                let behalf = behalf.clone();
                let holds = Rc::new(move |actor: &MutationActor| behalf.one_off_holds(actor));
                Rc::new(CoordinatorOneOff::new(one_off, holds))
            });
        // Remote use (#1908): linked daemons, their watches and the app relay stay behind the
        // incubating `coordinator-remote` flag until the topology matrix (#1902) passes. Without it
        // the coordinator reaches this daemon only: its tools take no `daemon`, and no relay is offered.
        let routes = source
            .linked_daemons
            .filter(|_| feature_enabled("coordinator-remote"))
            .map(|options| Rc::new(Routes::new(options)));

        let config = source.config;
        let section = |config: &Rc<dyn Fn() -> Option<CoordinatorSection>>| config.clone();
        let watches = source.watches && feed.is_some();
        let mut gateway = behalf.gateway();
        gateway.approvals = Some(Rc::new({
            let config = section(&config);
            move || config()?.approvals
        }));
        gateway.mandates = Some(Rc::new({
            let config = section(&config);
            move || config()?.service.mandates
        }));
        gateway.memory.clone_from(&memory);
        gateway.one_off = one_off;
        gateway.one_off_max_turns = Some(Rc::new({
            let config = section(&config);
            move || config()?.service.one_off_max_turns
        }));
        gateway.watches = Some(Rc::new(move || watches));
        if let Some(routes) = &routes {
            let listed = routes.clone();
            gateway.linked_daemons = Some(Rc::new(move |actor| {
                let routes = listed.clone();
                Box::pin(async move { Ok(routes.list(&actor.principal_id).await) })
            }));
            gateway.linked = Some(routes.clone());
        }

        let mut options = CoordinatorServiceOptions::new(
            source.journal,
            Rc::new(CoordinatorGateway::new(gateway)),
            Rc::new(move || Some(config()?.service)),
        );
        options.host = source.host.map(|host| Rc::new(CoordinatorHost::new(host)));
        options.clock = source.clock;
        options.memory = memory;
        options.retention = source.retention;
        options.watches = source.watches;
        options.linked_watch_poll_ms = source.linked_watch_poll_ms;
        options.watch_source = feed.map(|feed| Rc::new(RunLogs(feed)) as Rc<dyn CoordinatorWatchSource>);
        for (given, option) in [
            (source.update_interval_ms, &mut options.update_interval_ms),
            (source.cancel_grace_ms, &mut options.cancel_grace_ms),
            (source.retention_sweep_ms, &mut options.retention_sweep_ms),
            (source.summary_timeout_ms, &mut options.summary_timeout_ms),
        ] {
            if let Some(given) = given {
                *option = given;
            }
        }
        let service = CoordinatorService::new(options);
        MountedCoordinator {
            model: Some(Rc::new(service.clone())),
            relays: routes.map(|routes| routes.relays.clone()),
            service: Some(service),
            behalf,
        }
    }

    /// The guarded table exists: the gateway's calls go through it from now on, and the service starts.
    pub fn start(&self, auth: &DaemonAuthOptions, authorizer: &Rc<Authorizer>, methods: &Rc<MethodTable>) {
        let Some(service) = &self.service else { return };
        // It is bound once: one daemon has one table.
        let _ = self.behalf.0.set(Daemon {
            auth: auth.clone(),
            authorizer: authorizer.clone(),
            methods: Rc::downgrade(methods),
        });
        service.start();
    }
}

/// The run logs as the coordinator's watches read them (#1895).
struct RunLogs(Rc<dyn SubscriptionSource>);

#[async_trait(?Send)]
impl CoordinatorWatchSource for RunLogs {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>, run_id: Option<&str>) -> Subscription {
        self.0.subscribe(listener, run_id)
    }

    async fn events_range(&self, run_id: &str, after: Option<i64>, limit: Option<usize>) -> Result<Vec<OrreryEvent>> {
        let limit = limit.and_then(|limit| i64::try_from(limit).ok());
        self.0.events_range(run_id, after, limit).await
    }
}

/// The daemons a thread may be routed to (#1899): the links this daemon dials, and beside them, on the
/// same terms, the app relays (#1903), each reached through the connection that offered it. A relay
/// never takes a dialled link's id.
struct Routes {
    linked: LinkedDaemons,
    relays: CoordinatorRelays,
}

impl Routes {
    fn new(options: LinkedDaemonsOptions) -> Self {
        let workspace_id = options.workspace_id.clone();
        let linked = LinkedDaemons::new(options);
        let reserved = linked.clone();
        let relays = CoordinatorRelaysOptions::new(workspace_id, Rc::new(move || reserved.ids()));
        Routes {
            linked,
            relays: CoordinatorRelays::new(relays),
        }
    }

    /// Each link as the asking principal may use it: only their own (#1899, ADR 0014).
    async fn list(&self, principal_id: &str) -> Vec<CoordinatorDaemonView> {
        let mut rows = self.linked.list(principal_id).await;
        rows.extend(self.relays.list(principal_id).await);
        rows.truncate(LINKED_DAEMONS_MAX as usize);
        rows
    }
}

#[async_trait(?Send)]
impl CoordinatorLinkedRoutes for Routes {
    fn ids(&self, owner: Option<&str>) -> Vec<String> {
        let mut ids = self.linked.ids();
        ids.extend(self.relays.ids(owner));
        ids
    }

    fn enrolled_by(&self, id: &str) -> Option<String> {
        if self.relays.has(id) {
            self.relays.offered_by(id)
        } else {
            self.linked.enrolled_by(id)
        }
    }

    async fn session<'a>(&'a self, id: &'a str, owner: &'a str, work: SessionWork<'a>) -> Result<()> {
        if self.relays.has(id) {
            self.relays
                .session(id, owner, async move |session| work(session).await)
                .await
        } else {
            self.linked
                .session(id, owner, async move |session| work(session).await)
                .await
        }
    }
}

/// Who may ask the daemon for new work, and what decides it.
#[derive(Clone, Copy)]
pub(super) struct Admitting<'a> {
    pub auth: &'a DaemonAuthOptions,
    pub authorizer: &'a Rc<Authorizer>,
}

/// The daemon the gateway calls back into.
struct Daemon {
    auth: DaemonAuthOptions,
    authorizer: Rc<Authorizer>,
    /// The guarded table. Its coordinator methods hold the service, which holds the gateway.
    methods: Weak<MethodTable>,
}

/// What the gateway does on a person's behalf. Before the table is bound it can do nothing, and every
/// question about a credential is answered no.
#[derive(Clone, Default)]
struct Behalf(Rc<OnceCell<Daemon>>);

/// As the person, narrowed to the coordinator's reads, plus a scoped read's grants (#1875,
/// `coordinator_read_grants`) for that read alone: never more than the person holds now.
fn narrowed(principal: &Principal, grants: &[Permission]) -> Principal {
    let kept = |permission: &&Permission| {
        COORDINATOR_READ_PERMISSIONS.contains(permission)
            || COORDINATOR_PEER_PERMISSIONS.contains(permission)
            || grants.contains(permission)
    };
    Principal {
        permissions: principal.permissions.iter().filter(kept).copied().collect(),
        ..principal.clone()
    }
}

impl Behalf {
    /// The gateway's options, with every question and call it has for the daemon.
    fn gateway(&self) -> CoordinatorGatewayOptions {
        let mut options = CoordinatorGatewayOptions::new(Rc::new({
            let behalf = self.clone();
            move |call| {
                let behalf = behalf.clone();
                Box::pin(async move { behalf.invoke(call).await })
            }
        }));
        options.execute = Some(Rc::new({
            let behalf = self.clone();
            move |execution| {
                let behalf = behalf.clone();
                Box::pin(async move { behalf.execute(execution).await })
            }
        }));
        let behalf = self.clone();
        options.current = Some(Rc::new(move |actor, method, grants| {
            behalf.current(actor, method, grants)
        }));
        let behalf = self.clone();
        options.may_act = Some(Rc::new(move |actor, method| behalf.may_act(actor, method)));
        let behalf = self.clone();
        options.owner_in_force = Some(Rc::new(move |actor| behalf.approver_now(actor).is_some()));
        let behalf = self.clone();
        options.carried_on = Some(Rc::new(move |credential_id| {
            let token = behalf.0.get().and_then(|daemon| daemon.auth.token());
            match token {
                Some(token) => token.credentials.carried_on(credential_id),
                None => credential_id.to_owned(),
            }
        }));
        let behalf = self.clone();
        options.grant_key = Some(Rc::new(move |actor| behalf.grant_key(actor)));
        options
    }

    /// The start of an approved one-off workflow (#2444), through the admission `runs.admit` uses.
    fn one_off_start(&self, launch: OneOffLaunch, sources: &MethodSources, daemon: Admitting) -> Option<StartOneOff> {
        daemon.auth.token()?;
        let behalf = self.clone();
        let start = Rc::new(OneOffStart::new(OneOffStartOptions {
            workspace_id: sources.submission_workspace_id.clone().filter(|id| !id.is_empty())?,
            authorizer: daemon.authorizer.clone(),
            principal: Rc::new(move |approver| {
                let current = behalf.latest(approver).ok_or_else(auth_invalid);
                Box::pin(async { current })
            }),
            admissions: (**sources.admission_retries.as_ref()?).clone(),
            generations: launch.generations,
            workflows: launch.workflows,
            admission_open: Some(Rc::new(new_admission_fence(sources.maintenance.as_ref()))),
        }));
        Some(Rc::new(move |input| {
            let start = start.clone();
            Box::pin(async move { Ok(start.start(&input).await) })
        }))
    }

    fn daemon(&self) -> Result<&Daemon> {
        self.0
            .get()
            .ok_or_else(|| OrreryError::new(ErrorCode::NotSupported, "the daemon is not ready"))
    }

    /// The actor's credential as it stands now: in force and still the actor's.
    fn latest(&self, actor: &MutationActor) -> Option<Principal> {
        let (credentials, id) = self.0.get()?.credential_of(actor)?;
        credentials
            .current(id)
            .ok()
            .filter(|latest| latest.id == actor.principal_id)
    }

    /// The approver's credential as it stands now: in force, still the approver's, and holding
    /// `coordinator.use`. Nothing is cached from the decision.
    fn approver_now(&self, actor: &MutationActor) -> Option<Principal> {
        self.latest(actor)
            .filter(|latest| holds(latest, Permission::CoordinatorUse))
    }

    fn permitted(&self, principal: &Principal, method: &str) -> bool {
        self.0
            .get()
            .is_some_and(|daemon| daemon.authorizer.permitted_methods(principal, [method]).len() == 1)
    }

    /// Whether the actor may still call `method`, narrowed.
    fn current(&self, actor: &MutationActor, method: &str, grants: &[Permission]) -> bool {
        // Only a scoped read's own grants, every one of which the person still holds (fail closed).
        if !grants
            .iter()
            .all(|grant| COORDINATOR_SCOPED_READ_GRANTS.contains(grant))
        {
            return false;
        }
        self.latest(actor).is_some_and(|latest| {
            grants.iter().all(|grant| holds(&latest, *grant)) && self.permitted(&narrowed(&latest, grants), method)
        })
    }

    /// Memory is not among the narrowed reads: its tools ask the owner's current credential for
    /// `memory.read` or `memory.write` itself (#1905). Token authentication only, like the reads.
    fn memory_holds(&self, actor: &MutationActor, permission: CoordinatorMemoryPermission) -> bool {
        let permission = match permission {
            CoordinatorMemoryPermission::Read => Permission::MemoryRead,
            CoordinatorMemoryPermission::Write => Permission::MemoryWrite,
        };
        self.latest(actor).is_some_and(|latest| holds(&latest, permission))
    }

    /// Whether a thread owner's credential may write and start any workflow (#2445). Approving a one-off
    /// workflow does both, so it takes what publishing and starting one take. Those grants are never on
    /// a credential kept to some workflows.
    fn one_off_holds(&self, actor: &MutationActor) -> bool {
        self.approver_now(actor).is_some_and(|principal| {
            [Permission::ConfigRead, Permission::ConfigWrite, Permission::RunsStart]
                .into_iter()
                .all(|permission| holds(&principal, permission))
        })
    }

    /// The action gate (#1885): whether a person may act through the coordinator now.
    fn may_act(&self, actor: &MutationActor, method: &str) -> bool {
        let answered = || self.0.get().is_some_and(|daemon| daemon.method(method).is_some());
        self.approver_now(actor)
            .is_some_and(|principal| answered() && self.permitted(&principal, method))
    }

    /// What decides which runs that credential may read, narrowed, as one string (#1895).
    fn grant_key(&self, actor: &MutationActor) -> Option<String> {
        let latest = narrowed(&self.latest(actor)?, &[]);
        let list = |grant: &Grant<String>| match grant {
            Grant::All => json!("*"),
            Grant::Only(names) => {
                let mut names = names.clone();
                names.sort();
                json!(names)
            }
        };
        let mut permissions: Vec<_> = latest
            .permissions
            .iter()
            .map(|permission| permission.as_str())
            .collect();
        permissions.sort_unstable();
        Some(stringify(&json!([
            latest.id,
            actor.credential_id,
            permissions,
            list(&latest.scope.workflows),
            latest.scope.runs,
            latest.scope.plans.as_ref().map_or_else(|| json!("*"), list),
        ])))
    }

    /// One read of the gateway's, as the thread's owner.
    async fn invoke(&self, call: CoordinatorInvocation) -> Result<Json> {
        let daemon = self.daemon()?;
        // Only a person's credential: a loopback daemon has no operator reads to offer anyway.
        let (credentials, credential_id) = daemon.credential_of(&call.actor).ok_or_else(|| {
            OrreryError::new(
                ErrorCode::NotSupported,
                "the coordinator's tools need token authentication",
            )
        })?;
        // A scoped read's grants are only those its method (and collection) is listed with (#1875).
        let collection = call.params.get("collection").and_then(Json::as_str);
        let allowed = coordinator_read_grants(&call.method, collection);
        if !call.grants.iter().all(|grant| allowed.contains(grant)) {
            return Err(auth_forbidden());
        }
        let latest = credentials.current(credential_id).map_err(|_| auth_invalid())?;
        if latest.id != call.actor.principal_id {
            return Err(auth_forbidden());
        }
        let narrowed = narrowed(&latest, call.grants);
        // The thread comes from the gateway's own session binding, never from `params`: carried to
        // the method as verified request metadata (`RequestMeta::coordinator`, #1973).
        let mut meta = RequestMeta::of(AuditTransport::Coordinator);
        meta.coordinator = call.thread.clone().map(|thread_id| CoordinatorCall {
            thread_id,
            action_id: None,
        });
        let method = daemon.checked_method(&narrowed, &call.method, &meta)?;
        let params = method.params.parse(&call.params)?;
        // The thread a read is made for (#1890), for a principal participant's own inbox: internal,
        // set only here, and checked against the caller by the method's model.
        let mut ctx = MethodContext::default();
        ctx.coordinator_thread = call.thread;
        (method.handle)(params, bind_principal(&ctx, narrowed, meta)).await
    }

    /// The internal invocation path beside the transports: an approved coordinator action's call, made
    /// as the approver's current credential (not narrowed: the approval is the approver's own call),
    /// through the guarded table, so every operation, scope, resource and ownership check applies and
    /// a run it starts is the approver's. `via` rides on the bound actor and on every audit record.
    async fn execute(&self, call: CoordinatorExecution) -> Result<Json> {
        let daemon = self.daemon()?;
        // The thread and action ride as verified request metadata too (#1974): a view saved by the call
        // records them as the route it arrived by (`author.via`), beside the approver as its owner.
        let mut meta = RequestMeta::of(AuditTransport::Coordinator);
        meta.coordinator = Some(CoordinatorCall {
            thread_id: call.via.coordinator.clone(),
            action_id: Some(call.via.action.clone()),
        });
        meta.via = Some(ActorVia::CoordinatorVia(call.via));
        let (credentials, credential_id) = daemon.credential_of(&call.approver).ok_or_else(|| {
            OrreryError::new(
                ErrorCode::NotSupported,
                "the coordinator's actions need token authentication",
            )
        })?;
        let name = call.method.as_str();
        let deny = |principal: Option<&Principal>, code: &str, reason: &str| {
            daemon
                .authorizer
                .deny(principal, &meta, Some(name), Some(&call.params), code, reason);
        };
        let Ok(latest) = credentials.current(credential_id) else {
            deny(None, "AUTH_INVALID", "coordinator-approver-credential-invalid");
            return Err(auth_invalid());
        };
        let forbid = |reason: &str| {
            deny(Some(&latest), "AUTH_FORBIDDEN", reason);
            Err(auth_forbidden())
        };
        if latest.id != call.approver.principal_id {
            return forbid("coordinator-approver-changed");
        }
        if !holds(&latest, Permission::CoordinatorUse) {
            return forbid("missing-permission:coordinator.use");
        }
        // A covered draft call's effect-boundary check is honoured by the draft methods alone (#1891):
        // any other method with one is refused, never made without it.
        if call.draft_instance.is_some() && !COORDINATOR_DRAFT_BOUND_METHODS.contains(&name) {
            return forbid("coordinator-draft-check-unbound");
        }
        // A publish is made only bound to the reviewed draft (#1892): never without its check.
        if call.draft_instance.is_none() && COORDINATOR_DRAFT_CHECKED_METHODS.contains(&name) {
            return forbid("coordinator-draft-check-missing");
        }
        // A covered view revision's write-boundary check is honoured by `ui.views.save` alone (#1974).
        if call.write_check.is_some() && name != UI_VIEWS_SAVE_METHOD {
            return forbid("coordinator-write-check-unbound");
        }
        let method = daemon.checked_method(&latest, name, &meta)?;
        let params = method.params.parse(&call.params)?;
        let mut ctx = MethodContext::default();
        ctx.coordinator_draft_instance = call.draft_instance;
        ctx.coordinator_write_check = call.write_check;
        let ctx = bind_principal(&ctx, latest.clone(), meta.clone());
        // The approval's deadline, asked last and synchronously: nothing runs between this and the
        // handler, so a call whose `executeBy` has passed never reaches it (no effect attempted).
        if !(call.due)() {
            deny(Some(&latest), "AUTH_FORBIDDEN", "coordinator-approval-lapsed");
            return Err(OrreryError::foreign(CoordinatorDispatchLapsed));
        }
        (method.handle)(params, ctx).await
    }
}

impl Daemon {
    /// The credentials file and the id of the one the actor used. `None` with no token authentication,
    /// and for an actor that used no credential.
    fn credential_of<'a>(&'a self, actor: &'a MutationActor) -> Option<(&'a CredentialStore, &'a str)> {
        let id = actor.credential_id.as_deref().filter(|id| !id.is_empty())?;
        Some((&*self.auth.token()?.credentials, id))
    }

    fn method(&self, name: &str) -> Option<Method> {
        self.methods.upgrade()?.get(name).cloned()
    }

    /// The method `name`, once the principal's operation grant has been checked.
    fn checked_method(&self, principal: &Principal, name: &str, meta: &RequestMeta) -> Result<Method> {
        let method = self.method(name);
        self.authorizer
            .check_operation(principal, name, method.is_some(), meta)?;
        method.ok_or_else(|| OrreryError::new(ErrorCode::NotSupported, format!("this daemon does not answer {name}")))
    }
}
