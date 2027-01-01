//! A delegated step in a collaboration group (#376): what its admission names, its agents and this daemon's
//! talking over the session's own connection while the run goes on, and what is left once it ends. From the
//! cases of packages/cli/test/peers-bridge-two-daemons-376.test.ts, with a scripted worker for the remote
//! daemon and a real peer service on each side. The bridge itself is tested in `peer_bridge`, its methods in
//! `peer_bridge_remote`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use orrery_auth::errors::code_of;
use orrery_base::{AbortController, ErrorCode, FakeClock, Json, LogLevel, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, TurnCollaboration, TurnCollaborationScope, TurnContext};
use orrery_core::peers::{PeerCaller, PeerHandedMessage, PeerSendInput, PeerService, peer_run_scope_id};
use orrery_delegation::daemon_session::{DelegationRefusalReason, DelegationTransport, OpenDaemonSession};
use orrery_delegation::peer_bridge::{LocalPeerBridgeEnd, PeerBridgeEnd};
use orrery_delegation::peer_bridge_remote::{BridgedRuns, PeerBridgeModel};
use orrery_delegation::receipts::{
    DelegationReceipt, DelegationReceiptOutcome, DelegationReceiptState as State, delegation_key,
};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::{
    PeerAction, PeerBindingStep, PeerCloseReason, PeerLimitsInput, PeerMessageKind, PeerParticipant,
    PeerParticipantState, RunCollaboration,
};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions};
use orrery_protocol::remote_access::Connection;
use orrery_protocol::{PEERS_BRIDGE_METHODS, PeersBridgeMirrorParamsOf};
use orrery_schema::Parse;
use orrery_store::InMemoryMailboxJournal;
use orrery_testkit::{Lines, local, until};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::task::spawn_local;

use crate::member::refusal;
use crate::peer_bridge::{Daemon, GROUP, LIMITS};
use crate::peer_bridge_remote::Gated;
use crate::session::prompt;
use crate::worker::{Fault, PRINCIPAL, Parent, Tunnel, WORKSPACE, Worker, binding, for_turn, notes};

/// This daemon's workspace.
const HERE: &str = "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11";
/// The parent's run tree: the root run, whose scope its agents talk in, and the child run whose step is
/// delegated. Canonical ids, as the remote checks a stated origin.
const ROOT: &str = "run_01JD0000000000000000000000";
const PARENT: &str = "run_01JD0000000000000000000001";
const STEP: &str = "step_01JD0000000000000000000000";
/// The run the worker makes of it.
const DELEGATED: &str = "run_remote_1";
/// How long a claim lasts that nobody settles.
const CLAIM_TTL_MS: i64 = 120_000;

/// The delegated step's turn.
fn turn(parent: &Parent) -> TurnContext {
    TurnContext {
        step_run_id: STEP.to_owned(),
        delegation_id: STEP.to_owned(),
        collaboration: Some(TurnCollaboration {
            scope: TurnCollaborationScope {
                scope_id: peer_run_scope_id(ROOT),
                root_run_id: ROOT.to_owned(),
            },
            group: GROUP.to_owned(),
            owner_principal_id: "operator".to_owned(),
            limits: LIMITS,
        }),
        ..parent.turn(PARENT)
    }
}

fn receipt(parent: &Parent) -> Option<DelegationReceipt> {
    parent.receipts().read(PARENT, STEP).unwrap()
}

/// What the delegated run's admission names.
fn collaboration() -> RunCollaboration {
    RunCollaboration {
        group: GROUP.to_owned(),
        workspace_id: HERE.to_owned(),
        scope_id: peer_run_scope_id(ROOT),
    }
}

/// What `probe` finds, once it finds something.
#[track_caller]
fn found<T>(mut probe: impl AsyncFnMut() -> Option<T>) -> impl Future<Output = T> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(found) = probe().await {
                return found;
            }
            assert!(Instant::now() < deadline, "not found in five seconds, at {caller}");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

/// Everything `caller` receives, added to `got` until that holds `count` messages.
async fn receive(daemon: &Daemon, caller: &PeerCaller, got: &mut Vec<String>, count: usize) {
    found(async || {
        got.extend(daemon.bodies(caller).await);
        (got.len() >= count).then_some(())
    })
    .await;
}

/// The next message `caller` receives.
async fn next(daemon: &Daemon, caller: &PeerCaller) -> PeerHandedMessage {
    let mut messages = found(async || Some(daemon.inbox(caller).await).filter(|messages| !messages.is_empty())).await;
    assert_eq!(messages.len(), 1);
    messages.remove(0)
}

/// The mirrors a side holds.
async fn mirrors(daemon: &Daemon) -> Vec<PeerParticipant> {
    let everyone = daemon.service.participants(&daemon.scope_id()).await.unwrap();
    let everyone = everyone.into_iter().map(|snapshot| snapshot.participant);
    everyone.filter(|participant| participant.bridged.is_some()).collect()
}

// ---------------------------------------------------------------------- the remote daemon

/// The runs of the scripted worker, by what they were admitted with.
struct Runs(Rc<Worker>);

#[async_trait(?Send)]
impl BridgedRuns for Runs {
    async fn root_of(&self, run_id: &str) -> Result<Option<String>> {
        let runs = self.0.runs.borrow();
        Ok(runs.iter().find(|run| run.id == run_id).map(|run| run.id.clone()))
    }
    async fn collaboration_of(&self, root_run_id: &str) -> Result<Option<RunCollaboration>> {
        let run = self.0.run(root_run_id);
        Ok(RunCollaboration::parse(&run.admit["collaboration"]).ok())
    }
}

/// A scripted worker whose run's agents can be talked to: it serves the `peers.bridge.*` methods too.
struct Remote {
    worker: Rc<Worker>,
    /// The scope of its run, where its agents join.
    agents: Daemon,
    clock: FakeClock,
    model: PeerBridgeModel,
    /// This bridge method is carried out once more, and the connection lost before its answer arrives.
    loses: Cell<Option<&'static str>>,
}

impl Remote {
    fn new() -> Rc<Self> {
        let worker = Worker::start();
        worker.bridges();
        worker.slow.set(true);
        let clock = FakeClock::new();
        let service: Rc<dyn PeerService> = Rc::new(JournalPeerService::new(JournalPeerServiceOptions {
            clock: Rc::new(clock.clone()),
            backoff_ms: Some(0),
            limits: Some(PeerLimitsInput {
                max_body_bytes: Some(512),
                ..Default::default()
            }),
            ..JournalPeerServiceOptions::new(Rc::new(InMemoryMailboxJournal::new(Rc::new(clock.clone()))))
        }));
        Rc::new(Remote {
            agents: Daemon::new(service.clone(), DELEGATED, "worker-owner", WORKSPACE),
            model: PeerBridgeModel {
                service,
                workspace_id: WORKSPACE.to_owned(),
                runs: Rc::new(Runs(worker.clone())),
            },
            worker,
            clock,
            loses: Cell::default(),
        })
    }

    async fn answer(&self, method: &str, params: &Json) -> Result<Json> {
        let model = &self.model;
        Ok(match method {
            "peers.bridge.participants" => to_value(&model.participants(Parse::parse(params)?, PRINCIPAL).await?),
            "peers.bridge.mirror" => to_value(&model.mirror(Parse::parse(params)?, PRINCIPAL).await?),
            "peers.bridge.closeMirror" => to_value(&model.close_mirror(Parse::parse(params)?, PRINCIPAL).await?),
            "peers.bridge.claim" => to_value(&model.claim(Parse::parse(params)?, PRINCIPAL).await?),
            "peers.bridge.confirm" => to_value(&model.confirm(Parse::parse(params)?, PRINCIPAL).await?),
            "peers.bridge.release" => to_value(&model.release(Parse::parse(params)?, PRINCIPAL).await?),
            "peers.bridge.send" => to_value(&model.send(Parse::parse(params)?, PRINCIPAL).await?),
            "peers.bridge.counterparts" => to_value(&model.counterparts(Parse::parse(params)?, PRINCIPAL).await?),
            other => panic!("no such method: {other}"),
        })
    }

    /// Whether the connection is lost with this answer on it. An empty claim has nothing to lose.
    fn loses(&self, method: &str, answer: &Result<Json>) -> bool {
        let empty = method == "peers.bridge.claim"
            && answer
                .as_ref()
                .is_ok_and(|claim| claim["messages"].as_array().is_some_and(Vec::is_empty));
        let loses = self.loses.get() == Some(method) && !empty;
        if loses {
            self.loses.take();
        }
        loses
    }

    /// One connection: every request goes to the worker, which keeps it and meets its rules; what the worker
    /// does not know of the bridge is answered here.
    async fn serve(self: Rc<Self>, mut near: DuplexStream, mut worker: Box<dyn Connection>) {
        loop {
            let mut nothing = [0];
            let request = tokio::select! {
                request = read_message(&mut near) => request,
                // The worker speaks only when it is asked: this is its end of the connection breaking.
                _ = worker.read(&mut nothing) => None,
            };
            let Some((head, body)) = request else { return };
            if worker.write_all(format!("{head}{body}").as_bytes()).await.is_err() {
                return;
            }
            let Some((_, answer)) = read_message(&mut worker).await else {
                return;
            };
            let (call, mut answer) = (parse(&body).unwrap(), parse(&answer).unwrap());
            let method = call["method"].as_str().unwrap();
            if answer["error"]["code"] == "PROTOCOL_METHOD" && PEERS_BRIDGE_METHODS.contains(&method) {
                let bridged = self.answer(method, &call["params"]).await;
                if self.loses(method, &bridged) {
                    return;
                }
                answer = json!({ "kind": "response", "id": call["id"], "ok": bridged.is_ok() });
                match bridged {
                    Ok(result) => answer["result"] = result,
                    Err(error) => answer["error"] = json!({ "code": code_of(&error), "message": error.message() }),
                }
            }
            let answer = stringify(&answer);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
                answer.len()
            );
            if near.write_all(format!("{head}{answer}").as_bytes()).await.is_err() {
                return;
            }
        }
    }
}

/// An HTTP request or answer, as its head and its body; `None` once the connection is closed.
async fn read_message(stream: &mut (impl AsyncRead + Unpin)) -> Option<(String, String)> {
    let mut text = Vec::new();
    loop {
        let mut buffer = [0; 4096];
        let n = stream.read(&mut buffer).await.ok().filter(|n| *n > 0)?;
        text.extend_from_slice(&buffer[..n]);
        let read = std::str::from_utf8(&text).unwrap();
        let Some(end) = read.find("\r\n\r\n") else { continue };
        let (head, body) = read.split_at(end + 4);
        let length = head.lines().find_map(|line| line.strip_prefix("content-length: "));
        if body.len() >= length.unwrap().parse().unwrap() {
            return Some((head.to_owned(), body.to_owned()));
        }
    }
}

/// The tunnel to it.
struct ToRemote {
    remote: Rc<Remote>,
    worker: Rc<Tunnel>,
}

#[async_trait(?Send)]
impl DelegationTransport for ToRemote {
    fn connect(&self) -> Result<Box<dyn Connection>> {
        let worker = self.worker.connect()?;
        let (near, far) = tokio::io::duplex(64 * 1024);
        spawn_local(self.remote.clone().serve(far, worker));
        Ok(Box::new(near))
    }

    fn failed(&self) -> Option<DelegationRefusalReason> {
        self.worker.failed()
    }

    async fn close(&self) -> Result<()> {
        self.worker.close().await
    }
}

// ---------------------------------------------------------------------- this daemon

/// The delegating daemon: its receipts, and its run tree's scope with one agent in it.
struct Home {
    parent: Parent,
    daemon: Daemon,
    lead: PeerCaller,
    journal: Rc<InMemoryMailboxJournal>,
    lines: Rc<Lines>,
}

fn service_over(journal: &Rc<InMemoryMailboxJournal>) -> Rc<dyn PeerService> {
    Rc::new(JournalPeerService::new(JournalPeerServiceOptions {
        clock: Rc::new(FakeClock::new()),
        backoff_ms: Some(0),
        ..JournalPeerServiceOptions::new(journal.clone())
    }))
}

impl Home {
    async fn new() -> Self {
        let journal = Rc::new(InMemoryMailboxJournal::new(Rc::new(FakeClock::new())));
        let daemon = Daemon::new(service_over(&journal), ROOT, "operator", HERE);
        Home {
            parent: Parent::new(),
            lead: daemon.join("lead").await,
            daemon,
            journal,
            lines: Lines::new(),
        }
    }

    async fn open(&self, remote: &Rc<Remote>) -> Rc<dyn AgentSession> {
        self.open_with(remote, |_| {}).await
    }

    async fn open_with(
        &self,
        remote: &Rc<Remote>,
        change: impl FnOnce(&mut OpenDaemonSession),
    ) -> Rc<dyn AgentSession> {
        let options = self.parent.open_with(&remote.worker, "remote-task", |options| {
            options.transport = Rc::new(ToRemote {
                remote: remote.clone(),
                worker: Tunnel::to(&remote.worker),
            });
            options.origin_workspace_id = Some(HERE.to_owned());
            options.peers = Some(self.daemon.service.clone());
            options.logger = self.lines.clone();
            change(options);
        });
        options.await.unwrap()
    }

    /// The mirror here of an agent there, once a pass of the bridge has made it.
    async fn mirror_of(&self, agent: &PeerCaller) -> PeerParticipant {
        found(async || {
            let mut mirrors = mirrors(&self.daemon).await.into_iter();
            mirrors.find(|mirror| mirror.bridged.as_ref().unwrap().remote_participant_id == agent.participant_id)
        })
        .await
    }
}

/// The delegated run's agent, joined once the run is there.
async fn agent_there(remote: &Remote) -> PeerCaller {
    until(|| !remote.worker.made_no_run()).await;
    remote.agents.join("work").await
}

/// The mirror there of this daemon's lead.
async fn lead_there(remote: &Remote, home: &Home) -> PeerParticipant {
    found(async || {
        let mut mirrors = mirrors(&remote.agents).await.into_iter();
        mirrors.find(|mirror| mirror.bridged.as_ref().unwrap().remote_participant_id == home.lead.participant_id)
    })
    .await
}

// ---------------------------------------------------------------------- the admission

#[test]
fn admits_the_run_with_the_steps_group_and_scope_and_keeps_them_in_the_receipt() {
    local(async {
        let (remote, home) = (Remote::new(), Home::new().await);
        remote.worker.slow.set(false);
        let session = home.open(&remote).await;
        session
            .prompt("ignored".into(), for_turn(turn(&home.parent)))
            .await
            .unwrap();
        // Exactly what was asked for, in the TypeScript's order. The scope is the root run's; the origin is the
        // run whose step this is.
        let receipt = receipt(&home.parent).unwrap();
        let sent = remote.worker.sent("runs.admit");
        assert_eq!(sent.len(), 1);
        assert_eq!(
            stringify(&sent[0]),
            stringify(&json!({
                "workflowId": "remote-task", "vars": { "prompt": format!("task {PARENT}") },
                "idempotencyKey": receipt.key,
                "expectedScope": { "workspaceId": WORKSPACE, "principalId": PRINCIPAL },
                "origin": { "workspaceId": HERE, "runId": PARENT, "stepRunId": STEP },
                "collaboration": { "group": GROUP, "workspaceId": HERE, "scopeId": peer_run_scope_id(ROOT) },
            }))
        );
        assert_eq!(receipt.state, State::Settled);
        assert_eq!(receipt.collaboration, Some(collaboration()));
    });
}

/// Its `hello` no longer lists `method`.
fn no_longer_answers(worker: &Worker, method: &str) {
    let mut hello = worker.hello.borrow_mut();
    let methods = hello["methods"].as_array_mut().unwrap();
    methods.retain(|answered| answered != method);
}

/// Before any receipt is written, so nothing can be sent later.
#[test]
fn refuses_a_step_it_cannot_bridge_before_anything_is_written_or_sent() {
    local(async {
        let home = Home::new().await;
        let refused = async |worker: &Rc<Worker>, origin: Option<&str>, peers: Option<Rc<dyn PeerService>>| {
            let session = home.parent.open_with(worker, "remote-task", |options| {
                options.origin_workspace_id = origin.map(str::to_owned);
                options.peers = peers;
            });
            let session = session.await.unwrap();
            let error = session
                .prompt("ignored".into(), for_turn(turn(&home.parent)))
                .await
                .unwrap_err();
            assert_eq!(receipt(&home.parent), None);
            assert!(worker.sent("runs.admit").is_empty());
            error
        };
        let peers = || Some(home.daemon.service.clone());

        // This daemon has no peer service, whatever the remote lists.
        let bridges = Worker::start();
        bridges.bridges();
        let error = refused(&bridges, Some(HERE), None).await;
        assert!(error.is(ErrorCode::PeerUnsupported));
        assert_eq!(
            error.message(),
            "step hand is in a collaboration group, and this daemon has no peer service to bridge its delegated run \
             into"
        );
        assert_eq!(json!(error.details()), json!({ "profile": "direct", "nodeId": "hand" }));

        let cannot_bridge = |error| {
            let (code, reason, message) = refusal::<()>(Err(error));
            assert_eq!((code.as_str(), reason), ("DELEGATION_REFUSED", json!("protocol")));
            assert_eq!(
                message,
                "This step is in a collaboration group, and the daemon on direct cannot bridge it (its hello does not \
                 list `collaboration` in admitFields with every peers.bridge method). Nothing was sent; update Orrery \
                 there, or turn peer-collaboration on there."
            );
        };
        // This daemon cannot say whose mirrors they would be.
        cannot_bridge(refused(&bridges, None, peers()).await);
        // The remote lists neither the field nor the methods, as an older one; or the methods alone.
        cannot_bridge(refused(&Worker::start(), Some(HERE), peers()).await);
        bridges.no_longer_takes("collaboration");
        cannot_bridge(refused(&bridges, Some(HERE), peers()).await);
        // It takes the field and misses one method.
        for missing in PEERS_BRIDGE_METHODS {
            let worker = Worker::start();
            worker.bridges();
            no_longer_answers(&worker, missing);
            cannot_bridge(refused(&worker, Some(HERE), peers()).await);
        }
    });
}

#[test]
fn replays_an_admission_with_its_collaboration_or_not_at_all() {
    local(async {
        let (remote, home) = (Remote::new(), Home::new().await);
        // A receipt whose admission went out naming the group, its answer never learned.
        let stored = DelegationReceipt {
            revision: 0,
            instance: None,
            profile: "direct".to_owned(),
            binding: binding("remote-task"),
            parent_run_id: PARENT.to_owned(),
            delegation_id: STEP.to_owned(),
            generation: 0,
            key: delegation_key(PARENT, STEP, 0),
            state: State::Submitting,
            remote_run_id: None,
            origin: None,
            collaboration: Some(collaboration()),
            outcome: None,
            previous: None,
            updated_at: String::new(),
        };
        let stored = home.parent.receipts().create(stored).unwrap();
        // The step as it is run now is in no group: what its admission stated is part of that command anyway.
        let alone = TurnContext {
            collaboration: None,
            ..turn(&home.parent)
        };
        let worker = &remote.worker;
        let takes_it = worker.hello.borrow().clone();
        let changes: [&dyn Fn(); 2] = [&|| worker.no_longer_takes("collaboration"), &|| {
            no_longer_answers(worker, "peers.bridge.counterparts")
        }];
        for change in changes {
            *worker.hello.borrow_mut() = takes_it.clone();
            change();
            let session = home.open(&remote).await;
            let (_, reason, message) = refusal(session.prompt("ignored".into(), for_turn(alone.clone())).await);
            assert_eq!(reason, json!("protocol"));
            assert_eq!(
                message,
                "The daemon on direct no longer takes the collaboration admit field, which this step's earlier \
                 admission stated. Nothing was sent; update Orrery there to settle the step."
            );
            // Still in its group, the step is refused as any that cannot be bridged.
            let (_, reason, message) = refusal(session.prompt("ignored".into(), for_turn(turn(&home.parent))).await);
            assert_eq!(reason, json!("protocol"));
            assert!(message.contains("cannot bridge it"), "{message}");
            assert!(worker.sent("runs.admit").is_empty());
            assert_eq!(receipt(&home.parent), Some(stored.clone()));
        }

        // A remote that takes it again is sent the same command, under the same key.
        *worker.hello.borrow_mut() = takes_it;
        worker.slow.set(false);
        let session = home.open(&remote).await;
        session.prompt("ignored".into(), for_turn(alone)).await.unwrap();
        let admitted = worker.only_run().admit;
        assert_eq!(admitted["idempotencyKey"], json!(stored.key));
        assert_eq!(admitted["collaboration"], json!(collaboration()));
    });
}

// ---------------------------------------------------------------------- while the run goes on

#[test]
fn mirrors_the_agents_of_both_sides_and_carries_their_messages_while_the_run_goes_on() {
    local(async {
        let (remote, home) = (Remote::new(), Home::new().await);
        let session = home.open(&remote).await;
        let running = prompt(&session, for_turn(turn(&home.parent)));
        let agent = agent_there(&remote).await;

        // The remote's agent is here under its own label, by the delegated step's binding and the root run's
        // owner; this daemon's is there by the bridge's.
        let here = home.mirror_of(&agent).await;
        assert_eq!(
            (here.label.as_str(), here.owner_principal_id.as_str()),
            ("work", "operator")
        );
        assert_eq!(
            json!([here.groups, here.binding, here.attempt, here.bridged]),
            json!([
                [GROUP],
                { "kind": "step", "runId": PARENT, "delegationId": STEP, "nodeId": "hand" },
                { "stepRunId": STEP, "workspaceId": WORKSPACE },
                { "workspaceId": WORKSPACE, "remoteParticipantId": agent.participant_id },
            ])
        );
        let there = lead_there(&remote, &home).await;
        assert_eq!(
            (there.label.as_str(), there.owner_principal_id.as_str()),
            ("lead", PRINCIPAL)
        );
        assert_eq!(
            json!(there.bridged),
            json!({ "workspaceId": HERE, "remoteParticipantId": home.lead.participant_id })
        );

        let question = home
            .daemon
            .send(&home.lead, &here.participant_id, "which test fails?")
            .await;
        let copy = next(&remote.agents, &agent).await;
        assert_eq!(copy.body, "which test fails?");
        assert_eq!(copy.sender.participant_id, there.participant_id);
        let reply = |input: &mut PeerSendInput| input.in_reply_to = Some(copy.message_id.clone());
        let answered = remote
            .agents
            .try_send(&agent, &there.participant_id, "the parser one", reply);
        answered.await.unwrap();
        let answer = next(&home.daemon, &home.lead).await;
        assert_eq!(
            (answer.body.as_str(), answer.in_reply_to),
            ("the parser one", Some(question))
        );
        assert_eq!(answer.sender.participant_id, here.participant_id);

        // One over the remote's own limit is refused there, and its sender hears that from the recipient.
        let oversized = "x".repeat(2_000);
        let refused = home.daemon.send(&home.lead, &here.participant_id, &oversized).await;
        let status = next(&home.daemon, &home.lead).await;
        assert_eq!(
            (status.kind, &status.in_reply_to),
            (PeerMessageKind::Status, &Some(refused.clone()))
        );
        assert_eq!(status.sender.participant_id, here.participant_id);
        assert_eq!(
            status.body,
            format!("Message {refused} was not delivered across the delegation bridge: PEER_LIMIT.")
        );

        remote.worker.end_run(DELEGATED, "succeeded");
        assert_eq!(running.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
        assert!(home.parent.report(PARENT).is_some());
        assert!(remote.agents.inbox(&agent).await.is_empty());
        assert_eq!(home.lines.at(LogLevel::Warn), Vec::<String>::new());
        // Every call named the delegated run and the group.
        for method in PEERS_BRIDGE_METHODS {
            for params in remote.worker.sent(method) {
                assert_eq!((&params["runId"], &params["group"]), (&json!(DELEGATED), &json!(GROUP)));
            }
        }
    });
}

#[test]
fn a_connection_lost_on_the_way_neither_loses_nor_repeats_a_message() {
    local(async {
        let (remote, home) = (Remote::new(), Home::new().await);
        let session = home.open(&remote).await;
        let notes = notes(&session);
        // The mirror of this daemon's agent is made there, and nobody here knows.
        remote.loses.set(Some("peers.bridge.mirror"));
        let running = prompt(&session, for_turn(turn(&home.parent)));
        let agent = agent_there(&remote).await;
        let here = home.mirror_of(&agent).await.participant_id;
        let there = lead_there(&remote, &home).await.participant_id;
        assert_eq!(remote.loses.get(), None);
        let (mut sent, mut got_here, mut got_there) = (vec![], vec![], vec![]);
        for (method, arrives) in [
            // The copy was admitted there.
            ("peers.bridge.send", true),
            // The batch was handed over.
            ("peers.bridge.claim", true),
            // What came of it is settled, or is not.
            ("peers.bridge.confirm", true),
            ("peers.bridge.confirm", false),
        ] {
            let calls = remote.worker.sent(method).len();
            match arrives {
                true => remote.loses.set(Some(method)),
                false => remote.worker.next(method, Fault::Drop),
            }
            sent.push(format!("around a lost {method}, {arrives}"));
            let body = sent.last().unwrap();
            home.daemon.send(&home.lead, &here, body).await;
            remote.agents.send(&agent, &there, body).await;
            until(|| remote.loses.get().is_none() && remote.worker.sent(method).len() > calls).await;
            // What was claimed and never settled comes back once its claim lapses.
            remote.clock.advance(CLAIM_TTL_MS + 1);
            receive(&remote.agents, &agent, &mut got_there, sent.len()).await;
            receive(&home.daemon, &home.lead, &mut got_here, sent.len()).await;
        }

        // The whole network, for a while.
        let said = |what: &str| notes.borrow().iter().any(|note| note.starts_with(what));
        remote.worker.cut();
        until(|| said("Lost the connection")).await;
        sent.push("while it was down".to_owned());
        home.daemon.send(&home.lead, &here, "while it was down").await;
        remote.agents.send(&agent, &there, "while it was down").await;
        remote.worker.restore();
        until(|| said("Reattached")).await;
        receive(&remote.agents, &agent, &mut got_there, sent.len()).await;
        receive(&home.daemon, &home.lead, &mut got_here, sent.len()).await;

        remote.worker.end_run(DELEGATED, "succeeded");
        running.await.unwrap().unwrap();
        got_there.extend(remote.agents.bodies(&agent).await);
        got_here.extend(home.daemon.bodies(&home.lead).await);
        assert_eq!((&got_there, &got_here), (&sent, &sent));
        // The copy whose answer was lost was sent again under the same key, and the mirror was found again.
        let copies = remote.worker.sent("peers.bridge.send");
        assert_eq!(copies.len(), sent.len() + 1);
        assert_eq!(copies[0], copies[1]);
        assert_eq!(remote.worker.sent("peers.bridge.mirror").len(), 1);
        assert_eq!(remote.worker.sent("runs.admit").len(), 1);
    });
}

// ---------------------------------------------------------------------- once it ends

#[test]
fn carries_a_runs_last_words_and_then_closes_this_steps_mirrors_and_no_others() {
    for status in ["succeeded", "failed", "cancelled"] {
        local(async {
            let (remote, home) = (Remote::new(), Home::new().await);
            // Another step's mirror of an agent of the same remote, in another group; and one of an agent of
            // another remote, which this step was delegated to before.
            let mirrored = async |id: &str, group: &str, workspace: &str, step: &str| {
                let end = LocalPeerBridgeEnd {
                    group: group.to_owned(),
                    binding: PeerBindingStep::new(PARENT.to_owned(), step.to_owned(), "hand".to_owned()),
                    ..home.daemon.end()
                };
                let of = PeersBridgeMirrorParamsOf {
                    participant_id: id.to_owned(),
                    label: "another".to_owned(),
                    role: None,
                    can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
                };
                end.mirror(of, workspace).await.unwrap().participant_id
            };
            let others = [
                mirrored("ppt_0000000000000000000000000A", "review", WORKSPACE, "step_another").await,
                mirrored("ppt_0000000000000000000000000B", GROUP, "ws-elsewhere", STEP).await,
            ];

            let session = home.open(&remote).await;
            let stop = AbortController::new();
            let mut options = for_turn(turn(&home.parent));
            options.signal = Some(stop.signal());
            let running = prompt(&session, options);
            let agent = agent_there(&remote).await;
            let here = home.mirror_of(&agent).await;
            let there = lead_there(&remote, &home).await;

            // No pass gets through until the run has been seen to end.
            let worker = remote.worker.clone();
            let busy = Fault::Refuse("STORE_LOCK_TIMEOUT", "the mailbox is busy");
            worker.every("peers.bridge.participants", busy);
            worker.as_it_passes("runs.get", {
                let worker = worker.clone();
                move || worker.answers_again("peers.bridge.participants")
            });
            remote
                .agents
                .send(&agent, &there.participant_id, "it was the parser")
                .await;
            match status {
                "cancelled" => stop.abort_default(),
                status => worker.end_run(DELEGATED, status),
            }
            let ended = running.await.unwrap();
            match status {
                "succeeded" => assert_eq!(ended.unwrap().stop_reason, StopReason::EndTurn),
                "cancelled" => assert_eq!(ended.unwrap().stop_reason, StopReason::Cancelled),
                _ => assert!(ended.unwrap_err().is(ErrorCode::DelegatedRunFailed)),
            }

            assert_eq!(home.daemon.bodies(&home.lead).await, ["it was the parser"], "{status}");
            let mirrors = mirrors(&home.daemon).await;
            assert_eq!(mirrors.len(), 3);
            for mirror in mirrors {
                let closed = (mirror.state, mirror.close_reason);
                if mirror.participant_id == here.participant_id {
                    assert_eq!(
                        closed,
                        (PeerParticipantState::Closed, Some(PeerCloseReason::RunEnded)),
                        "{status}"
                    );
                } else {
                    assert!(others.contains(&mirror.participant_id));
                    assert_eq!(closed, (PeerParticipantState::Registered, None), "{status}");
                }
            }
            // The lead is still open here, and its mirror there closed with the delegated run (#2368): nothing
            // else would close it.
            let closes = worker.sent("peers.bridge.closeMirror");
            assert_eq!(closes.len(), 1);
            assert_eq!(closes[0]["mirror"]["participantId"], json!(there.participant_id));
            assert_eq!(
                lead_there(&remote, &home).await.state,
                PeerParticipantState::Closed,
                "{status}"
            );
            assert_eq!(receipt(&home.parent).unwrap().state, State::Settled);
        });
    }
}

/// How the step's next session comes to know of a run that ended while no session followed it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LeftAs {
    /// Its receipt still says that the run goes on.
    Admitted,
    /// An earlier session had begun to cancel it.
    CancelPending,
    /// The same, found and settled as the next session opens, for no step: nobody finishes its bridge.
    Swept,
}

#[test]
fn finishes_the_bridge_of_a_run_that_ended_while_nobody_followed_it() {
    for left in [LeftAs::Admitted, LeftAs::CancelPending, LeftAs::Swept] {
        local(async {
            let (remote, home) = (Remote::new(), Home::new().await);
            let first = home.open(&remote).await;
            let running = prompt(&first, for_turn(turn(&home.parent)));
            let agent = agent_there(&remote).await;
            let here = home.mirror_of(&agent).await.participant_id;
            let there = lead_there(&remote, &home).await;
            first.close().await.unwrap();
            running.await.unwrap().unwrap_err();
            // Cancelled there while no session here follows it: the lead's mirror there stays open.
            remote
                .agents
                .send(&agent, &there.participant_id, "it was the parser")
                .await;
            remote.worker.end_run(DELEGATED, "cancelled");
            assert_eq!(there.state, PeerParticipantState::Registered);

            let cancel_pending = || {
                let receipts = home.parent.receipts();
                let held = receipts.read(PARENT, STEP).unwrap().unwrap();
                let state = State::CancelPending;
                receipts.write(DelegationReceipt { state, ..held }).unwrap();
            };
            if left == LeftAs::Swept {
                cancel_pending();
            }
            let second = home.open(&remote).await;
            if left == LeftAs::CancelPending {
                cancel_pending();
            }
            // The step's next session finds that run ended, finishes its bridge, and delegates again.
            let running = prompt(&second, for_turn(turn(&home.parent)));
            until(|| remote.worker.sent("runs.admit").len() == 2).await;
            let finished = left != LeftAs::Swept;
            let closed = remote
                .agents
                .service
                .participants(&remote.agents.scope_id())
                .await
                .unwrap();
            let closed = closed.into_iter().map(|snapshot| snapshot.participant);
            let closed = closed.filter(|participant| participant.state == PeerParticipantState::Closed);
            let closed: Vec<_> = closed.map(|participant| participant.participant_id).collect();
            assert_eq!(closed.contains(&there.participant_id), finished, "{left:?}");
            let said = home.daemon.bodies(&home.lead).await;
            assert_eq!(said, vec!["it was the parser"; finished.into()], "{left:?}");
            assert_eq!(receipt(&home.parent).unwrap().generation, 1);

            until(|| remote.worker.runs.borrow().len() == 2).await;
            let again = remote.worker.runs.borrow()[1].id.clone();
            remote.worker.end_run(&again, "succeeded");
            assert_eq!(running.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
            // The mirror here is this step's, so the next run's bridge closes it where nobody had.
            let mirrors = mirrors(&home.daemon).await;
            assert_eq!(mirrors.len(), 1);
            assert_eq!(
                (&mirrors[0].participant_id, mirrors[0].state),
                (&here, PeerParticipantState::Closed)
            );
        });
    }
}

/// The step's turn, cancelled once both sides mirror each other's agent, with the bound that its cleanup has.
/// How long it took to end from then on, and the mirrors of the agent and of the lead.
async fn cancelled_within(
    remote: &Rc<Remote>,
    home: &Home,
    peers: Rc<dyn PeerService>,
    finish_ms: i64,
    down: impl FnOnce(),
) -> (Duration, PeerParticipant, PeerParticipant) {
    let session = home.open_with(remote, |options| {
        options.peers = Some(peers);
        options.bridge_finish_ms = Some(finish_ms);
    });
    let session = session.await;
    let stop = AbortController::new();
    let mut options = for_turn(turn(&home.parent));
    options.signal = Some(stop.signal());
    let running = prompt(&session, options);
    let agent = agent_there(remote).await;
    home.mirror_of(&agent).await;
    lead_there(remote, home).await;
    down();
    let since = Instant::now();
    stop.abort_default();
    assert_eq!(running.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
    let took = since.elapsed();
    let receipt = receipt(&home.parent).unwrap();
    assert_eq!(
        (receipt.state, receipt.outcome),
        (State::Settled, Some(DelegationReceiptOutcome::Cancelled))
    );
    (took, home.mirror_of(&agent).await, lead_there(remote, home).await)
}

#[test]
fn settles_the_receipt_within_the_cleanups_bound_when_an_end_hangs_and_closes_the_other_side() {
    const FINISH_MS: i64 = 400;
    let (open, closed) = (PeerParticipantState::Registered, PeerParticipantState::Closed);
    for journal_hangs in [true, false] {
        local(async {
            let (remote, home) = (Remote::new(), Home::new().await);
            let worker = remote.worker.clone();
            // The parent's peer service, whose closes never answer: only the cleanup closes anything here.
            let hung = Gated::never_closes(home.daemon.service.clone());
            let peers = match journal_hangs {
                true => hung.clone(),
                false => home.daemon.service.clone(),
            };
            let calls = Rc::new(Cell::new(0));
            let mute = || {
                if !journal_hangs {
                    for method in PEERS_BRIDGE_METHODS {
                        worker.every(method, Fault::Hold);
                    }
                }
                calls.set(worker.calls.borrow().len());
            };
            let (took, here, there) = cancelled_within(&remote, &home, peers, FINISH_MS, mute).await;
            let bound = Duration::from_millis(FINISH_MS as u64);
            // The bound, and room for the session to notice the end on a loaded machine.
            assert!(
                took >= bound && took < bound + Duration::from_secs(3),
                "{took:?}, {journal_hangs}"
            );
            // The side that answers is closed; the other keeps its mirror for its own daemon's recovery.
            match journal_hangs {
                true => {
                    assert_eq!(hung.hung_closes.as_ref().unwrap().get(), 1);
                    assert_eq!((here.state, there.state), (open, closed));
                }
                false => {
                    assert!(worker.calls.borrow().len() > calls.get());
                    assert_eq!((here.state, there.state), (closed, open));
                }
            }
            let mut warned = home.lines.all();
            warned.retain(|line| line.message == "delegation bridge mirrors not closed");
            let side = if journal_hangs { "home" } else { "remote" };
            assert_eq!(warned.len(), 1);
            assert_eq!(warned[0].fields["failed"], json!([format!("{side}: out of time")]));
        });
    }
}

#[test]
fn a_mirror_that_cannot_be_closed_is_tried_three_times() {
    let refused = Fault::Refuse("STORE_LOCK_TIMEOUT", "the mailbox is busy");
    for (failures, tried) in [(1, 2), (2, 3), (3, 3)] {
        local(async {
            let (remote, home) = (Remote::new(), Home::new().await);
            let worker = remote.worker.clone();
            let fail = || (0..failures).for_each(|_| worker.next("peers.bridge.closeMirror", refused.clone()));
            let peers = home.daemon.service.clone();
            let (_, here, there) = cancelled_within(&remote, &home, peers, 10_000, fail).await;
            assert_eq!(worker.sent("peers.bridge.closeMirror").len(), tried);
            assert_eq!(here.state, PeerParticipantState::Closed);
            let closed = failures < 3;
            assert_eq!(there.state == PeerParticipantState::Closed, closed);
            let not_closed = home.lines.at(LogLevel::Warn);
            assert_eq!(not_closed.is_empty(), closed, "{not_closed:?}");
        });
    }
}

#[test]
fn a_session_that_recovers_the_step_from_its_receipt_picks_the_bridge_up() {
    local(async {
        let (remote, mut home) = (Remote::new(), Home::new().await);
        let first = home.open(&remote).await;
        let running = prompt(&first, for_turn(turn(&home.parent)));
        let agent = agent_there(&remote).await;
        let here = home.mirror_of(&agent).await.participant_id;
        let there = lead_there(&remote, &home).await.participant_id;
        let question = home.daemon.send(&home.lead, &here, "which test fails?").await;
        let copy = next(&remote.agents, &agent).await;
        first.close().await.unwrap();
        assert!(running.await.unwrap().unwrap_err().is(ErrorCode::AgentTransport));

        // Sent while no session bridges: each waits in the other's mirror.
        home.daemon.send(&home.lead, &here, "and since when?").await;
        let reply = |input: &mut PeerSendInput| input.in_reply_to = Some(copy.message_id.clone());
        let answered = remote.agents.try_send(&agent, &there, "the parser one", reply);
        answered.await.unwrap();

        // Nothing the first held in memory survives: a new peer service over the same journal, and a new
        // session that knows the receipts on disk, for a later attempt of the step.
        home.daemon.service = service_over(&home.journal);
        let second = home.open(&remote).await;
        let mut again = turn(&home.parent);
        again.attempt = 2;
        again.step_run_id = "step_01JD0000000000000000000001".to_owned();
        let running = prompt(&second, for_turn(again));
        assert_eq!(next(&remote.agents, &agent).await.body, "and since when?");
        let answer = next(&home.daemon, &home.lead).await;
        // It is still threaded, by what the journals record of the copies.
        assert_eq!(
            (answer.body.as_str(), answer.in_reply_to),
            ("the parser one", Some(question))
        );

        remote.worker.end_run(DELEGATED, "succeeded");
        assert_eq!(running.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
        assert!(remote.agents.inbox(&agent).await.is_empty() && home.daemon.inbox(&home.lead).await.is_empty());
        // One run, one mirror on each side, and the one here closed with the run.
        assert_eq!(remote.worker.sent("runs.admit").len(), 1);
        assert_eq!(remote.worker.sent("peers.bridge.mirror").len(), 1);
        assert_eq!(mirrors(&remote.agents).await.len(), 1);
        let mirrors = mirrors(&home.daemon).await;
        assert_eq!(mirrors.len(), 1);
        assert_eq!(
            (&mirrors[0].participant_id, mirrors[0].state),
            (&here, PeerParticipantState::Closed)
        );
    });
}
