//! Presence-only changes reach a subscribed client (#2254; protocol 2.166; experimental flag
//! `peer-collaboration`). The journal service, the step seam and presence from what the step holds
//! behind the real transport and guard: a step's turn begins, a blocking `inbox_wait` begins and
//! ends, the turn ends, and with nothing written to the mailbox each one sends `peers.changed` with
//! `reason: "presence"`, gated like every `peers.changed`, after which `peers.participants.list` says
//! idle → busy → listening → busy → idle. From
//! packages/daemon/test/peers-presence-frames-2254.test.ts. Synthetic credentials and ids only.
//!
//! The TypeScript takes the service and the seam from `createPeerRuntime`. That needs the
//! orchestrator, which this crate's tests cannot name, so [`runtime`] wires the two as it does,
//! without the run's lease: this process always holds it here.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use orrery_auth::principal::PresetName;
use orrery_base::{AbortController, Promise, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, TurnResult};
use orrery_core::peers::{PeerService, PeerWaitOptions, PeerWaitOutcome, resolve_node_collaboration};
use orrery_js::json::{from_value, to_value};
use orrery_model::{NodeCollaboration, PeerCollaborationConfig, PeerPresence};
use orrery_peers::{
    HeldPresence, JournalPeerService, JournalPeerServiceOptions, PeerStepInput, PeerStepSeam, PeerStepSeamOptions,
};
use orrery_protocol::generated::peers::PEERS_CHANGED;
use orrery_protocol::{PeersChangedParams, PeersParticipantsListResult};
use orrery_schema::Parse;
use orrery_store::InMemoryMailboxJournal;
use orrery_testkit::{FakeSession, until};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use crate::peer_support::with_the_flag;
use crate::support::{Daemon, Models, World};

fn config() -> Option<PeerCollaborationConfig> {
    from_value(json!({ "groups": { "build-team": { "maxParticipants": 4 } } })).ok()
}

/// The service with live presence, and the seam that tells it of the turns of a step.
fn runtime() -> (JournalPeerService, Rc<PeerStepSeam>) {
    let held: Rc<OnceCell<Weak<PeerStepSeam>>> = Rc::default();
    let journal = InMemoryMailboxJournal::new(orrery_base::system_clock());
    let mut options = JournalPeerServiceOptions::new(Rc::new(journal));
    options.presence_interval_ms = Some(20);
    let seam = held.clone();
    options.presence = Some(Rc::new(move |participant, facts| {
        let seam = seam.get().and_then(Weak::upgrade);
        let presence = match seam.and_then(|seam| seam.held_presence(&participant)) {
            None => PeerPresence::Disconnected,
            Some(HeldPresence::Idle) => PeerPresence::Idle,
            Some(HeldPresence::Busy) if facts.waiting => PeerPresence::Listening,
            Some(HeldPresence::Busy) => PeerPresence::Busy,
        };
        Box::pin(async move { Ok(presence) })
    }));
    let service = JournalPeerService::new(options);

    let mut options = PeerStepSeamOptions::new(Rc::new(service.clone()));
    let tells = service.clone();
    options.presence_changed = Some(Rc::new(move |scope_id| tells.presence_changed(scope_id)));
    options.collaboration = Some(Rc::new(config));
    let seam = Rc::new(PeerStepSeam::new(options));
    held.set(Rc::downgrade(&seam)).unwrap();
    (service, seam)
}

/// A session that says it serves the peer tools. Its turn ends when `turn` does.
fn session(turn: Promise<()>) -> Rc<dyn AgentSession> {
    let mut session = FakeSession::new("sess_1", "local-a");
    session.served_local_mcp_servers = Some(vec!["orrery-peers".to_owned()]);
    session.on_prompt = Some(Box::new(move |_, _| {
        let turn = turn.clone();
        Box::pin(async move {
            turn.await;
            Ok(TurnResult::new(StopReason::EndTurn, 1))
        })
    }));
    Rc::new(session)
}

/// What the run's only participant reads.
async fn presence(daemon: &Daemon, token: &str) -> PeerPresence {
    let params = json!({ "runId": "run-root" });
    let listed = daemon.result(token, "peers.participants.list", params).await;
    PeersParticipantsListResult::parse(&listed).unwrap().participants[0].presence
}

// describe("presence-only peers.changed through the daemon (#2254, 2.166)")

#[test]
fn tells_idle_busy_listening_busy_idle_with_no_message_traffic_and_each_reads_so() {
    with_the_flag(async {
        let world = World::new();
        world.created("run-root", None).await;
        world.created("run-other", None).await;
        world.ownership.record("run-root", "bot").unwrap();
        world.ownership.record("run-other", "eve").unwrap();
        let owner_token = world.issue("laptop", PresetName::Owner).await.token;
        let eve_token = world.issue("eve", PresetName::Client).await.token;
        let (service, seam) = runtime();
        let daemon = world.serve(Models {
            peers: Some(Rc::new(service.clone())),
            ..Models::default()
        });
        let daemon = daemon.await;

        let node = json!({ "group": "build-team", "can": ["discover", "send", "receive"] });
        let node = NodeCollaboration::parse(&node).unwrap();
        let step = seam.for_step(PeerStepInput {
            root_run_id: "run-root".to_owned(),
            owner_principal_id: "bot".to_owned(),
            run_id: "run-root".to_owned(),
            step_run_id: "step-work".to_owned(),
            delegation_id: "step-work".to_owned(),
            node_id: "work".to_owned(),
            label: "work".to_owned(),
            role: None,
            branch_key: None,
            collaboration: resolve_node_collaboration(config().as_ref(), &node).unwrap(),
        });
        step.servers();
        let (turn, end_turn) = Promise::with_resolver();
        let base = session(turn);
        step.opened(base.clone(), "local-a").await.unwrap();
        let view = step.tracked(base);
        sleep(Duration::from_millis(50)).await;

        let owner = daemon.listen(&owner_token, json!({}), PEERS_CHANGED).await;
        let eve = daemon.listen(&eve_token, json!({}), PEERS_CHANGED).await;
        assert_eq!(presence(&daemon, &owner_token).await, PeerPresence::Idle);

        /// The next presence frame after `$act`, then what the participant reads.
        macro_rules! step {
            ($act:expr, $word:expr) => {{
                let before = owner.borrow().len();
                let acted = $act;
                until(|| owner.borrow().len() > before).await;
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let now = presence(&daemon, &owner_token).await;
                    if now == $word {
                        break;
                    }
                    assert!(Instant::now() < deadline, "{now:?} is not {:?}", $word);
                    sleep(Duration::from_millis(5)).await;
                }
                // The interval passes, so the next change is told at once.
                sleep(Duration::from_millis(30)).await;
                acted
            }};
        }

        let prompt = async move { view.prompt("go".into(), Default::default()).await.is_ok() };
        let prompted = step!(orrery_base::spawn(prompt), PeerPresence::Busy);
        let caller = step.caller().unwrap();
        let abort = AbortController::new();
        let options = PeerWaitOptions {
            timeout_ms: 60_000,
            signal: Some(abort.signal()),
        };
        let wait = async move { service.wait(&caller, options).await.unwrap() };
        let waited = step!(orrery_base::spawn(wait), PeerPresence::Listening);
        step!(abort.abort_default(), PeerPresence::Busy);
        assert_eq!(waited.await.unwrap(), PeerWaitOutcome::Cancelled);
        step!(end_turn.resolve(()), PeerPresence::Idle);
        assert!(prompted.await.unwrap());

        // Every frame was presence alone: the reason, the scope's last sequence, the root run.
        let frames = owner.borrow();
        let frames: Vec<_> = (frames.iter())
            .map(|frame| PeersChangedParams::parse(frame).unwrap())
            .collect();
        assert!(frames.len() >= 4);
        for frame in &frames {
            assert_eq!(to_value(&frame.reason), "presence");
            assert_eq!(frame.run_id, "run-root");
        }
        let sequences: HashSet<_> = frames.iter().map(|frame| frame.mailbox_seq).collect();
        assert_eq!(sequences.len(), 1);
        // Gated like every peers.changed: a credential that cannot read run-root hears none of them.
        assert!(eve.borrow().is_empty(), "{eve:?}");
    });
}
