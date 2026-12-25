//! What each path of a listener answers.

use std::rc::Rc;

use http::Response;
use orrery_auth::audit::AuditTransport;
use orrery_auth::{Authorizer, MethodContext, MethodTable, TransportGate, bind_principal};
use orrery_base::{OrreryError, describe_error_for_client, json};

use super::dispatch::{dispatch, fail_unasked, not_found, published, refusal_of};
use crate::http::{BodyError, HttpBody, HttpHandler, HttpRequest, Reply, read_body, send_json};
use crate::socket::SocketEndpoint;

const MAX_BODY_BYTES: usize = 1_000_000;

/// Which listener a request came in on. Each has its own gate (#1644), and a name that says whether it
/// carries the dashboard's routes (#2003).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listener {
    Main,
    TailnetIngress,
    Lan,
}

/// What every listener's handler shares.
pub struct Routes {
    pub methods: Rc<MethodTable>,
    pub ctx: MethodContext,
    pub authorizer: Rc<Authorizer>,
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
                    Some(socket) if request.upgrade.is_some() => socket.upgrade(request),
                    _ => Reply::Answer(routes.answer(&gate, listener, request).await),
                }
            })
        })
    }

    async fn answer(&self, gate: &TransportGate, listener: Listener, request: HttpRequest) -> Response<HttpBody> {
        let method = request.head.method.clone();
        let path = request.head.path().to_owned();
        if listener == Listener::Lan {
            return send_json(404, &not_found(), &closing());
        }
        match (method.as_str(), path.as_str()) {
            ("GET", "/health") => send_json(200, &json!({ "ok": true }), &[]),
            ("POST", "/rpc") => self.rpc(gate, request).await,
            _ => send_json(404, &not_found(), &[]),
        }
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
        let text = orrery_js::buffer::decode_utf8(&body);
        let authorize = |method: &str, exists: bool| {
            self.authorizer
                .check_operation(&admitted.principal, method, exists, &admitted.meta)
        };
        let answer = dispatch(&text, &self.methods, ctx.clone(), Some(&authorize)).await;
        send_json(200, &published(&ctx, answer), &[])
    }
}

/// A body that is too long, or that ended early.
fn body_refused(error: BodyError) -> Response<HttpBody> {
    let error = describe_error_for_client(&OrreryError::foreign(error));
    send_json(413, &fail_unasked(error.into()), &closing())
}
