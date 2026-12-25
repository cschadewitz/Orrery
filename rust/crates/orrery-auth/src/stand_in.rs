//! Names other pieces own and have not handed over yet, with the shape this crate needs of them.
//! Each one goes when the real one lands:
//!
//! | Here | From |
//! | --- | --- |
//! | `ZodError`, `ParamsSchema` | SCHEMA, `orrery_schema` |
//! | `runs_list_cursor`, `is_after_runs_list_cursor` | CONFIG, `orrery_protocol::runs` |
//! | `ExecutionResumeAuthority`, `LiveAnswerAuthority` and their targets | ENGINE, `orrery_run::live_input` |
//! | `AnswerGuard`, `CancelGuard` | ENGINE, `orrery_run` |

use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, LocalBoxFuture, Result, json};
use orrery_model::MutationActor;
use orrery_protocol::LiveDecisionTarget;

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
