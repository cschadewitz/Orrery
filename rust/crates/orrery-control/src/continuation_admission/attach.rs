//! Goes on with a run whose continuation was accepted, and settles the continuation when it stops.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::continuation_admission::{ContinuationDispatch, ContinuationEntry, ContinuationRuntime};
use orrery_auth::principal::Permission;
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Promise, Resolver, Result};
use orrery_core::events::{apply_event, reduce_run};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_model::OrreryEventPayload;
use orrery_model::admission_retry::RetryAuthority;
use orrery_model::continuation_admission::{ContinuationBlock, ContinuationReceipt, ContinuationState};
use orrery_protocol::RuntimeActivityReason;
use orrery_run::live_input::Execute;
use orrery_run::orchestrator::BeforeExecute;
use orrery_run::run_context::RunContext;
use orrery_store::EventRange;

use super::{Continuations, Scope, authority_unavailable, code_of, command_json, stale, unavailable};
use crate::control::is_finished;

/// One attempt to go on with a run.
struct Attachment {
    continuations: Continuations,
    entry: ContinuationEntry,
    authority: Rc<dyn RetryAuthority>,
    /// The entry once it is marked attached, under the run's execution lease.
    attached: RefCell<Option<ContinuationEntry>>,
    acknowledge: Resolver<Result<ContinuationReceipt>>,
}

impl Attachment {
    fn run_id(&self) -> &str {
        &self.entry.receipt.run_id
    }

    async fn authorize(&self) -> Result<()> {
        self.authority.authorize(&command_json(&self.entry)).await
    }

    async fn latest(&self) -> Result<Option<ContinuationEntry>> {
        self.continuations
            .latest(self.run_id(), &self.entry.receipt.continuation_id)
            .await
    }

    /// Whether nothing but this continuation happened since it was accepted, and the answer it goes on
    /// with is the one it brought.
    async fn still_there(&self) -> Result<bool> {
        let snapshot = self.continuations.boundary(self.run_id()).await?;
        let (now, then) = (&snapshot.boundary, &self.entry.boundary);
        let mut since = snapshot
            .events
            .iter()
            .filter(|event| event.seq > then.event_seq)
            .peekable();
        let ours = since.peek().is_some()
            && since.all(|event| {
                matches!(event.payload, OrreryEventPayload::ContinuationRecorded(_))
                    && event.journal.as_ref().map(|journal| &journal.id) == Some(&self.entry.receipt.continuation_id)
            });
        let decision = self.entry.command.decision.as_ref();
        let answer = snapshot.input.answer.as_ref();
        Ok(ours
            && now.step_run_id == then.step_run_id
            && now.attempt_id == then.attempt_id
            && Some(&snapshot.input.id) == then.request_id.as_ref()
            && answer.is_some()
            && decision.is_none_or(|decision| answer == Some(&decision.option_id)))
    }

    async fn before_execute(&self, rc: Rc<RunContext>) -> Result<()> {
        self.authorize().await?;
        let fresh = self.latest().await?;
        let fresh = fresh.filter(|fresh| fresh.dispatch == ContinuationDispatch::Needed);
        let fresh = fresh.ok_or_else(stale)?;
        if !self.still_there().await? {
            return Err(stale());
        }
        self.authorize().await?;
        let continuations = &self.continuations;
        let attached = continuations
            .transition(
                &fresh,
                ContinuationState::Accepted,
                ContinuationDispatch::Attached,
                None,
            )
            .await?;
        self.attached.replace(Some(attached));
        // No decision is repeated on transitions; update the callback's projection cursor.
        let last = EventRange {
            before: Some(MAX_SAFE_INTEGER),
            limit: Some(1),
            ..EventRange::default()
        };
        let events = &continuations.stores().events;
        if let Some(last) = events.read_range(&rc.id, last).await?.first() {
            apply_event(&mut rc.state.borrow_mut(), last)?;
        }
        Ok(())
    }

    async fn execute(self: &Rc<Self>, scope: &Scope) -> Result<()> {
        self.authorize().await?;
        let (continuations, run_id) = (&self.continuations, self.run_id());
        // Refuse unsupported histories/generations before the interpreter loads a context.
        continuations.boundary(run_id).await?;
        let runtime = &continuations.0.execution_runtime;
        let authority = &scope.access.execution_authority;
        runtime.check_resume_authority(run_id, authority.clone()).await?;
        let own = self.clone();
        let before_execute: BeforeExecute = Rc::new(move |rc| -> LocalBoxFuture<'static, Result<()>> {
            let own = own.clone();
            Box::pin(async move { own.before_execute(rc).await })
        });
        let attach: Execute<'_> = Box::new(|| {
            Box::pin(async {
                let orchestrator = &continuations.0.orchestrator;
                let attachment = orchestrator.attach_continuation(run_id, before_execute).await?;
                let attached = self.attached.borrow().as_ref().map(|entry| entry.receipt.clone());
                self.acknowledge.resolve(attached.ok_or_else(unavailable));
                attachment.completion.await
            })
        });
        runtime
            .with_resume_authority(run_id, authority.clone(), attach)
            .await
            .map(drop)
    }

    /// The run went on and then failed: say so in the journal, without speaking for another owner.
    async fn failed_attached(&self, error: OrreryError) {
        let recover = async || {
            if let Some(fresh) = self.still_attached().await? {
                self.continuations.recover_attached(&fresh).await?;
            }
            Ok(())
        };
        // A competing owner must not be overwritten. Reconcile can recover later.
        let _ = self.continuations.fenced(self.run_id(), recover).await;
        self.acknowledge.resolve(Err(error));
    }

    async fn still_attached(&self) -> Result<Option<ContinuationEntry>> {
        let fresh = self.latest().await?;
        Ok(fresh.filter(|fresh| fresh.dispatch == ContinuationDispatch::Attached))
    }

    async fn refused(&self, error: OrreryError) {
        // Local reservation precedes the durable execution lease. A losing attempt
        // can therefore acquire the publication fence while the winner is still
        // attaching. Lease contention refuses this attempt, not the shared intent:
        // preserve its receipt even if the incumbent releases before we handle it.
        if code_of(&error) == ErrorCode::RunLeased.as_str() {
            self.acknowledge.resolve(Err(error));
            return;
        }
        let reason = if authority_unavailable(&error) {
            ContinuationBlock::AuthorityUnavailable
        } else if code_of(&error) == ErrorCode::ContinuationStale.as_str() {
            ContinuationBlock::UnsafeBoundary
        } else {
            ContinuationBlock::GenerationUnavailable
        };
        let block = async || {
            let continuations = &self.continuations;
            let fresh = self.latest().await?.ok_or_else(unavailable)?;
            match fresh.dispatch {
                ContinuationDispatch::Needed => {
                    let needed = ContinuationDispatch::Needed;
                    continuations
                        .transition(&fresh, ContinuationState::Blocked, needed, Some(reason))
                        .await
                }
                ContinuationDispatch::Attached => {
                    self.authorize().await?;
                    continuations.recover_attached(&fresh).await
                }
                _ => {
                    let last = continuations.last_seq(self.run_id()).await?;
                    continuations.write(&fresh, last, false).await?;
                    Ok(fresh)
                }
            }
        };
        let blocked = self.continuations.fenced(self.run_id(), block).await;
        self.acknowledge.resolve(match blocked {
            Ok(blocked) => Ok(blocked.receipt),
            Err(_) => Err(error),
        });
    }

    async fn run(self: Rc<Self>, scope: Rc<Scope>) {
        if let Err(error) = self.execute(&scope).await {
            let attached = self.attached.borrow().is_some();
            return if attached {
                self.failed_attached(error).await
            } else {
                self.refused(error).await
            };
        }
        if self.attached.borrow().is_none() {
            return;
        }
        let settle = async || {
            if let Some(fresh) = self.still_attached().await? {
                self.continuations.settle(&fresh).await?;
            }
            Ok(())
        };
        // Execution has finished. A refused fence or uncertain publication here is
        // not an execution failure: retain the journal for later fenced recovery.
        // Reconciliation verifies the durable marker before publishing settlement.
        let _ = self.continuations.fenced(self.run_id(), settle).await;
    }
}

impl Continuations {
    async fn settle(&self, entry: &ContinuationEntry) -> Result<ContinuationEntry> {
        self.transition(entry, ContinuationState::Settled, ContinuationDispatch::Settled, None)
            .await
    }

    /// Caller holds the run fence and has verified the fresh attached journal entry.
    async fn recover_attached(&self, entry: &ContinuationEntry) -> Result<ContinuationEntry> {
        let state = reduce_run(&self.history(&entry.receipt.run_id).await?)?;
        if is_finished(&state) {
            return self.settle(entry).await;
        }
        let reason = Some(ContinuationBlock::UnsafeBoundary);
        self.transition(
            entry,
            ContinuationState::Blocked,
            ContinuationDispatch::Ambiguous,
            reason,
        )
        .await
    }

    /// An entry whose run was already taken up: never drive it again, only record how it stands.
    async fn recover_dispatched(
        &self,
        entry: &ContinuationEntry,
        authority: &dyn RetryAuthority,
    ) -> Result<ContinuationReceipt> {
        authority.authorize(&command_json(entry)).await?;
        let receipt = &entry.receipt;
        let fresh = self.latest(&receipt.run_id, &receipt.continuation_id).await?;
        let fresh = fresh.ok_or_else(unavailable)?;
        if matches!(
            fresh.dispatch,
            ContinuationDispatch::Settled | ContinuationDispatch::Ambiguous
        ) {
            return Ok(fresh.receipt);
        }
        Ok(self.recover_attached(&fresh).await?.receipt)
    }
}

#[async_trait(?Send)]
impl ContinuationRuntime for Continuations {
    async fn authorize_read(&self, entry: &ContinuationEntry) -> Result<()> {
        self.authorize(&entry.receipt.run_id, Permission::RunsRead, false).await
    }

    /// Answers once the run is attached or refused; the run goes on as a task of its own.
    async fn reconcile(
        &self,
        entry: ContinuationEntry,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<ContinuationReceipt> {
        let scope = self.context()?;
        if entry.dispatch != ContinuationDispatch::Needed {
            let recover = async || self.recover_dispatched(&entry, &*authority).await;
            return self.fenced(&entry.receipt.run_id, recover).await;
        }
        let (acknowledged, acknowledge) = Promise::with_resolver();
        let activity = self.enter(RuntimeActivityReason::Continuation)?;
        let attachment = Rc::new(Attachment {
            continuations: self.clone(),
            entry,
            authority,
            attached: RefCell::default(),
            acknowledge,
        });
        self.0.tasks.run(activity, attachment.run(scope));
        acknowledged.await
    }
}
