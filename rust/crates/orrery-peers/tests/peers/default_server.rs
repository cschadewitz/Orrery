//! packages/engine/test/peers-integration.test.ts, the seam's part: a step serves the one
//! `orrery-peers` server by default, enrolled at the generation its session's open registered, its
//! receipts settle at the turn's end, and the shim reaches the same handlers.

use std::rc::Rc;

use orrery_base::{AbortSignal, Json, json};
use orrery_contracts::agents::{AgentSession, LocalMcpCallContext, LocalMcpServer};
use orrery_core::peers::PeerCaller;
use orrery_guards::peer_tools::{PeerToolRefusalCode, peer_refusal};
use orrery_model::{PeerCloseReason, PeerDeliveryState};
use orrery_peers::{PeerSeatKey, PeerStepInput, PeerStepSeam, PeerStepSeamOptions};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::runs::{config, session, session_with, step_input};
use super::support::{Peers, code};

struct Fixture {
    peers: Peers,
    seam: PeerStepSeam,
    tx: PeerCaller,
}

impl Fixture {
    async fn new() -> Self {
        let peers = Peers::new();
        let mut options = PeerStepSeamOptions::new(Rc::new(peers.service.clone()));
        options.collaboration = Some(Rc::new(config));
        let tx = peers.join("tx").await;
        Fixture {
            peers,
            seam: PeerStepSeam::new(options),
            tx,
        }
    }
}

fn input() -> PeerStepInput {
    step_input("run_ROOT", "step_1", "work")
}

/// The answer to one call without arguments in turn `turn`: its text, or the refusal's.
async fn call(server: &Rc<dyn LocalMcpServer>, tool: &str, turn: &str) -> Result<Json, String> {
    let context = LocalMcpCallContext {
        turn_id: Some(turn.into()),
        ..LocalMcpCallContext::default()
    };
    let result = server
        .call(tool, json!({}), AbortSignal::never(), context)
        .await
        .unwrap();
    let text: String = result.content.iter().map(|content| content.text()).collect();
    match result.is_error == Some(true) {
        true => Err(text),
        false => Ok(orrery_js::json::parse(&text).unwrap()),
    }
}

#[test]
fn answers_only_once_the_open_enrolled_it_at_that_opens_generation() {
    local(async {
        let t = Fixture::new().await;
        let step = t.seam.for_step(input());
        let server = step.servers()[0].clone();
        assert_eq!(server.name(), "orrery-peers");
        // Before the session opened: no participant to speak for.
        let refused = |code| Err(peer_refusal(code, None).text);
        assert_eq!(
            call(&server, "peers_list", "t1").await,
            refused(PeerToolRefusalCode::NotParticipant)
        );
        step.opened(session("sess_1"), "local-a").await.unwrap();
        let listed = call(&server, "peers_list", "t1").await.unwrap();
        let ids: Vec<_> = listed["peers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|peer| &peer["id"])
            .collect();
        assert_eq!(ids, [&json!(t.tx.participant_id)]);

        // A replaced session takes the next generation; the first session's server is now stale.
        let again = t.seam.for_step(PeerStepInput {
            step_run_id: "step_1b".into(),
            ..input()
        });
        let second = again.servers()[0].clone();
        again.opened(session("sess_2"), "local-a").await.unwrap();
        assert!(call(&server, "peers_list", "t2").await.is_err());
        assert!(call(&second, "peers_list", "t2").await.is_ok());
    });
}

#[test]
fn settles_what_inbox_read_handed_out_at_the_turns_end_and_lends_the_shim_the_same_handlers() {
    local(async {
        let t = Fixture::new().await;
        let step = t.seam.for_step(input());
        let server = step.servers()[0].clone();
        step.opened(session("sess_1"), "local-a").await.unwrap();
        let me = step.caller().unwrap();
        let sent = t.peers.send(&t.tx, &[&me], "q").await;
        let read = call(&server, "inbox_read", "t1").await.unwrap();
        assert_eq!(read["messages"].as_array().unwrap().len(), 1);
        assert_eq!(t.peers.delivery_state(&sent, &me).await, PeerDeliveryState::Claimed);
        // The shim's route reaches these same handlers, only for the open participant at its
        // generation.
        let seat = PeerSeatKey {
            participant_id: &step.participant_id,
            generation: 1,
            step_run_id: "step_1",
        };
        let same = t.seam.handlers_of(seat).unwrap();
        assert!(Rc::ptr_eq(&same, &step.tools().unwrap().handlers()));
        assert!(t.seam.handlers_of(PeerSeatKey { generation: 2, ..seat }).is_none());
        // The turn ended without an acknowledgment: back to pending, as possibly delivered.
        (step.delivery().settle_receipts.unwrap())().await;
        assert_eq!(t.peers.delivery_state(&sent, &me).await, PeerDeliveryState::Pending);
        step.close(PeerCloseReason::StepCompleted).await.unwrap();
        assert!(t.seam.handlers_of(seat).is_none());
    });
}

#[test]
fn refuses_a_session_that_cannot_carry_the_tools_for_a_node_that_may_send() {
    local(async {
        let t = Fixture::new().await;
        let step = t.seam.for_step(input());
        step.servers();
        let bare: Rc<dyn AgentSession> = Rc::new(session_with("sess_1", &[], None));
        assert_eq!(code(step.opened(bare, "plain-acp").await), "PEER_UNSUPPORTED");
    });
}
