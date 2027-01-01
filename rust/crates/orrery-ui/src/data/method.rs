//! `ui.data.query` (#1968, protocol 2.142): the bindings of one stored revision, answered for
//! the person looking.
//!
//! The params name a view, a revision and optionally some of its bindings: never a source, never
//! params of the caller's own. Only a query that sits in a stored, validated revision of a view
//! the caller owns can run, which is what keeps the surface auditable and the rate limit
//! meaningful.
//!
//! In order:
//! 1. The guard has checked `ui.data.read` (the method's row in the guard's operations): the
//!    viewer's own grant, which a caller that may only read specs and propose does not hold. A call
//!    through the coordinator's gateway is refused here again whatever its principal holds: a view's
//!    data goes to the person looking and never to an agent's session.
//! 2. The rate limit, per principal, before anything is read. Over it the answer is
//!    `UI_RATE_LIMITED` with `retryAfterMs`.
//! 3. The revision, from the view service (#1967), as the caller: another principal's view, an
//!    id that names nothing and a deleted view all answer the one `missing` every view method
//!    answers, so a view's existence is not disclosed to anyone but its owner. The service
//!    validates the stored spec again before it hands it over; a spec that no longer validates
//!    is refused and nothing is read.
//! 4. Each binding through `resolve_ui_bindings`, as the viewer (`UiDataAccess`), with the
//!    caller's authority read again after each read.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::auth_forbidden;
use orrery_auth::guard::principal_of;
use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_base::{Clock, ErrorCode, OrreryError, Result, json, system_clock};
use orrery_model::MutationActor;
use orrery_protocol::agent_ui_limits::UI_DATA_LIMITS;
use orrery_protocol::{
    UI_DATA_QUERY_METHOD, UI_DATA_QUERY_PARAMS_SCHEMA, UiBinding, UiDataQueryParams, UiDataQueryResult,
};

use super::access::UiDataAccess;
use super::query::{UiBindingsQuery, resolve_ui_bindings};
use super::rate_limit::UiDataRateLimiter;

/// Where `ui.data.query` reads a stored revision from: the view service, which is the one place
/// that decides whose a view is (`UiViewService::validated`).
#[async_trait(?Send)]
pub trait UiDataViews {
    /// The `data` of one revision's spec, validated on this daemon, when the view is `actor`'s. It
    /// fails for everything else: `UI_VIEW_INVALID` with reason `missing` for a view that is not the
    /// caller's or does not exist, `revision-missing` for a revision the caller's view does not
    /// hold, `spec` for a stored spec that does not validate.
    async fn validated_data(
        &self,
        view_id: &str,
        revision: i64,
        actor: Option<&MutationActor>,
    ) -> Result<IndexMap<String, UiBinding>>;
}

/// A binding whose read failed for a reason the viewer is not shown.
pub struct UiDataFailure<'a> {
    pub view_id: &'a str,
    /// The source the binding reads.
    pub binding: &'a str,
    pub error: &'a OrreryError,
}

pub struct UiDataMethodsOptions {
    pub views: Rc<dyn UiDataViews>,
    pub access: UiDataAccess,
    pub limiter: UiDataRateLimiter,
    /// The daemon's clock: the instant every window in a query is resolved against, and `asOf`.
    pub now: Rc<dyn Clock>,
    pub report: Option<Rc<dyn Fn(UiDataFailure<'_>)>>,
}

impl UiDataMethodsOptions {
    /// With a full bucket for everyone, on the system's clock, reporting to nobody.
    pub fn new(views: Rc<dyn UiDataViews>, access: UiDataAccess) -> Self {
        UiDataMethodsOptions {
            views,
            access,
            limiter: UiDataRateLimiter::default(),
            now: system_clock(),
            report: None,
        }
    }
}

/// The `ui.data.query` method, for a daemon whose `agent-ui` flag is on.
pub fn ui_data_methods(options: impl Into<Rc<UiDataMethodsOptions>>) -> MethodTable {
    let options = options.into();
    let method = Method::new(&UI_DATA_QUERY_PARAMS_SCHEMA, move |params: UiDataQueryParams, ctx| {
        let options = options.clone();
        async move { answer(&options, params, &ctx).await }
    });
    MethodTable::from_iter([(UI_DATA_QUERY_METHOD.to_owned(), method)])
}

async fn answer(
    options: &UiDataMethodsOptions,
    params: UiDataQueryParams,
    invocation: &MethodContext,
) -> Result<UiDataQueryResult> {
    // The first boundary a second time, below the guard: never for the coordinator's gateway.
    if principal_of(invocation).is_some_and(|bound| bound.meta.transport == AuditTransport::Coordinator) {
        return Err(auth_forbidden());
    }
    let viewer = options.access.viewer(invocation)?;
    if let Some(refused) = options.limiter.take(viewer.principal_id()) {
        return Err(OrreryError::new(
            ErrorCode::UiRateLimited,
            "Too many view data requests; try again shortly",
        )
        .with_details(json!({
            "retryable": true,
            "retryAfterMs": refused.retry_after_ms,
            "limit": UI_DATA_LIMITS.calls_per_minute,
        })));
    }
    let actor = viewer.actor();
    let data = options
        .views
        .validated_data(&params.view_id, params.revision, Some(&actor))
        .await?;
    let recheck = || viewer.recheck(UI_DATA_QUERY_METHOD);
    recheck()?;
    let at = options.now.now();
    let report = |binding: &str, error: &OrreryError| {
        if let Some(report) = &options.report {
            report(UiDataFailure {
                view_id: &params.view_id,
                binding,
                error,
            });
        }
    };
    let bindings = resolve_ui_bindings(UiBindingsQuery {
        data: &data,
        bindings: params.bindings.as_deref(),
        invoke: viewer.invoke(),
        permitted: &|method| viewer.permitted(method),
        now: at,
        recheck: Some(&recheck),
        report: Some(&report),
    })
    .await?;
    recheck()?;
    Ok(UiDataQueryResult {
        view_id: params.view_id,
        revision: params.revision,
        bindings,
        as_of: orrery_js::date::to_iso_string(at),
    })
}
