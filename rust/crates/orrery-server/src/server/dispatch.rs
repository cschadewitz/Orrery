//! One request envelope through the method table, and the answers a transport refuses with.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_auth::method::Handler;
use orrery_auth::transport::Refused;
use orrery_auth::{Method, MethodContext, MethodTable};
use orrery_base::{
    ErrorCode, Json, JsonObject, OrreryError, Promise, Resolver, Result, describe_error_for_client, json,
};
use orrery_js::json::to_value;
use orrery_protocol::envelope::{
    Message, RequestId, RequestMessage, ResponseMessage, ResponseMessageNotOk, ResponseMessageOk,
};
use orrery_protocol::errors::{ProtocolError, ProtocolFault, ProtocolOnlyErrorCode, protocol_error, wire_error};
use orrery_protocol::parse_message;

/// The operation check `dispatch` runs once the envelope parses and before the params do. It is given
/// the method and whether the table answers it, and fails with the refusal.
pub type AuthorizeOperation<'a> = &'a dyn Fn(&str, bool) -> Result<()>;

pub fn fail(id: RequestId, error: ProtocolError) -> ResponseMessage {
    ResponseMessage::NotOk(ResponseMessageNotOk { id, error })
}

/// A failure that answers no request in particular.
pub fn fail_unasked(error: ProtocolError) -> ResponseMessage {
    fail(RequestId::Number(0), error)
}

pub fn succeed(id: RequestId, result: Json) -> ResponseMessage {
    ResponseMessage::Ok(ResponseMessageOk { id, result })
}

/// `isProtocolFault(e) ? e.toJSON() : describeErrorForClient(e)`: a failure as a caller who may not be
/// told the daemon's own words reads it.
pub fn client_error(error: &OrreryError) -> ProtocolError {
    match ProtocolFault::of(error) {
        Some(fault) => fault.to_error(),
        None => describe_error_for_client(error).into(),
    }
}

/// The answer to a path no route serves.
pub fn not_found() -> ResponseMessage {
    fail_unasked(protocol_error(ProtocolOnlyErrorCode::ProtocolMethod, "not found", None))
}

/// The response to a refused admission: the same envelope a method failure has, with a status.
pub struct Refusal {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: ResponseMessage,
}

pub fn refusal_of(refused: &Refused) -> Refusal {
    Refusal {
        status: refused.status,
        headers: match refused.status {
            401 => vec![("www-authenticate", "Bearer realm=\"orrery\"".to_owned())],
            _ => Vec::new(),
        },
        body: fail_unasked(refused.error()),
    }
}

/// Run one request envelope through the method table; every failure becomes a response envelope. With
/// `authorize`, the caller's operation grant is checked before its params are validated.
///
/// Pass what it gives to [`published`] right before writing it.
pub async fn dispatch(
    text: &str,
    methods: &MethodTable,
    ctx: MethodContext,
    authorize: Option<AuthorizeOperation<'_>>,
) -> ResponseMessage {
    let message = |text: &str| protocol_error(ProtocolOnlyErrorCode::ProtocolMessage, text, None);
    let request = match parse_message(text) {
        None => return fail_unasked(message("not a protocol message")),
        Some(Message::Request(request)) => request,
        Some(other) => return fail_unasked(message(&format!("expected a request, got a {}", other.kind()))),
    };
    dispatch_request(request, methods, ctx, authorize).await
}

/// [`dispatch`], once the envelope has parsed as a request.
pub async fn dispatch_request(
    request: RequestMessage,
    methods: &MethodTable,
    ctx: MethodContext,
    authorize: Option<AuthorizeOperation<'_>>,
) -> ResponseMessage {
    let method = methods.get(&request.method).cloned();
    if let Some(authorize) = authorize
        && let Err(refusal) = authorize(&request.method, method.is_some())
    {
        return fail(request.id, wire_error(&refusal));
    }
    let Some(method) = method else {
        let error = protocol_error(
            ProtocolOnlyErrorCode::ProtocolMethod,
            format!("unknown method '{}'", request.method),
            None,
        );
        return fail(request.id, error);
    };
    let given = request
        .params
        .filter(|params| !params.is_null())
        .unwrap_or_else(|| json!({}));
    let params = match method.params.safe_parse(&given) {
        Ok(params) => params,
        Err(refused) => {
            let mut details = JsonObject::new();
            details.insert("issues".to_owned(), to_value(&refused.issues));
            let error = protocol_error(
                ProtocolOnlyErrorCode::ProtocolMessage,
                format!("invalid params for '{}'", request.method),
                Some(details),
            );
            return fail(request.id, error);
        }
    };
    match (method.handle)(params, ctx).await {
        Ok(result) => succeed(request.id, result),
        Err(error) => fail(request.id, wire_error(&error)),
    }
}

/// `resourceResponseForPublication`: the answer as it may be written now, after everything that ran
/// since its method made it (`Publication` in orrery-auth). `ctx` is the one it was dispatched with.
pub fn published(ctx: &MethodContext, message: ResponseMessage) -> ResponseMessage {
    let ResponseMessage::Ok(answer) = &message else {
        return message;
    };
    match ctx.publication().check() {
        Ok(()) => message,
        Err(error) => fail(answer.id.clone(), client_error(&error)),
    }
}

/// Every handler that has been let in and has not settled yet. `close` waits for them.
#[derive(Default)]
pub struct Pending {
    closing: Cell<bool>,
    next: Cell<u64>,
    running: RefCell<BTreeMap<u64, Promise<()>>>,
}

impl Pending {
    pub fn close(&self) {
        self.closing.set(true);
    }

    /// `Promise.allSettled(pending)`.
    pub async fn settled(&self) {
        let running: Vec<_> = self.running.borrow().values().cloned().collect();
        for operation in running {
            operation.await;
        }
    }

    /// `methods`, each call of which is registered here before it enters any asynchronous authority or
    /// application work, and is its own task: a caller's disconnect does not cancel an admitted durable
    /// operation. Once the daemon is closing every call is refused.
    pub fn wrap(self: &Rc<Self>, methods: MethodTable) -> MethodTable {
        methods
            .into_iter()
            .map(|(name, method)| {
                let pending = self.clone();
                let handle = method.handle;
                let handle: Handler = Rc::new(move |params, ctx| {
                    let operation = pending.admit(handle.clone(), params, ctx);
                    Box::pin(async move { operation?.await })
                });
                let params = method.params;
                (name, Method { params, handle })
            })
            .collect()
    }

    fn admit(
        self: &Rc<Self>,
        handle: Handler,
        params: Json,
        ctx: MethodContext,
    ) -> Result<impl Future<Output = Result<Json>> + 'static> {
        if self.closing.get() {
            return Err(OrreryError::new(ErrorCode::RunState, "The daemon is closing"));
        }
        let id = self.next.get();
        self.next.set(id + 1);
        let (settled, resolver) = Promise::with_resolver();
        self.running.borrow_mut().insert(id, settled);
        let pending = self.clone();
        let operation = orrery_base::spawn(async move {
            let _settles = Settles { pending, id, resolver };
            handle(params, ctx).await
        });
        Ok(async move {
            match operation.await {
                Ok(answer) => answer,
                Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
                // Only a runtime that is shutting down cancels it.
                Err(_) => std::future::pending().await,
            }
        })
    }
}

/// Settles a pending call however it ends.
struct Settles {
    pending: Rc<Pending>,
    id: u64,
    resolver: Resolver<()>,
}

impl Drop for Settles {
    fn drop(&mut self) {
        self.pending.running.borrow_mut().remove(&self.id);
        self.resolver.resolve(());
    }
}
