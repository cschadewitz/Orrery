//! packages/daemon/src/server.ts, the dashboard's part of it.
//!
//! What a daemon with the `daemon-dashboard` flag on and token authentication holds of its dashboard:
//! the reads behind the browser's screens, the owner's methods, the hub, the watchers, and the browser
//! sessions the routes run on. `start_daemon` makes one [`DashboardDaemon`], adds its methods to the
//! table, gives it the guarded table back, and asks it about every path under `/dashboard/`.

use std::cell::{OnceCell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_auth::audit::AuditTransport;
use orrery_auth::changes::{ChangeFeed, SubscriptionSource};
use orrery_auth::credentials::CredentialStore;
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::guard::{Authorizer, RequestMeta, SessionActor, bind_principal, principal_of};
use orrery_auth::principal::Principal;
use orrery_auth::transport::{IncomingRequest, LanListenerProfile, TransportGate, security_error};
use orrery_auth::{MethodContext, MethodTable};
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Result, Subscription, json};
use orrery_core::features::FeatureContext;
use orrery_js::json::to_value;
use orrery_model::OrreryEvent;
use orrery_protocol::subscriptions::NotificationMethod;
use orrery_protocol::{
    DASHBOARD_SIGNIN_LIMITS, FILES_READ_METHOD, FILES_STAT_METHOD, FilesReadParams, FilesReadResult, FilesStatParams,
    FilesStatResult,
};
use orrery_schema::Parse;

use super::events::{DashboardEventStreams, EventStreamsOptions};
use super::facade::{
    DASHBOARD_FACADE_READS, DashboardCalls, DashboardFacadeSource, DashboardFleetSource, DashboardIdentity,
    DashboardRole, ListRunMedia, dashboard_methods, fleet_watch_source,
};
use super::file_route::{DashboardFileReads, DashboardFiles};
use super::gate::refusal;
use super::http::{HttpResponse, RequestBody, resume, set_header};
use super::hub::{DashboardHub, DashboardHubOptions, HubFleet};
use super::invalidations::{
    DASHBOARD_WATCH_LIMITS, DashboardInvalidations, DashboardInvalidationsOptions, WatchAgentSource, WatchEventSource,
    WatchLiveInputSource,
};
use super::lan::DashboardLanMount;
use super::options::{
    DASHBOARD_SESSION_LIMITS, DashboardBindings, DashboardListener, DashboardMount, DashboardOptions, dashboard_mount,
};
use super::owner::{DashboardOwnerSource, LanAddress, dashboard_owner_methods};
use super::routes::{DashboardDispatch, DashboardRequest, DashboardRuntime, SignInRequests, route_dashboard};
use super::sessions::{DashboardSessions, SIGN_IN_LIMITS, SignInLimiter, SignInLimits};
use super::signin::{DashboardSignIns, SIGN_IN_REQUEST_LIMITS};
use crate::timers::Monotonic;

/// [`dashboard_mount`] as this process's flags stand, for a daemon that authenticates callers by token
/// or does not. A browser session is made from a credential (#2006), so the dashboard needs token mode.
pub fn mount_dashboard(
    option: Option<&DashboardOptions>,
    bindings: &DashboardBindings,
    by_token: bool,
) -> Result<Option<Rc<DashboardMount>>> {
    let mount = dashboard_mount(option, bindings, &FeatureContext::default())?;
    if mount.as_ref().is_some_and(|mount| !mount.listeners.is_empty()) && !by_token {
        return Err(security_error(
            "the dashboard signs browsers in with a credential, so it needs token authentication",
        ));
    }
    Ok(mount.map(Rc::new))
}

/// What the dashboard is told of the daemon it is in.
pub struct DashboardDaemonOptions {
    /// The listeners that carry the dashboard's pages. `None`: none does, and the reads and the owner's
    /// methods are still answered.
    pub mount: Option<Rc<DashboardMount>>,
    /// The workspace and this boot. Without it the reads are not mounted, and nothing is announced.
    pub identity: Option<DashboardIdentity>,
    pub credentials: Rc<CredentialStore>,
    pub authorizer: Rc<Authorizer>,
    /// The members this daemon reads for `dashboard.fleet` (#2012). Used only beside the reads.
    pub hub: Option<DashboardHubOptions>,
    /// The daemon drives runs: it is not `--read-only`.
    pub writes: bool,
    /// `maintenance.admissionClosed()`.
    pub draining: Rc<dyn Fn() -> Result<bool>>,
    pub source: Option<Rc<dyn SubscriptionSource>>,
    pub agents: Option<Rc<dyn WatchAgentSource>>,
    pub live_inputs: Option<Rc<dyn WatchLiveInputSource>>,
    /// The media of a run, with the `remote-files` flag on: then the dashboard has a run's files (#2547),
    /// like the reads they are made of.
    pub run_media: Option<ListRunMedia>,
    /// How often an idle event stream re-checks its credential: the main listener's own interval.
    pub revalidate_ms: u64,
    pub clock: Rc<dyn Clock>,
}

/// What exists only once the daemon's table does, or a listener listens. The methods hold it weakly:
/// it holds them.
#[derive(Default)]
struct Served {
    methods: OnceCell<Rc<MethodTable>>,
    runtime: OnceCell<Rc<DashboardRuntime>>,
    main_url: RefCell<Option<String>>,
    lan: RefCell<Option<LanAddress>>,
}

pub struct DashboardDaemon {
    options: DashboardDaemonOptions,
    hub: Option<DashboardHub>,
    /// Only where the reads are mounted.
    watches: Option<Rc<DashboardInvalidations>>,
    served: Rc<Served>,
}

impl DashboardDaemon {
    pub fn new(mut options: DashboardDaemonOptions) -> Result<Self> {
        let hub = options.hub.take();
        let hub = hub.filter(|hub| options.identity.is_some() && !hub.members.is_empty());
        let hub = hub.map(DashboardHub::new).transpose()?;
        let watches = options.identity.is_some().then(|| {
            Rc::new(DashboardInvalidations::new(DashboardInvalidationsOptions {
                source: options.source.clone().map(|source| Rc::new(EngineEvents(source)) as _),
                agents: options.agents.clone(),
                live_inputs: options.live_inputs.clone(),
                // A hub's members (#2012): what each watcher sees of one, the facade's view, and the
                // watchers the hub counts to read its members at the watched interval.
                fleet: hub.clone().map(|hub| fleet_watch_source(Rc::new(hub))),
                authorizer: options.authorizer.clone(),
                limits: DASHBOARD_WATCH_LIMITS,
            }))
        });
        Ok(DashboardDaemon {
            options,
            hub,
            watches,
            served: Rc::default(),
        })
    }

    /// The dashboard's methods, for the daemon's table: the reads (#2004), where the daemon knows its
    /// identity, and the owner's methods (#2017).
    pub fn methods(&self) -> MethodTable {
        let mut table = match &self.options.identity {
            Some(identity) => dashboard_methods(self.reads(identity.clone())),
            None => MethodTable::new(),
        };
        table.extend(dashboard_owner_methods(&Rc::new(self.owner()), self.options.writes));
        table
    }

    fn reads(&self, identity: DashboardIdentity) -> DashboardFacadeSource {
        let clock = self.options.clock.clone();
        let monotonic = Monotonic::start();
        DashboardFacadeSource {
            identity,
            role: match self.hub {
                Some(_) => DashboardRole::Hub,
                None => DashboardRole::Standalone,
            },
            fleet: self.hub.clone().map(|hub| {
                Rc::new(HubFleet {
                    hub,
                    relays: Rc::new(names_members),
                }) as Rc<dyn DashboardFleetSource>
            }),
            run_media: self.options.run_media.clone(),
            started_at: clock.now(),
            read_only: !self.options.writes,
            draining: self.options.draining.clone(),
            calls: Rc::new(GuardedCalls {
                credentials: self.options.credentials.clone(),
                served: Rc::downgrade(&self.served),
            }),
            now: Rc::new(move || clock.now()),
            monotonic_ms: Rc::new(move || monotonic.now()),
        }
    }

    fn owner(&self) -> DashboardOwnerSource {
        let mount = &self.options.mount;
        let sessions = mount.as_ref().map_or(DASHBOARD_SESSION_LIMITS, |mount| mount.sessions);
        let served = |read: fn(&Served) -> Option<String>| -> Rc<dyn Fn() -> Option<String>> {
            let served = Rc::downgrade(&self.served);
            Rc::new(move || read(&*served.upgrade()?))
        };
        let (runtime, lan) = (Rc::downgrade(&self.served), Rc::downgrade(&self.served));
        DashboardOwnerSource {
            mount: mount.clone(),
            runtime: Rc::new(move || runtime.upgrade()?.runtime.get().cloned()),
            main_url: served(|served| served.main_url.borrow().clone()),
            lan: Rc::new(move || lan.upgrade()?.lan.borrow().clone()),
            members: self.hub.clone().map(|hub| Rc::new(move || hub.fleet()) as _),
            credentials: self.options.credentials.clone(),
            authorizer: self.options.authorizer.clone(),
            max_sessions: sessions.max_sessions,
            clock: self.options.clock.clone(),
        }
    }

    /// Take the table the daemon answers from: `methods`, guarded, with everything else in it. The
    /// dashboard makes its reads through it, and `dispatch` runs a browser's calls through it. From here
    /// on its listeners' requests can be answered.
    pub fn serve(&self, methods: Rc<MethodTable>, dispatch: Rc<dyn DashboardDispatch>) {
        // A file's bytes (#2547), where `dashboard.files` lists it: the two reads of `/rpc`, through the
        // guarded table with the session's principal bound, so every piece is authorized.
        let listed = self.options.run_media.is_some() && self.options.identity.is_some();
        let files = (listed && methods.contains_key(FILES_STAT_METHOD))
            .then(|| DashboardFiles::new(Rc::new(GuardedFiles(methods.clone()))));
        // The first table is the one: `serve` is called once.
        let _ = self.served.methods.set(methods);
        let carried = self.options.mount.as_ref().filter(|mount| !mount.listeners.is_empty());
        if let Some(mount) = carried {
            let _ = self.served.runtime.set(Rc::new(self.runtime(mount, files, dispatch)));
        }
    }

    /// The dashboard's sessions live as long as this daemon: in memory only, so a restart ends them
    /// all (#2006).
    fn runtime(
        &self,
        mount: &DashboardMount,
        files: Option<DashboardFiles>,
        dispatch: Rc<dyn DashboardDispatch>,
    ) -> DashboardRuntime {
        let DashboardDaemonOptions {
            credentials,
            authorizer,
            clock,
            ..
        } = &self.options;
        // Approve-in-app sign-in (#2018): only on a daemon that writes, since an approval issues a
        // credential. Every new request passes its own limiter first.
        let sign_in_requests = self.options.writes.then(|| SignInRequests {
            table: self.sign_in_table(),
            starts: SignInLimiter::new(
                SignInLimits {
                    per_address: DASHBOARD_SIGNIN_LIMITS.starts_per_address as usize,
                    per_daemon: DASHBOARD_SIGNIN_LIMITS.starts_per_daemon as usize,
                    window_ms: 60_000,
                },
                clock.clone(),
            ),
        });
        let ends = authorizer.clone();
        let sessions = DashboardSessions::new(
            mount.sessions,
            clock.clone(),
            Rc::new(move |session, why| {
                let actor = SessionActor::Credential {
                    principal: &session.principal,
                    credential_id: &session.credential_id,
                };
                let meta = RequestMeta::of(AuditTransport::Dashboard);
                let listener = session.listener.as_str();
                ends.dashboard_session(false, actor, &meta, listener, Some(why.as_str()), Some(&session.id));
            }),
        );
        // The event stream (#2007), where the facade and so the watchers exist.
        let streams = self.watches.clone().map(|watches| {
            DashboardEventStreams::new(EventStreamsOptions::new(watches, self.options.revalidate_ms as f64))
        });
        DashboardRuntime {
            sessions,
            sign_ins: SignInLimiter::new(SIGN_IN_LIMITS, clock.clone()),
            credentials: credentials.clone(),
            authorizer: authorizer.clone(),
            sign_in_requests,
            streams,
            files,
            dispatch,
        }
    }

    /// The browsers waiting for approve-in-app sign-in (#2018). A request that ends without being claimed
    /// is audited, and the credential an unclaimed approval issued is revoked.
    fn sign_in_table(&self) -> Rc<DashboardSignIns> {
        let (credentials, authorizer) = (self.options.credentials.clone(), self.options.authorizer.clone());
        let ended = move |request: &Rc<super::signin::SignInRequest>, why: super::signin::SignInEnd| {
            let issued = request.credential_id();
            let why = match &issued {
                Some(_) => format!("{}-unclaimed", why.as_str()),
                None => why.as_str().to_owned(),
            };
            let meta = RequestMeta {
                remote: request.remote.clone(),
                ..RequestMeta::of(AuditTransport::Dashboard)
            };
            authorizer.dashboard_sign_in(false, &meta, request.listener.as_str(), Some(&why));
            if let Some(id) = issued {
                let credentials = credentials.clone();
                // Nobody waits for it, and it ends by itself if it cannot be revoked.
                orrery_base::spawn(async move { drop(credentials.revoke(&id).await) });
            }
        };
        DashboardSignIns::new(SIGN_IN_REQUEST_LIMITS, self.options.clock.clone(), Rc::new(ended))
    }

    /// The daemon's watchers, for `dashboard.watch` on a socket (#2007).
    pub fn watches(&self) -> Option<Rc<DashboardInvalidations>> {
        self.watches.clone()
    }

    fn sign_ins(&self) -> Option<&Rc<DashboardSignIns>> {
        Some(&self.served.runtime.get()?.sign_in_requests.as_ref()?.table)
    }

    /// `dashboard.signin.changed` (2.106), for store-wide subscribers holding `config.read`: where the
    /// daemon answers `dashboard.signin.pending` for real. No code travels; the answer is one
    /// `dashboard.signin.pending` away.
    pub fn sign_in_changes(&self) -> Option<ChangeFeed> {
        let table = self.sign_ins()?.clone();
        Some(Rc::new(move |announce| -> Subscription {
            table.on_change(move |change| {
                announce(NotificationMethod::DashboardSigninChanged, json!({ "at": change.at }));
            })
        }))
    }

    /// Whether `listener` carries the dashboard's pages.
    pub fn carries(&self, listener: DashboardListener) -> bool {
        self.options.mount.as_ref().is_some_and(|mount| mount.carries(listener))
    }

    /// Answer a request for a path under `/dashboard/`, on a listener that carries it. A request that
    /// `gate`, the listener's own, refuses gets its refusal and reaches no route; the gate decides no
    /// caller here, and each route checks its own cookie and `Origin`. `None`: no route claims it, and
    /// the caller owes its ordinary 404, with the dashboard's headers.
    pub async fn answer(
        &self,
        gate: &TransportGate,
        listener: DashboardListener,
        head: IncomingRequest,
        body: RequestBody,
    ) -> Option<HttpResponse> {
        let meta = match gate.admit_transport(&head, AuditTransport::Dashboard) {
            Ok(meta) => meta,
            Err(refused) => {
                resume(body);
                let mut answer = refusal(refused.status, refused.code);
                set_header(answer.headers_mut(), "connection", "close");
                return Some(answer);
            }
        };
        let request = DashboardRequest {
            mount: self.options.mount.clone()?,
            runtime: self.served.runtime.get()?.clone(),
            listener,
            meta,
            head,
            body,
        };
        route_dashboard(request).await
    }

    /// The local network listener's settings (#2015), when this daemon is to open one.
    pub fn lan(&self) -> Option<&DashboardLanMount> {
        self.options.mount.as_ref()?.lan.as_ref()
    }

    /// The rules of the local network listener, for its gate.
    pub fn lan_profile(&self) -> Option<Rc<dyn LanListenerProfile>> {
        self.lan()?;
        Some(Rc::new(LanProfile(self.options.mount.clone()?)))
    }

    /// The main listener listens at `url`.
    pub fn main_listening(&self, url: &str) {
        *self.served.main_url.borrow_mut() = Some(url.to_owned());
    }

    /// The local network listener listens on `port`.
    pub fn lan_listening(&self, port: u16) {
        if let Some(lan) = self.lan() {
            lan.port.set(port);
            *self.served.lan.borrow_mut() = Some(LanAddress {
                url: lan.url(),
                fingerprint: lan.fingerprint.clone(),
            });
        }
    }

    /// Members are read once this daemon serves: the first read of each now.
    pub fn start(&self) {
        if let Some(hub) = &self.hub {
            hub.start();
        }
    }

    /// The daemon is closing: no watch, no waiting browser, and no read of a member from here on. The
    /// hub's links have closed once this returns.
    pub async fn close(&self) {
        if let Some(watches) = &self.watches {
            watches.close();
        }
        if let Some(table) = self.sign_ins() {
            table.close();
        }
        self.served.lan.take();
        if let Some(hub) = &self.hub {
            hub.close().await;
        }
    }
}

/// The engine's feed, store-wide.
struct EngineEvents(Rc<dyn SubscriptionSource>);

impl WatchEventSource for EngineEvents {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>) -> Subscription {
        self.0.subscribe(listener, None)
    }
}

/// A bearer caller on `/rpc` or `/socket`, or a browser session through the dashboard's rpc route
/// (#2013): each as its own principal, under the facade's clamps. A call bound to no known transport
/// names no member.
fn names_members(invocation: &MethodContext) -> bool {
    use AuditTransport::{Dashboard, Http, Socket};
    principal_of(invocation).is_some_and(|bound| matches!(bound.meta.transport, Http | Socket | Dashboard))
}

/// The caller's own reads, through the guarded table: the operation check, the scope filter and the
/// recount are the guard's, as they are for a direct call.
struct GuardedCalls {
    credentials: Rc<CredentialStore>,
    served: Weak<Served>,
}

impl GuardedCalls {
    /// The caller as its credential stands now: a revoked or narrowed one stops answering.
    fn caller(&self, invocation: &MethodContext) -> Result<(Principal, RequestMeta)> {
        let bound = principal_of(invocation).ok_or_else(auth_required)?;
        let credential_id = bound.principal.credential_id.as_deref();
        let credential_id = credential_id.filter(|id| !id.is_empty()).ok_or_else(auth_required)?;
        let latest = self.credentials.current(credential_id).map_err(|_| auth_invalid())?;
        if latest.id != bound.principal.id || latest.credential_id.as_deref() != Some(credential_id) {
            return Err(auth_forbidden());
        }
        Ok((latest, bound.meta.clone()))
    }

    fn table(&self) -> Option<Rc<MethodTable>> {
        self.served.upgrade()?.methods.get().cloned()
    }
}

#[async_trait(?Send)]
impl DashboardCalls for GuardedCalls {
    fn current(&self, invocation: &MethodContext) -> Result<Principal> {
        Ok(self.caller(invocation)?.0)
    }

    fn answers(&self, method: &str) -> bool {
        self.table().is_some_and(|table| table.contains_key(method))
    }

    async fn read(&self, method: &'static str, params: Json, invocation: &MethodContext) -> Result<Json> {
        if !DASHBOARD_FACADE_READS.contains(&method) {
            return Err(OrreryError::new(
                ErrorCode::Internal,
                "The dashboard facade does not make that read",
            ));
        }
        let (principal, meta) = self.caller(invocation)?;
        let method = self.table().and_then(|table| table.get(method).cloned());
        let method =
            method.ok_or_else(|| OrreryError::new(ErrorCode::NotSupported, "This daemon does not answer that read"))?;
        // The outer call's own scopes are not carried over: the guard installs this read's.
        let mut call = bind_principal(invocation, principal, meta);
        call.list_scope = None;
        call.plan_scope = None;
        call.plan_run_visible = None;
        (method.handle)(method.params.parse(&params)?, call).await
    }

    fn is_page(&self, invocation: &MethodContext) -> bool {
        principal_of(invocation).is_some_and(|bound| bound.meta.transport == AuditTransport::Dashboard)
    }
}

/// `files.stat` and `files.read` of the guarded table.
struct GuardedFiles(Rc<MethodTable>);

impl GuardedFiles {
    async fn ask<T: Parse>(&self, method: &str, params: Json, principal: Principal, meta: RequestMeta) -> Result<T> {
        let method = self.0.get(method).cloned();
        let method =
            method.ok_or_else(|| OrreryError::new(ErrorCode::NotSupported, "This daemon does not answer that read"))?;
        let call = bind_principal(&MethodContext::default(), principal, meta);
        Ok(T::parse(&(method.handle)(method.params.parse(&params)?, call).await?)?)
    }
}

#[async_trait(?Send)]
impl DashboardFileReads for GuardedFiles {
    async fn stat(&self, params: FilesStatParams, principal: Principal, meta: RequestMeta) -> Result<FilesStatResult> {
        self.ask(FILES_STAT_METHOD, to_value(&params), principal, meta).await
    }

    async fn read(&self, params: FilesReadParams, principal: Principal, meta: RequestMeta) -> Result<FilesReadResult> {
        self.ask(FILES_READ_METHOD, to_value(&params), principal, meta).await
    }
}

/// The mount's local network listener, as its gate asks about it.
struct LanProfile(Rc<DashboardMount>);

impl LanListenerProfile for LanProfile {
    fn peer_allowed(&self, address: Option<&str>) -> bool {
        self.0.lan.as_ref().is_some_and(|lan| lan.peer_allowed(address))
    }
    fn answers_to(&self, host: &str) -> bool {
        self.0.lan.as_ref().is_some_and(|lan| lan.answers_to(host))
    }
}
