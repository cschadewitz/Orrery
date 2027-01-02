//! The delegation bridge over the wire (#376, protocol 2.102; experimental flag `peer-collaboration`): the
//! remote end a parent's bridge pumps against. From packages/daemon/src/delegation/peer-bridge-remote.ts.
//!
//! - **Server** ([`PeerBridgeModel`], on the daemon running the delegated run): the `peers.bridge.*`
//!   methods over this daemon's own `PeerService`, in the delegated run's tree scope. The guard has already
//!   checked `runs.control` on the run, which the parent's enrolled principal holds because it admitted it.
//!   `runs.control` is not enough to act as a mirror, because another principal may hold it too: a mirror
//!   is bound to the bridge that created it, which is its owner (the authenticated principal recorded as
//!   its `ownerPrincipalId` when `peers.bridge.mirror` registered it) and the delegated run it was mirrored
//!   for (its binding). The run itself must have been admitted with the `collaboration` admit field naming
//!   the bridged group (`run.created`), and a mirror's origin must be the parent workspace that admission
//!   recorded; any other run, group or origin is refused as an unknown mirror is (`PEER_NOT_FOUND`).
//!   `claim`, `confirm`, `release`, `send` and `close_mirror` refuse any participant that is not a
//!   registered mirror (`bridged`) of the bridged group in that scope, bound to the caller and that run,
//!   exactly as an unknown one (`PEER_NOT_FOUND`). `participants` lists no other bridge's mirrors,
//!   `counterparts` no other bridge's copies, and `mirror` refuses an origin another bridge already holds
//!   the same way, also when two bridges race to register it and the other wins. There is no separate
//!   bridge grant: the owner is the binding. Mirrors run under the caller's own `peers.use`, so the
//!   remote's grants decide what crosses, as at home.
//! - **Client** ([`RemotePeerBridgeEnd`], on the parent): a [`PeerBridgeEnd`] whose every operation is one
//!   of those calls, so the bridge pumps it like a local end. Peer refusals come back as `OrreryError`s
//!   with their peer code, so the pump tells a refusal from a transport failure.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::TurnCollaborationLimits;
use orrery_core::peers::{PeerService, bridged_peer_participant_id, is_peer_error_code, peer_run_scope_id};
use orrery_js::json::to_value;
use orrery_model::{PeerAttempt, PeerBindingStep, PeerScope, PeerScopeRun, RunCollaboration};
use orrery_protocol::{
    PEERS_BRIDGE_CLAIM_METHOD, PEERS_BRIDGE_CLOSE_MIRROR_METHOD, PEERS_BRIDGE_CONFIRM_METHOD,
    PEERS_BRIDGE_COUNTERPARTS_METHOD, PEERS_BRIDGE_MIRROR_METHOD, PEERS_BRIDGE_PARTICIPANTS_METHOD,
    PEERS_BRIDGE_RELEASE_METHOD, PEERS_BRIDGE_SEND_METHOD, PeerBridgeCaller, PeerBridgeParticipant,
    PeersBridgeClaimParams, PeersBridgeClaimResult, PeersBridgeCloseMirrorParams, PeersBridgeConfirmParams,
    PeersBridgeCounterpartsParams, PeersBridgeCounterpartsResult, PeersBridgeMirrorParams, PeersBridgeMirrorParamsOf,
    PeersBridgeMirrorResult, PeersBridgeOkResult, PeersBridgeParticipantsParams, PeersBridgeParticipantsResult,
    PeersBridgeReleaseParams, PeersBridgeSendParams, PeersBridgeSendParamsInput, PeersBridgeSendResult,
};
use orrery_schema::Parse;
use serde::Serialize;

use crate::peer_bridge::{LocalPeerBridgeEnd, PeerBridgeEnd, wire_participant};
use crate::remote_client::RemoteFault;

/// What the bridge asks of this daemon's runs, read from their logs at every call, so a restarted daemon
/// knows it as well as the one that admitted the run.
#[async_trait(?Send)]
pub trait BridgedRuns {
    /// The root of the run's tree on this daemon, or `None` for an unknown run (`RUN_NOT_FOUND`).
    async fn root_of(&self, run_id: &str) -> Result<Option<String>>;
    /// The `collaboration` a root run was admitted with (`run.created.collaboration`): the bridge serves
    /// only a run admitted into the named group, and mirrors only from the parent workspace that admission
    /// recorded.
    async fn collaboration_of(&self, root_run_id: &str) -> Result<Option<RunCollaboration>>;
}

/// The server side of the `peers.bridge.*` methods; `principal_id` is the authenticated caller.
pub struct PeerBridgeModel {
    pub service: Rc<dyn PeerService>,
    /// This daemon's workspace: what its mirrors on the parent carry as their origin.
    pub workspace_id: String,
    pub runs: Rc<dyn BridgedRuns>,
}

fn not_found() -> OrreryError {
    OrreryError::new(ErrorCode::PeerNotFound, "no such mirror in this collaboration")
}

impl PeerBridgeModel {
    /// The run tree's scope and an end over it, for one call, and what the run was admitted with.
    async fn end_for(
        &self,
        run_id: &str,
        group: &str,
        principal_id: &str,
    ) -> Result<(LocalPeerBridgeEnd, RunCollaboration)> {
        let Some(root_run_id) = self.runs.root_of(run_id).await? else {
            return Err(
                OrreryError::new(ErrorCode::RunNotFound, format!("run {run_id} not found"))
                    .with_details(json!({ "runId": run_id })),
            );
        };
        // Only a run admitted into this group is bridged; any other is refused as an unknown mirror is.
        let recorded = self.runs.collaboration_of(&root_run_id).await?;
        let recorded = recorded
            .filter(|recorded| recorded.group == group)
            .ok_or_else(not_found)?;
        let bridge = format!("bridge:{run_id}");
        let end = LocalPeerBridgeEnd {
            service: self.service.clone(),
            scope: PeerScope::Run(PeerScopeRun {
                scope_id: peer_run_scope_id(&root_run_id),
                root_run_id,
            }),
            workspace_id: self.workspace_id.clone(),
            group: group.to_owned(),
            // The binding every mirror this bridge registers for the run carries.
            binding: PeerBindingStep {
                run_id: run_id.to_owned(),
                delegation_id: bridge.clone(),
                node_id: "delegation-bridge".to_owned(),
                branch_key: None,
            },
            attempt: PeerAttempt {
                step_run_id: bridge,
                session_id: None,
                agent_id: None,
                host_id: None,
                workspace_id: None,
            },
            owner_principal_id: principal_id.to_owned(),
        };
        Ok((end, recorded))
    }

    /// `as` must be a registered mirror of the group in the run's scope, bound to this caller and run.
    async fn as_mirror(
        &self,
        run_id: &str,
        group: &str,
        r#as: &PeerBridgeCaller,
        principal_id: &str,
    ) -> Result<LocalPeerBridgeEnd> {
        let (end, _) = self.end_for(run_id, group, principal_id).await?;
        if r#as.scope_id != crate::peer_bridge::scope_id(&end.scope) {
            return Err(not_found());
        }
        let members = end.members().await?;
        let found = members
            .iter()
            .find(|member| member.participant_id == r#as.participant_id);
        if !found.is_some_and(|member| end.holds(member)) {
            return Err(not_found());
        }
        Ok(end)
    }

    /// The group's participants this caller may see: every real one, and its own mirrors only.
    pub async fn participants(
        &self,
        params: PeersBridgeParticipantsParams,
        principal_id: &str,
    ) -> Result<PeersBridgeParticipantsResult> {
        let (end, _) = self.end_for(&params.run_id, &params.group, principal_id).await?;
        let mut members = end.members().await?;
        members.retain(|member| member.bridged.is_none() || end.holds(member));
        Ok(PeersBridgeParticipantsResult {
            participants: members.into_iter().map(wire_participant).collect(),
        })
    }

    pub async fn mirror(&self, params: PeersBridgeMirrorParams, principal_id: &str) -> Result<PeersBridgeMirrorResult> {
        let (end, recorded) = self.end_for(&params.run_id, &params.group, principal_id).await?;
        // Mirrors come only from the parent workspace the run's admission recorded.
        if params.from_workspace_id != recorded.workspace_id {
            return Err(not_found());
        }
        // The same origin mirrored by another bridge (another principal, or this one for another run) is
        // that bridge's: refused as an unknown one, never re-registered or named.
        let id = bridged_peer_participant_id(
            crate::peer_bridge::scope_id(&end.scope),
            &params.from_workspace_id,
            &params.of.participant_id,
        );
        let held_by_another = async || {
            let everyone = end.everyone().await?;
            let held = everyone.iter().find(|participant| participant.participant_id == id);
            Ok::<_, OrreryError>(held.is_some_and(|held| !end.holds(held)))
        };
        if held_by_another().await? {
            return Err(not_found());
        }
        match end.mirror(params.of, &params.from_workspace_id).await {
            Ok(caller) => Ok(PeersBridgeMirrorResult { caller }),
            // Two bridges racing for one origin both pass the check above; the loser's registration
            // collides with the winner's (a refusal that names the participant). It is the winner's mirror
            // now, so the loser gets the same opaque refusal as the check gives.
            Err(error) if error.is_orrery() && is_peer_error_code(error.code()) && held_by_another().await? => {
                Err(not_found())
            }
            Err(error) => Err(error),
        }
    }

    pub async fn close_mirror(
        &self,
        params: PeersBridgeCloseMirrorParams,
        principal_id: &str,
    ) -> Result<PeersBridgeOkResult> {
        let mirror = &params.mirror;
        let end = self
            .as_mirror(&params.run_id, &params.group, mirror, principal_id)
            .await?;
        end.close_mirror(mirror).await?;
        Ok(PeersBridgeOkResult {})
    }

    pub async fn claim(&self, params: PeersBridgeClaimParams, principal_id: &str) -> Result<PeersBridgeClaimResult> {
        let end = self
            .as_mirror(&params.run_id, &params.group, &params.r#as, principal_id)
            .await?;
        let limits = TurnCollaborationLimits {
            max_batch_messages: params.max_messages,
            max_batch_bytes: params.max_bytes,
        };
        end.claim(&params.r#as, limits).await
    }

    pub async fn confirm(&self, params: PeersBridgeConfirmParams, principal_id: &str) -> Result<PeersBridgeOkResult> {
        let end = self
            .as_mirror(&params.run_id, &params.group, &params.r#as, principal_id)
            .await?;
        end.confirm(&params.r#as, &params.claim_id).await?;
        Ok(PeersBridgeOkResult {})
    }

    pub async fn release(&self, params: PeersBridgeReleaseParams, principal_id: &str) -> Result<PeersBridgeOkResult> {
        let end = self
            .as_mirror(&params.run_id, &params.group, &params.r#as, principal_id)
            .await?;
        end.release(&params.r#as, &params.claim_id, params.may_have_reached)
            .await?;
        Ok(PeersBridgeOkResult {})
    }

    pub async fn send(&self, params: PeersBridgeSendParams, principal_id: &str) -> Result<PeersBridgeSendResult> {
        let end = self
            .as_mirror(&params.run_id, &params.group, &params.r#as, principal_id)
            .await?;
        end.send(&params.r#as, params.input).await
    }

    pub async fn counterparts(
        &self,
        params: PeersBridgeCounterpartsParams,
        principal_id: &str,
    ) -> Result<PeersBridgeCounterpartsResult> {
        let (end, _) = self.end_for(&params.run_id, &params.group, principal_id).await?;
        Ok(PeersBridgeCounterpartsResult {
            pairs: within_one_answer(end.counterparts().await?),
        })
    }
}

/// The most entries one `peers.bridge.counterparts` answer holds (its schema).
const MOST_COUNTERPARTS: usize = 10_000;

/// As many `pairs` as one answer holds. Every copy keeps the entry its key has, which is all that a parent
/// before 0.12 reads. The recipients of copies whose key names none, each listed just before that entry, get
/// the room that is left. The newest are kept of both.
fn within_one_answer(pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut left_out = pairs.len().saturating_sub(MOST_COUNTERPARTS);
    let mut kept = Vec::with_capacity(pairs.len().min(MOST_COUNTERPARTS));
    let mut pairs = pairs.into_iter().peekable();
    while let Some(pair) = pairs.next() {
        let names_recipient = pairs.peek().is_some_and(|next| next.0 == pair.0);
        if names_recipient && left_out > 0 {
            left_out -= 1;
            continue;
        }
        kept.push(pair);
    }
    kept.split_off(kept.len().saturating_sub(MOST_COUNTERPARTS))
}

/// A call on the remote daemon: its result, or the remote's error.
pub type PeerBridgeCall = Rc<dyn Fn(&'static str, Json) -> LocalBoxFuture<'static, Result<Json>>>;

/// The remote end, as the parent's bridge sees it. An error whose code is a peer code becomes an
/// `OrreryError` with it (a refusal); anything else is left as it is (the pass stops and retries).
pub struct RemotePeerBridgeEnd {
    pub call: PeerBridgeCall,
    /// Every bridge call names the delegated run and the bridged group.
    pub run_id: String,
    pub group: String,
    /// The remote daemon's workspace (its `hello.identity`).
    pub workspace_id: String,
}

impl RemotePeerBridgeEnd {
    async fn ask(&self, method: &'static str, params: impl Serialize) -> Result<Json> {
        (self.call)(method, to_value(&params)).await.map_err(|error| {
            let refused = RemoteFault::of(&error).and_then(|fault| {
                let code = ErrorCode::from(fault.code.as_str());
                is_peer_error_code(&code).then(|| OrreryError::new(code, fault.to_string()))
            });
            refused.unwrap_or(error)
        })
    }
}

#[async_trait(?Send)]
impl PeerBridgeEnd for RemotePeerBridgeEnd {
    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    async fn participants(&self) -> Result<Vec<PeerBridgeParticipant>> {
        let params = PeersBridgeParticipantsParams {
            run_id: self.run_id.clone(),
            group: self.group.clone(),
        };
        let answer = self.ask(PEERS_BRIDGE_PARTICIPANTS_METHOD, params).await?;
        Ok(PeersBridgeParticipantsResult::parse(&answer)?.participants)
    }

    async fn mirror(&self, of: PeersBridgeMirrorParamsOf, from_workspace_id: &str) -> Result<PeerBridgeCaller> {
        let params = PeersBridgeMirrorParams {
            run_id: self.run_id.clone(),
            group: self.group.clone(),
            of,
            from_workspace_id: from_workspace_id.to_owned(),
        };
        let answer = self.ask(PEERS_BRIDGE_MIRROR_METHOD, params).await?;
        Ok(PeersBridgeMirrorResult::parse(&answer)?.caller)
    }

    async fn close_mirror(&self, mirror: &PeerBridgeCaller) -> Result<()> {
        let params = PeersBridgeCloseMirrorParams {
            run_id: self.run_id.clone(),
            group: self.group.clone(),
            mirror: mirror.clone(),
        };
        self.ask(PEERS_BRIDGE_CLOSE_MIRROR_METHOD, params).await?;
        Ok(())
    }

    async fn claim(&self, r#as: &PeerBridgeCaller, limits: TurnCollaborationLimits) -> Result<PeersBridgeClaimResult> {
        let params = PeersBridgeClaimParams {
            run_id: self.run_id.clone(),
            group: self.group.clone(),
            r#as: r#as.clone(),
            max_messages: limits.max_batch_messages,
            max_bytes: limits.max_batch_bytes,
        };
        let answer = self.ask(PEERS_BRIDGE_CLAIM_METHOD, params).await?;
        Ok(PeersBridgeClaimResult::parse(&answer)?)
    }

    async fn confirm(&self, r#as: &PeerBridgeCaller, claim_id: &str) -> Result<()> {
        let params = PeersBridgeConfirmParams {
            run_id: self.run_id.clone(),
            group: self.group.clone(),
            r#as: r#as.clone(),
            claim_id: claim_id.to_owned(),
        };
        self.ask(PEERS_BRIDGE_CONFIRM_METHOD, params).await?;
        Ok(())
    }

    async fn release(&self, r#as: &PeerBridgeCaller, claim_id: &str, may_have_reached: bool) -> Result<()> {
        let params = PeersBridgeReleaseParams {
            run_id: self.run_id.clone(),
            group: self.group.clone(),
            r#as: r#as.clone(),
            claim_id: claim_id.to_owned(),
            may_have_reached,
        };
        self.ask(PEERS_BRIDGE_RELEASE_METHOD, params).await?;
        Ok(())
    }

    async fn send(&self, r#as: &PeerBridgeCaller, input: PeersBridgeSendParamsInput) -> Result<PeersBridgeSendResult> {
        let params = PeersBridgeSendParams {
            run_id: self.run_id.clone(),
            group: self.group.clone(),
            r#as: r#as.clone(),
            input,
        };
        let answer = self.ask(PEERS_BRIDGE_SEND_METHOD, params).await?;
        Ok(PeersBridgeSendResult::parse(&answer)?)
    }

    async fn counterparts(&self) -> Result<Vec<(String, String)>> {
        let params = PeersBridgeCounterpartsParams {
            run_id: self.run_id.clone(),
            group: self.group.clone(),
        };
        let answer = self.ask(PEERS_BRIDGE_COUNTERPARTS_METHOD, params).await?;
        Ok(PeersBridgeCounterpartsResult::parse(&answer)?.pairs)
    }
}
