//! The daemon dashboard on this server (#2003): what the dashboard is told of the daemon, and the
//! daemon of the dashboard. The dashboard itself is orrery-dashboard's `DashboardDaemon`.

use std::rc::Rc;

use futures_util::FutureExt;
use futures_util::future::LocalBoxFuture;
use orrery_auth::{Authorizer, DaemonAuthOptions, MethodContext, MethodTable, Principal, RequestMeta, bind_principal};
use orrery_base::{Result, system_clock};
use orrery_core::features::feature_enabled;
use orrery_dashboard::dashboard::daemon::{DashboardDaemon, DashboardDaemonOptions, mount_dashboard};
use orrery_dashboard::dashboard::facade::{DashboardIdentity, ListRunMedia};
use orrery_dashboard::dashboard::hub::DashboardHubOptions;
use orrery_dashboard::dashboard::options::{
    DASHBOARD_FLAG, DashboardBindings, DashboardMount, DashboardOptions, MainBinding,
};
use orrery_dashboard::dashboard::routes::{Clamp, DashboardDispatch, DispatchedAnswer};
use orrery_protocol::generated::dashboard::{DASHBOARD_WATCH_METHOD, DASHBOARD_WATCH_PARAMS_SCHEMA};
use orrery_reads::read_model::ReadModel;

use super::dispatch::{dispatch, published};
use crate::methods::{MethodSources, socket_only};

/// Resolved before a listener opens, so a malformed option, or one that lists a main listener that is
/// not loopback-only, refuses the start. `None` with the `daemon-dashboard` flag off or no option: then
/// no listener carries a dashboard route.
pub(super) fn mounted(
    option: Option<&DashboardOptions>,
    auth: &DaemonAuthOptions,
    host: &str,
    tailnet_ingress: bool,
) -> Result<Option<Rc<DashboardMount>>> {
    let token = auth.token();
    let bindings = DashboardBindings {
        main: MainBinding {
            host: host.to_owned(),
            trusted_proxies: token.map(|token| token.trusted_proxies.clone()).unwrap_or_default(),
        },
        // The proxy socket (#1863) carries no dashboard route: only a real tailnet ingress does.
        tailnet_ingress,
    };
    mount_dashboard(option, &bindings, token.is_some())
}

/// The dashboard of a daemon with the `daemon-dashboard` flag on that authenticates by credential. It
/// needs no mount: its methods are RPC behind the same gate and guard as every other, and what a hub
/// reads from a member (docs/adr/0015). With the flag off nothing is installed, so none of them is in
/// the table or in `hello.methods`.
pub(super) fn dashboard_of(
    mount: Option<Rc<DashboardMount>>,
    hub: Option<DashboardHubOptions>,
    auth: &DaemonAuthOptions,
    authorizer: &Rc<Authorizer>,
    sources: &MethodSources,
    revalidate_ms: u64,
) -> Result<Option<Rc<DashboardDaemon>>> {
    let Some(token) = auth.token().filter(|_| feature_enabled(DASHBOARD_FLAG)) else {
        return Ok(None);
    };
    let maintenance = sources.maintenance.clone();
    let dashboard = DashboardDaemon::new(DashboardDaemonOptions {
        mount,
        identity: sources.identity.as_ref().map(|identity| DashboardIdentity {
            workspace_id: identity.workspace_id.clone(),
            instance_id: identity.instance_id.clone(),
        }),
        credentials: token.credentials.clone(),
        authorizer: authorizer.clone(),
        hub,
        writes: sources.control.is_some(),
        draining: Rc::new(move || maintenance.as_ref().map_or(Ok(false), |held| held.admission_closed())),
        source: sources.source.clone(),
        agents: sources.agents.clone().map(|agents| agents as _),
        live_inputs: sources.live_inputs.clone().map(|live| Rc::new(live) as _),
        run_media: sources
            .reads
            .clone()
            .filter(|_| feature_enabled("remote-files"))
            .map(run_media_of),
        revalidate_ms,
        clock: system_clock(),
    })?;
    Ok(Some(Rc::new(dashboard)))
}

fn run_media_of(reads: Rc<ReadModel>) -> ListRunMedia {
    Rc::new(move |run_id, limit| {
        let reads = reads.clone();
        async move { reads.run_media(&run_id, limit).await }.boxed_local()
    })
}

/// The dashboard's rows of the daemon's table.
pub(super) fn methods_of(dashboard: &DashboardDaemon, sources: &MethodSources) -> MethodTable {
    let mut table = dashboard.methods();
    // Its invalidations (#2007) are the connection's, like a subscription: the socket answers
    // `dashboard.watch`, and it is in the table so `hello.methods` lists it and `/rpc` says why not.
    if dashboard.watches().is_some() && sources.source.is_some() {
        table.insert(
            DASHBOARD_WATCH_METHOD.to_owned(),
            socket_only(DASHBOARD_WATCH_METHOD, &DASHBOARD_WATCH_PARAMS_SCHEMA),
        );
    }
    table
}

/// The same guarded table `/rpc` dispatches through, with the browser session's principal bound: the
/// route's clamp runs first, then the operation check, then the params.
pub(super) struct GuardedDispatch {
    pub methods: Rc<MethodTable>,
    pub ctx: MethodContext,
    pub authorizer: Rc<Authorizer>,
}

impl DashboardDispatch for GuardedDispatch {
    fn dispatch<'a>(
        &'a self,
        body: String,
        principal: Principal,
        meta: RequestMeta,
        clamp: Clamp<'a>,
    ) -> LocalBoxFuture<'a, DispatchedAnswer> {
        async move {
            let ctx = bind_principal(&self.ctx, principal.clone(), meta.clone());
            let authorize = |method: &str, exists: bool| {
                clamp(method)?;
                self.authorizer.check_operation(&principal, method, exists, &meta)
            };
            let answer = dispatch(&body, &self.methods, ctx.clone(), Some(&authorize)).await;
            Box::new(move || published(&ctx, answer)) as DispatchedAnswer
        }
        .boxed_local()
    }
}
