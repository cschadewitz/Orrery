//! The five-agent proof (#1856, #377 C5), from packages/daemon/test: peers-five-agents-1856.test.ts
//! reads the synthetic run through a real daemon, and peers-five-agents-durable-1856.test.ts runs it over
//! a JSONL mailbox journal, rebuilt from the same file for the restart case, with the delegate served
//! across the delegation bridge from a second service whose tunnel is cut and restored. No agent
//! processes, and synthetic credentials and ids only: neither is a native five-agent qualification.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{ExecFile, FakeClock, Json, OrreryError, Result, Subscription, json};
use orrery_core::features::only_features;
use orrery_core::peers::*;
use orrery_delegation::peer_bridge::{LocalPeerBridgeEnd, bridged_idempotency_key};
use orrery_js::json::{from_value, parse};
use orrery_model::{
    PeerArtifactRef, PeerAttempt, PeerBindingStep, PeerBridgedOrigin, PeerCloseReason, PeerLimitsInput,
    PeerParticipant, PeerParticipantState,
};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions};
use orrery_protocol::generated::peers::PEERS_CHANGED;
use orrery_server::DaemonHandle;
use orrery_store::{InMemoryMailboxJournal, JsonlMailboxJournal};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::five_agents::*;
use crate::peers::{Bridges, T0, World, bridges, caller, peer_service, peers, registration, scope};
use crate::support::{Client, request, rpc_as, run};

const ROOT: &str = "run-five-agents";

/// The bounds the proof runs with, so a full mailbox is reached before the send rate.
fn limits() -> PeerLimitsInput {
    from_value(json!({ "mailboxDepth": 8 })).unwrap()
}

/// The sweeper's pass, which writes expiry on a journal-backed service.
fn sweep_of(service: JournalPeerService, scope_id: String) -> orrery_base::LocalBoxFuture<'static, Result<usize>> {
    Box::pin(async move { service.sweep(&scope_id).await })
}

/// The synthetic run behind a daemon that only reads.
struct Proof {
    daemon: DaemonHandle,
    owner: String,
    bot: String,
    eve: String,
    /// `runs.read` over every run, without `artifacts.read`.
    reader: String,
    service: JournalPeerService,
    evidence: FiveAgentsEvidence,
}

impl Proof {
    async fn new(seed: u32) -> Self {
        let world = World::new();
        world.created(ROOT, json!({ "workflowId": "five" })).await;
        world.ownership.record(ROOT, "bot").unwrap();
        let clock = FakeClock::at(T0);
        let service = peer_service(&clock, |options| options.limits = Some(limits()));
        let daemon = world
            .serve(false, |options| options.peers = Some(peers(&service)))
            .await;
        let swept = service.clone();
        let evidence = run_five_agents(FiveAgentsOptions {
            service: Rc::new(service.clone()),
            advance: Box::new(move |ms| clock.advance(ms)),
            seed,
            root_run_id: ROOT.to_owned(),
            limits: *service.limits(),
            restart: None,
            drop_tunnel: None,
            delegate_origin: None,
            level: FiveAgentsLevel::Synthetic,
            sweep: Box::new(move |scope_id| sweep_of(swept.clone(), scope_id)),
        });
        Proof {
            daemon,
            owner: world.token("laptop", PresetName::Owner).await,
            bot: world.token("bot", PresetName::Client).await,
            eve: world.token("eve", PresetName::Client).await,
            reader: world.granted("reader", &[Permission::RunsRead]).await,
            evidence: evidence.await.unwrap(),
            service,
        }
    }

    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc_as(&self.daemon, token, &request(1, method, params)).await
    }

    /// Everything a client shows for the run: the participants and every message, or the code each was
    /// refused with.
    async fn view(&self, token: &str) -> (Json, Json) {
        let listed = |answer: Json, name: &str| match answer["ok"] == json!(true) {
            true => answer["result"][name].clone(),
            false => answer["error"]["code"].clone(),
        };
        let on = json!({ "runId": ROOT });
        let participants = self.call(token, "peers.participants.list", on).await;
        let on = json!({ "runId": ROOT, "limit": 200 });
        let messages = self.call(token, "peers.messages.list", on).await;
        (listed(participants, "participants"), listed(messages, "messages"))
    }

    async fn message(&self, token: &str, message_id: &str) -> Json {
        let on = json!({ "runId": ROOT, "messageId": message_id });
        self.call(token, "peers.messages.get", on).await["result"]["message"].clone()
    }

    async fn listen(&self, token: &str) -> Client {
        let mut client = Client::open_as(&self.daemon, token).await;
        client.subscribe(json!({})).await;
        client
    }

    /// The participants still open, in the order they are listed.
    async fn open(&self) -> Vec<PeerParticipant> {
        let everyone = self.service.participants(&self.evidence.scope_id).await.unwrap();
        let everyone = everyone.into_iter().map(|one| one.participant);
        everyone
            .filter(|one| one.state == PeerParticipantState::Registered)
            .collect()
    }

    /// A message that names an artifact of the run.
    async fn send(&self, from: PeerParticipant, to: &PeerParticipant, body: &str, call: &str) -> String {
        let from = caller(from);
        let input = PeerSendInput {
            to: vec![to.participant_id.clone()],
            body: body.to_owned(),
            artifact_refs: vec![PeerArtifactRef {
                artifact_id: "art-plan".to_owned(),
                run_id: Some(ROOT.to_owned()),
            }],
            idempotency_key: derived_peer_idempotency_key(&from.participant_id, from.generation, call, None),
            ..PeerSendInput::default()
        };
        self.service.send(&from, input).await.unwrap().message_id
    }
}

// describe("the five-agent proof through the daemon (#1856)")

/// "shows two reconnecting clients the same run with seed %i"
#[test]
fn shows_two_reconnecting_clients_the_same_run() {
    let _flag = only_features(&["peer-collaboration"]);
    for seed in [1, 1856] {
        run(async {
            let t = Proof::new(seed).await;
            // Synthetic, and without a durable restart or the bridge here: incomplete, with nothing broken.
            let evidence = &t.evidence;
            assert_eq!(evidence.level, FiveAgentsLevel::Synthetic);
            assert_eq!(evidence.status, FiveAgentsStatus::Incomplete, "{evidence:#?}");
            let mut missing: Vec<_> = evidence.missing.iter().map(|fault| fault.as_str()).collect();
            missing.sort_unstable();
            assert_eq!(missing, ["drop-tunnel", "restart-daemon"]);

            let (participants, messages) = t.view(&t.owner).await;
            assert_eq!(t.view(&t.bot).await, (participants.clone(), messages.clone()));
            assert_eq!(participants.as_array().unwrap().len(), 5);
            assert_eq!(messages.as_array().unwrap().len(), evidence.size.messages);

            // Both reconnect and hear the next change; both read it the same way.
            let mut heard_by_owner = t.listen(&t.owner).await;
            let mut heard_by_bot = t.listen(&t.bot).await;
            let open = t.open().await;
            let planner = open.iter().find(|one| one.label != "delegate").unwrap();
            let other = open.iter().find(|one| one.participant_id != planner.participant_id);
            t.send(
                planner.clone(),
                other.unwrap(),
                "one more, with a reference",
                "after-reconnect",
            )
            .await;
            heard_by_owner.wait_for(PEERS_CHANGED, 1).await;
            heard_by_bot.wait_for(PEERS_CHANGED, 1).await;
            let after = t.view(&t.owner).await;
            assert_eq!(t.view(&t.bot).await, after);
            assert_eq!(after.1.as_array().unwrap().len(), evidence.size.messages + 1);
            t.daemon.close().await.unwrap();
        });
    }
}

#[test]
fn shows_a_second_principal_only_its_part_and_a_stranger_nothing() {
    let _flag = only_features(&["peer-collaboration"]);
    run(async {
        let t = Proof::new(42).await;
        let open = t.open().await;
        let sent = t.send(open[0].clone(), &open[1], "see the plan", "ref").await;
        // runs.read without artifacts.read: the same messages, the reference counted and withheld.
        assert_eq!(t.view(&t.reader).await.1, t.view(&t.owner).await.1);
        let as_reader = t.message(&t.reader, &sent).await;
        let as_owner = t.message(&t.owner, &sent).await;
        assert_eq!(as_owner["artifactRefs"].as_array().unwrap().len(), 1);
        assert_eq!(as_reader["artifactRefCount"], json!(1));
        assert_eq!(as_reader["artifactRefs"], json!([]));
        // A principal that may not read the run sees no run at all.
        let hidden = json!("RUN_NOT_FOUND");
        assert_eq!(t.view(&t.eve).await, (hidden.clone(), hidden));
        t.daemon.close().await.unwrap();
    });
}

const SEEDS: [u32; 5] = [1, 7, 42, 1856, 20_261_210];
const REMOTE_ROOT: &str = "run-delegated";

/// A service whose every call fails while the tunnel to it is down, as each method of the TypeScript's
/// `tunnelled` end does: an end calls nothing but its service.
struct Tunnelled {
    service: JournalPeerService,
    down: Rc<Cell<bool>>,
}

impl Tunnelled {
    fn up(&self) -> Result<&JournalPeerService> {
        match self.down.get() {
            true => Err(OrreryError::plain("the delegation tunnel is down")),
            false => Ok(&self.service),
        }
    }
}

#[async_trait(?Send)]
impl PeerService for Tunnelled {
    async fn register(&self, input: PeerRegistration) -> Result<PeerParticipant> {
        self.up()?.register(input).await
    }
    async fn advance_generation(&self, input: PeerAdvance) -> Result<PeerParticipant> {
        self.up()?.advance_generation(input).await
    }
    async fn close(&self, scope_id: &str, participant_id: &str, reason: PeerCloseReason) -> Result<()> {
        self.up()?.close(scope_id, participant_id, reason).await
    }
    async fn discover(&self, caller: &PeerCaller, page: PeerPageRequest) -> Result<PeerPage<PeerDirectoryEntry>> {
        self.up()?.discover(caller, page).await
    }
    async fn send(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult> {
        self.up()?.send(caller, input).await
    }
    async fn claim(&self, caller: &PeerCaller, options: PeerClaimOptions) -> Result<PeerClaimBatch> {
        self.up()?.claim(caller, options).await
    }
    async fn confirm(&self, caller: &PeerCaller, claim_id: &str) -> Result<()> {
        self.up()?.confirm(caller, claim_id).await
    }
    async fn release(&self, caller: &PeerCaller, claim_id: &str, options: PeerReleaseOptions) -> Result<()> {
        self.up()?.release(caller, claim_id, options).await
    }
    async fn unacknowledged(&self, caller: &PeerCaller, bounds: PeerBatchBounds) -> Result<PeerUnacknowledged> {
        self.up()?.unacknowledged(caller, bounds).await
    }
    async fn acknowledge(&self, caller: &PeerCaller, message_ids: &[String]) -> Result<PeerAckResult> {
        self.up()?.acknowledge(caller, message_ids).await
    }
    async fn wait(&self, caller: &PeerCaller, options: PeerWaitOptions) -> Result<PeerWaitOutcome> {
        self.up()?.wait(caller, options).await
    }
    async fn participants(&self, scope_id: &str) -> Result<Vec<PeerParticipantSnapshot>> {
        self.up()?.participants(scope_id).await
    }
    async fn messages(&self, scope_id: &str, filter: PeerMessageFilter) -> Result<PeerPage<PeerMessageRecord>> {
        self.up()?.messages(scope_id, filter).await
    }
    async fn message(&self, scope_id: &str, message_id: &str) -> Result<Option<PeerMessageRecord>> {
        self.up()?.message(scope_id, message_id).await
    }
    async fn cancel(&self, scope_id: &str, message_id: &str, actor: PeerCancelActor) -> Result<()> {
        self.up()?.cancel(scope_id, message_id, actor).await
    }
    fn on_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Subscription {
        self.service.on_change(listener)
    }
}

/// The two services and the bridge between them.
#[derive(Clone)]
struct Across {
    /// The home service as it is now: a restart replaces it.
    home: Rc<RefCell<JournalPeerService>>,
    remote: JournalPeerService,
    /// The delegate's real participant.
    real: String,
    down: Rc<Cell<bool>>,
    bridges: Bridges,
}

impl Across {
    fn end(&self, service: Rc<dyn PeerService>, home: bool) -> LocalPeerBridgeEnd {
        let (root, workspace, step, node, owner) = match home {
            true => (ROOT, "ws-home", "delegate", "delegate", "operator"),
            false => (REMOTE_ROOT, "ws-remote", "remote", "worker", "delegate-ws-home"),
        };
        LocalPeerBridgeEnd {
            service,
            scope: scope(root),
            workspace_id: workspace.to_owned(),
            group: "five".to_owned(),
            binding: PeerBindingStep::new(root.to_owned(), format!("del-{step}"), node.to_owned()),
            attempt: PeerAttempt::new(format!("step-{step}-1")),
            owner_principal_id: owner.to_owned(),
        }
    }
}

#[async_trait(?Send)]
impl FiveAgentsTunnel for Across {
    /// A bridge built afresh each pass, over whichever home service is current, as a restarted parent's
    /// session would: it reconciles from the journals, never from memory.
    async fn forward(&self) {
        let home = Rc::new(self.home.borrow().clone());
        let remote = Rc::new(Tunnelled {
            service: self.remote.clone(),
            down: self.down.clone(),
        });
        let bridge = (self.bridges)(Rc::new(self.end(home, true)), Rc::new(self.end(remote, false)));
        bridge.pump().await;
    }

    fn restore(&self) {
        self.down.set(false);
    }

    /// A forwarded copy is admitted under the original's id and the recipient's (`bridged_idempotency_key`): one
    /// per crossing.
    async fn copies(&self, message_id: &str) -> Result<usize> {
        let to_the_delegate = PeerMessageFilter {
            participant_id: Some(self.real.clone()),
            limit: Some(200),
            ..PeerMessageFilter::default()
        };
        let page = self
            .remote
            .messages(&peer_run_scope_id(REMOTE_ROOT), to_the_delegate)
            .await?;
        let key = bridged_idempotency_key(message_id, &self.real);
        let copies = page.items.iter().filter(|m| m.envelope.idempotency_key == key);
        Ok(copies.count())
    }
}

/// The proof over the JSONL journal in `dir`.
async fn durable_run(dir: &Path, seed: u32) -> FiveAgentsEvidence {
    let clock = FakeClock::at(T0);
    let store = dir.join(seed.to_string()).to_str().unwrap().to_owned();
    let journalled = clock.clone();
    let home = move || {
        let clock = Rc::new(journalled.clone());
        let journal = JsonlMailboxJournal::new(&store, clock.clone(), None);
        let mut options = JournalPeerServiceOptions::new(Rc::new(journal));
        options.clock = clock;
        options.limits = Some(limits());
        JournalPeerService::new(options)
    };
    let service = Rc::new(RefCell::new(home()));

    // The second daemon: the delegated run's own scope, with the delegate's real participant.
    let remote_clock = Rc::new(clock.clone());
    let journal = Rc::new(InMemoryMailboxJournal::new(remote_clock.clone()));
    let mut options = JournalPeerServiceOptions::new(journal);
    options.clock = remote_clock;
    let remote = JournalPeerService::new(options);
    let real = PeerRegistration {
        binding: orrery_model::PeerBinding::Step(PeerBindingStep::new(
            REMOTE_ROOT.to_owned(),
            "del-remote".to_owned(),
            "worker".to_owned(),
        )),
        groups: vec!["five".to_owned()],
        label: "delegate".to_owned(),
        owner_principal_id: "delegate-ws-home".to_owned(),
        attempt: PeerAttempt {
            agent_id: Some("worker".to_owned()),
            ..PeerAttempt::new("step-remote-1".to_owned())
        },
        ..registration(REMOTE_ROOT, REMOTE_ROOT, "remote")
    };
    let real = remote.register(real).await.unwrap().participant_id;

    let across = Rc::new(Across {
        home: service.clone(),
        remote,
        real: real.clone(),
        down: Rc::default(),
        bridges: bridges().await,
    });
    let (first, bounds) = (service.borrow().clone(), *service.borrow().limits());
    let (swept, restarted) = (service.clone(), service);
    let evidence = run_five_agents(FiveAgentsOptions {
        service: Rc::new(first),
        advance: Box::new(move |ms| clock.advance(ms)),
        seed,
        root_run_id: ROOT.to_owned(),
        limits: bounds,
        // A daemon restart: a new service over the same JSONL journal, nothing carried in memory.
        restart: Some(Box::new(move || {
            let service = home();
            *restarted.borrow_mut() = service.clone();
            Rc::new(service)
        })),
        drop_tunnel: Some(Box::new(move || {
            across.down.set(true);
            across.clone()
        })),
        delegate_origin: Some(PeerBridgedOrigin {
            workspace_id: "ws-remote".to_owned(),
            remote_participant_id: real,
        }),
        level: FiveAgentsLevel::Durable,
        sweep: Box::new(move |scope_id| sweep_of(swept.borrow().clone(), scope_id)),
    });
    evidence.await.unwrap()
}

// describe("the five-agent proof, durable (#1856)")

/// "passes every required case with seed %i"
#[test]
fn passes_every_required_case() {
    let _flag = only_features(&["peer-collaboration"]);
    for seed in SEEDS {
        run(async {
            let dir = TempDir::new().unwrap();
            let evidence = durable_run(dir.path(), seed).await;
            let broken: Vec<_> = evidence.invariants.iter().filter(|one| !one.held).collect();
            assert!(broken.is_empty(), "seed {seed}: {broken:?}");
            let faults = evidence.faults.iter();
            let not_passed: Vec<_> = faults
                .filter(|one| one.result != FiveAgentFaultResult::Passed)
                .collect();
            assert!(not_passed.is_empty(), "seed {seed}: {not_passed:?}");
            let mut faults: Vec<_> = evidence.faults.iter().map(|one| one.fault).collect();
            faults.sort_unstable();
            assert_eq!(faults, FiveAgentFault::ALL, "seed {seed}");
            assert_eq!(evidence.level, FiveAgentsLevel::Durable);
            assert_eq!(evidence.status, FiveAgentsStatus::Passed);
            assert!(evidence.missing.is_empty());
            for name in [
                "a restart keeps every admitted message",
                "a dropped tunnel holds a delivery to the delegate pending, and nothing crosses",
                "once the tunnel is back the message crosses exactly once",
            ] {
                assert!(
                    evidence.invariants.iter().any(|one| one.name == name),
                    "seed {seed}: {name}"
                );
            }
        });
    }
}

/// Set `ORRERY_PEER_EVIDENCE` to a path to keep the evidence.
#[test]
fn writes_evidence_the_report_renders_as_passed() {
    let _flag = only_features(&["peer-collaboration"]);
    run(async {
        let dir = TempDir::new().unwrap();
        let mut runs = Vec::new();
        for seed in SEEDS {
            runs.push(durable_run(dir.path(), seed).await);
        }
        let kept = std::env::var_os("ORRERY_PEER_EVIDENCE").map(PathBuf::from);
        let path = kept.unwrap_or_else(|| dir.path().join("evidence.json"));
        write_five_agent_evidence(&path, &runs);
        let written = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(written["note"].as_str().unwrap().starts_with("Durable proof"));
        // It exits with 0 only when every run passed.
        let tool = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tools/peer-evidence-report.js");
        let report = ExecFile::new("node", [tool, path.to_str().unwrap()]).run().await;
        let report = report.unwrap().stdout;
        assert!(report.contains("**Level: durable.**"), "{report}");
        assert!(report.contains("Overall: passed."), "{report}");
    });
}
