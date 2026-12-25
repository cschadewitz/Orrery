//! What the run's trusted nodes read: the sealed batch and its protected payloads, for its own
//! principal.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::CredentialStore;
use orrery_base::{Result, json};
use orrery_js::json::to_value;
use orrery_model::FeedbackBinding;
use orrery_store::{FeedbackLaneStore, FileFeedbackBindingStore, IntakeJournal, IntakePayloadStore};

use super::stages::{Wired, batch_events};
use super::{FeedbackPipelineWiring, FeedbackProfileDigest};
use crate::address_feedback::{AddressFeedbackSource, FeedbackRunActor, SealedFeedback};
use crate::trigger_principal::resolve_trigger_principal;
use crate::verify_inputs::FeedbackVerifyIsolation;

/// It holds nothing of the orchestrator, whose executors hold it.
pub(super) struct NodeSource {
    workspace_id: String,
    bindings: Rc<FileFeedbackBindingStore>,
    credentials: Rc<CredentialStore>,
    lanes: Rc<FeedbackLaneStore>,
    journal: Rc<dyn IntakeJournal>,
    payloads: Rc<dyn IntakePayloadStore>,
    profile_digest: FeedbackProfileDigest,
    verify_isolation: Option<Rc<FeedbackVerifyIsolation>>,
}

impl NodeSource {
    pub fn of(wired: &Wired) -> Self {
        let FeedbackPipelineWiring {
            workspace_id,
            bindings,
            credentials,
            journal,
            payloads,
            profile_digest,
            options,
            ..
        } = wired.wiring.clone();
        NodeSource {
            workspace_id,
            bindings,
            credentials,
            lanes: wired.lanes.clone(),
            journal,
            payloads,
            profile_digest,
            verify_isolation: options.verify_isolation,
        }
    }
}

#[async_trait(?Send)]
impl AddressFeedbackSource for NodeSource {
    async fn trigger_binding(&self, actor: &FeedbackRunActor) -> Result<Option<FeedbackBinding>> {
        let named = |binding: &FeedbackBinding| {
            let principal = binding.principal.as_ref();
            binding.workspace_id == self.workspace_id && principal.is_some_and(|p| p.id == actor.principal_id)
        };
        let issued = |binding: &FeedbackBinding| {
            let credential = binding.principal.as_ref().map(|principal| &principal.credential_id);
            credential == actor.credential_id.as_ref()
        };
        let binding = self.bindings.list().await?.into_iter().find(named);
        let current = |binding: &FeedbackBinding| resolve_trigger_principal(&self.credentials, binding).is_some();
        Ok(binding.filter(issued).filter(current))
    }

    async fn batch(&self, binding_id: &str, batch_id: &str) -> Result<Option<SealedFeedback>> {
        let batch = self.lanes.get_batch(batch_id).await?;
        let Some(batch) = batch.filter(|batch| batch.binding_id == binding_id) else {
            return Ok(None);
        };
        let mut items = vec![];
        for event in batch_events(&*self.journal, &batch).await? {
            let Some(payload) = self.payloads.get(&event).await? else {
                return Ok(None);
            };
            items.push(json!({
                "eventId": event.event_id,
                "reviewerLogin": event.actor.login,
                "payload": to_value(&payload),
            }));
        }
        Ok(Some(SealedFeedback { batch, items }))
    }

    async fn current_profile_digest(&self, binding: &FeedbackBinding) -> Result<Option<String>> {
        (self.profile_digest)(binding).await
    }

    fn verify_isolation(&self) -> Option<Rc<FeedbackVerifyIsolation>> {
        self.verify_isolation.clone()
    }
}
