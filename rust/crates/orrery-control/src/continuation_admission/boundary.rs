//! Where a paused run stands, and the token that names that place without saying it.

use std::sync::Arc;

use hmac::{Hmac, KeyInit as _, Mac as _};
use orrery_admission::continuation_admission::ContinuationBoundary;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::canonical_json;
use orrery_core::events::reduce_run;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::workflow_revision;
use orrery_js::buffer::to_base64url;
use orrery_js::json::to_value;
use orrery_model::continuation_admission::ContinuationCommand;
use orrery_model::{
    DecisionSource, HumanInputRequest, HumanInputRequestKind, NodeDef, OrreryEvent, OrreryEventPayload, RunStatus,
    StepStatus, WorkflowDefinition,
};
use orrery_store::{EventRange, execution_events};
use orrery_sys::crypto::random_bytes;
use sha2::Sha256;

use super::{Continuations, stale, unavailable};

const PAGE: usize = 256;
const MAX_EVENTS: usize = 100_000;

pub(super) struct Snapshot {
    pub boundary: ContinuationBoundary,
    pub input: HumanInputRequest,
    /// The option that asks for a revision instead of an answer.
    pub revision_action: Option<String>,
    pub events: Vec<OrreryEvent>,
}

fn too_long() -> OrreryError {
    OrreryError::new(
        ErrorCode::NotSupported,
        "Continuation history exceeds the bounded recovery limit",
    )
}

/// The bytes of 64 lower case hexadecimal digits.
fn key_bytes(text: &str) -> Option<Vec<u8>> {
    let written = text.len() == 64 && !text.bytes().any(|byte| byte.is_ascii_uppercase());
    hex::decode(text).ok().filter(|_| written)
}

/// The revision a step's node offers, when a person answers that step; `None` for any other node.
fn asks_a_person(definition: &WorkflowDefinition, node_id: &str) -> Option<Option<String>> {
    let revision = match definition.nodes.get(node_id)? {
        NodeDef::Gate(gate) => &gate.revision,
        NodeDef::Decision(decision) if matches!(decision.source, DecisionSource::Human(_)) => &decision.revision,
        _ => return None,
    };
    Some(revision.as_ref().map(|revision| revision.action_id.clone()))
}

impl Continuations {
    async fn key(&self, allow_create: bool) -> Result<Vec<u8>> {
        let scope = self.context()?;
        let workspace_id = &scope.access.workspace_id;
        let id = format!("continuation-boundary-key-{}", sha256(workspace_id));
        let execution = &*self.stores().execution;
        let mut record = execution.get_generation(&id).await?;
        if record.is_none() {
            // A supplied token cannot have been issued without this key. Fresh intent
            // validation must not provision or repair boundary authority on a refusal.
            if !allow_create {
                return Err(stale());
            }
            let key = hex::encode(random_bytes::<32>());
            let fresh = json!({ "schemaVersion": 1, "workspaceId": workspace_id, "key": key });
            if let Err(error) = execution.put_generation(&id, fresh).await
                && execution.get_generation(&id).await?.is_none()
            {
                return Err(error);
            }
            record = execution.get_generation(&id).await?;
        }
        let record = record.unwrap_or_default();
        let ours = record.get("schemaVersion").and_then(Json::as_f64) == Some(1.0)
            && record.get("workspaceId").and_then(Json::as_str) == Some(workspace_id);
        let key = record.get("key").and_then(Json::as_str).and_then(key_bytes);
        key.filter(|_| ours).ok_or_else(unavailable)
    }

    pub(super) async fn token(
        &self,
        run_id: &str,
        boundary: &ContinuationBoundary,
        allow_create: bool,
    ) -> Result<String> {
        let key = self.key(allow_create).await?;
        let workspace_id = &self.context()?.access.workspace_id;
        let named = json!({ "workspaceId": workspace_id, "runId": run_id, "boundary": to_value(boundary) });
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).map_err(OrreryError::foreign)?;
        mac.update(canonical_json(&named)?.as_bytes());
        Ok(format!("cb1_{}", to_base64url(&mac.finalize().into_bytes())))
    }

    /// The run's authenticated log, up to a limit.
    pub(super) async fn history(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        let stores = self.stores();
        if stores.events.last_seq(run_id).await?.unwrap_or(-1) >= MAX_EVENTS as i64 {
            return Err(too_long());
        }
        let mut events = Vec::new();
        let mut after = -1;
        loop {
            let range = EventRange {
                after: Some(after),
                limit: Some(PAGE as i64),
                ..EventRange::default()
            };
            let page = stores.events.read_range(run_id, range).await?;
            if events.len() + page.len() > MAX_EVENTS {
                return Err(too_long());
            }
            let (read, last) = (page.len(), page.last().map_or(after, |event| event.seq));
            events.extend(execution_events(page, &*stores.execution).await?);
            if read < PAGE {
                return Ok(events);
            }
            if last <= after {
                return Err(unavailable());
            }
            after = last;
        }
    }

    async fn definition(&self, id: &str, version: &str, revision: &str) -> Result<Arc<WorkflowDefinition>> {
        let stored = self.stores().workflows.get(id, version).await?;
        stored
            .filter(|definition| workflow_revision(definition) == revision)
            .map(Arc::new)
            .ok_or_else(stale)
    }

    /// The exact place this run waits at. Fails when it is not one a continuation may go on from.
    pub(super) async fn boundary(&self, run_id: &str) -> Result<Snapshot> {
        let events = self.history(run_id).await?;
        let sealed = events.first().is_some_and(|first| {
            first.execution_payload_ref.is_some()
                && matches!(&first.payload, OrreryEventPayload::RunCreated(created) if created.workflow_stored)
        });
        let Some(last) = events.last().filter(|_| sealed) else {
            return Err(unavailable());
        };
        let state = reduce_run(&events)?;
        let run = &state.run;
        let step = state.step_order.last().and_then(|id| state.steps.get(id));
        let (Some(provenance), Some(step)) = (&run.provenance, step) else {
            return Err(stale());
        };
        if run.parent_run_id.as_ref().is_some_and(|parent| !parent.is_empty())
            || run.status != RunStatus::Paused
            || !matches!(step.status, StepStatus::Waiting | StepStatus::Running)
        {
            return Err(stale());
        }
        let revision = &provenance.workflow.revision;
        let definition = self
            .definition(&run.workflow_id, &run.workflow_version, revision)
            .await?;
        let mut inputs = state.human_inputs.values().filter(|input| input.step_run_id == step.id);
        let (Some(revision_action), Some(input), None) =
            (asks_a_person(&definition, &step.node_id), inputs.next(), inputs.next())
        else {
            return Err(stale());
        };
        if input.kind != HumanInputRequestKind::Decision || input.live_decision.is_some() {
            return Err(stale());
        }
        let generations = self.0.orchestrator.generations().ok_or_else(unavailable)?;
        generations.restore(&provenance.config_generation).await?;
        let boundary = ContinuationBoundary {
            event_id: last.id.clone(),
            event_seq: last.seq,
            workflow_id: run.workflow_id.clone(),
            workflow_version: run.workflow_version.clone(),
            workflow_revision: revision.clone(),
            config_generation: provenance.config_generation.clone(),
            step_run_id: Some(step.id.clone()),
            attempt_id: Some(format!("{}:{}", step.id, step.attempt)),
            request_id: Some(input.id.clone()),
            revision_id: None,
        };
        let input = input.clone();
        Ok(Snapshot {
            boundary,
            input,
            revision_action,
            events,
        })
    }

    /// Shared by pre-claim validation and commit; no identity, answer or locator publication.
    pub(super) async fn validate_current(&self, command: &ContinuationCommand) -> Result<Snapshot> {
        let snapshot = self.boundary(&command.run_id).await?;
        let token = self.token(&command.run_id, &snapshot.boundary, false).await?;
        if token != command.expected_boundary {
            return Err(stale());
        }
        let input = &snapshot.input;
        let valid = match &command.decision {
            Some(decision) => {
                decision.request_id == input.id
                    && input.answer.is_none()
                    && input.options.iter().any(|option| option.id == decision.option_id)
                    && snapshot.revision_action.as_ref() != Some(&decision.option_id)
            }
            None => input.answer.is_some(),
        };
        if valid { Ok(snapshot) } else { Err(stale()) }
    }
}
