//! Names other pieces own and have not handed over yet, with the shape this crate needs of them.
//! Each one goes when the real one lands:
//!
//! | Here | From |
//! | --- | --- |
//! | `feature_enabled` | CORE, `orrery_core::features` |
//! | `MutationActor`, `ActorVia` | SCHEMA, `orrery_model` |
//! | `ProtocolFault`, `ProtocolError`, `protocol_error` | SCHEMA, `orrery_protocol` |
//! | `ZodError`, `ParamsSchema` | SCHEMA, `orrery_schema` |
//! | `with_file_lock` | STORAGE, `orrery_sys::file_lock` |
//! | `runs_list_cursor`, `is_after_runs_list_cursor`, the notification names | SCHEMA, `orrery_protocol` |
//! | `ExecutionResumeAuthority`, `LiveAnswerAuthority` and their targets | ENGINE, `orrery_run::live_input` |
//! | `AnswerGuard`, `CancelGuard` | ENGINE, `orrery_run` |

use std::cell::RefCell;
use std::fmt;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, NodeResult, OrreryError, Result, json};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- features

thread_local! {
    static FLAGS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

const INCUBATING: &[&str] = &["coordinator-remote", "docker-images", "evals", "mobile-companion"];

/// `featureEnabled(name)`.
pub fn feature_enabled(name: &str) -> bool {
    if let Some(on) = FLAGS.with_borrow(|flags| flags.as_ref().map(|flags| flags.iter().any(|flag| flag == name))) {
        return on;
    }
    let incubating = INCUBATING.contains(&name);
    let variable = if incubating {
        "ORRERY_INCUBATING"
    } else {
        "ORRERY_EXPERIMENTAL"
    };
    let value = std::env::var(variable).unwrap_or_default();
    value
        .split(',')
        .map(str::trim)
        .any(|part| part == name || (incubating && part == "all"))
}

/// `featureEnabled(name)` before the process has read any `experimental:` section.
pub fn feature_enabled_in_environment(name: &str) -> bool {
    feature_enabled(name)
}

/// `featureTurnOn(name)`.
pub fn feature_turn_on(name: &str) -> String {
    if INCUBATING.contains(&name) {
        format!("the incubating '{name}' flag: set ORRERY_INCUBATING={name}")
    } else {
        format!(
            "the experimental '{name}' flag: set experimental: {{ {name}: true }} in orrery.config.yaml, or ORRERY_EXPERIMENTAL={name}"
        )
    }
}

/// For a test: exactly these flags are on, on this thread, until the guard is dropped.
#[must_use = "the flags are reset when this is dropped"]
pub struct FlagGuard(Option<Vec<String>>);

pub fn only_features(names: &[&str]) -> FlagGuard {
    FlagGuard(FLAGS.replace(Some(names.iter().map(|name| (*name).to_owned()).collect())))
}

impl Drop for FlagGuard {
    fn drop(&mut self) {
        FLAGS.set(self.0.take());
    }
}

// ---------------------------------------------------------------- the file lock

/// `withFileLock(lock, work)`. This one only keeps holders of a plain directory apart; the real one
/// proves who holds it.
pub async fn with_file_lock<T>(lock: &Path, work: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
    struct Held<'a>(&'a Path);
    impl Drop for Held<'_> {
        fn drop(&mut self) {
            // Nothing can be done about it here, and the next holder says so.
            let _ = std::fs::remove_dir(self.0);
        }
    }
    let started = std::time::Instant::now();
    let _held = loop {
        match std::fs::create_dir(lock) {
            Ok(()) => break Held(lock),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).node("mkdir", &lock.to_string_lossy()),
        }
        if started.elapsed() > Duration::from_secs(60) {
            return Err(OrreryError::new(
                ErrorCode::StoreLockTimeout,
                format!("timed out on {}", lock.display()),
            ));
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    work().await
}

// ---------------------------------------------------------------- actors

/// The route a call took when the daemon made it on someone's behalf.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ActorVia {
    Hook {
        hook: String,
        delivery: String,
    },
    Coordinator {
        coordinator: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mandate: Option<String>,
    },
}

/// Verified server-side actor; never accepted from workflow vars or caller-supplied RPC fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationActor {
    pub principal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<ActorVia>,
}

// ---------------------------------------------------------------- protocol errors

/// The error half of a response envelope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProtocolError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<JsonObject>,
}

pub fn protocol_error(code: &str, message: impl Into<String>, details: Option<JsonObject>) -> ProtocolError {
    ProtocolError {
        code: code.to_owned(),
        message: message.into(),
        details,
    }
}

/// A failure raised by a method with one of the protocol-only codes. It travels as
/// `OrreryError::foreign(fault)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolFault {
    pub code: &'static str,
    pub message: String,
    pub details: Option<JsonObject>,
}

impl ProtocolFault {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        ProtocolFault {
            code,
            message: message.into(),
            details: None,
        }
    }

    /// `toJSON()`.
    pub fn to_error(&self) -> ProtocolError {
        protocol_error(self.code, self.message.clone(), self.details.clone())
    }
}

impl fmt::Display for ProtocolFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProtocolFault {}

impl From<ProtocolFault> for OrreryError {
    fn from(fault: ProtocolFault) -> Self {
        OrreryError::foreign(fault)
    }
}

// ---------------------------------------------------------------- the wire's names

pub const RUN_CHANGED: &str = "run.changed";
pub const STEP_CHANGED: &str = "step.changed";
pub const AGENT_UPDATE: &str = "agent.update";
pub const INPUT_OPENED: &str = "input.opened";
pub const INPUT_ANSWERED: &str = "input.answered";
pub const INPUT_INVALIDATED: &str = "input.invalidated";
pub const EVENT_APPENDED: &str = "event.appended";
pub const PEERS_CHANGED: &str = "peers.changed";
pub const AGENT_CHANGED: &str = "agent.changed";
pub const CONFIG_CHANGED: &str = "config.changed";
pub const PLAN_CHANGED: &str = "plan.changed";
pub const WORKFLOWS_CHANGED: &str = "workflows.changed";
pub const MEMORY_CHANGED: &str = "memory.changed";
pub const COORDINATOR_CHANGED: &str = "coordinator.changed";
pub const COORDINATOR_UPDATE: &str = "coordinator.update";
pub const TRIGGERS_CHANGED: &str = "triggers.changed";
pub const UI_CHANGED: &str = "ui.changed";
pub const HOOKS_CHANGED: &str = "hooks.changed";
pub const DASHBOARD_SIGNIN_CHANGED: &str = "dashboard.signin.changed";

/// `runsListCursor(row)`.
pub fn runs_list_cursor(created_at: &str, id: &str) -> String {
    format!("{created_at}|{id}")
}

/// `isAfterRunsListCursor(row, cursor)`: whether the row comes strictly after the place `cursor`
/// names, in `runs.list`'s order. Text no daemon handed out is after nothing.
pub fn is_after_runs_list_cursor(created_at: &str, id: &str, cursor: &str) -> bool {
    let Some((at, last)) = cursor.split_once('|') else {
        return false;
    };
    if at.is_empty() || last.is_empty() || orrery_js::date::parse(at).is_none() {
        return false;
    }
    let order =
        orrery_js::string::locale_compare(created_at, at).then_with(|| orrery_js::string::locale_compare(id, last));
    order.is_lt()
}

// ---------------------------------------------------------------- schemas

/// Why Zod refused a value: `error.issues`.
#[derive(Clone, Debug, PartialEq)]
pub struct ZodError {
    pub issues: Vec<Json>,
}

impl ZodError {
    pub fn custom(path: Json, message: &str) -> Self {
        ZodError {
            issues: vec![json!({ "code": "custom", "path": path, "message": message })],
        }
    }
}

impl fmt::Display for ZodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&orrery_js::json::stringify_indent(&Json::Array(self.issues.clone()), 2))
    }
}

impl std::error::Error for ZodError {}

/// A Zod schema as a value: it takes JSON and gives the parsed JSON, with defaults applied and
/// unknown keys dropped.
pub trait ParamsSchema {
    fn safe_parse(&self, value: &Json) -> std::result::Result<Json, ZodError>;
}

impl<F: Fn(&Json) -> std::result::Result<Json, ZodError>> ParamsSchema for F {
    fn safe_parse(&self, value: &Json) -> std::result::Result<Json, ZodError> {
        self(value)
    }
}

// ---------------------------------------------------------------- the engine's authorities

/// Explicit execution attachment, distinct from one-time input-answer authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionResumeOrigin {
    pub root_id: String,
    pub workflow_id: String,
    pub request: bool,
    pub actor: MutationActor,
}

#[async_trait(?Send)]
pub trait ExecutionResumeAuthority {
    fn actor(&self) -> &MutationActor;
    /// Server-owned capability; rechecked inside the acquired execution lease.
    async fn authorize(&self, origin: &ExecutionResumeOrigin) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveDecisionTarget {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub instance_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub invocation_id: String,
}

#[async_trait(?Send)]
pub trait LiveAnswerAuthority {
    /// Server-verified actor; not a field in the answer command.
    fn actor(&self) -> &MutationActor;
    /// Revalidate current credential, exact resource and (separately) standing-rule authority.
    async fn authorize(&self, target: &LiveDecisionTarget, standing: bool) -> Result<()>;
}

/// What a caller of `answer` adds (#474).
#[derive(Clone, Default)]
pub struct AnswerGuard {
    pub command_id: Option<String>,
    /// Given the request and the run's state.
    pub before_answer: Option<Rc<dyn Fn(Json, Json) -> LocalBoxFuture<'static, Result<()>>>>,
}

/// What a caller of `Orchestrator::cancel` adds (#474).
#[derive(Clone, Default)]
pub struct CancelGuard {
    pub command_id: Option<String>,
    pub before_cancel: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>>,
}
