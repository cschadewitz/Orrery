//! The method table's types: what a daemon method is, and what every call of one is given.
//!
//! From daemon/src/methods.ts, whose table itself (`methods_for`) is in orrery-server. The types are
//! here because the guard wraps a table, and every crate that adds methods is above this one.
//!
//! Where the TypeScript's `MethodContext` carries both the daemon's models and what belongs to one
//! call, the Rust one carries only what belongs to the call. A method that needs a model holds it:
//! the function that makes the method takes the model as an argument.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Json, LocalBoxFuture, OrreryError, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::guard::Binding;
use orrery_model::{AgentSessionControlledRoute, MutationActor};
use orrery_run::live_input::{ExecutionResumeAuthority, LiveAnswerAuthority};
use orrery_run::orchestrator::{AnswerGuard, CancelGuard};
use orrery_schema::{Schema, SchemaTable};

/// `(params, ctx) => result`, on JSON: the guard reads and rewrites both without knowing the method.
pub type Handler = Rc<dyn Fn(Json, MethodContext) -> LocalBoxFuture<'static, Result<Json>>>;

/// One daemon method: the schema its params are parsed with, and what answers it.
#[derive(Clone)]
pub struct Method {
    pub params: Schema,
    pub handle: Handler,
}

impl Method {
    /// A method over typed params and a typed result. `handle` is only called with params that
    /// `schema` has parsed.
    ///
    /// The result is written in the order of its type's fields. Where the bytes matter and the
    /// TypeScript builds the object in another order, return a `Json`.
    pub fn new<P, R, F, Fut>(schema: &Schema, handle: F) -> Method
    where
        P: DeserializeOwned + 'static,
        R: Serialize + 'static,
        F: Fn(P, MethodContext) -> Fut + 'static,
        Fut: Future<Output = Result<R>> + 'static,
    {
        let handle = Rc::new(handle);
        Method::json(schema, move |params, ctx| {
            let handle = handle.clone();
            async move {
                let params = orrery_js::json::from_value(params).map_err(OrreryError::foreign)?;
                Ok(orrery_js::json::to_value(&handle(params, ctx).await?))
            }
        })
    }

    /// A method over JSON.
    pub fn json<F, Fut>(schema: &Schema, handle: F) -> Method
    where
        F: Fn(Json, MethodContext) -> Fut + 'static,
        Fut: Future<Output = Result<Json>> + 'static,
    {
        Method {
            params: schema.clone(),
            handle: Rc::new(move |params, ctx| Box::pin(handle(params, ctx))),
        }
    }
}

/// The schema `method`'s params are parsed with, from a table of schemas made from the TypeScript's.
///
/// Panics when the table has no such method, which only a misspelled name in the calling code can cause.
pub fn params_of(table: &SchemaTable, method: &str) -> Schema {
    table
        .get(&format!("{method}/params"))
        .unwrap_or_else(|| panic!("no schema for the params of '{method}'"))
}

/// `Record<string, Method>`. Its order is what `hello.methods` lists, so add methods in the order the
/// TypeScript does. Inserting a name again keeps its place, as `Object.assign` does.
pub type MethodTable = IndexMap<String, Method>;

/// Who is asking a search. `Named` is a caller limited to some runs: it may search only the `runId` it
/// names, which the guard authorized before the scan. `All` walks the whole store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchRuns {
    All,
    Named,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchScope {
    pub runs: SearchRuns,
    pub artifacts: bool,
}

/// Which runs a restricted caller's list may show (#367). The read model filters through it before
/// it reads a run's log, so the list costs what the caller can see.
#[async_trait(?Send)]
pub trait RunListScope {
    /// Whether a run (and so its rows: its gates, its claims) may be listed.
    async fn visible(&self, run_id: &str) -> Result<bool>;
    /// Whether a store-wide `artifacts.list` may show the artifacts a run produced.
    async fn artifacts_visible(&self, run_id: &str) -> Result<bool>;
    /// Called by the read model once it has filtered through this scope, so the guard knows the
    /// totals and pages it got back already count only visible runs.
    fn set_applied(&self);
}

/// Which draft a record is: its workflow, its owner and when it was made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DraftInstance {
    pub workflow_id: String,
    pub owner: String,
    pub created_at: String,
    /// For a publish alone (#1892): the token of the review publish made inside the lock, from the
    /// draft, the workflow file and the templates as they are then: what a covered publish binds to.
    pub review_token: Option<String>,
    /// For a publish alone (#1892): every other file it is about to write, exactly as it writes it
    /// (`WorkflowDraftWrites`).
    pub writes: Option<Json>,
}

/// The exact request an operator alias answers (`operator.answer`): a durable gate or a live
/// turn's ask, by run, step and request. `guard` runs under the run's lease (#474).
#[derive(Clone)]
pub struct OperatorDecisionTarget {
    pub run_id: String,
    pub request_id: String,
    pub step_run_id: String,
    pub kind: OperatorDecisionKind,
    pub guard: Option<AnswerGuard>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorDecisionKind {
    Decision,
    Live,
}

/// What a configuration method is about to do, for `ConfigurationAuthority`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigurationAccess {
    pub write: bool,
    pub read: bool,
    pub grant: bool,
}

impl ConfigurationAccess {
    /// `configurationAuthority(false)`.
    pub const READ: Self = ConfigurationAccess {
        write: false,
        read: true,
        grant: false,
    };
    /// `configurationAuthority(true)`.
    pub const WRITE: Self = ConfigurationAccess {
        write: true,
        read: true,
        grant: false,
    };
}

pub type PlanRunVisible = Rc<dyn Fn(&str) -> LocalBoxFuture<'static, Result<bool>>>;
/// Given a plan's id and key.
pub type PlanScope = Rc<dyn Fn(&str, &str) -> bool>;
pub type ConfigurationAuthority = Rc<dyn Fn(ConfigurationAccess) -> LocalBoxFuture<'static, Result<()>>>;
/// Given a run id or a workflow id.
pub type IdCheck = Rc<dyn Fn(&str) -> LocalBoxFuture<'static, Result<()>>>;
pub type DraftCheck = Rc<dyn Fn(Option<&DraftInstance>) -> Result<()>>;
pub type WriteCheck = Rc<dyn Fn() -> Result<()>>;

/// What became of one read of a workspace file (#2539).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkspaceReadOutcome {
    Served,
    /// Described with why it is not sent.
    Omitted,
    /// Answered as if there were no such file.
    Refused,
    /// Nothing was sent, for a reason that is no decision about the file.
    Failed,
}

/// One read of a workspace file, for the audit log (#2539): which file, never what is in it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceRead {
    pub outcome: WorkspaceReadOutcome,
    pub run_id: String,
    pub step_run_id: Option<String>,
    /// Relative to the workspace for a file that is served; as it was asked for otherwise. Untrusted text.
    pub path: String,
    /// The version that is served, or that the caller was told of.
    pub content_hash: Option<String>,
    /// Why it is not served, in the daemon's own words; or what is not proven of the one that is.
    pub reason: Option<String>,
}

pub type RecordWorkspaceRead = Rc<dyn Fn(WorkspaceRead)>;

/// Checks an answer must still pass as it is written, after everything that ran since the method made
/// it: `operator.hostResources` may only be shown while its caller still may see it. The transport
/// that answers the call runs them, synchronously, right before it writes.
#[derive(Default)]
pub struct Publication(RefCell<Vec<WriteCheck>>);

impl Publication {
    pub fn check_before(&self, check: WriteCheck) {
        self.0.borrow_mut().push(check);
    }

    /// Fails with what the client is to be told instead of the answer.
    pub fn check(&self) -> Result<()> {
        let checks = self.0.borrow().clone();
        checks.iter().try_for_each(|check| check())
    }
}

/// What one call carries. The guard fills it in; nothing in it comes from a request.
#[derive(Clone, Default)]
pub struct MethodContext {
    /// Who is calling. Set with `bind_principal` and read with `principal_of`, nothing else.
    pub(crate) binding: Option<Rc<Binding>>,
    /// One per bound call: `bind_principal` makes it.
    pub(crate) publication: Rc<Publication>,
    /// What an authenticated caller may read, installed by the guard on every invocation:
    /// whether it may walk every run or only one it named and the guard authorized, and whether
    /// it holds `artifacts.read`. Methods that scan across runs (`search`) narrow their scan
    /// with it rather than filtering afterwards.
    pub read_scope: Option<SearchScope>,
    /// Set by the guard for a caller restricted in its runs (#366): whether it may see a run. A
    /// plan read that would look inside an item's run asks this first.
    pub plan_run_visible: Option<PlanRunVisible>,
    /// Set by the guard for a plan-scoped caller (#366): which plans `plans.list` may build a view
    /// of. The plan model filters by it before it reads a plan's snapshot.
    pub plan_scope: Option<PlanScope>,
    /// Set by the guard for `files.*` (#2539): writes one read of a workspace file to the audit log as
    /// this caller. Without it no workspace file is served.
    pub record_workspace_read: Option<RecordWorkspaceRead>,
    /// Set by the guard for `files.list` (#2544): this caller could read files of a run's workspace, so
    /// they are listed for it. Without it they are withheld.
    pub lists_workspace_files: bool,
    /// Which runs `runs.list`, `inputs.list`, `claims.list` and a store-wide `artifacts.list` may
    /// show, installed by the guard for a restricted caller (#367).
    pub list_scope: Option<Rc<dyn RunListScope>>,
    /// Set only by the daemon's coordinator execution path, never from a request: for a workflow
    /// draft call covered by a draft's approval (#1891), the check the draft service asks at
    /// the effect boundary, inside the draft's lock, with the caller's draft as it is then. It fails
    /// to refuse.
    pub coordinator_draft_instance: Option<DraftCheck>,
    /// Set only by the daemon's coordinator execution path, never from a request: for a view
    /// revision covered by the view's approval in a thread (#1974), the check `ui.views.save` asks
    /// under the view journal's write lock before anything is written. It fails to refuse.
    pub coordinator_write_check: Option<WriteCheck>,
    /// Set only by the daemon's coordinator read path, never from a request: the coordinator thread a
    /// read is made for (#1890), which a principal participant's inbox and acknowledge act as. The
    /// thread's owner must be the caller, checked again by the model.
    pub coordinator_thread: Option<String>,
    /// Guard-owned current workspace authority, rechecked after reads and under the config writer lock.
    pub configuration_authority: Option<ConfigurationAuthority>,
    /// Internal exact decision guard; never parsed from legacy RPC params.
    pub operator_decision_target: Option<Rc<OperatorDecisionTarget>>,
    /// Internal (#1887): the route a live control came by, set only by `operator.controlSession`
    /// before it calls the guarded `runs.controlSession`; never parsed from RPC params.
    pub live_control_route: Option<AgentSessionControlledRoute>,
    /// Internal keyed cancel guard and correlation (#474); never parsed from legacy RPC params.
    pub operator_cancel_guard: Option<Rc<CancelGuard>>,
    pub live_answer_authority: Option<Rc<dyn LiveAnswerAuthority>>,
    pub execution_resume_authority: Option<Rc<dyn ExecutionResumeAuthority>>,
    /// Set only by the authenticating guard, never read from RPC params.
    pub mutation_actor: Option<MutationActor>,
    /// Server-bound per-call ownership handoff, given the run's id; never parsed from RPC params.
    pub attribute_started_run: Option<IdCheck>,
    /// Set only by the authenticating guard (#183): recheck, against the caller's current
    /// credential, the authority a dry run of the given workflow needs - the draft permissions, launch
    /// and the workflow scope - immediately before the simulation is created.
    pub dry_run_authority: Option<IdCheck>,
    /// Set only by the authenticating guard (#2446): recheck, against the caller's current credential,
    /// that it may read this run, for a method whose resource is not the run it names. It fails with
    /// `RUN_NOT_FOUND` for a hidden run, as for one that is not there.
    pub run_read_authority: Option<IdCheck>,
}

impl MethodContext {
    /// What this call's answer must still pass when it is written.
    pub fn publication(&self) -> &Rc<Publication> {
        &self.publication
    }
}
