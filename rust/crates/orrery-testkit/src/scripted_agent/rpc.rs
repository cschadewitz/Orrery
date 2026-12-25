//! One side of a JSON-RPC connection over JSON lines: what it asks, and the answers that come back.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{AbortSignal, Json, Promise, Resolver, json};
use orrery_js::json::stringify;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;

/// Why a request failed: the other side's error, or a failure of the connection, which has no code.
#[derive(Clone, Debug)]
pub(super) struct RpcError {
    pub(super) code: Option<i64>,
    pub(super) message: String,
    pub(super) data: Json,
}

impl RpcError {
    pub(super) fn plain(message: &str) -> Self {
        RpcError {
            code: None,
            message: message.to_owned(),
            data: Json::Null,
        }
    }

    pub(super) fn invalid_params(data: Json) -> Self {
        RpcError {
            code: Some(-32602),
            message: "Invalid params".to_owned(),
            data,
        }
    }

    pub(super) fn internal(message: String) -> Self {
        RpcError {
            code: Some(-32603),
            message: "Internal error".to_owned(),
            data: json!({ "details": message }),
        }
    }

    /// What a log says of it, without the message where there is a code.
    pub(super) fn describe(&self) -> String {
        match self.code {
            Some(code) => format!("code:{code}"),
            None => self.message.clone(),
        }
    }
}

type Answer = Result<Json, RpcError>;

struct Inner {
    output: Mutex<Box<dyn AsyncWrite + Unpin>>,
    next: Cell<u64>,
    waiting: RefCell<HashMap<u64, Resolver<Answer>>>,
    closed: RefCell<Option<RpcError>>,
}

/// The other side of the connection.
#[derive(Clone)]
pub(super) struct Peer(Rc<Inner>);

impl Peer {
    pub(super) fn new(output: Box<dyn AsyncWrite + Unpin>) -> Self {
        Peer(Rc::new(Inner {
            output: Mutex::new(output),
            next: Cell::new(1),
            waiting: RefCell::default(),
            closed: RefCell::default(),
        }))
    }

    async fn send(&self, message: &Json) {
        let line = format!("{}\n", stringify(message));
        let mut output = self.0.output.lock().await;
        // Nobody may be reading any more, as when a process writes after its parent has gone.
        if output.write_all(line.as_bytes()).await.is_ok() {
            drop(output.flush().await);
        }
    }

    pub(super) async fn notify(&self, method: &str, params: Json) {
        let mut message = json!({ "jsonrpc": "2.0", "method": method });
        if !params.is_null() {
            message["params"] = params;
        }
        self.send(&message).await;
    }

    /// Ask it something. The abort of `cancel` asks it to stop; its answer is still waited for.
    pub(super) async fn request(&self, method: &str, params: Json, cancel: Option<&AbortSignal>) -> Answer {
        let closed = self.0.closed.borrow().clone();
        if let Some(closed) = closed {
            return Err(closed);
        }
        let id = self.0.next.replace(self.0.next.get() + 1);
        let (answer, answered) = Promise::with_resolver();
        self.0.waiting.borrow_mut().insert(id, answered);
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        if let Some(cancel) = cancel {
            if let Ok(answer) = cancel.race(answer.clone()).await {
                return answer;
            }
            self.notify("$/cancel_request", json!({ "requestId": id })).await;
        }
        answer.await
    }

    /// Hand an answer to the request that waits for it.
    pub(super) fn answered(&self, message: &Json) {
        let waiting = message["id"]
            .as_u64()
            .and_then(|id| self.0.waiting.borrow_mut().remove(&id));
        let Some(waiting) = waiting else { return };
        waiting.resolve(match message.get("error") {
            Some(error) => Err(RpcError {
                code: error["code"].as_i64(),
                message: error["message"].as_str().unwrap_or_default().to_owned(),
                data: error["data"].clone(),
            }),
            None => Ok(message["result"].clone()),
        });
    }

    pub(super) async fn reply(&self, id: &Json, answer: Answer) {
        let mut message = json!({ "jsonrpc": "2.0", "id": id });
        match answer {
            Ok(result) => message["result"] = result,
            Err(error) => {
                message["error"] = json!({ "code": error.code.unwrap_or(-32603), "message": error.message });
                if !error.data.is_null() {
                    message["error"]["data"] = error.data;
                }
            }
        }
        self.send(&message).await;
    }

    /// Fail everything that still waits, and whatever is asked from now on.
    pub(super) fn close(&self, why: &str) {
        let error = RpcError::plain(why);
        self.0.closed.replace(Some(error.clone()));
        for (_, waiting) in self.0.waiting.take() {
            waiting.resolve(Err(error.clone()));
        }
    }
}
