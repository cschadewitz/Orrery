//! packages/agents/test/peer-tools-handlers.test.ts: the binding is the engine's, refusals are fixed
//! texts chosen by code, a limit is named, and a batch `inbox_read` hands back is received only at
//! the receipt of that very answer.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, Json, OrreryError, json};
use orrery_core::peers::PeerCaller;
use orrery_guards::peer_tools::{
    InboxAckResult, InboxReadResult, PEER_MESSAGE_NOTICE, PEER_TOOL_FAILED, PeerSendResult, PeerSteerOutcome,
    PeerToolBinding, PeerToolCallContext, PeerToolHandlers, PeerToolOutcome, PeerToolRefusalCode, peer_limit_refusal,
    peer_refusal,
};
use orrery_mcp::call_peer_tool;
use orrery_model::{
    InboxAckArgs, InboxReadArgs, PeerDeliveredVia, PeerDeliveryState, PeerErrorCode, PeerSendArgs, PeerToolName,
    PeersListArgs,
};
use orrery_peers::{
    PeerToolCallRecord, PeerToolHandlerOptions, PeerToolHandlersWithReceipts, ServicePeerTools, peer_tool_handlers,
    peer_tool_refusal_for,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::support::*;

struct Setup {
    peers: Peers,
    a: PeerCaller,
    b: PeerCaller,
    tools: Rc<ServicePeerTools>,
}

fn context(caller: Option<&PeerCaller>) -> PeerToolCallContext {
    PeerToolCallContext {
        binding: caller.map(|caller| PeerToolBinding {
            scope_id: caller.scope_id.clone(),
            participant_id: caller.participant_id.clone(),
            generation: caller.generation,
            run_id: ROOT.into(),
            step_run_id: "s".into(),
            delegation_id: "s".into(),
        }),
        tool_call_id: "call-1".into(),
        turn_id: Some("turn-1".into()),
        signal: AbortSignal::never(),
        committing: None,
    }
}

impl Setup {
    async fn new() -> Self {
        Self::limited(json!({})).await
    }

    async fn limited(limits: Json) -> Self {
        let peers = Peers::with(|options| {
            options.limits = Some(limits_of(limits));
            options.backoff_ms = Some(0);
        });
        let (a, b) = (peers.join("a").await, peers.join("b").await);
        let tools = peer_tool_handlers(Rc::new(peers.service.clone()), PeerToolHandlerOptions::default());
        Setup { peers, a, b, tools }
    }

    /// A message from `b` to `a`.
    async fn ask(&self, body: &str) -> String {
        self.peers.send(&self.b, &[&self.a], body).await
    }

    fn to_b(&self, body: &str) -> PeerSendArgs {
        PeerSendArgs::new(vec![self.b.participant_id.clone()], body.into())
    }

    /// `a` sends with this tool call in this turn.
    async fn call(&self, body: &str, call: &str, turn: &str) -> PeerToolOutcome<PeerSendResult> {
        let context = PeerToolCallContext {
            tool_call_id: call.into(),
            turn_id: Some(turn.into()),
            ..context(Some(&self.a))
        };
        self.tools.peer_send(self.to_b(body), context).await
    }

    async fn read(&self) -> InboxReadResult {
        let read = self.tools.inbox_read(InboxReadArgs::default(), context(Some(&self.a)));
        read.await.unwrap()
    }

    async fn ack(&self, caller: &PeerCaller, id: &str, receipt: Option<String>) -> PeerToolOutcome<InboxAckResult> {
        let args = InboxAckArgs {
            message_ids: vec![id.to_owned()],
            receipt,
        };
        self.tools.inbox_ack(args, context(Some(caller))).await
    }

    async fn state(&self, id: &str) -> PeerDeliveryState {
        self.peers.delivery_state(id, &self.a).await
    }
}

const NO_TURN: PeerToolRefusalCode = PeerToolRefusalCode::NoTurn;

#[test]
fn refuses_outside_a_live_turn_and_for_a_session_with_no_participant() {
    local(async {
        let t = Setup::new().await;
        let outside = PeerToolCallContext {
            turn_id: None,
            ..context(Some(&t.a))
        };
        let refused = t.tools.peers_list(PeersListArgs::default(), outside).await;
        assert_eq!(refused.unwrap_err(), peer_refusal(NO_TURN, None));
        let stranger = peer_refusal(PeerToolRefusalCode::NotParticipant, None);
        assert_eq!(stranger.code.as_str(), "PEER_NOT_PARTICIPANT");
        let refused = t.tools.peers_list(PeersListArgs::default(), context(None)).await;
        assert_eq!(refused.unwrap_err(), stranger);
        let refused = t.tools.inbox_read(InboxReadArgs::default(), context(None)).await;
        assert_eq!(refused.unwrap_err(), stranger);
    });
}

#[test]
fn refuses_arguments_that_do_not_parse_including_a_sender_with_the_fixed_text() {
    local(async {
        let t = Setup::new().await;
        let forged = json!({ "to": [t.b.participant_id], "body": "x", "from": t.b.participant_id });
        let call = call_peer_tool(&*t.tools, PeerToolName::PeerSend, forged, context(Some(&t.a)));
        let refusal = call.await.unwrap_err();
        assert_eq!(refusal, peer_refusal(PeerToolRefusalCode::BadInput, None));
        assert_eq!(refusal.code.as_str(), "PEER_BAD_INPUT");
    });
}

#[test]
fn derives_the_key_from_the_tool_call_so_a_repeated_transport_call_sends_once() {
    local(async {
        let t = Setup::new().await;
        let first = t.call("hi", "call-1", "turn-1").await.unwrap();
        let again = t.call("hi", "call-1", "turn-1").await.unwrap();
        assert_eq!((&again.message_id, again.replayed), (&first.message_id, true));
        assert_eq!(t.peers.claim(&t.b, PeerDeliveredVia::Tools).await.messages.len(), 1);
        // The turn too: one call id repeated in another turn is a new send.
        let next = t.call("2", "call-1", "turn-2").await.unwrap();
        assert!(!next.replayed);
        assert_ne!(next.message_id, first.message_id);
    });
}

#[test]
fn names_the_limit_it_hit() {
    local(async {
        let t = Setup::limited(json!({ "sendsPerMinute": 1 })).await;
        t.call("1", "c1", "turn-1").await.unwrap();
        let refusal = t.call("2", "c2", "turn-1").await.unwrap_err();
        assert_eq!(refusal.code.as_str(), "PEER_LIMIT");
        assert_eq!(refusal.text, peer_limit_refusal("sendsPerMinute"));
    });
}

#[test]
fn hands_messages_back_framed_a_call_that_ended_first_hands_nothing() {
    local(async {
        let t = Setup::new().await;
        t.ask("q").await;
        let ended = AbortController::new();
        ended.abort_default();
        let late = PeerToolCallContext {
            signal: ended.signal(),
            ..context(Some(&t.a))
        };
        let refused = t.tools.inbox_read(InboxReadArgs::default(), late).await;
        assert_eq!(refused.unwrap_err().code, NO_TURN);
        let read = t.read().await;
        assert_eq!((read.notice.as_str(), read.remaining), (PEER_MESSAGE_NOTICE, 0));
        let messages: Vec<_> = (read.messages.iter())
            .map(|m| (&m.from.id, m.body.as_str(), m.redelivery))
            .collect();
        assert_eq!(messages, [(&t.b.participant_id, "q", None)]);
    });
}

#[test]
fn counts_a_batch_received_only_at_its_own_answers_receipt_never_when_the_answer_is_handed_out() {
    local(async {
        let t = Setup::new().await;
        let id = t.ask("q").await;
        let receipt = t.read().await.receipt.unwrap();
        let base64url = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        assert!(receipt.len() == 24 && receipt.bytes().all(base64url), "{receipt}");
        // Handed out, but the answer may yet be lost on its way: still claimed.
        assert_eq!(t.state(&id).await, PeerDeliveryState::Claimed);
        let acked = t.ack(&t.a, &id, Some(receipt)).await.unwrap();
        assert_eq!(acked.acknowledged, std::slice::from_ref(&id));
        assert_eq!(t.state(&id).await, PeerDeliveryState::Acknowledged);
    });
}

#[test]
fn an_id_alone_a_stale_receipt_or_another_generations_receipt_confirms_nothing() {
    local(async {
        let t = Setup::new().await;
        let id = t.ask("q").await;
        // The first answer is lost; the agent knows the id from it (say, an earlier attempt), not its
        // receipt.
        let first = t.read().await.receipt;
        let acked = t.ack(&t.a, &id, None).await.unwrap();
        assert_eq!((acked.acknowledged, acked.not_acknowledged), (vec![], vec![id.clone()]));
        assert_eq!(t.state(&id).await, PeerDeliveryState::Claimed);
        // The same receipt from a session enrolled with another generation: not this caller's.
        let other = PeerCaller {
            generation: t.a.generation + 1,
            ..t.a.clone()
        };
        let _ = t.ack(&other, &id, first.clone()).await;
        assert_eq!(t.state(&id).await, PeerDeliveryState::Claimed);
        // The turn ends: the unreceipted batch goes back as possibly delivered, and its receipt dies.
        t.tools.settle_receipts(&t.a).await;
        let acked = t.ack(&t.a, &id, first.clone()).await.unwrap();
        assert_eq!(acked.not_acknowledged, std::slice::from_ref(&id));
        assert_eq!(t.state(&id).await, PeerDeliveryState::Pending);
        // The next answer carries a new receipt, used once.
        let again = t.read().await;
        assert_ne!(again.receipt, first);
        assert_eq!(
            again.messages.iter().map(|m| m.redelivery).collect::<Vec<_>>(),
            [Some(true)]
        );
        t.ack(&t.a, &id, again.receipt).await.unwrap();
        assert_eq!(t.state(&id).await, PeerDeliveryState::Acknowledged);
    });
}

#[test]
fn releases_what_the_agent_never_acknowledged_at_the_turns_end_as_a_possible_repeat() {
    local(async {
        let t = Setup::new().await;
        t.ask("lost on the way").await;
        // The answer is handed to the relay, and lost: the agent never sees it.
        t.read().await;
        t.tools.settle_receipts(&t.a).await;
        let again = t.read().await.messages;
        assert_eq!(
            (again[0].body.as_str(), again[0].redelivery),
            ("lost on the way", Some(true))
        );
    });
}

#[test]
fn says_a_steer_request_is_not_available_unless_the_route_can_try_it_and_records_each_call() {
    local(async {
        let t = Setup::new().await;
        let records = Rc::new(RefCell::new(Vec::new()));
        let steering = peer_tool_handlers(
            Rc::new(t.peers.service.clone()),
            PeerToolHandlerOptions {
                steer_available: Some(Rc::new(|_| true)),
                on_outcome: Some({
                    let records = records.clone();
                    Rc::new(move |record: &PeerToolCallRecord| records.borrow_mut().push(record.clone()))
                }),
                ..PeerToolHandlerOptions::default()
            },
        );
        let steer = async |tools: &ServicePeerTools, call: &str| {
            let args = PeerSendArgs {
                steer: Some(true),
                ..t.to_b("now")
            };
            let context = PeerToolCallContext {
                tool_call_id: call.into(),
                ..context(Some(&t.a))
            };
            tools.peer_send(args, context).await.unwrap()
        };
        let plain = steer(&t.tools, "s1").await;
        assert_eq!(plain.steer, Some(PeerSteerOutcome::NotAvailable));
        let tried = steer(&steering, "s2").await;
        assert_eq!(tried.steer, Some(PeerSteerOutcome::Requested));
        // Each call is told, by id and code, never with a body.
        steering
            .peers_list(PeersListArgs::default(), context(None))
            .await
            .unwrap_err();
        let sent = PeerToolCallRecord {
            tool: PeerToolName::PeerSend,
            participant_id: Some(t.a.participant_id.clone()),
            refused: None,
            message_ids: vec![tried.message_id],
        };
        let refused = PeerToolCallRecord {
            tool: PeerToolName::PeersList,
            participant_id: None,
            refused: Some(PeerToolRefusalCode::NotParticipant),
            message_ids: vec![],
        };
        assert_eq!(*records.borrow(), [sent, refused]);
    });
}

#[test]
fn an_error_that_is_no_peer_refusal_never_reaches_the_agent() {
    let refusal = peer_tool_refusal_for(&OrreryError::plain("/home/someone/secret.txt"));
    assert_eq!(refusal.text, PEER_TOOL_FAILED);
    assert_eq!(refusal.code, PeerToolRefusalCode::Peer(PeerErrorCode::PeerUnavailable));
}
