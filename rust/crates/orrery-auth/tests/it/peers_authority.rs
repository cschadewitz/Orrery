//! packages/daemon/test/peers-authority-375.test.ts, and the audit half of
//! peers-wiring-integration.test.ts.
//!
//! Peer collaboration's live grant (#373, #375): a participant operation goes ahead only while the
//! scope's root run's durable owner holds a current credential with `peers.use` whose scope admits
//! the root's workflow. Read again at every operation; refusals and mailbox facts are audited with
//! ids only. Synthetic credentials and runs only.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::{AuditEvent, AuditOutcome, AuditRecord, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::peer_authority::{loopback_peer_authority, peer_audit_sink, peer_authority, peer_live_audit_sink};
use orrery_auth::principal::{
    Grant, Permission, Principal, PrincipalKind, ResourceScope, RunScope, every_capability, unrestricted,
};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::secret_use::CredentialAuthority;
use orrery_base::{ErrorCode, Result, system_clock};
use orrery_core::peers::{
    PeerCaller, PeerClaimOptions, PeerRegistration, PeerSendInput, PeerService, peer_run_scope_id,
};
use orrery_model::features::only_features;
use orrery_model::{
    PeerAction, PeerAttempt, PeerBinding, PeerBindingStep, PeerDeliveredVia, PeerDeliveryMode, PeerScope, PeerScopeRun,
};
use orrery_peers::{
    JournalPeerService, JournalPeerServiceOptions, PeerAuthorityCheck, PeerAuthorize, PeerBindingKind, PeerOperation,
};
use orrery_run::live_delivery::{LiveAuditEntry, LiveSourceKind};
use orrery_store::InMemoryMailboxJournal;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::support::{reasons, run};

fn check() -> PeerAuthorityCheck {
    PeerAuthorityCheck {
        operation: PeerOperation::Send,
        scope_id: peer_run_scope_id("root"),
        root_run_id: "root".into(),
        owner_principal_id: "casey".into(),
        participant_id: Some("ppt_X".into()),
        binding: PeerBindingKind::Step,
    }
}

/// `root` and `orphan` are root runs of `team`; `child` is a run of a step of `root`.
struct Runs;

#[async_trait(?Send)]
impl ResourceResolver for Runs {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let facts = |workflow: &str, parent: Option<&str>| {
            Some(RunFacts {
                workflow_id: workflow.into(),
                parent_run_id: parent.map(str::to_owned),
                ..RunFacts::default()
            })
        };
        Ok(match run_id {
            "root" | "orphan" => facts("team", None),
            "child" => facts("team::n", Some("root")),
            _ => None,
        })
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        true
    }
}

struct Fixture {
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    audit: Rc<MemoryAuditSink>,
    authorize: PeerAuthorize,
}

impl Fixture {
    fn new() -> Fixture {
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let ownership = OwnershipStore::in_memory();
        let audit = Rc::new(MemoryAuditSink::default());
        let authority = CredentialAuthority::new(Rc::new(Runs), ownership.clone(), credentials.clone());
        let authorize = peer_authority(authority, Some(audit.clone()));
        Fixture {
            credentials,
            ownership,
            audit,
            authorize,
        }
    }

    async fn issue(&self, principal: &str, permissions: &[Permission], scope: ResourceScope) -> Issued {
        let options = IssueOptions {
            principal: principal.into(),
            permissions: Some(permissions.to_vec()),
            scope: Some(scope),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap()
    }

    async fn refused(&self, check: PeerAuthorityCheck) {
        let error = (self.authorize)(check).await.unwrap_err();
        assert!(error.is(ErrorCode::PeerForbidden), "{error:?}");
    }
}

const MAY: &[Permission] = &[Permission::RunsRead, Permission::PeersUse];

#[test]
fn allows_the_root_owners_current_peers_use_and_refuses_once_it_is_revoked() {
    let _on = only_features(&["peer-collaboration"]);
    run(async {
        let f = Fixture::new();
        f.ownership.record("root", "casey").unwrap();
        let issued = f.issue("casey", MAY, unrestricted()).await;
        (f.authorize)(check()).await.unwrap();
        assert_eq!(*f.audit.records.borrow(), []);
        f.credentials.revoke(&issued.credential.id).await.unwrap();
        f.refused(check()).await;
        let records = f.audit.records.borrow();
        let [record] = records.as_slice() else {
            panic!("{records:?}")
        };
        assert_eq!(record.event, AuditEvent::PeerUse);
        assert_eq!(record.outcome, AuditOutcome::Denied);
        assert_eq!(record.actor.as_ref().unwrap().principal, "casey");
        assert_eq!(record.reason.as_deref(), Some("no current grant"));
        assert_eq!(
            orrery_js::json::to_value(&record.target),
            json!({ "runId": "root", "action": "send", "scopeId": peer_run_scope_id("root"), "participantId": "ppt_X" })
        );
    });
}

#[test]
fn refuses_without_peers_use_outside_the_credentials_workflow_scope_an_unowned_root_and_a_claim_of_another_owner() {
    let _on = only_features(&["peer-collaboration"]);
    run(async {
        let f = Fixture::new();
        f.ownership.record("root", "casey").unwrap();
        let starts = [Permission::RunsRead, Permission::RunsStart];
        f.issue("casey", &starts, unrestricted()).await;
        f.refused(check()).await;
        let elsewhere = ResourceScope {
            workflows: Grant::Only(vec!["other".into()]),
            runs: RunScope::All,
            plans: None,
        };
        f.issue("casey", MAY, elsewhere).await;
        f.refused(check()).await;
        let orphan = PeerAuthorityCheck {
            root_run_id: "orphan".into(),
            ..check()
        };
        f.refused(orphan).await;
        f.issue("casey", MAY, unrestricted()).await;
        (f.authorize)(check()).await.unwrap();
        let mallory = PeerAuthorityCheck {
            owner_principal_id: "mallory".into(),
            ..check()
        };
        f.refused(mallory).await;
        assert_eq!(
            reasons(&f.audit),
            [
                "peers.use not granted",
                "peers.use not granted",
                "run has no recorded owner",
                "participant owner is not the run's owner",
            ]
        );
    });
}

#[test]
fn a_run_that_is_not_a_root_or_that_nobody_knows_is_refused() {
    let _on = only_features(&["peer-collaboration"]);
    run(async {
        let f = Fixture::new();
        f.ownership.record("child", "casey").unwrap();
        f.issue("casey", MAY, unrestricted()).await;
        for root in ["child", "nowhere"] {
            let other = PeerAuthorityCheck {
                root_run_id: root.into(),
                ..check()
            };
            f.refused(other).await;
        }
        assert_eq!(reasons(&f.audit), ["run root unavailable", "run root unavailable"]);
    });
}

/// A principal participant (#1890) runs under its own grant, whoever owns the run.
#[test]
fn a_principal_participant_needs_peers_participate_runs_read_and_the_run_in_its_scope() {
    let _on = only_features(&["peer-collaboration", "coordinator"]);
    run(async {
        let f = Fixture::new();
        f.ownership.record("root", "casey").unwrap();
        let thread = || PeerAuthorityCheck {
            owner_principal_id: "helper".into(),
            binding: PeerBindingKind::Principal,
            ..check()
        };
        f.refused(thread()).await;
        f.issue("helper", MAY, unrestricted()).await;
        f.refused(thread()).await;
        let participates = [Permission::RunsRead, Permission::PeersParticipate];
        let own = ResourceScope {
            workflows: Grant::All,
            runs: RunScope::Owned,
            plans: None,
        };
        f.issue("helper", &participates, own).await;
        f.refused(thread()).await;
        assert_eq!(
            reasons(&f.audit),
            ["no current grant", "peers.participate not granted", "run not visible"]
        );
        f.issue("helper", &participates, unrestricted()).await;
        (f.authorize)(thread()).await.unwrap();
    });
}

fn registration(name: &str) -> PeerRegistration {
    PeerRegistration {
        scope: PeerScope::Run(PeerScopeRun {
            scope_id: peer_run_scope_id("root"),
            root_run_id: "root".into(),
        }),
        binding: PeerBinding::Step(PeerBindingStep::new(
            "child".into(),
            format!("step_{name}"),
            name.into(),
        )),
        groups: vec!["build-team".into()],
        role: None,
        label: name.into(),
        owner_principal_id: "casey".into(),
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
    let _on = only_features(&["peer-collaboration"]);
    run(async {
        let f = Fixture::new();
        f.ownership.record("root", "casey").unwrap();
        let issued = f.issue("casey", MAY, unrestricted()).await;
        let service = JournalPeerService::new(JournalPeerServiceOptions {
            authorize: Some(f.authorize.clone()),
            audit: Some(peer_audit_sink(f.audit.clone())),
            ..JournalPeerServiceOptions::new(Rc::new(InMemoryMailboxJournal::new(system_clock())))
        });
        let join = async |name: &str| {
            let joined = service.register(registration(name)).await.unwrap();
            PeerCaller {
                scope_id: joined.scope_id,
                participant_id: joined.participant_id,
                generation: joined.generation,
            }
        };
        let (a, b) = (join("api").await, join("web").await);
        let message = PeerSendInput {
            to: vec![b.participant_id.clone()],
            body: "a secret body".into(),
            kind: None,
            priority: None,
            intent: None,
            in_reply_to: None,
            thread_id: None,
            artifact_refs: Vec::new(),
            idempotency_key: "k".into(),
        };
        service.send(&a, message).await.unwrap();
        f.credentials.revoke(&issued.credential.id).await.unwrap();
        let claimed = service.claim(&b, PeerClaimOptions::via(PeerDeliveredVia::Tools)).await;
        assert!(claimed.is_err());
        let records = f.audit.records.borrow();
        let mailbox: Vec<_> = (records.iter())
            .filter(|record| record.event == AuditEvent::PeerMailbox)
            .map(|record| {
                let who = record.target.as_ref().unwrap()["participantId"].clone();
                (record.operation.as_deref().unwrap(), record.outcome, who)
            })
            .collect();
        assert_eq!(
            mailbox,
            [
                ("peers.admitted", AuditOutcome::Succeeded, a.participant_id),
                ("peers.revoked", AuditOutcome::Succeeded, b.participant_id),
            ]
        );
        assert!(!orrery_js::json::stringify(&*records).contains("secret body"));
    });
}

fn local(scope: ResourceScope) -> Principal {
    Principal {
        id: "local-unauthenticated".into(),
        kind: PrincipalKind::Local,
        credential_id: None,
        permissions: MAY.iter().copied().collect(),
        scope,
        secrets: Some(Grant::All),
        capabilities: Some(every_capability()),
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

#[test]
fn allows_everything_in_loopback_mode_for_an_unrestricted_principal_that_holds_peers_use() {
    let _on = only_features(&["peer-collaboration"]);
    run(async {
        let authorize = loopback_peer_authority(local(unrestricted()), None).unwrap();
        let mine = PeerAuthorityCheck {
            owner_principal_id: "local-unauthenticated".into(),
            ..check()
        };
        authorize(mine).await.unwrap();
        let narrowed = ResourceScope {
            runs: RunScope::Owned,
            ..unrestricted()
        };
        let refused = loopback_peer_authority(local(narrowed), None).err().unwrap();
        assert_eq!(
            refused.message(),
            "loopback peer authority needs an unrestricted principal"
        );
    });
}

/// `peerLiveAuditSink`
#[test]
fn records_an_operators_attempt_under_its_principal_and_a_peers_without_one_never_the_text() {
    let audit = Rc::new(MemoryAuditSink::default());
    let sink = peer_live_audit_sink(audit.clone());
    let attempt = |source, outcome| LiveAuditEntry {
        step_run_id: "step_1".into(),
        node_id: "work".into(),
        source,
        principal_id: None,
        participant_id: None,
        turn_id: None,
        outcome,
        reason: None,
        message_ids: Vec::new(),
        redeliveries: None,
        bytes: 0,
    };
    sink(&LiveAuditEntry {
        principal_id: Some("op".into()),
        turn_id: Some("t1".into()),
        bytes: 12,
        ..attempt(LiveSourceKind::Operator, "steered")
    });
    sink(&LiveAuditEntry {
        participant_id: Some("ppt_1".into()),
        reason: Some("no turn is running".into()),
        message_ids: vec!["msg_1".into(), "msg_2".into()],
        redeliveries: Some(1),
        ..attempt(LiveSourceKind::Peer, "queued-for-checkpoint")
    });
    sink(&attempt(LiveSourceKind::Operator, "refused"));
    let records = audit.records.borrow();
    let written = |record: &AuditRecord| {
        let mut line = orrery_js::json::to_value(record);
        line.as_object_mut().unwrap().shift_remove("at").unwrap();
        line
    };
    assert_eq!(
        records.iter().map(written).collect::<Vec<_>>(),
        [
            json!({
                "event": "peer.mailbox", "transport": "engine", "operation": "peers.steer.operator",
                "actor": { "principal": "op", "kind": "credential" },
                "target": {
                    "stepRunId": "step_1", "nodeId": "work", "turnId": "t1",
                    "outcome": "steered", "messages": "0", "bytes": "12",
                },
                "outcome": "succeeded",
            }),
            json!({
                "event": "peer.mailbox", "transport": "engine", "operation": "peers.steer.peer",
                "target": {
                    "stepRunId": "step_1", "nodeId": "work", "participantId": "ppt_1",
                    "outcome": "queued-for-checkpoint", "messages": "2", "redeliveries": "1", "bytes": "0",
                },
                "outcome": "succeeded", "reason": "no turn is running",
            }),
            json!({
                "event": "peer.mailbox", "transport": "engine", "operation": "peers.steer.operator",
                "target": { "stepRunId": "step_1", "nodeId": "work", "outcome": "refused", "messages": "0", "bytes": "0" },
                "outcome": "denied",
            }),
        ]
    );
}
