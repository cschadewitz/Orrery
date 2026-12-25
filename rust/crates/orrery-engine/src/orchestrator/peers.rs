//! The peer participants of steps (#373, experimental flag `peer-collaboration`), the bridge of a
//! delegated step (#376) and live delivery into running turns (#1854, #1888).

use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result, describe_error, json};
use orrery_contracts::agents::{TurnCollaboration, TurnCollaborationLimits, TurnCollaborationScope};
use orrery_core::events::is_terminal;
use orrery_core::features::feature_enabled;
use orrery_core::is_terminal_status;
use orrery_core::peers::{ResolvedNodeCollaboration, peer_run_scope_id, resolve_node_collaboration};
use orrery_model::{
    DAEMON_AGENT_TYPE, NodeDef, PEER_COLLABORATION_FLAG, PEER_LIMIT_CEILINGS, PeerCloseReason, RunStatus,
};
use orrery_peers::lifecycle::{PeerStepInput, PeerStepParticipant, PeerStepSeam};
use orrery_peers::live_delivery::{LiveDeliveryOptions, LiveTarget, create_live_delivery};
use orrery_peers::runtime::PeerOrchestrator;
use orrery_run::live_delivery::{LiveDelivery, LiveOutcome, LiveRefusal, LiveSource, OperatorGuidance};
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{PeerRunHolder, PeerRunStatus, run_lease_resource};
use orrery_run::run_context::RunContext;
use orrery_store::lapsed;

use super::{Orchestrator, given};
use crate::executors::agent_step::first_attempt_of;

/// A step that joined a collaboration group, while it is attempted here.
pub(super) struct PeerStep {
    pub(super) run_id: String,
    pub(super) participant: Rc<PeerStepParticipant>,
    pub(super) live: Option<Rc<dyn LiveDelivery>>,
}

/// A node's collaboration as the run's configuration settles it.
struct PeerSelection {
    resolved: ResolvedNodeCollaboration,
    root_run_id: String,
    owner_principal_id: String,
}

/// An operator's words for a running step: `peerOperatorSteer`.
pub struct OperatorSteer {
    pub run_id: String,
    pub step_run_id: String,
    pub principal_id: String,
    pub text: String,
    pub signal: Option<AbortSignal>,
}

impl Orchestrator {
    /// The agents a run's steps may ask, under its own overrides.
    pub(super) fn agents_of(&self, rc: &RunContext) -> Rc<AgentRegistry> {
        let generation = rc.generation.borrow().clone();
        let agents = generation.map_or_else(|| self.agents.clone(), |generation| generation.agents.clone());
        let state = rc.state.borrow();
        agents.with_overrides(state.run.overrides.as_ref())
    }

    /// The node's collaboration as the run's configuration settles it, when peer collaboration is on
    /// and the node is an agent step that selects it (#373), with the scope's root and its owner.
    async fn peer_selection(&self, rc: &RunContext, node_id: &str, node: &NodeDef) -> Result<Option<PeerSelection>> {
        let Some(peers) = self.peers.get().filter(|_| feature_enabled(PEER_COLLABORATION_FLAG)) else {
            return Ok(None);
        };
        let NodeDef::Agent(node) = node else { return Ok(None) };
        let Some(collaboration) = &node.collaboration else {
            return Ok(None);
        };
        let generation = rc.generation.borrow().clone();
        let configured = match &generation {
            Some(generation) => generation.snapshot.config.collaboration.clone(),
            None => peers.options.collaboration.as_ref().and_then(|configured| configured()),
        };
        let resolved = resolve_node_collaboration(configured.as_ref(), collaboration).map_err(|errors| {
            let issues = errors
                .iter()
                .map(|issue| format!("collaboration{}: {}", issue.path, issue.message));
            let message = format!(
                "step {node_id}'s collaboration does not hold under the run's configuration: {}",
                Vec::from_iter(issues).join("; ")
            );
            let errors = errors
                .iter()
                .map(|issue| json!({ "path": issue.path, "message": issue.message }));
            OrreryError::new(ErrorCode::ConfigInvalid, message)
                .with_details(json!({ "nodeId": node_id, "errors": Vec::from_iter(errors) }))
        })?;
        // The scope is the root run's; the participant runs under its starter's `peers.use`.
        let own = rc.state.borrow().run.clone();
        let mut root_run_id = own.id.clone();
        let mut parent = own.parent_run_id.clone();
        let mut started_by = own.started_by.clone();
        for _ in 0..64 {
            let Some(id) = given(&parent) else { break };
            id.clone_into(&mut root_run_id);
            let summary = self.summary_of(&root_run_id).await?;
            parent = summary.parent_run_id;
            started_by = summary.started_by;
        }
        let owner = started_by.or(own.started_by);
        Ok(Some(PeerSelection {
            resolved,
            root_run_id,
            owner_principal_id: owner.map_or_else(|| "unattributed".to_owned(), |owner| owner.principal_id),
        }))
    }

    /// Whether `node`'s agent hands its step to another daemon (`type: orrery-daemon`, #883).
    pub(super) fn delegates_step(&self, rc: &RunContext, node: &NodeDef) -> bool {
        let NodeDef::Agent(node) = node else { return false };
        // An agent that does not resolve fails the step at its open, as ever.
        let resolved = self.agents_of(rc).resolve(&node.agent);
        resolved.is_ok_and(|resolved| resolved.agent.r#type == DAEMON_AGENT_TYPE)
    }

    /// The delegation bridge of a delegated step in a collaboration group (#376): its agent runs on
    /// another daemon, so the step registers no participant here. The delegated run's own agents join
    /// the group there and are mirrored into this scope by the session's bridge, under the step's
    /// binding. One group per delegated step: the remote's admission names one.
    pub(super) async fn peer_bridge(
        &self,
        rc: &RunContext,
        node_id: &str,
        node: &NodeDef,
    ) -> Result<Option<TurnCollaboration>> {
        if !self.delegates_step(rc, node) {
            return Ok(None);
        }
        let Some(selection) = self.peer_selection(rc, node_id, node).await? else {
            return Ok(None);
        };
        let [group] = &selection.resolved.groups[..] else {
            let message = format!(
                "step {node_id} delegates its agent to another daemon, which bridges one collaboration group; it \
                 names {}",
                selection.resolved.groups.len()
            );
            return Err(
                OrreryError::new(ErrorCode::PeerUnsupported, message).with_details(json!({ "nodeId": node_id }))
            );
        };
        Ok(Some(TurnCollaboration {
            scope: TurnCollaborationScope {
                scope_id: peer_run_scope_id(&selection.root_run_id),
                root_run_id: selection.root_run_id,
            },
            group: group.clone(),
            owner_principal_id: selection.owner_principal_id,
            limits: TurnCollaborationLimits {
                max_batch_messages: selection.resolved.limits.max_batch_messages,
                max_batch_bytes: selection.resolved.limits.max_batch_bytes,
            },
        }))
    }

    /// The peer participant of a step, when its node is an agent step that selects `collaboration` and
    /// peer collaboration is on (#373), or `None`. The configuration is the run's pinned one. A
    /// delegated step has none (`peer_bridge`).
    pub(super) async fn peer_step(
        &self,
        rc: &RunContext,
        step_run_id: &str,
        node_id: &str,
        node: &NodeDef,
    ) -> Result<Option<Rc<PeerStepParticipant>>> {
        if self.delegates_step(rc, node) {
            return Ok(None);
        }
        let selection = self.peer_selection(rc, node_id, node).await?;
        let (Some(selection), Some(peers)) = (selection, self.peers.get()) else {
            return Ok(None);
        };
        let delegation_id = {
            let state = rc.state.borrow();
            first_attempt_of(&state, &state.steps[step_run_id])
        };
        let collaboration = selection.resolved;
        let participant = peers.for_step(PeerStepInput {
            root_run_id: selection.root_run_id,
            owner_principal_id: selection.owner_principal_id,
            run_id: rc.id.clone(),
            step_run_id: step_run_id.to_owned(),
            delegation_id,
            node_id: node_id.to_owned(),
            label: node.name().unwrap_or(node_id).to_owned(),
            role: None,
            branch_key: None,
            collaboration: collaboration.clone(),
        });
        // One live delivery per step visit for a node that opted in to steering (#1854): peer steer
        // requests and an operator's guidance reach its running turns through it, bounded and audited.
        let live = collaboration.steer.then(|| {
            let target = LiveTarget {
                step_run_id: step_run_id.to_owned(),
                node_id: node_id.to_owned(),
                steer: true,
                peers: Some(participant.delivery()),
            };
            self.live_delivery(target, LiveDeliveryOptions::new(&collaboration.limits))
        });
        let held = PeerStep {
            run_id: rc.id.clone(),
            participant: participant.clone(),
            live,
        };
        self.peer_steps.borrow_mut().insert(step_run_id.to_owned(), held);
        Ok(Some(participant))
    }

    fn live_delivery(&self, target: LiveTarget, options: LiveDeliveryOptions) -> Rc<dyn LiveDelivery> {
        let own = self.this.clone();
        let options = LiveDeliveryOptions {
            clock: self.clock.clone(),
            audit: Some(Rc::new(move |entry| {
                if let Some(audit) = own.upgrade().and_then(|own| own.peer_live_audit.get()) {
                    audit(entry);
                }
            })),
            ..options
        };
        Rc::new(create_live_delivery(target, options))
    }

    /// The live delivery of the step's participant, or a person's.
    pub(super) fn live_of(
        &self,
        step_run_id: &str,
        node_id: &str,
        node: &NodeDef,
        peer: bool,
    ) -> Option<Rc<dyn LiveDelivery>> {
        let peers = self
            .peer_steps
            .borrow()
            .get(step_run_id)
            .and_then(|held| held.live.clone());
        peers.or_else(|| self.operator_live(step_run_id, node_id, node, peer))
    }

    /// The shared live delivery (#1854) for a person's words into an agent step outside any
    /// collaboration group (#1888; incubating `coordinator`): one per step visit, so `message_agent`
    /// and the app's steer reach a running turn the one way peers do, steer or checkpoint, bounded and
    /// audited, never as a second prompt. The person's approval of each message is the step's opt-in;
    /// the bounds are the steering ceilings, those peers may be given. A collaboration step keeps its
    /// peers' delivery (#1890).
    fn operator_live(
        &self,
        step_run_id: &str,
        node_id: &str,
        node: &NodeDef,
        peer: bool,
    ) -> Option<Rc<dyn LiveDelivery>> {
        if peer || !matches!(node, NodeDef::Agent(_)) || !feature_enabled("coordinator") {
            return None;
        }
        let target = LiveTarget {
            step_run_id: step_run_id.to_owned(),
            node_id: node_id.to_owned(),
            steer: true,
            peers: None,
        };
        let options = LiveDeliveryOptions {
            steers_per_step: PEER_LIMIT_CEILINGS.steers_per_step,
            steers_per_minute: PEER_LIMIT_CEILINGS.steers_per_minute,
            clock: self.clock.clone(),
            audit: None,
        };
        Some(self.live_delivery(target, options))
    }

    /// An operator's guidance into a step's running turn (#1854, protocol 2.103): through the step's
    /// live delivery, the same one its peers' steer requests take, so the bounds and the audit are
    /// shared. Only a step this process drives now whose node opted in to steering has one; any other is
    /// `RUN_STATE`, so the caller never mistakes a step elsewhere for one that refused.
    pub async fn peer_operator_steer(&self, steer: OperatorSteer) -> Result<LiveOutcome> {
        let OperatorSteer {
            run_id, step_run_id, ..
        } = steer;
        let held = {
            let steps = self.peer_steps.borrow();
            let held = steps.get(&step_run_id).filter(|held| held.run_id == run_id);
            held.map(|held| held.live.clone())
        };
        let Some(live) = held else {
            let message = format!("step {step_run_id} is not running in this daemon");
            let details = json!({ "runId": run_id, "stepRunId": step_run_id });
            return Err(OrreryError::new(ErrorCode::RunState, message).with_details(details));
        };
        let Some(live) = live else {
            return Ok(LiveOutcome::Refused(LiveRefusal {
                code: ErrorCode::NotSupported,
                reason: "the step's node did not opt in to steering (collaboration.steer)".to_owned(),
            }));
        };
        let words = LiveSource::Operator(OperatorGuidance {
            principal_id: steer.principal_id,
            text: steer.text,
            actor: None,
            route: None,
        });
        live.deliver(words, steer.signal).await
    }

    /// `peerArtifactVisible`: whether a peer participant's run may read an artifact a message names
    /// (#375, plan §2.4), by the run's own visibility rule (own, ancestors and their earlier siblings).
    /// Fails closed for a run this process does not drive now and for an artifact the run does not see;
    /// a run the sender claimed must be the artifact's own run.
    pub(super) async fn artifact_visible(
        &self,
        artifact_id: &str,
        run_id: Option<&str>,
        viewer_run_id: Option<&str>,
    ) -> bool {
        let Some(rc) = viewer_run_id.and_then(|run_id| self.live_run(run_id)) else {
            return false;
        };
        let Ok(visible) = rc.visible_artifacts().await else {
            return false;
        };
        let named = visible.values().find(|artifact| artifact.id == artifact_id);
        named.is_some_and(|artifact| run_id.is_none_or(|run_id| artifact.produced_by.run_id == run_id))
    }

    /// `peerWriteFence`: called under the mailbox journal's lock before a participant's event is
    /// written (#373). A run this process drives and whose lease it lost may not write for its
    /// participants. A run this process does not drive is not refused here (recovery closes the
    /// participants of finished runs); its live sessions are elsewhere.
    pub(super) fn write_fence(&self, run_id: &str) -> Result<()> {
        match self.live_run(run_id) {
            Some(rc) if rc.lease_lost.get() => Err(rc.ownership_lost().with_details(json!({ "runId": run_id }))),
            _ => Ok(()),
        }
    }

    /// `peerRunHolder`: who holds the run's lease now, for a participant's presence (#2254), read from
    /// the lease store. `None`: no lease, or a lapsed one, so no live process drives the run.
    pub(super) async fn run_holder(&self, run_id: &str) -> Result<PeerRunHolder> {
        let lease = self.stores.leases.get(&run_lease_resource(run_id)).await?;
        Ok(match lease {
            Some(lease) if !lapsed(&lease, self.clock.now()) => {
                if lease.holder == self.lease_holder {
                    PeerRunHolder::Here
                } else {
                    PeerRunHolder::Elsewhere
                }
            }
            _ => PeerRunHolder::None,
        })
    }

    /// `peerRunStatus`: a run's status for peer recovery (#375): finished, cancelled, missing, or to be
    /// driven again.
    pub(super) async fn run_status_for_peers(&self, run_id: &str) -> Result<PeerRunStatus> {
        match self.summary_of(run_id).await {
            Ok(summary) if summary.status == RunStatus::Cancelled => Ok(PeerRunStatus::Cancelled),
            Ok(summary) if is_terminal_status(summary.status) => Ok(PeerRunStatus::Ended),
            Ok(_) => Ok(PeerRunStatus::Live),
            Err(error) if error.is(ErrorCode::RunNotFound) => Ok(PeerRunStatus::Missing),
            Err(error) => Err(error),
        }
    }

    /// The step is tried again or its run stops here: its participant stays registered for whoever
    /// drives it next.
    pub(super) fn detach_peer_step(&self, step_run_id: &str) {
        let held = self.peer_steps.borrow_mut().shift_remove(step_run_id);
        if let Some(held) = held {
            held.participant.detach();
        }
    }

    /// Let a step's participant go (#373): the step completed or failed for good.
    pub(super) async fn close_peer_step(&self, step_run_id: &str, reason: PeerCloseReason) {
        let held = self.peer_steps.borrow_mut().shift_remove(step_run_id);
        let Some(held) = held else { return };
        if let Err(error) = held.participant.close(reason).await {
            // The journal keeps it open; the run's end or a later sweep closes it.
            let line = json!({ "stepRunId": step_run_id, "reason": reason, "error": describe_error(&error) });
            self.logger.warn("peer participant not closed", line);
        }
    }

    /// At the end of a drive of `rc`: a finished run lets every participant of its steps go; a run that
    /// paused or stopped here keeps them registered for whoever drives it next (#373).
    pub(super) async fn close_peer_steps(&self, rc: &RunContext) {
        let held: Vec<String> = {
            let steps = self.peer_steps.borrow();
            let own = steps.iter().filter(|(_, held)| held.run_id == rc.id);
            own.map(|(step_run_id, _)| step_run_id.clone()).collect()
        };
        for step_run_id in held {
            let (ended, status) = {
                let state = rc.state.borrow();
                (is_terminal(&state) && !rc.lease_lost.get(), state.run.status)
            };
            if !ended {
                self.detach_peer_step(&step_run_id);
                continue;
            }
            let reason = if status == RunStatus::Cancelled {
                PeerCloseReason::Cancelled
            } else {
                PeerCloseReason::RunEnded
            };
            self.close_peer_step(&step_run_id, reason).await;
        }
    }
}

impl PeerOrchestrator for Orchestrator {
    fn peers(&self) -> Option<Rc<PeerStepSeam>> {
        self.peers.get()
    }

    fn set_peers(&self, peers: Option<Rc<PeerStepSeam>>) {
        self.peers.set(peers);
    }
}
