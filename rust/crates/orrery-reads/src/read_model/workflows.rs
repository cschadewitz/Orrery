//! `workflows.list` and `workflows.get`.

use async_trait::async_trait;
use indexmap::IndexSet;
use orrery_auth::errors::run_not_found;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_config::RecordedRuns;
use orrery_config::workflow_model::{workflow_summary_view, workflow_view};
use orrery_js::string::locale_compare;
use orrery_model::{OrreryEventPayload, WorkflowDefinition};
use orrery_protocol::{WorkflowSummaryView, WorkflowsGetParams, WorkflowsGetResult, WorkflowsListResult};
use orrery_store::EventRange;

use super::{INLINE_WORKFLOW_SEPARATOR, ReadModel};

impl ReadModel {
    /// Every workflow this daemon has registered, by id. It is the registry and not the disk:
    /// workflows are loaded once at bootstrap from the glob in `orrery.config.yaml`, so this is
    /// what the daemon would *run*, which is the honest thing for a viewer to draw.
    pub fn workflows_list(&self) -> WorkflowsListResult {
        let as_of = self.clock.iso_now();
        let mut workflows: Vec<WorkflowSummaryView> = self
            .orc
            .workflows()
            .list()
            .map(|def| workflow_summary_view(def))
            .collect();
        workflows.sort_by(|a, b| locale_compare(&a.id, &b.id));
        WorkflowsListResult { workflows, as_of }
    }

    /// One workflow, whole, with its nested graphs inline. `id` may be a registered workflow's
    /// or an inline graph's `parent::node`; either way the resolution is the engine's own
    /// (`resolve_definition`), so the viewer and the interpreter agree about what a
    /// nested id names. An unknown id raises `WORKFLOW_NOT_FOUND`, which is that method's error.
    ///
    /// `version` answers from the file on disk when it is at that version, and otherwise from
    /// the workflow-version store, where `start_run` keeps the definition each run started on
    /// (#179) - so a run pinned to an older version can be shown the graph it is walking. A
    /// version in neither place is `WORKFLOW_VERSION_NOT_FOUND`, naming what exists, rather than
    /// a graph that is not the one that ran. `pinned` says a version is on disk and the answer is
    /// not it; a definition only the store has, with no file registered, is not pinned.
    pub async fn workflows_get(&self, params: &WorkflowsGetParams) -> Result<WorkflowsGetResult> {
        let as_of = self.clock.iso_now();
        let def = match &params.version {
            None => self.orc.resolve_definition(&params.id)?,
            Some(version) => self.orc.definition_for(&params.id, version, true).await?,
        };
        let on_disk = self.version_on_disk(&params.id);
        let pinned = on_disk.is_some_and(|version| version != def.version);
        Ok(WorkflowsGetResult {
            workflow: workflow_view(&def, &self.recorded_versions(&def).await?, pinned),
            as_of,
        })
    }

    /// The versions of this workflow the daemon can see: the one on disk, plus every version
    /// the runs in this store were started against (`run.created` records `workflowVersion`).
    /// Oldest first by string order, which is what a version of `"1"`, `"2"`, `"11"` sorts to
    /// numerically only by accident - the field is free text in the schema, so this sorts it
    /// as text and does not pretend to a numbering scheme workflows do not have.
    ///
    /// A nested graph's id (`parent::node`) never matches a run's `workflowId` unless the engine
    /// spawned a child run for it, which is exactly when it should: a loop body that ran has its
    /// own child runs, recorded under that id.
    async fn recorded_versions(&self, def: &WorkflowDefinition) -> Result<Vec<String>> {
        let root_id = def.id.split(INLINE_WORKFLOW_SEPARATOR).next().unwrap_or(&def.id);
        let mut versions = IndexSet::from([def.version.clone()]);
        versions.extend(self.version_on_disk(root_id));
        versions.extend(self.orc.stores().workflows.versions(root_id).await?);
        let pass = self.pass();
        for id in self.orc.list_runs().await? {
            // A dry run's version names a simulated draft (#183), never one a launch can select.
            if let Some(facts) = pass.run_facts(&id).await?
                && facts.summary.workflow_id == def.id
                && facts.summary.dry_run.is_none()
            {
                versions.insert(facts.summary.workflow_version.clone());
            }
        }
        let mut versions: Vec<String> = versions.into_iter().collect();
        versions.sort_by(|a, b| locale_compare(a, b));
        Ok(versions)
    }
}

#[async_trait(?Send)]
impl RecordedRuns for ReadModel {
    /// Only from the workflow-version store: no file ever held it. A run of a published workflow is
    /// refused, since that workflow can be copied itself, and so is a run below the one-off, whose graph
    /// is part of it.
    async fn one_off_run_definition(&self, run_id: &str) -> Result<WorkflowDefinition> {
        let refused = |message: &str| OrreryError::new(ErrorCode::ConfigInvalid, message);
        let stores = self.orc.stores();
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let first = stores.events.read_range(run_id, first).await?;
        let Some(OrreryEventPayload::RunCreated(created)) = first.into_iter().next().map(|event| event.payload) else {
            return Err(run_not_found(run_id));
        };
        if created.one_off.is_none() {
            return Err(refused("Only a one-off run's graph can be saved as a workflow."));
        }
        let recorded = stores.workflows.get(&created.workflow_id, &created.workflow_version);
        let recorded = recorded.await?;
        recorded.ok_or_else(|| refused("This store no longer has the graph that run started on."))
    }
}
