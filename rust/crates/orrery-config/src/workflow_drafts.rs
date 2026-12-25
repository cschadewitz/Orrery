//! Workflow drafts (#180): edited beside the workflow, published through the configuration's lock and apply.

use std::rc::Rc;

use orrery_auth::method::{DraftCheck, DraftInstance};
use orrery_base::{Clock, LocalBoxFuture, Result};
use orrery_model::WorkflowDefinition;
use orrery_protocol::{
    DraftOperation, WorkflowDeleteParams, WorkflowDeleteResult, WorkflowDraftCreateParams, WorkflowDraftGetResult,
    WorkflowDraftListNewResult, WorkflowDraftPublishResult, WorkflowDraftReview, WorkflowDraftView,
    WorkflowRenameParams, WorkflowRenameResult,
};

use crate::{Check, ConfigHost};

pub struct WorkflowDraftOptions {
    pub base_dir: String,
    pub host: Rc<dyn ConfigHost>,
    pub clock: Rc<dyn Clock>,
}

#[derive(Clone)]
pub struct DraftCaller {
    pub principal_id: String,
    pub read: Check,
    pub write: Check,
    /// Set only for a coordinator call covered by a draft's approval (#1891): asked synchronously at
    /// the effect boundary, inside the draft's lock and after the last await before the write (or,
    /// for a call that writes nothing, with the very record its answer is made from), with the
    /// caller's draft as it is then, or `None` when there is none. It fails to refuse, and then
    /// nothing is written. Create and open never make a draft under it: with no draft there is
    /// nothing it covers. A coordinator's approved publish (#1892) carries one too, asked before the
    /// first filesystem change (a folder included) with the review publish made in the lock
    /// (`review_token`) and the files it is about to write (`writes`).
    pub instance: Option<DraftCheck>,
}

/// A revision of one workflow's draft: the params of every draft method that changes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRevision {
    pub workflow_id: String,
    pub expected_revision: i64,
}

/// Asked synchronously, the last thing before a dry run is made.
pub type Bind = Rc<dyn Fn() -> Result<()>>;

/// Makes the simulation inside the source's own critical section (the draft's lock).
pub type Create = Box<dyn FnOnce(Bind) -> LocalBoxFuture<'static, Result<()>>>;
pub type Admit = Rc<dyn Fn(Create) -> LocalBoxFuture<'static, Result<()>>>;

/// What a dry run of a draft is made from.
#[derive(Clone)]
pub struct DryRunSource {
    pub definition: WorkflowDefinition,
    pub revision: i64,
    pub instance: DraftInstance,
    pub admit: Admit,
}

pub struct WorkflowDraftService {
    #[expect(dead_code, reason = "the bodies come next")]
    options: WorkflowDraftOptions,
}

impl WorkflowDraftService {
    pub fn new(options: WorkflowDraftOptions) -> Self {
        Self { options }
    }

    pub async fn get(&self, _workflow_id: String, _caller: DraftCaller) -> Result<WorkflowDraftGetResult> {
        todo!("CONFIG: workflowDrafts.get")
    }

    /// The caller's draft, created from the live file if there is none; somebody else's, read-only.
    pub async fn open(&self, _workflow_id: String, _caller: DraftCaller) -> Result<WorkflowDraftView> {
        todo!("CONFIG: workflowDrafts.open")
    }

    pub async fn apply(
        &self,
        _params: DraftRevision,
        _ops: Vec<DraftOperation>,
        _caller: DraftCaller,
    ) -> Result<WorkflowDraftView> {
        todo!("CONFIG: workflowDrafts.apply")
    }

    pub async fn undo(&self, _params: DraftRevision, _caller: DraftCaller) -> Result<WorkflowDraftView> {
        todo!("CONFIG: workflowDrafts.undo")
    }

    pub async fn redo(&self, _params: DraftRevision, _caller: DraftCaller) -> Result<WorkflowDraftView> {
        todo!("CONFIG: workflowDrafts.redo")
    }

    /// The exact definition this revision of the caller's own draft describes, for a dry run (#183).
    /// Refused while validation finds an error, as publish is; nothing is written.
    pub async fn dry_run_source(&self, _params: DraftRevision, _caller: DraftCaller) -> Result<DryRunSource> {
        todo!("CONFIG: workflowDrafts.dryRun")
    }

    /// The exact bytes publish would write, and the token that binds a publish to them.
    pub async fn review(&self, _params: DraftRevision, _caller: DraftCaller) -> Result<WorkflowDraftReview> {
        todo!("CONFIG: workflowDrafts.review")
    }

    pub async fn publish(
        &self,
        _params: DraftRevision,
        _review_token: String,
        _caller: DraftCaller,
    ) -> Result<WorkflowDraftPublishResult> {
        todo!("CONFIG: workflowDrafts.publish")
    }

    pub async fn discard(&self, _params: DraftRevision, _caller: DraftCaller) -> Result<()> {
        todo!("CONFIG: workflowDrafts.discard")
    }

    pub async fn delete_workflow(
        &self,
        _params: WorkflowDeleteParams,
        _caller: DraftCaller,
    ) -> Result<WorkflowDeleteResult> {
        todo!("CONFIG: workflowDrafts.deleteWorkflow")
    }

    pub async fn rename_workflow(
        &self,
        _params: WorkflowRenameParams,
        _caller: DraftCaller,
    ) -> Result<WorkflowRenameResult> {
        todo!("CONFIG: workflowDrafts.renameWorkflow")
    }

    pub async fn create(&self, _params: WorkflowDraftCreateParams, _caller: DraftCaller) -> Result<WorkflowDraftView> {
        todo!("CONFIG: workflowDrafts.create")
    }

    pub async fn list_new(&self, _caller: DraftCaller) -> Result<WorkflowDraftListNewResult> {
        todo!("CONFIG: workflowDrafts.listNew")
    }
}
