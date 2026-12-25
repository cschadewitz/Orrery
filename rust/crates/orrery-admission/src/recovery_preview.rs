//! The read-only recovery assessment of one run (#357), from packages/engine/src/recovery-preview.ts:
//! gathers what `assess_recovery` needs from the stores and changes nothing. It takes no lease,
//! appends no event and starts nothing, so it is safe to call while another process drives the run.

use std::collections::{HashSet, VecDeque};

use indexmap::IndexSet;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_core::events::reduce_run;
use orrery_core::{INLINE_SEP, inline_workflow_definition, workflow_revision};
use orrery_js::date;
use orrery_model::recovery::{GenerationFact, RecoveryFacts, RecoveryRunFacts, RevisionFact, assess_recovery};
use orrery_model::{OrreryEventPayload, RecoveryAssessment, RunState, RunStatus, WorkflowDefinition};
use orrery_run::orchestrator::run_lease_resource;
use orrery_store::{Stores, lapsed};

#[derive(Clone, Debug)]
pub struct RecoveryPreviewOptions {
    /// The checkpoint to describe: a step run id, or a node id that names exactly one.
    pub checkpoint: Option<String>,
    /// The principal asking; compared with the run's recorded creator for history-based recovery.
    pub principal_id: Option<String>,
    /// The version a new run of this workflow would use now, when known.
    pub current_workflow_version: Option<String>,
    /// The configuration generation a new run would be admitted on now, when known.
    pub current_config_generation: Option<String>,
    pub now: Option<i64>,
    /// A lease this holder holds on a run is not counted as another process driving it.
    pub lease_holder: Option<String>,
    /// False when the asker may not read artifacts: no artifact record or byte is read, no artifact id
    /// is reported, and each checkpoint is `artifacts-unchecked` rather than blocked.
    pub artifacts: bool,
}

impl Default for RecoveryPreviewOptions {
    fn default() -> Self {
        Self {
            checkpoint: None,
            principal_id: None,
            current_workflow_version: None,
            current_config_generation: None,
            now: None,
            lease_holder: None,
            artifacts: true,
        }
    }
}

struct Preview<'a> {
    stores: &'a Stores,
    now: Option<i64>,
    lease_holder: Option<&'a str>,
}

struct Facts {
    run: RecoveryRunFacts,
    creator_principal_id: Option<String>,
}

pub async fn preview_recovery(
    stores: &Stores,
    run_id: &str,
    options: RecoveryPreviewOptions,
) -> Result<RecoveryAssessment> {
    let preview = Preview {
        stores,
        now: options.now,
        lease_holder: options.lease_holder.as_deref(),
    };
    let Some(Facts {
        run: facts,
        creator_principal_id,
    }) = preview.run_facts(run_id).await?
    else {
        return Err(OrreryError::new(
            ErrorCode::RunNotFound,
            format!("run {run_id} not found"),
        ));
    };

    let resume_ancestors = preview.resume_ancestors(&facts.state).await?;
    let resume_descendants = preview.resume_descendants(&facts, &resume_ancestors).await?;
    let present = if options.artifacts {
        readable_artifacts(stores, &facts.state).await
    } else {
        HashSet::new()
    };

    assess_recovery(&RecoveryFacts {
        creator_principal_id,
        principal_id: options.principal_id,
        resume_ancestors,
        resume_descendants,
        artifacts_hidden: !options.artifacts,
        checkpoint: options.checkpoint,
        current_workflow_version: options.current_workflow_version,
        current_config_generation: options.current_config_generation,
        ..RecoveryFacts::new(facts, Box::new(move |id| present.contains(id)))
    })
}

fn parent(state: &RunState) -> Option<&str> {
    state.run.parent_run_id.as_deref().filter(|id| !id.is_empty())
}

fn children(state: &RunState) -> impl Iterator<Item = String> + '_ {
    state.steps.values().flat_map(|step| step.child_run_ids.iter().cloned())
}

/// An artifact counts only when its record and its bytes read back (the file backend also checks the
/// bytes against their hash). Checked once per id. A missing or invalid one is reported as missing,
/// never as an error.
async fn readable_artifacts(stores: &Stores, state: &RunState) -> HashSet<String> {
    let results = state.steps.values().filter_map(|step| step.result.as_ref());
    let ids: IndexSet<&String> = results.flat_map(|result| &result.artifact_ids).collect();
    let mut present = HashSet::new();
    for id in ids {
        if matches!(stores.artifacts.get(id).await, Ok(Some(_))) && stores.artifacts.bytes(id).await.is_ok() {
            present.insert(id.clone());
        }
    }
    present
}

impl Preview<'_> {
    /// Resume re-drives the topmost paused ancestor, as the orchestrator does, and so drives every
    /// paused run between it and this one. Each of them is checked like this run.
    async fn resume_ancestors(&self, state: &RunState) -> Result<Vec<RecoveryRunFacts>> {
        let mut ancestors = Vec::new();
        let mut parent_id = parent(state).map(str::to_owned);
        while let Some(id) = parent_id {
            let Some(facts) = self.run_facts(&id).await? else { break };
            if facts.run.state.run.status != RunStatus::Paused {
                break;
            }
            parent_id = parent(&facts.run.state).map(str::to_owned);
            ancestors.push(facts.run);
        }
        Ok(ancestors)
    }

    /// Resume also re-attaches to every unfinished run below the one it drives (this run's own
    /// children included, when an ancestor is the one driven); each is checked too.
    async fn resume_descendants(
        &self,
        facts: &RecoveryRunFacts,
        ancestors: &[RecoveryRunFacts],
    ) -> Result<Vec<RecoveryRunFacts>> {
        let mut descendants = Vec::new();
        let driven = || ancestors.iter().chain([facts]);
        let mut seen: HashSet<String> = driven().map(|facts| facts.state.run.id.clone()).collect();
        // Every paused run on the way down is driven, so the unfinished children of each are attached.
        let target = ancestors.last().unwrap_or(facts);
        let mut queue: VecDeque<String> = [target]
            .into_iter()
            .chain(driven())
            .flat_map(|facts| children(&facts.state))
            .collect();
        while let Some(id) = queue.pop_front() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(child) = self.run_facts(&id).await? else {
                continue;
            };
            if matches!(
                child.run.state.run.status,
                RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
            ) {
                continue;
            }
            queue.extend(children(&child.run.state));
            descendants.push(child.run);
        }
        Ok(descendants)
    }

    /// One run's log, pinned definition, launch inputs and lease, read without writing anything.
    async fn run_facts(&self, run_id: &str) -> Result<Option<Facts>> {
        let stores = self.stores;
        let events = stores.events.read(run_id).await?;
        let Some(first) = events.first() else {
            return Ok(None);
        };
        let OrreryEventPayload::RunCreated(created) = &first.payload else {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                format!("run {run_id} has no run.created event"),
            ));
        };
        let state = reduce_run(&events)?;
        let workflow_id = &state.run.workflow_id;
        let root_id = workflow_id.split(INLINE_SEP).next().unwrap_or_default();
        let workflow_stored = created.workflow_stored;
        let definition: Option<WorkflowDefinition> = if workflow_stored {
            let root = stores.workflows.get(root_id, &state.run.workflow_version).await;
            let root = root.ok().flatten();
            // An inline run (`root::node...`) recorded the revision of the definition the interpreter
            // builds from its root, so that is what is compared; a root that no longer holds the
            // inline graph cannot be continued, as the interpreter would refuse it too.
            if root_id == workflow_id {
                root
            } else {
                root.and_then(|root| inline_workflow_definition(&root, workflow_id).ok())
            }
        } else {
            None
        };
        let workflow_readable = !workflow_stored || definition.is_some();
        // The interpreter refuses to continue a run whose stored definition no longer has the revision
        // its provenance recorded, or whose recorded generation is gone.
        let provenance = state.run.provenance.as_ref();
        let revision = match (provenance, &definition) {
            (None, _) => RevisionFact::NotRecorded,
            (Some(_), None) => RevisionFact::Unknown,
            (Some(recorded), Some(definition)) if workflow_revision(definition) == recorded.workflow.revision => {
                RevisionFact::Matches
            }
            _ => RevisionFact::Mismatch,
        };
        let generation = match provenance {
            None => GenerationFact::NotRecorded,
            Some(recorded) => match stores.execution.get_generation(&recorded.config_generation).await {
                Ok(Some(_)) => GenerationFact::Present,
                Ok(None) => GenerationFact::Missing,
                Err(_) => GenerationFact::Unreadable,
            },
        };
        let execution_inputs_available =
            !created.execution_inputs_stored || matches!(stores.execution.get_inputs(run_id).await, Ok(Some(_)));
        let lease = stores.leases.get(&run_lease_resource(run_id)).await?;
        let leased = lease.is_some_and(|lease| {
            !lapsed(&lease, self.now.unwrap_or_else(date::now)) && Some(lease.holder.as_str()) != self.lease_holder
        });
        let creator_principal_id = created.actor.as_ref().map(|actor| actor.principal_id.clone());
        Ok(Some(Facts {
            run: RecoveryRunFacts {
                state,
                workflow_stored,
                workflow_readable,
                revision,
                generation,
                execution_inputs_available,
                leased,
            },
            creator_principal_id,
        }))
    }
}
