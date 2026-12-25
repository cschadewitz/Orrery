//! Peer collaboration's live grant (#373, #375): a participant operation goes ahead only while the
//! scope's root run's durable owner holds a current credential with `peers.use` whose scope admits
//! the root's workflow. Read again at every operation; refusals and mailbox facts are audited with
//! ids only. Synthetic credentials and runs only.
//!
//! `packages/daemon/test/peers-authority-375.test.ts`, and what `peer_authority.rs` decides and records
//! besides: a principal participant (#1890) and live delivery (#1854).

use std::rc::Rc;

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::peer_authority::{loopback_peer_authority, peer_audit_sink, peer_authority, peer_live_audit_sink};
use orrery_auth::principal::{
    Grant, Permission, Principal, ResourceScope, RunScope, every_capability, local_principal, unrestricted,
};
use orrery_base::{Clock, ErrorCode, Json, Result, SystemClock, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::peers::*;
use orrery_js::json::stringify;
use orrery_model::*;
use orrery_peers::service::{PeerAuditAction, PeerAuditFact, PeerAuthorityCheck, PeerAuthorize, PeerBindingKind};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions, PeerOperation};
use orrery_run::live_delivery::{LiveAuditEntry, LiveSourceKind};
use orrery_store::InMemoryMailboxJournal;
use pretty_assertions::assert_eq;

use crate::support::{TokenMode, reasons, records, refusal, run};

fn check() -> PeerAuthorityCheck {
    PeerAuthorityCheck {
        operation: PeerOperation::Send,
        scope_id: peer_run_scope_id("root"),
        root_run_id: "root".to_owned(),
        owner_principal_id: "casey".to_owned(),
        participant_id: Some("ppt_X".to_owned()),
        binding: PeerBindingKind::Step,
    }
}

fn forbidden(reason: &str) -> Json {
    json!({
        "code": "PEER_FORBIDDEN",
        "message": "the run's owner may not use peer collaboration now",
        "details": { "reason": reason },
    })
}

struct Fixture {
    mode: TokenMode,
    authorize: PeerAuthorize,
    _on: OnlyFeatures,
}

impl Fixture {
    /// `root` is `casey`'s.
    fn new() -> Self {
        Self::with(&["peer-collaboration"])
    }

    fn with(features: &[&str]) -> Self {
        let on = only_features(features);
        let mode = TokenMode::new("team", Rc::new(SystemClock));
        mode.ownership.record("root", "casey").unwrap();
        Fixture {
            authorize: peer_authority(mode.authority.clone(), Some(mode.audit.clone())),
            mode,
            _on: on,
        }
    }

    /// Issues `principal` a credential and answers its id.
    async fn issue(&self, principal: &str, permissions: &[Permission], scope: ResourceScope) -> String {
        let options = IssueOptions {
            principal: principal.to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(scope),
            ..IssueOptions::default()
        };
        self.mode.credentials.issue(options).await.unwrap().credential.id
    }

    async fn ask(&self, check: PeerAuthorityCheck) -> Result<()> {
        (self.authorize)(check).await
    }
}

fn only(workflow: &str, runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: Grant::Only(vec![workflow.to_owned()]),
        runs,
        plans: None,
    }
}

const PEERS: &[Permission] = &[Permission::RunsRead, Permission::PeersUse];

#[test]
fn allows_the_root_owners_current_peers_use_and_refuses_once_it_is_revoked() {
    run(async {
        let f = Fixture::new();
        let id = f.issue("casey", PEERS, unrestricted()).await;
        f.ask(check()).await.unwrap();
        assert!(f.mode.audit.records.borrow().is_empty());
        f.mode.credentials.revoke(&id).await.unwrap();
        assert_eq!(refusal(f.ask(check()).await), forbidden("no current grant"));
        assert_eq!(
            records(&f.mode.audit),
            [json!({
                "event": "peer.use",
                "transport": "engine",
                "actor": { "principal": "casey", "kind": "credential" },
                "target": {
                    "runId": "root",
                    "action": "send",
                    "scopeId": peer_run_scope_id("root"),
                    "participantId": "ppt_X",
                },
                "outcome": "denied",
                "code": "PEER_FORBIDDEN",
                "reason": "no current grant",
            })]
        );
    });
}

#[test]
fn refuses_without_peers_use_outside_the_workflow_scope_an_unowned_root_and_a_claim_of_another_owner() {
    run(async {
        let f = Fixture::new();
        let starter = &[Permission::RunsRead, Permission::RunsStart];
        f.issue("casey", starter, unrestricted()).await;
        assert_eq!(refusal(f.ask(check()).await), forbidden("peers.use not granted"));
        f.issue("casey", PEERS, only("other", RunScope::All)).await;
        assert_eq!(refusal(f.ask(check()).await), forbidden("peers.use not granted"));
        let of_run = |run_id: &str| PeerAuthorityCheck {
            root_run_id: run_id.to_owned(),
            ..check()
        };
        assert_eq!(
            refusal(f.ask(of_run("orphan")).await),
            forbidden("run has no recorded owner")
        );
        f.issue("casey", PEERS, unrestricted()).await;
        f.ask(check()).await.unwrap();
        let claimed = PeerAuthorityCheck {
            owner_principal_id: "mallory".to_owned(),
            ..check()
        };
        assert_eq!(
            refusal(f.ask(claimed).await),
            forbidden("participant owner is not the run's owner")
        );
        // A child is no root, and neither is a run that is not there.
        for run_id in ["child", "missing"] {
            assert_eq!(refusal(f.ask(of_run(run_id)).await), forbidden("run root unavailable"));
        }
        assert_eq!(
            reasons(&f.mode.audit),
            [
                "peers.use not granted",
                "peers.use not granted",
                "run has no recorded owner",
                "participant owner is not the run's owner",
                "run root unavailable",
                "run root unavailable",
            ]
        );
        // The owner on record is the one named, and nobody where there is none.
        let actors: Vec<_> = records(&f.mode.audit)
            .iter()
            .map(|record| record["actor"]["principal"].clone())
            .collect();
        assert_eq!(
            actors,
            [
                json!("casey"),
                json!("casey"),
                Json::Null,
                json!("casey"),
                Json::Null,
                Json::Null
            ]
        );
    });
}

#[test]
fn refuses_while_the_runs_ownership_is_not_on_disk() {
    run(async {
        let _on = only_features(&["peer-collaboration"]);
        let dir = tempfile::tempdir().unwrap();
        let ownership = OwnershipStore::open(dir.path().join("ownership.json")).unwrap();
        let mode = TokenMode::owned_in(ownership, "team", Rc::new(SystemClock));
        let authorize = peer_authority(mode.authority.clone(), Some(mode.audit.clone()));
        mode.ownership.record("root", "casey").unwrap();
        assert_eq!(
            refusal(authorize(check()).await),
            forbidden("run ownership is not durable")
        );
        assert_eq!(reasons(&mode.audit), ["run ownership is not durable"]);
    });
}

fn registration(name: &str) -> PeerRegistration {
    PeerRegistration {
        scope: PeerScope::Run(PeerScopeRun {
            scope_id: peer_run_scope_id("root"),
            root_run_id: "root".to_owned(),
        }),
        binding: PeerBinding::Step(PeerBindingStep::new(
            "child".to_owned(),
            format!("step_{name}"),
            name.to_owned(),
        )),
        groups: vec!["build-team".to_owned()],
        role: None,
        label: name.to_owned(),
        owner_principal_id: "casey".to_owned(),
        attempt: PeerAttempt::new(format!("step_{name}")),
        can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
        delivery_mode: PeerDeliveryMode::Tools,
        steer: false,
        inbox_turns: 1,
        bridged: None,
        limits: None,
        max_participants: None,
    }
}

#[test]
fn closes_the_participant_through_the_service_when_the_owners_grant_goes_and_audits_ids_only() {
    run(async {
        let f = Fixture::new();
        let id = f.issue("casey", PEERS, unrestricted()).await;
        let clock: Rc<dyn Clock> = Rc::new(SystemClock);
        let service = JournalPeerService::new(JournalPeerServiceOptions {
            authorize: Some(f.authorize.clone()),
            audit: Some(peer_audit_sink(f.mode.audit.clone())),
            ..JournalPeerServiceOptions::new(Rc::new(InMemoryMailboxJournal::new(clock)))
        });
        let join = async |name: &str| {
            let participant = service.register(registration(name)).await.unwrap();
            PeerCaller {
                scope_id: participant.scope_id,
                participant_id: participant.participant_id,
                generation: participant.generation,
            }
        };
        let a = join("api").await;
        let b = join("web").await;
        let message = PeerSendInput {
            to: vec![b.participant_id.clone()],
            body: "a secret body".to_owned(),
            idempotency_key: "k".to_owned(),
            ..PeerSendInput::default()
        };
        let sent = service.send(&a, message).await.unwrap();
        f.mode.credentials.revoke(&id).await.unwrap();
        let claimed = service.claim(&b, PeerClaimOptions::via(PeerDeliveredVia::Tools)).await;
        assert!(claimed.unwrap_err().is(ErrorCode::PeerForbidden));
        let log = records(&f.mode.audit);
        let mailbox: Vec<_> = log.iter().filter(|record| record["event"] == "peer.mailbox").collect();
        assert_eq!(
            mailbox,
            [
                &json!({
                    "event": "peer.mailbox",
                    "transport": "engine",
                    "operation": "peers.admitted",
                    "target": {
                        "scopeId": a.scope_id,
                        "participantId": a.participant_id,
                        "messageId": sent.message_id,
                        "recipients": "1",
                    },
                    "outcome": "succeeded",
                }),
                &json!({
                    "event": "peer.mailbox",
                    "transport": "engine",
                    "actor": { "principal": "casey", "kind": "credential" },
                    "operation": "peers.revoked",
                    "target": { "scopeId": b.scope_id, "participantId": b.participant_id },
                    "outcome": "succeeded",
                    "reason": "peers.use no longer granted",
                }),
            ]
        );
        assert!(!stringify(&log).contains("secret body"));
    });
}

#[test]
fn allows_everything_in_loopback_mode_for_an_unrestricted_principal_that_holds_peers_use() {
    run(async {
        let _on = only_features(&["peer-collaboration"]);
        let principal = Principal {
            permissions: PEERS.iter().copied().collect(),
            scope: unrestricted(),
            secrets: Some(Grant::All),
            capabilities: Some(every_capability()),
            ..local_principal()
        };
        let own = || PeerAuthorityCheck {
            owner_principal_id: "local-unauthenticated".to_owned(),
            ..check()
        };
        loopback_peer_authority(principal.clone(), None).unwrap()(own())
            .await
            .unwrap();
        // Nothing else is granted for it: without the permission it is refused, and recorded.
        let audit: Rc<MemoryAuditSink> = Rc::default();
        let without = Principal {
            permissions: [Permission::RunsRead].into_iter().collect(),
            ..principal.clone()
        };
        let refused = loopback_peer_authority(without, Some(audit.clone())).unwrap()(own()).await;
        assert_eq!(refusal(refused), forbidden("peers.use not granted"));
        assert_eq!(reasons(&audit), ["peers.use not granted"]);
        let narrowed = Principal {
            scope: only("team", RunScope::All),
            ..principal
        };
        let Err(refused) = loopback_peer_authority(narrowed, None) else {
            panic!("not refused")
        };
        assert_eq!(
            refused.message(),
            "loopback peer authority needs an unrestricted principal"
        );
    });
}

/// #1890: such a participant's `owner_principal_id` is its own principal, never the run's owner.
#[test]
fn a_principal_participant_needs_its_own_current_grant_and_sight_of_the_run() {
    run(async {
        let f = Fixture::with(&["peer-collaboration", "coordinator"]);
        let participates = &[Permission::RunsRead, Permission::PeersParticipate];
        let of = |principal: &str| PeerAuthorityCheck {
            owner_principal_id: principal.to_owned(),
            binding: PeerBindingKind::Principal,
            ..check()
        };
        // The run's owner holds `peers.use`, which is another grant.
        f.issue("casey", PEERS, unrestricted()).await;
        assert_eq!(
            refusal(f.ask(of("casey")).await),
            forbidden("peers.participate not granted")
        );
        assert_eq!(refusal(f.ask(of("robin")).await), forbidden("no current grant"));
        f.issue("robin", &[Permission::PeersParticipate], unrestricted()).await;
        assert_eq!(
            refusal(f.ask(of("robin")).await),
            forbidden("peers.participate not granted")
        );
        f.issue("robin", participates, only("team", RunScope::Owned)).await;
        assert_eq!(refusal(f.ask(of("robin")).await), forbidden("run not visible"));
        // One of its credentials that may read the run is enough.
        let id = f.issue("robin", participates, only("team", RunScope::All)).await;
        f.ask(of("robin")).await.unwrap();
        f.mode.credentials.revoke(&id).await.unwrap();
        assert_eq!(refusal(f.ask(of("robin")).await), forbidden("run not visible"));
        // A claim of no principal at all names no actor.
        assert_eq!(refusal(f.ask(of("")).await), forbidden("no current grant"));
        let log = records(&f.mode.audit);
        assert_eq!(log.len(), 6);
        assert_eq!(log[4]["actor"], json!({ "principal": "robin", "kind": "credential" }));
        assert_eq!(log[5].get("actor"), None);
    });
}

#[test]
fn records_a_refused_message_and_an_operators_cancel_with_the_code_the_reason_and_the_principal() {
    let audit: Rc<MemoryAuditSink> = Rc::default();
    let sink = peer_audit_sink(audit.clone());
    let fact = |action| PeerAuditFact {
        action,
        scope_id: "scope".to_owned(),
        participant_id: None,
        message_id: None,
        recipients: None,
        code: None,
        reason: None,
        principal_id: None,
    };
    sink(PeerAuditFact {
        recipients: Some(0),
        code: Some("PEER_LIMIT".to_owned()),
        reason: Some("maxPending".to_owned()),
        ..fact(PeerAuditAction::Refused)
    });
    sink(PeerAuditFact {
        message_id: Some("msg_1".to_owned()),
        principal_id: Some("casey".to_owned()),
        ..fact(PeerAuditAction::Cancelled)
    });
    assert_eq!(
        records(&audit),
        [
            json!({
                "event": "peer.mailbox",
                "transport": "engine",
                "operation": "peers.refused",
                "target": { "scopeId": "scope", "recipients": "0" },
                "outcome": "denied",
                "code": "PEER_LIMIT",
                "reason": "maxPending",
            }),
            json!({
                "event": "peer.mailbox",
                "transport": "engine",
                "actor": { "principal": "casey", "kind": "credential" },
                "operation": "peers.cancelled",
                "target": { "scopeId": "scope", "messageId": "msg_1" },
                "outcome": "succeeded",
            }),
        ]
    );
}

#[test]
fn records_every_attempt_to_reach_a_running_turn_and_names_only_an_operator_as_its_actor() {
    let audit: Rc<MemoryAuditSink> = Rc::default();
    let sink = peer_live_audit_sink(audit.clone());
    let steered = LiveAuditEntry {
        step_run_id: "step_1".to_owned(),
        node_id: "work".to_owned(),
        source: LiveSourceKind::Peer,
        principal_id: Some("casey".to_owned()),
        participant_id: Some("ppt_X".to_owned()),
        turn_id: Some("turn_1".to_owned()),
        outcome: "steered",
        reason: None,
        message_ids: vec!["msg_1".to_owned(), "msg_2".to_owned()],
        redeliveries: Some(1),
        bytes: 12,
    };
    sink(&steered);
    sink(&LiveAuditEntry {
        source: LiveSourceKind::Operator,
        participant_id: None,
        turn_id: None,
        outcome: "refused",
        reason: Some("no turn is running".to_owned()),
        message_ids: Vec::new(),
        redeliveries: Some(0),
        bytes: 0,
        ..steered
    });
    assert_eq!(
        records(&audit),
        [
            json!({
                "event": "peer.mailbox",
                "transport": "engine",
                "operation": "peers.steer.peer",
                "target": {
                    "stepRunId": "step_1",
                    "nodeId": "work",
                    "participantId": "ppt_X",
                    "turnId": "turn_1",
                    "outcome": "steered",
                    "messages": "2",
                    "redeliveries": "1",
                    "bytes": "12",
                },
                "outcome": "succeeded",
            }),
            json!({
                "event": "peer.mailbox",
                "transport": "engine",
                "actor": { "principal": "casey", "kind": "credential" },
                "operation": "peers.steer.operator",
                "target": {
                    "stepRunId": "step_1",
                    "nodeId": "work",
                    "outcome": "refused",
                    "messages": "0",
                    "bytes": "0",
                },
                "outcome": "denied",
                "reason": "no turn is running",
            }),
        ]
    );
}
