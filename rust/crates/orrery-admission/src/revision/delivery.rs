//! Single-slot corrective input and conservative handoff accounting, from
//! packages/engine/src/revision-delivery.ts. A claimed prompt is never replayed automatically.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_model::revision_input::{PendingRevisionTarget, RevisionPayload, RevisionProvenance, RevisionState};
use orrery_sys::crypto::random_uuid;

use super::input::{
    BoundaryStatus, RevisionHandoffState, RevisionJournal, RevisionRecord, Stale, exact_revision, with_run,
};

#[derive(Clone, Debug, PartialEq)]
pub struct RevisionSlot {
    pub revision_id: String,
    pub payload: RevisionPayload,
    pub provenance: RevisionProvenance,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevisionDeliveryTarget {
    pub pending: PendingRevisionTarget,
    pub node_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevisionHandoff {
    pub target: RevisionDeliveryTarget,
    pub handoff_id: String,
    pub prompt: String,
}

/// Values remain only in `revision`; text is a separate instruction block, never a template
/// expression.
pub fn assemble_revision_prompt(base: &str, slot: &RevisionSlot) -> String {
    match &slot.payload {
        RevisionPayload::Values { .. } => base.to_owned(),
        RevisionPayload::Text { text } => format!(
            "{base}\n\nHuman revision ({})\nThe following correction applies to this attempt only. Tool permissions and workflow gates still apply.\n\n{text}",
            slot.revision_id
        ),
    }
}

/// Current execution, run/resource and revision-content authority, rechecked on every operation.
#[async_trait(?Send)]
pub trait RevisionDeliveryAuthority {
    async fn authorize(&self, run_id: &str) -> Result<()>;
}

pub struct RevisionDelivery {
    journal: Rc<dyn RevisionJournal>,
    authority: Rc<dyn RevisionDeliveryAuthority>,
    stale: Stale,
}

impl RevisionDelivery {
    pub fn new(journal: Rc<dyn RevisionJournal>, authority: Rc<dyn RevisionDeliveryAuthority>, stale: Stale) -> Self {
        RevisionDelivery {
            journal,
            authority,
            stale,
        }
    }

    pub async fn claim(
        &self,
        target: &RevisionDeliveryTarget,
        render: impl AsyncFnOnce(&RevisionSlot) -> Result<String>,
    ) -> Result<RevisionHandoff> {
        let RevisionDeliveryTarget { pending, node_id } = target;
        self.authority.authorize(&pending.run_id).await?;
        with_run(&*self.journal, &pending.run_id, async |tx| {
            self.authority.authorize(&pending.run_id).await?;
            let mut record = exact_revision(&*tx, pending, &self.stale).await?;
            let boundary = tx.boundary(&pending.destination_id).await?;
            let current = boundary.is_some_and(|boundary| {
                boundary.status == BoundaryStatus::Answered
                    && boundary.current_revision_id.as_ref() == Some(&pending.revision_id)
                    && boundary.attempt_id == pending.attempt_id
            });
            if !current
                || record.capability.destination_node_id != *node_id
                || record.delivery != RevisionHandoffState::Unclaimed
                || record.receipt.state != RevisionState::Pending
            {
                return Err((self.stale)());
            }
            let slot = RevisionSlot {
                revision_id: pending.revision_id.clone(),
                payload: record.payload.clone(),
                provenance: record.provenance.clone(),
            };
            let prompt = assemble_revision_prompt(&render(&slot).await?, &slot);
            let handoff_id = random_uuid();
            self.authority.authorize(&pending.run_id).await?;
            let expected = std::mem::replace(&mut record.receipt.expected_revision, random_uuid());
            record.delivery = RevisionHandoffState::Claimed;
            record.prompt = Some(prompt.clone());
            record.handoff_id = Some(handoff_id.clone());
            tx.transition(record, &expected).await?;
            Ok(RevisionHandoff {
                target: target.clone(),
                handoff_id,
                prompt,
            })
        })
        .await
    }

    /// Recheck immediately before the original send while the interpreter still owns the
    /// execution lease.
    pub async fn before_send(&self, handoff: &RevisionHandoff) -> Result<()> {
        let pending = &handoff.target.pending;
        self.authority.authorize(&pending.run_id).await?;
        with_run(&*self.journal, &pending.run_id, async |tx| {
            self.authority.authorize(&pending.run_id).await?;
            let record = exact_revision(&*tx, pending, &self.stale).await?;
            let boundary = tx.boundary(&pending.destination_id).await?;
            let current = boundary.is_some_and(|boundary| {
                boundary.status == BoundaryStatus::Answered
                    && boundary.current_revision_id.as_ref() == Some(&pending.revision_id)
            });
            if record.handoff_id.as_ref() != Some(&handoff.handoff_id)
                || record.delivery != RevisionHandoffState::Claimed
                || !current
            {
                return Err((self.stale)());
            }
            Ok(())
        })
        .await
    }

    /// Call only after evidence from the original external turn; process death leaves a pending,
    /// non-replayable claim.
    pub async fn confirm(&self, handoff: &RevisionHandoff) -> Result<()> {
        self.settle(handoff, RevisionHandoffState::Confirmed, RevisionState::Delivered)
            .await
    }

    pub async fn uncertain(&self, handoff: &RevisionHandoff) -> Result<()> {
        self.settle(handoff, RevisionHandoffState::Uncertain, RevisionState::Pending)
            .await
    }

    async fn settle(
        &self,
        handoff: &RevisionHandoff,
        delivery: RevisionHandoffState,
        state: RevisionState,
    ) -> Result<()> {
        let pending = &handoff.target.pending;
        self.authority.authorize(&pending.run_id).await?;
        with_run(&*self.journal, &pending.run_id, async |tx| {
            self.authority.authorize(&pending.run_id).await?;
            let mut record = exact_revision(&*tx, pending, &self.stale).await?;
            if record.handoff_id.as_ref() != Some(&handoff.handoff_id) {
                return Err((self.stale)());
            }
            if record.delivery == delivery {
                return Ok(());
            }
            if record.delivery != RevisionHandoffState::Claimed {
                return Err((self.stale)());
            }
            let expected = std::mem::replace(&mut record.receipt.expected_revision, random_uuid());
            record.delivery = delivery;
            record.receipt.state = state;
            tx.transition(record, &expected).await
        })
        .await
    }
}

/// Used by the runtime's cancellation journal under its existing fence, before any subsequent
/// dispatch. A record that was handed off or settled stays as it is.
pub fn reject_undelivered_revision(mut record: RevisionRecord) -> RevisionRecord {
    if record.delivery == RevisionHandoffState::Unclaimed && record.receipt.state == RevisionState::Pending {
        record.receipt.state = RevisionState::Rejected;
        record.receipt.expected_revision = random_uuid();
    }
    record
}
