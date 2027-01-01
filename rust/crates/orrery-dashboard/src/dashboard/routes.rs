//! packages/daemon/src/dashboard/routes.ts
//!
//! The dashboard's route table (#2003): where a request for a path under `/dashboard/` goes on a
//! listener that carries the dashboard. The daemon's request handler asks it before its own 404,
//! and only after the listener's `TransportGate` admitted the request.
//!
//! The routes:
//!
//! - The static files (#2008, `static_files.rs`): the web bundle's shell and assets, for every path
//!   under `/dashboard/` except `/dashboard/api/`. They hold no data, so they need no session;
//!   they still pass the listener's rules and their own guard.
//! - `POST /dashboard/api/session` signs in (#2006): the credential in a JSON body, checked with
//!   the `CredentialStore`, turned into a session cookie. `GET` says who the session is;
//!   `DELETE` signs out.
//! - `POST /dashboard/api/rpc` (#2006): one request envelope from a session, dispatched through
//!   the daemon's guarded method table as the session's principal, after the read-only clamp
//!   (`DASHBOARD_METHODS`: the `dashboard.*` reads in `methods.rs`). Nothing else of the table is
//!   reachable from a browser, but for the two file reads behind the next route.
//! - `GET /dashboard/api/files/<file>` (#2547, `file_route.rs`): the bytes of one file of a run, as
//!   the session's own `files.stat` and `files.read`. Only with the `remote-files` flag on.
//! - `POST /dashboard/api/signin` and `POST /dashboard/api/signin/wait` (#2018): approve-in-app
//!   sign-in. The first makes a waiting request and answers its code with a pre-session cookie;
//!   the second answers `waiting` until the owner approves, then makes the session for the
//!   browser holding that cookie. Only on a daemon that writes.
//! - `GET /dashboard/api/events` (#2007): server-sent events for a session, carrying
//!   `dashboard.invalidated` and nothing else (`events.rs`), and only for the collections the
//!   rpc route's clamp lets the page reread (`DASHBOARD_SESSION_COLLECTIONS`). It names what the
//!   page should reread through the rpc route; it is no second way to read. The raw `subscribe`
//!   stream stays where it was, on `/socket`, which never reads the cookie.
//!
//! Any other path under `/dashboard/api/` falls through to the daemon's ordinary 404. `/rpc` and
//! `/socket` never read the cookie, so a session is no credential there. Every response under
//! `/dashboard/` carries `DASHBOARD_HEADERS` (`headers.rs`), a refusal of the gate's included.
//!
//! What every route slice owes, and what this file holds it to:
//!
//! 1. **The listener's ingress restrictions stay in force.** A route never sees a request the
//!    gate refused: `DashboardRequest::meta` is what the gate's admission gave (`admit_transport`: the
//!    trusted-proxy, peer and loopback `Host` rules on the main listener, the https, Funnel and
//!    app capability rules on the tailnet ingress, no forwarding headers from an undeclared
//!    proxy, no credential in the URL). A route may add to these rules. It must not answer ahead of
//!    them, re-admit what they refused, or be registered anywhere but in [`Route::of`].
//! 2. **Each route adds its own cookie and `Origin` checks.** The gate decides no caller and does
//!    not look at `Origin` for a dashboard path, so admission by the gate is not authorization. A
//!    route states its own check in [`Request::guard`], which runs before `handle` on every request
//!    the route claims: the session cookie where the route needs a caller, and an `Origin` equal to
//!    the listener's own on every request that is not a plain read.

#[cfg(test)]
#[path = "routes_test.rs"]
mod tests;

use std::rc::Rc;
use std::time::Duration;

use http_body_util::BodyExt;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::errors::{AuthFailureCode, auth_forbidden};
use orrery_auth::guard::{Authorizer, RequestMeta, SessionActor};
use orrery_auth::principal::Principal;
use orrery_auth::transport::IncomingRequest;
use orrery_base::{LocalBoxFuture, Result, iso_from_ms, json};
use orrery_js::buffer::to_utf8;
use orrery_js::json as js;
use orrery_protocol::envelope::ResponseMessage;
use orrery_protocol::*;

use super::events::{DashboardEventStreams, EventStreamRequest};
use super::file_route::DashboardFiles;
use super::gate::{
    GateRefusal, cleared_cookie, cleared_pending_cookie, cookie_value, cross_site, dashboard_json, listener_host,
    pending_cookie, pending_cookie_value, refusal, session_cookie,
};
use super::headers::set_dashboard_headers;
use super::http::{HttpResponse, RequestBody, add_header, body_channel, response, resume, set_header, whole};
use super::methods::is_dashboard_method;
use super::options::{DashboardListener, DashboardMount};
use super::sessions::{DashboardSession, DashboardSessions, SessionPrincipal, SignInLimiter};
use super::signin::{DashboardSignIns, SignInState};
use super::static_files::{StaticRequest, guard_static, is_api_path, serve_static};

/// The answer to an rpc envelope, as it may be written at the moment this runs: the daemon's checks of
/// a call whose authority ended since its method answered are made here, after the route's own.
pub type DispatchedAnswer = Box<dyn FnOnce() -> ResponseMessage>;

/// Refuses a method before the operation check and the params.
pub type Clamp<'a> = &'a dyn Fn(&str) -> Result<()>;

/// Runs one request envelope through the daemon's guarded method table with `principal` bound, as
/// `/rpc` does. `clamp` runs first, once the envelope parses and before the operation check and the
/// params; its error is the refusal.
pub trait DashboardDispatch {
    fn dispatch<'a>(
        &'a self,
        body: String,
        principal: Principal,
        meta: RequestMeta,
        clamp: Clamp<'a>,
    ) -> LocalBoxFuture<'a, DispatchedAnswer>;
}

/// Approve-in-app sign-in (#2018): the browsers waiting for the owner, and the limiter every new
/// request passes before anything else.
pub struct SignInRequests {
    pub table: Rc<DashboardSignIns>,
    pub starts: Rc<SignInLimiter>,
}

/// What the routes need of the daemon they run in. The daemon builds one, so the session table and
/// the sign-in limiter live exactly as long as the daemon does.
pub struct DashboardRuntime {
    pub sessions: DashboardSessions,
    pub sign_ins: Rc<SignInLimiter>,
    pub credentials: Rc<CredentialStore>,
    pub authorizer: Rc<Authorizer>,
    /// Present only on a daemon that writes; absent, the sign-in request routes are no routes and
    /// answer the ordinary 404.
    pub sign_in_requests: Option<SignInRequests>,
    /// The event streams (#2007), on a daemon that mounts the read facade. Absent: the events path
    /// is no route, and answers the ordinary 404.
    pub streams: Option<DashboardEventStreams>,
    /// The bytes of a run's files (#2547), with the `remote-files` flag on. Absent: the files path is
    /// no route and `dashboard.files` no method, for a session as for anyone.
    pub files: Option<DashboardFiles>,
    pub dispatch: Rc<dyn DashboardDispatch>,
}

/// One request for a path under `/dashboard/`, on a listener that carries the dashboard.
pub struct DashboardRequest {
    pub mount: Rc<DashboardMount>,
    pub runtime: Rc<DashboardRuntime>,
    /// The listener it arrived on. Its rules differ per listener, so a route must know.
    pub listener: DashboardListener,
    /// The listener's gate admitted this request (rule 1 above), and this is what its admission gave.
    /// It names no principal: who the caller is remains the route's guard to decide.
    pub meta: RequestMeta,
    pub head: IncomingRequest,
    pub body: RequestBody,
}

const SESSION_PATH: &str = "/dashboard/api/session";
const RPC_PATH: &str = "/dashboard/api/rpc";
/// A sign-in body holds one credential; an rpc body one small read envelope.
const MAX_SIGN_IN_BYTES: usize = 4096;
const MAX_RPC_BYTES: usize = 65_536;

/// The routes, in the order they are tried: the first that matches takes the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    SignIn,
    WhoIs,
    SignOut,
    AskOwner,
    AwaitOwner,
    Rpc,
    Events,
    File,
    Static,
}

impl Route {
    /// The route that takes the request, by method and path. It answers nothing.
    fn of(request: &Request) -> Option<Route> {
        let runtime = &request.runtime;
        let approvals = runtime.sign_in_requests.is_some();
        match (request.head.method.as_str(), request.head.path()) {
            ("POST", SESSION_PATH) => Some(Route::SignIn),
            ("GET" | "HEAD", SESSION_PATH) => Some(Route::WhoIs),
            ("DELETE", SESSION_PATH) => Some(Route::SignOut),
            ("POST", DASHBOARD_SIGNIN_PATH) if approvals => Some(Route::AskOwner),
            ("POST", DASHBOARD_SIGNIN_WAIT_PATH) if approvals => Some(Route::AwaitOwner),
            ("POST", RPC_PATH) => Some(Route::Rpc),
            ("GET", DASHBOARD_EVENTS_PATH) if runtime.streams.is_some() => Some(Route::Events),
            ("GET" | "HEAD", path) if runtime.files.is_some() && path.starts_with(DASHBOARD_FILES_PATH) => {
                Some(Route::File)
            }
            (_, path) => (!is_api_path(path)).then_some(Route::Static),
        }
    }
}

/// A request as the routes read it, its body apart.
pub(super) struct Request {
    pub mount: Rc<DashboardMount>,
    pub runtime: Rc<DashboardRuntime>,
    pub listener: DashboardListener,
    pub meta: RequestMeta,
    pub head: IncomingRequest,
}

/// What a check gives, or the refusal that answers the request.
pub(super) type Checked<T = ()> = std::result::Result<T, Box<HttpResponse>>;

/// The session a request's cookie names, its credential read again.
pub(super) struct Signed {
    pub principal: Principal,
    pub session: Rc<DashboardSession>,
    /// The cookie's value.
    value: String,
}

impl Request {
    /// Refuse the request and audit why. The caller sees only the code.
    pub(super) fn refuse(&self, refused: GateRefusal, credential_id: Option<&str>) -> Box<HttpResponse> {
        self.refuse_auth(refused.status, refused.code, refused.reason, credential_id)
    }

    fn refuse_auth(
        &self,
        status: u16,
        code: AuthFailureCode,
        reason: &str,
        credential_id: Option<&str>,
    ) -> Box<HttpResponse> {
        let authorizer = &self.runtime.authorizer;
        authorizer.deny_authentication(&self.meta, code.as_str(), reason, credential_id);
        Box::new(refusal(status, code))
    }

    /// The refusal every failed sign-in gets, with the cookie that made it cleared.
    fn refuse_cookie(&self, reason: &str, credential_id: Option<&str>, cleared: &str) -> Box<HttpResponse> {
        let mut refused = self.refuse_auth(401, AuthFailureCode::Invalid, reason, credential_id);
        set_header(refused.headers_mut(), "set-cookie", cleared);
        refused
    }

    /// Too many asked: the status and `Retry-After` say why.
    fn refuse_limited(&self, reason: &str, retry_after: i64) -> Box<HttpResponse> {
        let mut refused = self.refuse_auth(429, AuthFailureCode::Invalid, reason, None);
        set_header(refused.headers_mut(), "retry-after", &retry_after.to_string());
        refused
    }

    /// The listener's own `Host` rule, then cross-site protection: every API route's first check.
    fn api_guard(&self) -> Checked {
        let ingress_origin = self.mount.ingress_origin.as_deref();
        let refused = listener_host(&self.head, self.listener, ingress_origin)
            .or_else(|| cross_site(&self.head, self.listener, ingress_origin));
        refused.map_or(Ok(()), |refused| Err(self.refuse(refused, None)))
    }

    /// The route's own check of the caller (rule 2 above), run before `handle`: its session cookie
    /// and `Origin` rules.
    fn guard(&self, route: Route) -> Checked {
        match route {
            Route::Static => guard_static(self.static_request()).map_or(Ok(()), |refused| Err(Box::new(refused))),
            Route::SignIn | Route::WhoIs | Route::SignOut | Route::AskOwner | Route::AwaitOwner => self.api_guard(),
            Route::Rpc | Route::Events => {
                self.api_guard()?;
                self.signed_in().map(|_| ())
            }
            Route::File => {
                self.file_guard()?;
                self.signed_in().map(|_| ())
            }
        }
    }

    /// Answer the request. Runs only for a request the gate admitted and `guard` let through.
    async fn handle(self: &Rc<Self>, route: Route, body: RequestBody) -> Checked<HttpResponse> {
        match route {
            Route::SignIn => self.sign_in(body).await,
            Route::Rpc => self.rpc(body).await,
            _ => {
                resume(body);
                match route {
                    Route::WhoIs => self.who_is(),
                    Route::SignOut => Ok(self.sign_out()),
                    Route::AskOwner => self.ask_owner(),
                    Route::AwaitOwner => self.await_owner(),
                    Route::Events => self.events(),
                    Route::File => self.file().await,
                    _ => Ok(serve_static(self.static_request())),
                }
            }
        }
    }

    fn static_request(&self) -> StaticRequest<'_> {
        StaticRequest {
            mount: &self.mount,
            listener: self.listener,
            request: &self.head,
            path: self.head.path(),
            files: self.runtime.files.is_some(),
        }
    }

    /// The request's whole body, at most `max` bytes, within the mount's `body_deadline_ms` from now
    /// (#2016). A body that is too large or too slow is answered here (413, 408) with its connection
    /// closed, so a client that trickles bytes cannot hold the route, or the sign-in slot it took,
    /// past the deadline. A request that ends before its body did is answered by no one: its socket
    /// is gone.
    async fn read_body(&self, body: RequestBody, max: usize) -> Checked<String> {
        let deadline = Duration::from_millis(u64::try_from(self.mount.sessions.body_deadline_ms).unwrap_or(0));
        let read = tokio::time::timeout(deadline, whole_body(body, max)).await;
        read.unwrap_or(Err(BodyFault::TooSlow)).map_err(|fault| {
            let (status, message) = match fault {
                BodyFault::TooLarge => (413, "body too large"),
                BodyFault::TooSlow => (408, "body too slow"),
                BodyFault::Aborted => {
                    let mut gone = response(400, whole(""));
                    set_header(gone.headers_mut(), "connection", "close");
                    return Box::new(gone);
                }
            };
            let error = json!({ "code": "PROTOCOL_MESSAGE", "message": message });
            let mut refused = dashboard_json(status, &failure(error));
            set_header(refused.headers_mut(), "connection", "close");
            Box::new(refused)
        })
    }

    /// The session this request's cookie names, its credential re-read now; or the refusal. A session
    /// whose credential is revoked, expired or gone ends here.
    pub(super) fn signed_in(&self) -> Checked<Signed> {
        let Request { runtime, listener, .. } = self;
        let Some(value) = cookie_value(&self.head, *listener) else {
            return Err(self.refuse_auth(401, AuthFailureCode::Required, "dashboard-no-session", None));
        };
        let session = runtime.sessions.resolve(&value, *listener).map_err(|missed| {
            let credential_id = missed.session.as_ref().map(|session| session.credential_id.as_str());
            let reason = format!("dashboard-session-{}", missed.reason.as_str());
            self.refuse_cookie(&reason, credential_id, &cleared_cookie(*listener))
        })?;
        match runtime.credentials.current(&session.credential_id) {
            Ok(principal) => Ok(Signed {
                principal,
                session,
                value,
            }),
            Err(lapsed) => {
                let reason = lapsed.reason.as_str();
                runtime.sessions.close(Some(&value));
                self.closed(&session, &format!("credential-{reason}"));
                Err(self.refuse_cookie(reason, Some(&session.credential_id), &cleared_cookie(*listener)))
            }
        }
    }

    /// The principal of `signed`'s session now, for an answer that goes on after its request: `None`
    /// once the session or its credential ended. It never touches the session, so a stream or a
    /// download left open does not keep it from going idle.
    pub(super) fn still_signed_in(&self, signed: &Signed) -> Option<Principal> {
        let Signed { session, value, .. } = signed;
        still_signed_in(&self.runtime, session, value, &self.meta, self.listener)
    }

    /// Audit that `session` ended.
    fn closed(&self, session: &DashboardSession, reason: &str) {
        session_closed(&self.runtime.authorizer, session, &self.meta, self.listener, reason);
    }

    /// Who a session is, as `GET` and a sign-in answer it. Never a token.
    fn who_am_i(&self, principal: &Principal, session: &DashboardSession) -> DashboardSignedIn {
        let mut permissions: Vec<String> = principal
            .permissions
            .iter()
            .map(|held| held.as_str().to_owned())
            .collect();
        permissions.sort_unstable();
        DashboardSignedIn {
            principal: principal.id.clone(),
            credential_id: session.credential_id.clone(),
            listener: self.listener,
            permissions,
            expires_at: iso_from_ms(session.expires_at),
            idle_expires_at: iso_from_ms(self.runtime.sessions.idle_end(session)),
        }
    }

    /// `POST /dashboard/api/session`: sign in with a credential posted once in the body.
    async fn sign_in(&self, body: RequestBody) -> Checked<HttpResponse> {
        let address = self.meta.remote.as_deref().unwrap_or("unknown");
        // Check the limits and take this attempt's slot in one synchronous step, before any await:
        // requests that arrive together cannot all pass the check and then all fail.
        let slot = self.runtime.sign_ins.reserve(address).map_err(|retry_after| {
            // The envelope is the one every refused sign-in gets, so a limited request learns nothing
            // about the credential it carried, which is not read.
            self.refuse_limited("dashboard-sign-in-rate-limited", retry_after)
        });
        let slot = match slot {
            Ok(slot) => slot,
            Err(refused) => {
                resume(body);
                return Err(refused);
            }
        };
        let read = self.read_body(body, MAX_SIGN_IN_BYTES).await;
        let answer = read.and_then(|text| self.sign_in_with(&text));
        // Anything but a session made counts as a failure: a bad credential, a body too large or too
        // slow (#2016: the slot is never held past the body's deadline), a request that ended before
        // its body did.
        if answer.is_ok() {
            slot.succeeded();
        } else {
            slot.failed();
        }
        answer
    }

    /// Sign in with `body`, the request's whole body.
    fn sign_in_with(&self, body: &str) -> Checked<HttpResponse> {
        let posted = js::parse(body).ok();
        let credential = posted.as_ref().and_then(|posted| posted.get("credential")?.as_str());
        // Every way a sign-in can fail gets the one answer the transport gives an invalid credential.
        let invalid = |reason, credential_id| self.refuse_auth(401, AuthFailureCode::Invalid, reason, credential_id);
        let Some(credential) = credential else {
            return Err(invalid("malformed", None));
        };
        let principal = match self.runtime.credentials.authenticate(credential) {
            Ok(principal) => principal,
            Err(failed) => return Err(invalid(failed.reason.as_str(), failed.credential_id.as_deref())),
        };
        let Some((session, cookie)) = self.open_session(&principal, None) else {
            return Err(invalid("no-credential-id", None));
        };
        let mut answer = dashboard_json(200, &self.who_am_i(&principal, &session));
        set_header(answer.headers_mut(), "set-cookie", &cookie);
        Ok(answer)
    }

    /// Make a session for `principal`, whose credential was just checked, and answer its `Set-Cookie`.
    /// A pasted credential and an approved request (#2018) both come here, so the two are the same
    /// kind of session. No fixation: whatever session cookie came in is ended, and the session gets
    /// a new value. `reason` marks the `session.opened` record (`approved`). `None`: the principal
    /// names no credential.
    fn open_session(&self, principal: &Principal, reason: Option<&str>) -> Option<(Rc<DashboardSession>, String)> {
        let Request { runtime, listener, .. } = self;
        let credential_id = principal.credential_id.as_deref().filter(|id| !id.is_empty())?;
        let previous = runtime.sessions.close(cookie_value(&self.head, *listener).as_deref());
        if let Some(previous) = previous {
            self.closed(&previous, "replaced");
        }
        let owner = SessionPrincipal {
            id: &principal.id,
            credential_id,
            expires_at: principal.expires_at.as_deref(),
        };
        let (value, session) = runtime.sessions.open(owner, *listener, self.meta.remote.as_deref());
        let actor = SessionActor::Principal(principal);
        let name = listener.as_str();
        let authorizer = &runtime.authorizer;
        authorizer.dashboard_session(true, actor, &self.meta, name, reason, Some(&session.id));
        let max_age = (session.expires_at - session.created_at) as f64 / 1000.0;
        Some((session, session_cookie(*listener, &value, max_age)))
    }

    /// `POST /dashboard/api/signin` (#2018): ask the owner to approve this browser. The limiter runs
    /// first, before the body or the table is touched; the body is never read. The answer is the code
    /// to show and a pre-session cookie; nothing in it signs anybody in.
    fn ask_owner(&self) -> Checked<HttpResponse> {
        let Some(held) = &self.runtime.sign_in_requests else {
            return Ok(not_there());
        };
        let remote = self.meta.remote.as_deref();
        match held.starts.reserve(remote.unwrap_or("unknown")) {
            Err(retry_after) => return Err(self.refuse_limited("dashboard-signin-rate-limited", retry_after)),
            // Every request counts, made or not: the limit is on asking.
            Ok(slot) => slot.failed(),
        }
        let previous = pending_cookie_value(&self.head, self.listener);
        let Ok(started) = held.table.start(self.listener, remote, previous.as_deref()) else {
            let retry_after = (DASHBOARD_SIGNIN_LIMITS.ttl_ms as f64 / 1000.0 / 5.0).ceil() as i64;
            return Err(self.refuse_limited("dashboard-signin-full", retry_after));
        };
        let authorizer = &self.runtime.authorizer;
        authorizer.dashboard_sign_in(true, &self.meta, self.listener.as_str(), None);
        let made = started.request;
        let answer = DashboardSignInStart {
            code: format_sign_in_code(&made.code),
            expires_at: iso_from_ms(made.expires_at),
            poll_ms: DASHBOARD_SIGNIN_LIMITS.poll_ms,
        };
        let max_age = (made.expires_at - made.created_at) as f64 / 1000.0;
        let cookie = pending_cookie(self.listener, &started.value, max_age);
        let mut answer = dashboard_json(200, &answer);
        set_header(answer.headers_mut(), "set-cookie", &cookie);
        Ok(answer)
    }

    /// `POST /dashboard/api/signin/wait` (#2018): whether the owner approved this browser's request.
    /// Only the pre-session cookie names the request; a code in the body is not read. While it waits
    /// the answer is `waiting` and its end, nothing more. Once approved, the credential is read again
    /// and the session is made here, for this browser, once. Any other request (denied, voided,
    /// expired, claimed, unknown) gets the refusal every failed sign-in gets.
    fn await_owner(&self) -> Checked<HttpResponse> {
        let Some(held) = &self.runtime.sign_in_requests else {
            return Ok(not_there());
        };
        let listener = self.listener;
        let cleared = cleared_pending_cookie(listener);
        let ended = |reason: &str, credential_id: Option<&str>| self.refuse_cookie(reason, credential_id, &cleared);
        let value = pending_cookie_value(&self.head, listener);
        let found = held.table.lookup(value.as_deref(), listener);
        let found = found.map_err(|missed| ended(&format!("dashboard-signin-{}", missed.as_str()), None))?;
        if found.state() != SignInState::Approved {
            let expires_at = iso_from_ms(found.expires_at);
            let answer = DashboardSignInWait::Waiting(DashboardSignInWaitWaiting { expires_at });
            return Ok(dashboard_json(200, &answer));
        }
        let claimed = value.and_then(|value| held.table.claim(&value, listener)?.credential_id());
        let Some(credential_id) = claimed else {
            return Err(ended("dashboard-signin-unknown", None));
        };
        let unusable = |why: &str| ended(&format!("dashboard-signin-credential-{why}"), Some(&credential_id));
        let principal = match self.runtime.credentials.current(&credential_id) {
            Ok(principal) if principal.credential_id.as_ref() == Some(&credential_id) => principal,
            Ok(_) => return Err(unusable("mismatch")),
            Err(lapsed) => return Err(unusable(lapsed.reason.as_str())),
        };
        let Some((session, cookie)) = self.open_session(&principal, Some("approved")) else {
            return Err(unusable("mismatch"));
        };
        let answer = DashboardSignInWait::Approved(DashboardSignInWaitApproved {
            session: self.who_am_i(&principal, &session),
        });
        let mut answer = dashboard_json(200, &answer);
        set_header(answer.headers_mut(), "set-cookie", &cookie);
        add_header(answer.headers_mut(), "set-cookie", &cleared);
        Ok(answer)
    }

    /// `GET /dashboard/api/session`: who the session is.
    fn who_is(&self) -> Checked<HttpResponse> {
        let current = self.signed_in()?;
        Ok(dashboard_json(
            200,
            &self.who_am_i(&current.principal, &current.session),
        ))
    }

    /// `DELETE /dashboard/api/session`: sign out. Always clears the cookie.
    fn sign_out(&self) -> HttpResponse {
        let value = cookie_value(&self.head, self.listener);
        if let Some(ended) = self.runtime.sessions.close(value.as_deref()) {
            self.closed(&ended, "signed-out");
        }
        let mut answer = response(204, whole(""));
        set_dashboard_headers(answer.headers_mut());
        set_header(answer.headers_mut(), "set-cookie", &cleared_cookie(self.listener));
        answer
    }

    /// `POST /dashboard/api/rpc`: one read, clamped to `DASHBOARD_METHODS`.
    async fn rpc(&self, body: RequestBody) -> Checked<HttpResponse> {
        let body = self.read_body(body, MAX_RPC_BYTES).await?;
        // The body can outlive the credential, as on `/rpc`: re-check before binding the principal.
        let current = self.signed_in()?;
        let principal = &current.principal;
        let clamp = |method: &str| {
            if is_dashboard_method(method) && (method != DASHBOARD_FILES_METHOD || self.runtime.files.is_some()) {
                return Ok(());
            }
            let authorizer = &self.runtime.authorizer;
            let (code, reason) = (AuthFailureCode::Forbidden.as_str(), "not-a-dashboard-method");
            authorizer.deny(Some(principal), &self.meta, Some(method), None, code, reason);
            Err(auth_forbidden())
        };
        let dispatch = &self.runtime.dispatch;
        let answer = dispatch
            .dispatch(body, principal.clone(), self.meta.clone(), &clamp)
            .await;
        // The dispatch can outlive the session or the credential too: a read still pending at
        // sign-out, revocation, expiry or a narrowed grant is withheld, never answered.
        self.still_current(&current)?;
        Ok(dashboard_json(200, &answer()))
    }

    /// Whether the session `before` names is still live with the same credential, and that
    /// credential still grants at least what it did when the read was dispatched; otherwise the
    /// refusal. A narrowed grant keeps the session (its next request runs under the narrower grant)
    /// but withholds this answer, which was computed under the wider one.
    pub(super) fn still_current(&self, before: &Signed) -> Checked {
        let after = self.signed_in()?;
        let held = &before.session.credential_id;
        if !Rc::ptr_eq(&after.session, &before.session) {
            let reason = "dashboard-session-replaced";
            return Err(self.refuse_auth(401, AuthFailureCode::Invalid, reason, Some(held)));
        }
        if grants_as_much(&before.principal, &after.principal) {
            return Ok(());
        }
        let reason = "dashboard-grant-changed-during-read";
        let credential_id = before.principal.credential_id.as_deref();
        Err(self.refuse_auth(403, AuthFailureCode::Forbidden, reason, credential_id))
    }

    /// `GET /dashboard/api/events`: the session's stream of invalidations (`events.rs`). The same
    /// guard as the rpc route: the listener's `Host` rule, the cross-site checks (the custom header
    /// included, so a page reads the stream with `fetch` and an `EventSource` from another site
    /// cannot open one) and the session with its credential re-read.
    fn events(&self) -> Checked<HttpResponse> {
        let Some(streams) = &self.runtime.streams else {
            return Ok(not_there());
        };
        let Signed {
            principal,
            session,
            value,
        } = self.signed_in()?;
        let (sink, body) = body_channel();
        let current = {
            let (runtime, meta, listener) = (Rc::downgrade(&self.runtime), self.meta.clone(), self.listener);
            let session = session.clone();
            // Asked before every frame and on the revalidation interval.
            move || {
                let runtime = runtime.upgrade()?;
                still_signed_in(&runtime, &session, &value, &meta, listener).map(Rc::new)
            }
        };
        let opened = streams.start(EventStreamRequest {
            session,
            principal: Rc::new(principal.clone()),
            current: Box::new(current),
            sink,
        });
        let stream = match opened {
            Ok(stream) => stream,
            Err(limit) => {
                let details = DashboardWatchLimitDetails { limit };
                let reason = format!("dashboard-streams-{}", limit.as_str());
                let authorizer = &self.runtime.authorizer;
                let (named, code) = (Some("dashboard.events"), DASHBOARD_WATCH_LIMITED);
                authorizer.deny(Some(&principal), &self.meta, named, None, code, &reason);
                let error = json!({
                    "code": code,
                    "message": "too many dashboard event streams",
                    "details": details,
                });
                return Ok(dashboard_json(429, &failure(error)));
            }
        };
        // The browser went away, or the response ended: give the stream's place back.
        let body = body.closed_by(move || stream.close());
        let mut answer = response(200, Box::pin(body));
        let headers = answer.headers_mut();
        set_dashboard_headers(headers);
        set_header(headers, "content-type", "text/event-stream; charset=utf-8");
        // Nothing between the daemon and the page may hold an event back or rewrite it.
        set_header(headers, "cache-control", "no-store, no-transform");
        set_header(headers, "x-accel-buffering", "no");
        Ok(answer)
    }
}

/// The principal of `session` now, whose cookie is `value`; `None` once it or its credential ended.
fn still_signed_in(
    runtime: &DashboardRuntime,
    session: &Rc<DashboardSession>,
    value: &str,
    meta: &RequestMeta,
    listener: DashboardListener,
) -> Option<Principal> {
    if !runtime.sessions.alive(session) {
        return None;
    }
    match runtime.credentials.current(&session.credential_id) {
        Ok(principal) => Some(principal),
        // As on any request: a credential that lapsed ends the session it made.
        Err(lapsed) => {
            if runtime.sessions.close(Some(value)).is_some() {
                let reason = format!("credential-{}", lapsed.reason.as_str());
                session_closed(&runtime.authorizer, session, meta, listener, &reason);
            }
            None
        }
    }
}

/// Whether `now` is the credential `was` is, with at least its permissions and exactly its scope.
pub(super) fn grants_as_much(was: &Principal, now: &Principal) -> bool {
    now.id == was.id
        && now.credential_id == was.credential_id
        && was.permissions.iter().all(|held| now.permissions.contains(held))
        && js::stringify(&now.scope) == js::stringify(&was.scope)
}

/// Audit that `session` ended, for `reason`.
pub(super) fn session_closed(
    authorizer: &Authorizer,
    session: &DashboardSession,
    meta: &RequestMeta,
    listener: DashboardListener,
    reason: &str,
) {
    let actor = SessionActor::Credential {
        principal: &session.principal,
        credential_id: &session.credential_id,
    };
    authorizer.dashboard_session(false, actor, meta, listener.as_str(), Some(reason), Some(&session.id));
}

/// The envelope of a request that no method was asked for.
pub(super) fn failure(error: orrery_base::Json) -> orrery_base::Json {
    json!({ "kind": "response", "id": 0, "ok": false, "error": error })
}

/// A route whose source went away between its match and its answer, which nothing here lets happen.
fn not_there() -> HttpResponse {
    dashboard_json(
        404,
        &failure(json!({ "code": "PROTOCOL_METHOD", "message": "not found" })),
    )
}

enum BodyFault {
    TooLarge,
    TooSlow,
    Aborted,
}

async fn whole_body(mut body: RequestBody, max: usize) -> std::result::Result<String, BodyFault> {
    let mut read = Vec::new();
    while let Some(frame) = body.frame().await {
        let Ok(data) = frame.map_err(|_| BodyFault::Aborted)?.into_data() else {
            continue;
        };
        if read.len() + data.len() > max {
            return Err(BodyFault::TooLarge);
        }
        read.extend_from_slice(&data);
    }
    Ok(to_utf8(&read))
}

/// Whether `path` (no query string) belongs to the dashboard.
pub fn is_dashboard_path(path: &str) -> bool {
    path == "/dashboard" || path.starts_with("/dashboard/")
}

/// Give `request`, which its listener's gate admitted, to the dashboard's routes, under the two rules
/// above. `None`: no route claimed it, and the caller owes the reply. The answer carries
/// `DASHBOARD_HEADERS`. A request once taken is worked through even when its caller goes away, so a
/// sign-in's slot is always settled.
pub async fn route_dashboard(request: DashboardRequest) -> Option<HttpResponse> {
    let DashboardRequest {
        mount,
        runtime,
        listener,
        meta,
        head,
        body,
    } = request;
    let request = Rc::new(Request {
        mount,
        runtime,
        listener,
        meta,
        head,
    });
    let route = Route::of(&request)?;
    if let Err(refused) = request.guard(route) {
        resume(body);
        return Some(*refused);
    }
    let handled = orrery_base::finish(async move { request.handle(route, body).await }).await;
    Some(handled.unwrap_or_else(|refused| *refused))
}
