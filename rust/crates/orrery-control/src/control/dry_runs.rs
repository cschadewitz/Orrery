//! Simulating a workflow draft (#183), and ending the simulations a stopped daemon left behind.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::{ErrorCode, LocalBoxFuture, Promise, Result};
use orrery_engine::dry_run::{BeforeDrive, DryRunHandle, DryRunRequest, dry_run_report, start_dry_run};
use orrery_model::{DryRunFixtures, MutationActor, OrreryEventPayload, WorkflowDefinition};
use orrery_protocol::WorkflowDraftDryRunResult;
use orrery_store::EventRange;

use super::{AttributeRun, ControlModel, Inner, is_final};

/// How long until a simulation that a stopped daemon still holds is tried again: longer than its
/// lease.
pub const RETRY_AFTER: Duration = Duration::from_millis(65_000);

/// Makes the simulation inside the source's own critical section, the draft's lock. It is given what
/// makes it, which takes a check to run last, right before the run is made. Only the making is
/// inside it; the simulation is driven after.
pub type Admit = Box<dyn FnOnce(CreateDryRun) -> LocalBoxFuture<'static, Result<DryRunHandle>>>;
pub type CreateDryRun = Box<dyn FnOnce(Option<Box<dyn FnOnce() -> Result<()>>>) -> LocalBoxFuture<'static, Result<DryRunHandle>>>;

/// What a caller's authority adds to a dry run.
#[derive(Default)]
pub struct DryRunBound {
    /// The caller's current authority, checked again right before the simulation is made.
    pub authorize: Option<Box<dyn FnOnce() -> LocalBoxFuture<'static, Result<()>>>>,
    /// Records who owns the root before anything drives it.
    pub attribute: Option<AttributeRun>,
    pub admit: Option<Admit>,
}

/// What of `workflowDrafts.dryRun`'s parameters the simulation takes.
#[derive(Clone, Default)]
pub struct DryRunInputs {
    pub vars: Option<orrery_base::JsonObject>,
    pub fixtures: Option<DryRunFixtures>,
    pub max_steps: Option<i64>,
}

impl ControlModel {
    /// `workflowDrafts.dryRun`: simulate one exact draft with fixtures, and answer once the whole tree
    /// has stopped. Nothing outside Orrery is touched.
    pub async fn dry_run(
        &self,
        definition: WorkflowDefinition,
        draft_revision: i64,
        inputs: DryRunInputs,
        actor: Option<MutationActor>,
        bound: DryRunBound,
    ) -> Result<WorkflowDraftDryRunResult> {
        let own = &self.0;
        let _dispatch = own.enter_dispatch()?;
        // A root this process makes must never pass for one that a stopped daemon left. Without a
        // sweep the list is settled as empty, the safe side.
        let interrupted = own
            .interrupted_dry_runs
            .borrow_mut()
            .get_or_insert_with(|| Promise::resolved(Ok(Vec::new())))
            .clone();
        // A list that could not be read stops no simulation.
        let _ = interrupted.await;
        let DryRunBound {
            authorize,
            attribute,
            admit,
        } = bound;
        let orc = own.orc.clone();
        let create: CreateDryRun = Box::new(move |bind| {
            Box::pin(async move {
                if let Some(authorize) = authorize {
                    authorize().await?;
                }
                if let Some(bind) = bind {
                    bind()?;
                }
                let before_drive: Option<BeforeDrive> = attribute;
                start_dry_run(
                    orc,
                    DryRunRequest {
                        vars: inputs.vars,
                        fixtures: inputs.fixtures,
                        draft_revision: Some(draft_revision),
                        actor,
                        max_steps: inputs.max_steps,
                        before_drive,
                        ..DryRunRequest::new(definition)
                    },
                )
                .await
            })
        });
        let handle = match admit {
            Some(admit) => admit(create).await?,
            None => create(None).await?,
        };
        handle.done().await?;
        let run_id = handle.run_id().to_owned();
        Ok(WorkflowDraftDryRunResult {
            run: own.run_view(&run_id).await?,
            report: dry_run_report(&*own.orc, &run_id).await?,
            // Only this caller's answer has the rendered prompts (#1380); nothing on disk does.
            simulated_prompts: Some(handle.simulated_prompts()),
            run_id,
            as_of: own.as_of(),
        })
    }

    /// End the dry runs a previous daemon left unfinished. Only the process that started one can
    /// drive it, so it could never finish. Each root is cancelled with its children, and one the
    /// dead process still holds is tried again after `retry_after`.
    ///
    /// Only the roots found on the first call are ever cancelled. The list is asked for before this
    /// process can make a simulation, which waits for it.
    pub async fn settle_interrupted_dry_runs(&self, retry_after: Option<Duration>) -> Result<Vec<String>> {
        let own = &self.0;
        let roots = own
            .interrupted_dry_runs
            .borrow_mut()
            .get_or_insert_with(|| {
                let own = own.clone();
                Promise::spawn(async move { own.unfinished_dry_run_roots().await })
            })
            .clone();
        let roots = roots.await?;
        let (settled, held) = own.settle(roots).await?;
        if let Some(after) = retry_after
            && !held.is_empty()
        {
            let own = own.clone();
            orrery_base::spawn(async move {
                tokio::time::sleep(after).await;
                // Best effort: what is left is tried again by the next daemon.
                let _ = own.settle(held).await;
            });
        }
        Ok(settled)
    }
}

impl Inner {
    /// Cancel the roots that have not ended. Gives those it cancelled, and those still leased.
    async fn settle(self: &Rc<Self>, roots: Vec<String>) -> Result<(Vec<String>, Vec<String>)> {
        let (mut settled, mut held) = (Vec::new(), Vec::new());
        for run_id in roots {
            if is_final(self.orc.get_summary(&run_id).await?.status) {
                continue;
            }
            let reason = "interrupted: the daemon stopped while this dry run was running";
            match self.orc.cancel(&run_id, Some(reason.to_owned()), None, None).await {
                Ok(()) => settled.push(run_id),
                Err(error) if error.is(ErrorCode::RunLeased) => held.push(run_id),
                Err(_) => {}
            }
        }
        Ok((settled, held))
    }

    async fn unfinished_dry_run_roots(&self) -> Result<Vec<String>> {
        let mut roots = Vec::new();
        for run_id in self.orc.list_runs().await? {
            let range = EventRange {
                limit: Some(1),
                ..EventRange::default()
            };
            let first = self.orc.stores().events.read_range(&run_id, range).await?;
            let is_root = first.first().is_some_and(|event| match &event.payload {
                OrreryEventPayload::RunCreated(created) => created.dry_run.is_some() && created.parent_run_id.is_none(),
                _ => false,
            });
            if is_root && !is_final(self.orc.get_summary(&run_id).await?.status) {
                roots.push(run_id);
            }
        }
        Ok(roots)
    }
}
