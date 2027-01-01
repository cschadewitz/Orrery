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

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result};
use orrery_peers::service::{PeerAuditAction, PeerAuditFact, PeerAuthorityCheck, PeerAuthorize, PeerBindingKind};
use orrery_run::live_delivery::{LiveAuditEntry, LiveSourceKind};

use crate::audit::{AuditEvent, AuditOutcome, AuditSink, AuditTarget};
use crate::principal::{Permission, Principal, holds, is_unrestricted, workflow_allowed};
use crate::secret_use::{LoopbackAuthority, RunOwnerAuthority, clip, engine_record, owned_by};

fn refused(reason: &str) -> OrreryError {
    let mut details = JsonObject::new();
    details.insert("reason".to_owned(), Json::from(reason));
    OrreryError::new(
        ErrorCode::PeerForbidden,
        "the run's owner may not use peer collaboration now",
    )
    .with_details(details)
}

fn target(named: &[(&str, Option<&str>)]) -> AuditTarget {
    let present = named.iter().filter_map(|(name, value)| Some((*name, (*value)?)));
    present
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// `value ? { [name]: value } : {}`.
fn given(value: Option<&String>) -> Option<&str> {
    value.map(String::as_str).filter(|value| !value.is_empty())
}

/// The live-grant check: the root owner's current credentials decide, read again at every operation.
/// Refusals are audited; grants are not (the operation's own fact is).
pub fn peer_authority(authority: Rc<dyn RunOwnerAuthority>, audit: Option<Rc<dyn AuditSink>>) -> PeerAuthorize {
    Rc::new(move |check| {
        let (authority, audit) = (authority.clone(), audit.clone());
        Box::pin(async move { authorize(&*authority, audit.as_deref(), &check).await })
    })
}

async fn authorize(
    authority: &dyn RunOwnerAuthority,
    audit: Option<&dyn AuditSink>,
    check: &PeerAuthorityCheck,
) -> Result<()> {
    let deny = |principal: Option<&str>, reason: &str| {
        if let Some(audit) = audit {
            // A participant may claim no principal at all: that is no actor.
            let actor = principal.filter(|principal| !principal.is_empty());
            let mut record = engine_record(AuditEvent::PeerUse, AuditOutcome::Denied, actor);
            record.target = Some(target(&[
                ("runId", Some(&clip(&check.root_run_id))),
                ("action", Some(check.operation.as_str())),
                ("scopeId", Some(&check.scope_id)),
                ("participantId", given(check.participant_id.as_ref())),
            ]));
            record.code = Some("PEER_FORBIDDEN".to_owned());
            record.reason = Some(reason.to_owned());
            audit.record(record);
        }
        Err(refused(reason))
    };
    let root = authority.root(&check.root_run_id).await?;
    let Some(root) = root.filter(|root| root.root_run_id == check.root_run_id) else {
        return deny(None, "run root unavailable");
    };
    if check.binding == PeerBindingKind::Principal {
        // A principal participant (#1890): its own principal, never the run's owner.
        let who = check.owner_principal_id.as_str();
        let current = owned_by(authority, who);
        let able = |p: &&Principal| holds(p, Permission::PeersParticipate) && holds(p, Permission::RunsRead);
        let able: Vec<_> = current.iter().filter(able).collect();
        if able.is_empty() {
            let reason = if current.is_empty() {
                "no current grant"
            } else {
                "peers.participate not granted"
            };
            return deny(Some(who), reason);
        }
        for principal in able {
            if authority.reads(principal, &root.root_run_id).await? {
                return Ok(());
            }
        }
        return deny(Some(who), "run not visible");
    }
    let Some(owner) = authority.owner(&root.root_run_id)?.filter(|owner| !owner.is_empty()) else {
        return deny(None, "run has no recorded owner");
    };
    if owner != check.owner_principal_id {
        return deny(Some(&owner), "participant owner is not the run's owner");
    }
    if authority.verify_owner(&root.root_run_id, &owner).await.is_err() {
        return deny(Some(&owner), "run ownership is not durable");
    }
    let principals = owned_by(authority, &owner);
    let able = |p: &Principal| holds(p, Permission::PeersUse) && workflow_allowed(&p.scope, &root.workflow_id);
    if !principals.iter().any(able) {
        let reason = if principals.is_empty() {
            "no current grant"
        } else {
            "peers.use not granted"
        };
        return deny(Some(&owner), reason);
    }
    Ok(())
}

/// Loopback compatibility mode: every caller is the one local principal, which holds every owner
/// permission (`peers.use` with the flag on), and no ownership is recorded.
pub fn loopback_peer_authority(principal: Principal, audit: Option<Rc<dyn AuditSink>>) -> Result<PeerAuthorize> {
    if !is_unrestricted(&principal.scope) {
        return Err(OrreryError::plain(
            "loopback peer authority needs an unrestricted principal",
        ));
    }
    Ok(peer_authority(Rc::new(LoopbackAuthority(principal)), audit))
}

/// The peer service's facts as audit records: ids, codes and reasons, never a body.
pub fn peer_audit_sink(audit: Rc<dyn AuditSink>) -> Rc<dyn Fn(PeerAuditFact)> {
    Rc::new(move |fact| {
        let outcome = match fact.action {
            PeerAuditAction::Refused => AuditOutcome::Denied,
            _ => AuditOutcome::Succeeded,
        };
        let mut record = engine_record(AuditEvent::PeerMailbox, outcome, given(fact.principal_id.as_ref()));
        record.operation = Some(format!("peers.{}", fact.action.as_str()));
        record.target = Some(target(&[
            ("scopeId", Some(&fact.scope_id)),
            ("participantId", given(fact.participant_id.as_ref())),
            ("messageId", given(fact.message_id.as_ref())),
            ("recipients", fact.recipients.map(|count| count.to_string()).as_deref()),
        ]));
        record.code = fact.code.filter(|code| !code.is_empty());
        record.reason = fact.reason.filter(|reason| !reason.is_empty());
        audit.record(record);
    })
}

/// The orchestrator's live delivery audit (#1854) into the daemon's audit log: every attempt to
/// reach a running turn, by a peer's steer request or an operator's guidance, with ids, counts and
/// the outcome. An operator's attempt names its principal as the actor; a peer's names none (the
/// sender is on the message, whose admission was audited).
pub fn peer_live_audit_sink(audit: Rc<dyn AuditSink>) -> Rc<dyn Fn(&LiveAuditEntry)> {
    Rc::new(move |fact| {
        let outcome = match fact.outcome {
            "refused" => AuditOutcome::Denied,
            _ => AuditOutcome::Succeeded,
        };
        let (source, principal) = match fact.source {
            LiveSourceKind::Peer => ("peer", None),
            LiveSourceKind::Operator => ("operator", given(fact.principal_id.as_ref())),
        };
        let mut record = engine_record(AuditEvent::PeerMailbox, outcome, principal);
        record.operation = Some(format!("peers.steer.{source}"));
        record.target = Some(target(&[
            ("stepRunId", Some(&fact.step_run_id)),
            ("nodeId", Some(&fact.node_id)),
            ("participantId", given(fact.participant_id.as_ref())),
            ("turnId", given(fact.turn_id.as_ref())),
            ("outcome", Some(fact.outcome)),
            ("messages", Some(&fact.message_ids.len().to_string())),
            (
                "redeliveries",
                fact.redeliveries
                    .filter(|count| *count > 0)
                    .map(|count| count.to_string())
                    .as_deref(),
            ),
            ("bytes", Some(&fact.bytes.to_string())),
        ]));
        record.reason = fact.reason.clone().filter(|reason| !reason.is_empty());
        audit.record(record);
    })
}
