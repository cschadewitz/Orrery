//! Stand-ins for `orrery_js`, `orrery_core` and `orrery_contracts`, until those crates have them.
//! Nothing outside this crate may use them: each goes as soon as the real one lands.
#![allow(clippy::disallowed_methods)]

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use serde_json::Value;
use tokio::sync::Notify;

pub mod json {
    use serde_json::Value;

    pub fn parse(text: &str) -> Result<Value, serde_json::Error> {
        serde_json::from_str(text)
    }

    pub fn parse_slice(bytes: &[u8]) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    pub fn stringify(value: &Value) -> String {
        serde_json::to_string(value).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrreryErrorCode {
    AgentProtocol,
    AgentTransport,
    Cancelled,
    ConfigInvalid,
    Internal,
    NotSupported,
    RunState,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrreryError {
    pub code: OrreryErrorCode,
    pub message: String,
    pub details: Option<Value>,
}

impl OrreryError {
    pub fn new(code: OrreryErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), details: None }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
}

impl std::fmt::Display for OrreryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OrreryError {}

type Listener = Box<dyn FnOnce()>;

#[derive(Default)]
struct AbortState {
    aborted: bool,
    listeners: Vec<(u64, Listener)>,
    next: u64,
}

#[derive(Default)]
struct AbortShared {
    state: RefCell<AbortState>,
    notify: Notify,
}

/// The web's `AbortController`: listeners run, in order, inside `abort()`.
#[derive(Clone, Default)]
pub struct AbortController(Rc<AbortShared>);

#[derive(Clone)]
pub struct AbortSignal(Rc<AbortShared>);

impl AbortController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn signal(&self) -> AbortSignal {
        AbortSignal(self.0.clone())
    }

    pub fn abort(&self) {
        let listeners = {
            let mut state = self.0.state.borrow_mut();
            if state.aborted {
                return;
            }
            state.aborted = true;
            std::mem::take(&mut state.listeners)
        };
        for (_, listener) in listeners {
            listener();
        }
        self.0.notify.notify_waiters();
    }
}

impl AbortSignal {
    pub fn aborted(&self) -> bool {
        self.0.state.borrow().aborted
    }

    /// Runs `listener` when the signal fires, unless the guard is dropped first. A signal that
    /// has already fired runs nothing, as `addEventListener` would not.
    pub fn on_abort(&self, listener: impl FnOnce() + 'static) -> AbortListener {
        let mut state = self.0.state.borrow_mut();
        let id = state.next;
        state.next += 1;
        if !state.aborted {
            state.listeners.push((id, Box::new(listener)));
        }
        AbortListener { shared: self.0.clone(), id }
    }

    /// Settles once the signal has fired.
    pub fn cancelled(&self) -> impl Future<Output = ()> + 'static {
        let shared = self.0.clone();
        async move {
            let notified = shared.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if shared.state.borrow().aborted {
                return;
            }
            notified.await;
        }
    }
}

/// Dropped: the listener is taken off.
#[must_use]
pub struct AbortListener {
    shared: Rc<AbortShared>,
    id: u64,
}

impl Drop for AbortListener {
    fn drop(&mut self) {
        self.shared.state.borrow_mut().listeners.retain(|(id, _)| *id != self.id);
    }
}
