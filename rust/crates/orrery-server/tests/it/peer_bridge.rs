//! `packages/daemon/test/peers-bridge-wire-376.test.ts`: the delegation bridge over the wire (#376, protocol
//! 2.102), a parent's bridge pumping a real daemon's `peers.bridge.*` methods for the delegated run. What
//! the model itself decides (whose mirror is whose, two controllers racing for one) is tested beside it, in
//! orrery-delegation. Synthetic credentials and ids only.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::engine::EngineSource;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, TurnCollaborationLimits};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::features::only_features;
use orrery_core::peers::{
    PeerCaller, PeerClaimOptions, PeerHandedMessage, PeerRegistration, PeerSendInput, PeerService,
    derived_peer_idempotency_key, peer_run_scope_id,
};
use orrery_core::template::TemplateRegistry;
use orrery_delegation::peer_bridge::{LocalPeerBridgeEnd, PeerBridge};
use orrery_delegation::peer_bridge_remote::RemotePeerBridgeEnd;
use orrery_delegation::remote_client::RemoteFault;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::from_value;
use orrery_model::{
    PeerAction, PeerAttempt, PeerBinding, PeerBindingStep, PeerDeliveredVia, PeerDeliveryMode, PeerParticipant,
    PeerScope, PeerScopeRun,
};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions};
use orrery_protocol::{DaemonCapability, ProtocolError};
use orrery_reads::read_model::ReadModel;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, peer_bridge, start_daemon};
use orrery_store::{InMemoryMailboxJournal, memory_stores};
use pretty_assertions::assert_eq;

use crate::support::{hello, request, rpc_as, run};

const GROUP: &str = "build";
const HOME_ROOT: &str = "run-home";
const DELEGATED: &str = "run-delegated";
const OTHER: &str = "run-other";
const NOBODY: &str = "ppt_0000000000000000000000000Z";
const LIMITS: TurnCollaborationLimits = TurnCollaborationLimits {
    max_batch_messages: 16,
    max_batch_bytes: 65_536,
};
/// In the order `hello.methods` has them.
const METHODS: [&str; 8] = [
    "peers.bridge.participants",
    "peers.bridge.mirror",
    "peers.bridge.closeMirror",
    "peers.bridge.claim",
    "peers.bridge.confirm",
    "peers.bridge.release",
    "peers.bridge.send",
    "peers.bridge.counterparts",
];

/// Nothing here opens a session.
struct NoSessions;

#[async_trait(?Send)]
impl SessionFactory for NoSessions {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("no sessions here"))
    }
}

/// One side's scope, its peer service and one participant in the group.
struct Side {
    service: Rc<JournalPeerService>,
    root: &'static str,
    participant: PeerCaller,
    sent: Cell<u32>,
}

impl Side {
    async fn new(root: &'static str, node: &str, owner: &str) -> Side {
        let clock = orrery_base::system_clock();
        let journal = Rc::new(InMemoryMailboxJournal::new(clock));
        let service = Rc::new(JournalPeerService::new(JournalPeerServiceOptions::new(journal)));
        let step = format!("step_{node}");
        let participant = service.register(PeerRegistration {
            scope: scope(root),
            binding: PeerBinding::Step(PeerBindingStep::new(root.into(), step.clone(), node.into())),
            groups: vec![GROUP.into()],
            role: None,
            label: node.into(),
            owner_principal_id: owner.into(),
            attempt: PeerAttempt::new(step),
            can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
            delivery_mode: PeerDeliveryMode::Tools,
            steer: false,
            inbox_turns: 1,
            bridged: None,
            limits: None,
            max_participants: None,
        });
        let participant = participant.await.unwrap();
        Side {
            service,
            root,
            participant: PeerCaller {
                scope_id: peer_run_scope_id(root),
                participant_id: participant.participant_id,
                generation: participant.generation,
            },
            sent: Cell::default(),
        }
    }

    /// This side's mirror of the other side's participant.
    async fn mirror_of(&self, of: &PeerCaller) -> PeerParticipant {
        let participants = self.service.participants(&peer_run_scope_id(self.root)).await.unwrap();
        let mut mirrors = participants
            .into_iter()
            .map(|snapshot| snapshot.participant)
            .filter(|found| {
                let origin = found.bridged.as_ref();
                origin.is_some_and(|origin| origin.remote_participant_id == of.participant_id)
            });
        mirrors.next().expect("a mirror of the participant")
    }

    /// Its participant says `body` to `to`: the message's id.
    async fn send(&self, to: &str, body: &str, in_reply_to: Option<&str>) -> String {
        self.sent.set(self.sent.get() + 1);
        let from = &self.participant;
        let call = format!("t-{}", self.sent.get());
        let input = PeerSendInput {
            to: vec![to.into()],
            body: body.into(),
            idempotency_key: derived_peer_idempotency_key(&from.participant_id, 1, &call, None),
            in_reply_to: in_reply_to.map(str::to_owned),
            ..PeerSendInput::default()
        };
        self.service.send(from, input).await.unwrap().message_id
    }

    async fn inbox(&self) -> Vec<PeerHandedMessage> {
        let options = PeerClaimOptions::via(PeerDeliveredVia::Tools);
        let batch = self.service.claim(&self.participant, options).await.unwrap();
        if let Some(claim) = &batch.claim_id {
            self.service.confirm(&self.participant, claim).await.unwrap();
        }
        batch.messages
    }
}

fn scope(root: &str) -> PeerScope {
    PeerScope::Run(PeerScopeRun {
        scope_id: peer_run_scope_id(root),
        root_run_id: root.into(),
    })
}

/// The parent's end of the bridge.
fn home_end(home: &Side) -> LocalPeerBridgeEnd {
    LocalPeerBridgeEnd {
        service: home.service.clone(),
        scope: scope(home.root),
        workspace_id: "ws-home".into(),
        group: GROUP.into(),
        binding: PeerBindingStep::new(home.root.into(), "step_delegate".into(), "delegate".into()),
        attempt: PeerAttempt::new("step_delegate".into()),
        owner_principal_id: "operator".into(),
        own_copies_only: false,
    }
}

/// The daemon that runs the delegated run.
struct Remote {
    daemon: DaemonHandle,
    side: Side,
    audit: Rc<MemoryAuditSink>,
    /// The token of the delegated run's owner.
    parent: String,
    /// The token of another bridge's principal: it holds `runs.control` on every run too.
    other: String,
    /// The token of a principal that may only read.
    reader: String,
}

async fn remote_daemon(control: bool) -> Rc<Remote> {
    let stores = memory_stores(None);
    let created = async |run_id: &str, collaboration: Option<Json>| {
        let mut payload = json!({
            "workflowId": "team", "workflowVersion": "1", "vars": {},
            "workspace": { "hostId": "local", "cwd": "/w" },
        });
        if let Some(collaboration) = collaboration {
            payload["collaboration"] = collaboration;
        }
        let input = json!({ "type": "run.created", "runId": run_id, "payload": payload });
        stores.events.append(from_value(input).unwrap()).await.unwrap();
    };
    // Admitted with the `collaboration` admit field: the bridge serves this run for this group, and mirrors
    // from this parent workspace only.
    let admitted = json!({ "group": GROUP, "workspaceId": "ws-home", "scopeId": peer_run_scope_id(HOME_ROOT) });
    created(DELEGATED, Some(admitted)).await;
    created(OTHER, None).await;
    let ownership = OwnershipStore::in_memory();
    ownership.record(DELEGATED, "parent").unwrap();
    ownership.record(OTHER, "eve").unwrap();

    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let issue = async |principal: &str, permissions: Option<Vec<Permission>>| {
        let preset = permissions.is_none().then_some(PresetName::Client);
        let scope = permissions.is_some().then_some(ResourceScope {
            workflows: Grant::All,
            runs: RunScope::All,
            plans: None,
        });
        let options = IssueOptions {
            principal: principal.to_owned(),
            preset,
            permissions,
            scope,
            ..IssueOptions::default()
        };
        credentials.issue(options).await.unwrap().token
    };
    let parent = issue("parent", None).await;
    let other = issue(
        "other-bridge",
        Some(vec![Permission::RunsRead, Permission::RunsControl]),
    )
    .await;
    let reader = issue("reader", Some(vec![Permission::RunsRead])).await;

    let orchestrator = Orchestrator::new(OrchestratorOptions::new(
        stores,
        Rc::new(AgentRegistry::new(orrery_base::system_clock())),
        Rc::new(WorkflowRegistry::default()),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoSessions),
    ));
    let engine = EngineSource::new(orchestrator.clone());
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let mut capabilities = vec![DaemonCapability::RunsRead];
    if control {
        capabilities.push(DaemonCapability::RunsControl);
    }
    let side = Side::new(DELEGATED, "worker", "parent").await;
    let mut sources = MethodSources::new("test", capabilities);
    sources.control = control.then(|| {
        Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator,
            engine: None,
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        }))
    });
    sources.reads = Some(reads);
    sources.source = Some(engine.clone());
    sources.peer_bridge = peer_bridge(side.service.clone(), "ws-remote", engine.clone());
    let audit = Rc::<MemoryAuditSink>::default();
    let auth = DaemonAuthOptions::Token(TokenAuthOptions {
        audit: Some(audit.clone()),
        ..TokenAuthOptions::new(credentials.clone(), ownership, engine)
    });
    let mut options = DaemonOptions::new(sources, auth);
    options.workspace_id = Some("ws-remote".to_owned());
    Rc::new(Remote {
        daemon: start_daemon(options).await.unwrap(),
        side,
        audit,
        parent,
        other,
        reader,
    })
}

impl Remote {
    /// The bridge methods this daemon says it has.
    async fn listed(&self) -> Vec<String> {
        let answer = rpc_as(&self.daemon, &self.parent, &hello(1)).await;
        let methods: Vec<String> = from_value(answer["result"]["methods"].clone()).unwrap();
        methods
            .into_iter()
            .filter(|name| name.starts_with("peers.bridge."))
            .collect()
    }

    async fn call(&self, token: &str, method: &str, params: Json) -> Result<Json, ProtocolError> {
        let answer = rpc_as(&self.daemon, token, &request(1, method, params)).await;
        match answer["ok"].as_bool() {
            Some(true) => Ok(answer["result"].clone()),
            _ => Err(from_value(answer["error"].clone()).unwrap()),
        }
    }

    async fn refusal(&self, token: &str, method: &str, params: Json) -> ProtocolError {
        self.call(token, method, params).await.unwrap_err()
    }

    /// What a participant that does not exist is refused with.
    async fn unknown(&self, token: &str) -> ProtocolError {
        let nobody = PeerCaller {
            participant_id: NOBODY.into(),
            ..self.side.participant.clone()
        };
        let refusal = self.refusal(token, "peers.bridge.claim", claim_as(&nobody)).await;
        assert_eq!(refusal.code, "PEER_NOT_FOUND");
        refusal
    }

    /// The remote end as a parent's delegation connection has it.
    fn end(self: &Rc<Self>) -> RemotePeerBridgeEnd {
        let remote = self.clone();
        RemotePeerBridgeEnd {
            call: Rc::new(move |method, params| {
                let remote = remote.clone();
                Box::pin(async move {
                    let answer = remote.call(&remote.parent, method, params).await;
                    answer.map_err(|error| OrreryError::foreign(RemoteFault::new(method, &error)))
                })
            }),
            run_id: DELEGATED.into(),
            group: GROUP.into(),
            workspace_id: "ws-remote".into(),
        }
    }
}

fn target(run_id: &str, group: &str) -> Json {
    json!({ "runId": run_id, "group": group })
}

fn claim_as(caller: &PeerCaller) -> Json {
    let caller = json!({
        "scopeId": caller.scope_id, "participantId": caller.participant_id, "generation": caller.generation,
    });
    json!({ "runId": DELEGATED, "group": GROUP, "as": caller, "maxMessages": 4, "maxBytes": 4096 })
}

#[test]
fn is_listed_with_the_flag_and_control_only() {
    run(async {
        {
            let _flag = only_features(&["peer-collaboration"]);
            assert_eq!(remote_daemon(true).await.listed().await, METHODS);
            assert!(remote_daemon(false).await.listed().await.is_empty());
        }
        let _flag = only_features(&[]);
        assert!(remote_daemon(true).await.listed().await.is_empty());
    });
}

#[test]
fn carries_a_question_and_its_threaded_answer_and_again_after_a_parent_restart() {
    run(async {
        let _flag = only_features(&["peer-collaboration"]);
        let remote = remote_daemon(true).await;
        let home = Side::new(HOME_ROOT, "lead", "operator").await;
        let bridge = || PeerBridge::new(Rc::new(home_end(&home)), Rc::new(remote.end()), LIMITS);
        let first = bridge();
        assert_eq!(first.pump().await.mirrored, 2);

        let worker_here = home.mirror_of(&remote.side.participant).await;
        assert_eq!(worker_here.bridged.unwrap().workspace_id, "ws-remote");
        let question = home.send(&worker_here.participant_id, "which test fails?", None).await;
        assert_eq!(first.pump().await.forwarded, 1);
        let copy = remote.side.inbox().await.remove(0);
        assert_eq!(copy.body, "which test fails?");

        // The mirror belongs to the credential that registered it.
        let lead_there = remote.side.mirror_of(&home.participant).await;
        assert_eq!(lead_there.owner_principal_id, "parent");
        let to = &lead_there.participant_id;
        remote.side.send(to, "the parser one", Some(&copy.message_id)).await;
        first.pump().await;
        let answer = home.inbox().await.remove(0);
        assert_eq!(
            (&*answer.body, &answer.in_reply_to),
            ("the parser one", &Some(question.clone()))
        );

        // A restarted parent: a fresh bridge with no memory still threads the next answer, from the copies
        // the remote records (`peers.bridge.counterparts`) and its own.
        let restarted = bridge();
        remote.side.send(to, "fixed", Some(&copy.message_id)).await;
        let pass = restarted.pump().await;
        assert_eq!((pass.mirrored, pass.forwarded), (0, 1));
        let again = home.inbox().await.remove(0);
        assert_eq!((&*again.body, again.in_reply_to), ("fixed", Some(question)));

        // Each write that changes the mailbox was a control of the delegated run, audited.
        let records = remote.audit.records.borrow();
        let audited = |method: &str| records.iter().any(|record| record.operation.as_deref() == Some(method));
        for method in ["peers.bridge.mirror", "peers.bridge.send", "peers.bridge.confirm"] {
            assert!(audited(method), "{method}");
        }
        // A claim is the bridge's poll: not audited on every pass, its confirm is.
        assert!(!audited("peers.bridge.claim"));
    });
}

#[test]
fn acts_only_as_a_mirror_that_the_callers_own_credential_registered() {
    run(async {
        let _flag = only_features(&["peer-collaboration"]);
        let remote = remote_daemon(true).await;
        let home = Side::new(HOME_ROOT, "lead", "operator").await;
        let bridge = PeerBridge::new(Rc::new(home_end(&home)), Rc::new(remote.end()), LIMITS);
        assert_eq!(bridge.pump().await.mirrored, 2);
        let mirror = remote.side.mirror_of(&home.participant).await;
        let mirror = PeerCaller {
            scope_id: peer_run_scope_id(DELEGATED),
            participant_id: mirror.participant_id,
            generation: mirror.generation,
        };
        remote
            .call(&remote.parent, "peers.bridge.claim", claim_as(&mirror))
            .await
            .unwrap();
        // The other principal controls the run too, but it did not register this mirror.
        let refused = remote
            .refusal(&remote.other, "peers.bridge.claim", claim_as(&mirror))
            .await;
        assert_eq!(refused, remote.unknown(&remote.other).await);
        // And nobody acts as a participant that is no mirror.
        let worker = claim_as(&remote.side.participant);
        let refused = remote.refusal(&remote.parent, "peers.bridge.claim", worker).await;
        assert_eq!(refused, remote.unknown(&remote.parent).await);
    });
}

#[test]
fn needs_control_of_the_delegated_run_and_hides_one_the_caller_cannot_see() {
    run(async {
        let _flag = only_features(&["peer-collaboration"]);
        let remote = remote_daemon(true).await;
        let participants = "peers.bridge.participants";
        let hidden = remote.refusal(&remote.parent, participants, target(OTHER, GROUP)).await;
        assert_eq!(hidden.code, "RUN_NOT_FOUND");
        for method in METHODS {
            let refused = remote.refusal(&remote.reader, method, target(DELEGATED, GROUP)).await;
            assert_eq!(refused.code, "AUTH_FORBIDDEN", "{method}");
        }
        let listed = remote
            .call(&remote.parent, participants, target(DELEGATED, GROUP))
            .await
            .unwrap();
        let listed = listed["participants"].as_array().unwrap();
        let labels: Vec<_> = listed.iter().map(|participant| &participant["label"]).collect();
        assert_eq!(labels, ["worker"]);
    });
}

#[test]
fn serves_only_a_run_admitted_into_the_group_and_mirrors_only_from_the_workspace_named_then() {
    run(async {
        let _flag = only_features(&["peer-collaboration"]);
        let remote = remote_daemon(true).await;
        let participants = "peers.bridge.participants";
        let unknown = remote.unknown(&remote.parent).await;
        // A run the caller controls that was admitted without the field.
        let not_bridged = remote.refusal(&remote.other, participants, target(OTHER, GROUP)).await;
        assert_eq!(not_bridged, unknown);
        // The admitted run, but another group than its admission named.
        let other_group = remote
            .refusal(&remote.parent, participants, target(DELEGATED, "review"))
            .await;
        assert_eq!(other_group, unknown);
        // A mirror whose origin is another workspace than the parent's the admission recorded.
        let mut elsewhere = target(DELEGATED, GROUP);
        elsewhere["fromWorkspaceId"] = json!("ws-elsewhere");
        elsewhere["of"] = json!({
            "participantId": "ppt_0000000000000000000000000Y", "label": "intruder", "can": ["send", "receive"],
        });
        let refused = remote.refusal(&remote.parent, "peers.bridge.mirror", elsewhere).await;
        assert_eq!(refused, unknown);
        let known = remote
            .side
            .service
            .participants(&peer_run_scope_id(DELEGATED))
            .await
            .unwrap();
        assert_eq!(known.len(), 1);
    });
}
