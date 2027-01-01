//! The read model: the orchestrator and its stores in, the display shapes of `orrery_protocol`
//! out. The method table is a thin wrapper over this, so the projection can be
//! used directly by an embedder and tested without a socket. From packages/daemon/src/read-model.ts.
//!
//! Three things happen here that no client should have to do for itself:
//!
//! - **The status fold.** Engine status + outcome + what a step waits on + whether a lease
//!   still backs the claim to be running become one `DisplayStatus`
//!   (`orrery_protocol::display_status_for_run`). A run whose log says `running` but whose lease has
//!   lapsed is `stale` here, which is the only place that can know it: it takes the lease store.
//! - **Naming.** A run is named after the work item it advances, else the request, else the
//!   workflow. That takes two document stores and a fallback chain, once, on this side.
//! - **Paging.** Event pages are cut by sequence number in both directions.
//!
//! Every method builds a `Pass`: a per-call cache of run summaries, work items, requests and
//! leases. One `runs.list` over a hundred runs sharing one work item reads that work item
//! once, and the cache ends with the call, so nothing here serves a name it cached earlier. What a
//! run's log says is kept between calls, for as long as that log is unchanged (`RunMemo`, #2683).
//!
//! The store underneath re-reads too, as of #196: `JsonFileDocumentStore` trusts its cached
//! collection only while the file's `{ino, size, mtimeMs}` is unchanged, so a long-lived
//! daemon shows the work items and requests a CLI wrote beside it rather than the ones it
//! first read. Run logs were never affected - the event store re-reads them - so statuses
//! and trees stay current the same way.

mod artifacts;
mod facts;
mod inputs;
mod pass;
mod runs;
mod views;
mod workflows;

use std::rc::Rc;

use orrery_auth::method::RunListScope;
use orrery_base::{Clock, Result};
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::RunMemo;

pub use inputs::{ListedDecision, presentation_revision};
pub use pass::{AgentSessionRef, agent_sessions_by_step};

pub(crate) use artifacts::require_artifact_readable;
pub(crate) use facts::filled;
pub(crate) use inputs::asked_revision;
pub(crate) use views::step_run_id_of;

use crate::eval_trials::EvalTrials;
use crate::files::list::FileList;
use crate::files::run_files::RunFileIndex;
use crate::files::{FilesModel, WorkspaceFileOptions};
use crate::run_usage::RunUsageReader;
use facts::RunFacts;
use pass::Pass;

/// `INLINE_WORKFLOW_SEPARATOR`: between a workflow's id and the nodes that lead to an inline graph.
const INLINE_WORKFLOW_SEPARATOR: &str = "::";

/// Which runs a list read may show, applied before a run's log is read (#367).
pub type ListScope = Rc<dyn RunListScope>;

pub struct ReadModel {
    pub(crate) orc: Rc<dyn OrchestratorControl>,
    pub(crate) clock: Rc<dyn Clock>,
    /// Outlives a call: it holds what each run's log said up to a sequence number, which never changes.
    usage: RunUsageReader,
    /// Which runs belong to an eval trial (#2465): fixed at creation, so it outlives a call too.
    trials: Rc<EvalTrials>,
    /// What a list row needs of each run's log, while that log is unchanged.
    listed: RunMemo<Option<Rc<RunFacts>>>,
    /// The files of runs as bytes (#2534). The method table asks it only with the `remote-files` flag on.
    pub files: Rc<FilesModel>,
    /// `files.list` (#2544), asked under the same flag.
    pub file_list: Rc<FileList>,
    /// Which files a run's log names (#2548), for the mobile facade under the same flag.
    pub run_files: RunFileIndex,
}

impl ReadModel {
    /// `clock` defaults to the orchestrator's own, so a test can pin every `asOf` and duration.
    pub fn new(orc: Rc<dyn OrchestratorControl>, clock: Option<Rc<dyn Clock>>) -> Self {
        // Reached through the orchestrator on each read, like every other read here: a projection of
        // events alone needs no stores.
        let events = orc.clone();
        let usage = RunUsageReader::new(Box::new(move |run_id, range| {
            let events = events.clone();
            Box::pin(async move { events.stores().events.read_range(&run_id, range).await })
        }));
        let clock = clock.unwrap_or_else(|| orc.clock().clone());
        ReadModel {
            files: Rc::new(FilesModel::new(orc.clone(), None)),
            file_list: Rc::new(FileList::new(orc.clone(), None)),
            run_files: RunFileIndex::new(orc.clone()),
            orc,
            clock,
            usage,
            trials: Rc::default(),
            listed: RunMemo::default(),
        }
    }

    /// This read model over a daemon that also serves files of runs' workspaces (#2539). `options` says
    /// what reading one needs: Orrery's own files, which are never served, and the folder for copies.
    /// Without it no workspace file is served.
    #[must_use]
    pub fn with_workspace_files(self, options: WorkspaceFileOptions) -> Self {
        let options = Some(Rc::new(options));
        ReadModel {
            files: Rc::new(FilesModel::new(self.orc.clone(), options.clone())),
            file_list: Rc::new(FileList::new(self.orc.clone(), options)),
            ..self
        }
    }

    fn pass(&self) -> Pass<'_> {
        Pass::new(&*self.orc, self.clock.iso_now(), &self.usage, &self.listed)
    }
}

/// `ids` in their order, less those `scope` hides; all of them when there is no scope.
async fn visible_ids(ids: Vec<String>, scope: Option<&ListScope>) -> Result<Vec<String>> {
    let Some(scope) = scope else { return Ok(ids) };
    let mut out = Vec::new();
    for id in ids {
        if scope.visible(&id).await? {
            out.push(id);
        }
    }
    scope.set_applied();
    Ok(out)
}

/// `rows.slice(offset, offset + limit)`.
pub(crate) fn page<T>(rows: &[T], offset: i64, limit: i64) -> &[T] {
    let at = |index: i64| usize::try_from(index).unwrap_or(0).min(rows.len());
    let start = at(offset);
    &rows[start..at(offset.saturating_add(limit)).max(start)]
}
