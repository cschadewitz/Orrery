//! Peer collaboration's live grant (#373, #375; experimental flag `peer-collaboration`): the
//! `authorize` the peer service asks before every participant operation, and the audit sink for
//! its facts.
//!
//! A participant runs under its scope's root run's durable owner. Each operation reads that
//! owner's credentials as they are now: one that is unrevoked, unexpired, holds `peers.use` and
//! whose workflow scope admits the root's workflow must exist. A revoked or narrowed credential
//! refuses the next operation (and the service closes the participant as `revoked`); nothing is
//! cached. The participant's own claim of an owner is checked against the durable record, never
//! believed.
//!
//! A principal participant (#1890) runs under its own principal instead: each operation reads that
//! principal's credentials as they are now, and one that is unrevoked, unexpired, holds
//! `peers.participate` and `runs.read`, and may read the scope's root run must exist. Revoking or
//! narrowing it refuses the next operation, and the service closes the participant as `revoked`.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock as _, ErrorCode, OrreryError, Result, SystemClock};
use orrery_peers::{PeerAuditAction, PeerAuditFact, PeerAuthorityCheck, PeerAuthorize, PeerBindingKind};
use orrery_run::live_delivery::{LiveAuditEntry, LiveSourceKind};
use serde_json::json;

use crate::audit::{AuditActor, AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport};
use crate::credentials::CredentialStore;
use crate::ownership::OwnershipStore;
use crate::principal::{Permission, Principal, PrincipalKind, holds, is_unrestricted, workflow_allowed};
use crate::resources::{ResourceResolver, RunAccess, RunAccessKind, RunRoot};

/// What the check reads of runs, their owners and who holds what, as they are now.
#[async_trait(?Send)]
pub trait PeerGrants {
    /// The run's root and its workflow, or `None` when its parent chain cannot be read.
    async fn root(&self, run_id: &str) -> Option<RunRoot>;
    /// The principal recorded as owning a root run.
    fn owner(&self, root_run_id: &str) -> Result<Option<String>>;
    /// Fails unless `principal_id` is the root's durable owner.
    async fn verify_owner(&self, root_run_id: &str, principal_id: &str) -> Result<()>;
    /// That principal's current authorities: unrevoked, unexpired, read now.
    fn principals(&self, principal_id: &str) -> Vec<Principal>;
    /// Whether `principal` may read the root run now (#1890, a principal participant's scope).
    async fn reads(&self, principal: &Principal, root_run_id: &str) -> Result<bool>;
}

/// The live-grant check. Refusals are audited; grants are not (the operation's own fact is).
pub fn peer_authority(grants: Rc<dyn PeerGrants>, audit: Option<Rc<dyn AuditSink>>) -> PeerAuthorize {
    Rc::new(move |check| {
        let (grants, audit) = (grants.clone(), audit.clone());
        Box::pin(async move { authorize(&*grants, audit.as_deref(), &check).await })
    })
}

async fn authorize(grants: &dyn PeerGrants, audit: Option<&dyn AuditSink>, check: &PeerAuthorityCheck) -> Result<()> {
    let deny = |principal: Option<&str>, reason: &str| Err(denied(audit, check, principal, reason));
    let Some(root) = (grants.root(&check.root_run_id).await).filter(|root| root.root_run_id == check.root_run_id)
    else {
        return deny(None, "run root unavailable");
    };
    if check.binding == PeerBindingKind::Principal {
        // A principal participant (#1890): its own principal, never the run's owner.
        let who = check.owner_principal_id.as_str();
        let current = current_of(grants, who);
        let able: Vec<_> = (current.iter())
            .filter(|p| holds(p, Permission::PeersParticipate) && holds(p, Permission::RunsRead))
            .collect();
        if able.is_empty() {
            let reason = if current.is_empty() {
                "no current grant"
            } else {
                "peers.participate not granted"
            };
            return deny(Some(who), reason);
        }
        for principal in able {
            if grants.reads(principal, &root.root_run_id).await? {
                return Ok(());
            }
        }
        return deny(Some(who), "run not visible");
    }
    let Some(owner) = grants.owner(&root.root_run_id)?.filter(|owner| !owner.is_empty()) else {
        return deny(None, "run has no recorded owner");
    };
    if owner != check.owner_principal_id {
        return deny(Some(&owner), "participant owner is not the run's owner");
    }
    if grants.verify_owner(&root.root_run_id, &owner).await.is_err() {
        return deny(Some(&owner), "run ownership is not durable");
    }
    let principals = current_of(grants, &owner);
    let granted =
        (principals.iter()).any(|p| holds(p, Permission::PeersUse) && workflow_allowed(&p.scope, &root.workflow_id));
    if !granted {
        let reason = if principals.is_empty() {
            "no current grant"
        } else {
            "peers.use not granted"
        };
        return deny(Some(&owner), reason);
    }
    Ok(())
}

fn current_of(grants: &dyn PeerGrants, id: &str) -> Vec<Principal> {
    let mut current = grants.principals(id);
    current.retain(|principal| principal.id == id);
    current
}

fn denied(
    audit: Option<&dyn AuditSink>,
    check: &PeerAuthorityCheck,
    principal: Option<&str>,
    reason: &str,
) -> OrreryError {
    if let Some(audit) = audit {
        let mut target = AuditTarget::new();
        target.insert(
            "runId".into(),
            orrery_js::string::slice(&check.root_run_id, 0, Some(200)),
        );
        target.insert("action".into(), check.operation.as_str().into());
        target.insert("scopeId".into(), check.scope_id.clone());
        name(&mut target, "participantId", check.participant_id.as_deref());
        audit.record(AuditRecord {
            actor: principal.and_then(actor),
            target: Some(target),
            code: Some(ErrorCode::PeerForbidden.as_str().into()),
            reason: Some(reason.into()),
            ..record(AuditEvent::PeerUse, AuditOutcome::Denied)
        });
    }
    OrreryError::new(
        ErrorCode::PeerForbidden,
        "the run's owner may not use peer collaboration now",
    )
    .with_details(json!({ "reason": reason }))
}

/// Token mode: the root owner's current credentials decide, read again at every operation.
pub fn credential_peer_authority(
    resolver: Rc<dyn ResourceResolver>,
    ownership: OwnershipStore,
    credentials: Rc<CredentialStore>,
    audit: Option<Rc<dyn AuditSink>>,
) -> PeerAuthorize {
    let access = RunAccess::new(resolver, ownership.clone());
    let grants = CredentialGrants {
        access,
        ownership,
        credentials,
    };
    peer_authority(Rc::new(grants), audit)
}

struct CredentialGrants {
    access: RunAccess,
    ownership: OwnershipStore,
    credentials: Rc<CredentialStore>,
}

#[async_trait(?Send)]
impl PeerGrants for CredentialGrants {
    async fn root(&self, run_id: &str) -> Option<RunRoot> {
        self.access.root(run_id).await
    }

    fn owner(&self, root_run_id: &str) -> Result<Option<String>> {
        self.ownership.owner(root_run_id)
    }

    async fn verify_owner(&self, root_run_id: &str, principal_id: &str) -> Result<()> {
        self.ownership.verify(root_run_id, principal_id).await
    }

    fn principals(&self, principal_id: &str) -> Vec<Principal> {
        self.credentials.current_for_principal(principal_id)
    }

    async fn reads(&self, principal: &Principal, root_run_id: &str) -> Result<bool> {
        self.access.allows(principal, root_run_id, RunAccessKind::Read).await
    }
}

/// Loopback compatibility mode: every caller is the one local principal, which holds every owner
/// permission (`peers.use` with the flag on), and no ownership is recorded.
pub fn loopback_peer_authority(principal: Principal, audit: Option<Rc<dyn AuditSink>>) -> Result<PeerAuthorize> {
    if !is_unrestricted(&principal.scope) {
        return Err(OrreryError::plain(
            "loopback peer authority needs an unrestricted principal",
        ));
    }
    Ok(peer_authority(Rc::new(LoopbackGrants(principal)), audit))
}

struct LoopbackGrants(Principal);

#[async_trait(?Send)]
impl PeerGrants for LoopbackGrants {
    async fn root(&self, run_id: &str) -> Option<RunRoot> {
        Some(RunRoot {
            root_run_id: run_id.to_owned(),
            workflow_id: "*".into(),
            started_by: None,
            audience_run_id: None,
        })
    }

    fn owner(&self, _root_run_id: &str) -> Result<Option<String>> {
        Ok(Some(self.0.id.clone()))
    }

    async fn verify_owner(&self, _root_run_id: &str, _principal_id: &str) -> Result<()> {
        Ok(())
    }

    fn principals(&self, _principal_id: &str) -> Vec<Principal> {
        vec![self.0.clone()]
    }

    async fn reads(&self, _principal: &Principal, _root_run_id: &str) -> Result<bool> {
        Ok(true)
    }
}

/// The peer service's facts as audit records: ids, codes and reasons, never a body.
pub fn peer_audit_sink(audit: Rc<dyn AuditSink>) -> Rc<dyn Fn(PeerAuditFact)> {
    Rc::new(move |fact| {
        let mut target = AuditTarget::new();
        target.insert("scopeId".into(), fact.scope_id.clone());
        name(&mut target, "participantId", fact.participant_id.as_deref());
        name(&mut target, "messageId", fact.message_id.as_deref());
        if let Some(recipients) = fact.recipients {
            target.insert("recipients".into(), recipients.to_string());
        }
        let outcome = if fact.action == PeerAuditAction::Refused {
            AuditOutcome::Denied
        } else {
            AuditOutcome::Succeeded
        };
        audit.record(AuditRecord {
            actor: fact.principal_id.as_deref().and_then(actor),
            operation: Some(format!("peers.{}", fact.action.as_str())),
            target: Some(target),
            code: said(fact.code.as_deref()),
            reason: said(fact.reason.as_deref()),
            ..record(AuditEvent::PeerMailbox, outcome)
        });
    })
}

/// The orchestrator's live delivery audit (#1854) into the daemon's audit log: every attempt to
/// reach a running turn, by a peer's steer request or an operator's guidance, with ids, counts and
/// the outcome. An operator's attempt names its principal as the actor; a peer's names none (the
/// sender is on the message, whose admission was audited).
pub fn peer_live_audit_sink(audit: Rc<dyn AuditSink>) -> Rc<dyn Fn(&LiveAuditEntry)> {
    Rc::new(move |fact| {
        let mut target = AuditTarget::new();
        target.insert("stepRunId".into(), fact.step_run_id.clone());
        target.insert("nodeId".into(), fact.node_id.clone());
        name(&mut target, "participantId", fact.participant_id.as_deref());
        name(&mut target, "turnId", fact.turn_id.as_deref());
        target.insert("outcome".into(), fact.outcome.into());
        target.insert("messages".into(), fact.message_ids.len().to_string());
        if let Some(redeliveries) = fact.redeliveries.filter(|count| *count != 0) {
            target.insert("redeliveries".into(), redeliveries.to_string());
        }
        target.insert("bytes".into(), fact.bytes.to_string());
        let by_operator = fact.source == LiveSourceKind::Operator;
        let source = if by_operator { "operator" } else { "peer" };
        let outcome = if fact.outcome == "refused" {
            AuditOutcome::Denied
        } else {
            AuditOutcome::Succeeded
        };
        audit.record(AuditRecord {
            actor: (fact.principal_id.as_deref()).filter(|_| by_operator).and_then(actor),
            operation: Some(format!("peers.steer.{source}")),
            target: Some(target),
            reason: said(fact.reason.as_deref()),
            ..record(AuditEvent::PeerMailbox, outcome)
        });
    })
}

fn record(event: AuditEvent, outcome: AuditOutcome) -> AuditRecord {
    AuditRecord::new(SystemClock.iso_now(), event, AuditTransport::Engine, outcome)
}

fn said(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.is_empty()).map(str::to_owned)
}

fn actor(principal: &str) -> Option<AuditActor> {
    (!principal.is_empty()).then(|| AuditActor {
        principal: principal.to_owned(),
        kind: PrincipalKind::Credential,
        credential: None,
    })
}

fn name(target: &mut AuditTarget, key: &str, id: Option<&str>) {
    if let Some(id) = said(id) {
        target.insert(key.to_owned(), id);
    }
}
