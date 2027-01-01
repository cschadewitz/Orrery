//! What each path of a listener answers.

use std::rc::Rc;

use http::{Response, StatusCode};
use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::{AuthFailureCode, auth_error};
use orrery_auth::link_proof::{LINK_PROOF_PATH, LinkProver, answer_link_proof};
use orrery_auth::transport::Refused;
use orrery_auth::{Authorizer, MethodContext, MethodTable, TransportGate, bind_principal};
use orrery_base::{OrreryError, describe_error_for_client, json};
use orrery_dashboard::dashboard::daemon::DashboardDaemon;
use orrery_dashboard::dashboard::headers::set_dashboard_headers;
use orrery_dashboard::dashboard::http::request_body;
use orrery_dashboard::dashboard::rate_limit::ReadLimiter;
use orrery_dashboard::dashboard::routes::is_dashboard_path;
use orrery_protocol::generated::session_tools::SESSION_RPC_PATH;
use orrery_protocol::{ProtocolOnlyErrorCode, protocol_error};

use super::dispatch::{dispatch, fail_unasked, not_found, published, refusal_of};
use crate::http::{BodyError, HttpBody, HttpHandler, HttpRequest, Reply, closing_with, read_body, send_json, undated};
use crate::session_rpc::{SessionRoute, SessionRpcOptions, session_bearer, session_rpc, session_rpc_refusal};
use crate::socket::SocketEndpoint;

const MAX_BODY_BYTES: usize = 1_000_000;

/// Which listener a request came in on. Each has its own gate (#1644), and a name that says whether it
/// carries the dashboard's routes (#2003).
pub use orrery_dashboard::dashboard::options::DashboardListener as Listener;

/// What every listener's handler shares.
pub struct Routes {
    pub methods: Rc<MethodTable>,
    pub ctx: MethodContext,
    pub authorizer: Rc<Authorizer>,
    pub session_tools: Option<SessionRpcOptions>,
    pub link_proof: Option<LinkProofRoute>,
    pub dashboard: Option<Rc<DashboardDaemon>>,
}

/// The workspace proof (#2011), on a daemon that answers it.
pub struct LinkProofRoute {
    pub prover: Rc<dyn LinkProver>,
    pub workspace_id: String,
    /// One bucket for every asker: they are all on this machine, and the bound is on this daemon's
    /// credential-store reads, not on any one caller.
    pub limit: ReadLimiter,
}

const CLOSE: (&str, &str) = ("connection", "close");

fn closing() -> Vec<(&'static str, String)> {
    vec![(CLOSE.0, CLOSE.1.to_owned())]
}

impl Routes {
    /// `socket` is the listener's WebSocket endpoint, when this daemon has something to push. Without
    /// one, a request to upgrade is a request like any other.
    pub fn handler(
        self: Rc<Self>,
        gate: Rc<TransportGate>,
        listener: Listener,
        socket: Option<Rc<SocketEndpoint>>,
    ) -> HttpHandler {
        Rc::new(move |request| {
            let (routes, gate, socket) = (self.clone(), gate.clone(), socket.clone());
            Box::pin(async move {
                match socket {
                    Some(socket) if request.upgrade.is_some() => match socket.upgrade(request) {
                        Reply::Answer(response) => undated(response).into(),
                        Reply::Destroy => Reply::Destroy,
                    },
                    _ => routes.answer(&gate, listener, request).await.into(),
                }
            })
        })
    }

    async fn answer(&self, gate: &TransportGate, listener: Listener, mut request: HttpRequest) -> Response<HttpBody> {
        if let Some(refused) = request.refused.take() {
            return refused;
        }
        let method = request.head.method.clone();
        let path = request.head.path().to_owned();
        // The local network listener (#2015) carries the dashboard's routes and nothing else: not
        // `/health`, `/rpc`, the workspace proof or any other path. It has no socket either.
        if listener == Listener::Lan && !is_dashboard_path(&path) {
            return send_json(404, &not_found(), &closing());
        }
        match (method.as_str(), path.as_str()) {
            ("GET", "/health") => send_json(200, &json!({ "ok": true }), &[]),
            // A session capability token's one path (#1855): never a principal's, never through ingress.
            ("POST", SESSION_RPC_PATH) if self.session_tools.is_some() => {
                self.session_rpc(gate, listener, request).await
            }
            // Only the TCP listener carries it, and only to a loopback peer (a hub reaches a member
            // through ssh to its loopback port); it reads headers and never a body, and its answer names
            // nothing.
            ("POST", LINK_PROOF_PATH) if self.link_proof.is_some() && listener == Listener::Main => {
                self.link_proof(gate, &request)
            }
            ("POST", "/rpc") => self.rpc(gate, request).await,
            _ => self.dashboard(gate, listener, &path, request).await,
        }
    }

    /// The dashboard's routes join here, only on a listener that carries them, and only behind that
    /// listener's gate. A path no route answers gets the same 404 as any other unknown path.
    async fn dashboard(
        &self,
        gate: &TransportGate,
        listener: Listener,
        path: &str,
        request: HttpRequest,
    ) -> Response<HttpBody> {
        let carried = self.dashboard.as_ref().filter(|dashboard| dashboard.carries(listener));
        let Some(dashboard) = carried.filter(|_| is_dashboard_path(path)) else {
            return send_json(404, &not_found(), &[]);
        };
        let body = request_body(request.body);
        if let Some(answer) = dashboard.answer(gate, listener, request.head, body).await {
            return answer;
        }
        // The policy headers go on every answer under `/dashboard/`.
        let mut unknown = send_json(404, &not_found(), &[]);
        set_dashboard_headers(unknown.headers_mut());
        unknown
    }

    async fn session_rpc(&self, gate: &TransportGate, listener: Listener, request: HttpRequest) -> Response<HttpBody> {
        let Some(tools) = &self.session_tools else {
            return send_json(404, &not_found(), &[]);
        };
        let route = SessionRoute {
            via_ingress: listener == Listener::TailnetIngress,
            via_trusted_proxy: gate.is_trusted_proxy(request.head.remote_address.as_deref()),
        };
        if let Some(refused) = session_rpc_refusal(&request.head, route) {
            return send_json(refused.status, &refused.body, &closing());
        }
        let body = match read_body(request.body, MAX_BODY_BYTES).await {
            Ok(body) => orrery_js::buffer::to_utf8(&body),
            Err(error) => return body_refused(error),
        };
        let answer = session_rpc(session_bearer(&request.head), &body, tools, &request.closed).await;
        send_json(answer.status, &answer.body, &[])
    }

    /// The workspace proof: no credential, so its own peer rule and bound, then the listener's rules,
    /// then the route's own. The peer and the bound are checked before anything else, so a request
    /// refused by either reads no credential store.
    fn link_proof(&self, gate: &TransportGate, request: &HttpRequest) -> Response<HttpBody> {
        let Some(proof) = &self.link_proof else {
            return send_json(404, &not_found(), &[]);
        };
        let refuse = |refused: &Refused| {
            let refusal = refusal_of(refused);
            send_json(refusal.status, &refusal.body, &closing())
        };
        let forbidden = AuthFailureCode::Forbidden;
        let peer = match gate.admit_loopback_peer(&request.head, AuditTransport::Http) {
            Ok(peer) => peer,
            Err(refused) => return refuse(&refused),
        };
        if let Some(wait_ms) = proof.limit.take("link-proof") {
            self.authorizer
                .deny_authentication(&peer, forbidden.as_str(), "link-proof-rate-limited", None);
            let details = [("retryable", json!(true)), ("retryAfterMs", json!(wait_ms))];
            let details = details.map(|(name, value)| (name.to_owned(), value));
            let error = protocol_error(
                ProtocolOnlyErrorCode::RateLimited,
                "too many workspace proofs; try again shortly",
                Some(details.into_iter().collect()),
            );
            let mut headers = closing();
            headers.push(("retry-after", ((wait_ms + 999) / 1000).to_string()));
            return send_json(429, &fail_unasked(error), &headers);
        }
        let meta = match gate.admit_transport(&request.head, AuditTransport::Http) {
            Ok(meta) => meta,
            Err(refused) => return refuse(&refused),
        };
        let status = match answer_link_proof(&request.head, &*proof.prover, &proof.workspace_id) {
            Ok(proof) => return send_json(200, &json!({ "proof": proof }), &[]),
            Err(status) => status,
        };
        let error = if status == 403 {
            self.authorizer
                .deny_authentication(&meta, forbidden.as_str(), "link-proof-origin", None);
            auth_error(forbidden)
        } else {
            protocol_error(
                ProtocolOnlyErrorCode::ProtocolMessage,
                "a workspace proof names a credential id and a nonce",
                None,
            )
        };
        send_json(status, &fail_unasked(error), &closing())
    }

    async fn rpc(&self, gate: &TransportGate, request: HttpRequest) -> Response<HttpBody> {
        if let Err(refused) = gate.admit(&request.head, AuditTransport::Http) {
            // Refused on its headers: the body is never read, so it is never parsed or buffered.
            let mut refusal = refusal_of(&refused);
            refusal.headers.extend(closing());
            return send_json(refusal.status, &refusal.body, &refusal.headers);
        }
        let body = match read_body(request.body, MAX_BODY_BYTES).await {
            Ok(body) => body,
            Err(error) => return body_refused(error),
        };
        // Body receipt can outlive a credential or its grants. Keep the early rejection, then
        // authenticate again at dispatch and bind only the current authority.
        let admitted = match gate.admit(&request.head, AuditTransport::Http) {
            Ok(admitted) => admitted,
            Err(refused) => {
                let refusal = refusal_of(&refused);
                return send_json(refusal.status, &refusal.body, &refusal.headers);
            }
        };
        let ctx = bind_principal(&self.ctx, admitted.principal.clone(), admitted.meta.clone());
        let text = orrery_js::buffer::to_utf8(&body);
        let authorize = |method: &str, exists: bool| {
            self.authorizer
                .check_operation(&admitted.principal, method, exists, &admitted.meta)
        };
        let answer = dispatch(&text, &self.methods, ctx.clone(), Some(&authorize)).await;
        send_json(200, &published(&ctx, answer), &[])
    }
}

/// The answer to a request whose body was not read to its end. Node answers itself when that is
/// because of how the body came.
fn body_refused(error: BodyError) -> Response<HttpBody> {
    match error {
        BodyError::TooLarge => {
            let error = describe_error_for_client(&OrreryError::foreign(error));
            send_json(413, &fail_unasked(error.into()), &[])
        }
        BodyError::Aborted => closing_with(StatusCode::BAD_REQUEST),
        BodyError::TimedOut => closing_with(StatusCode::REQUEST_TIMEOUT),
    }
}

#[cfg(test)]
mod tests;
