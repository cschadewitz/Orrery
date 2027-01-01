//! A coordinator thread as a principal participant (#1890, protocol 2.104): who may be one, and what
//! its inbox hands over. These call the model itself. They follow the model's own cases of
//! packages/daemon/test/coordinator-peers-principal-1890.test.ts, whose others go through the
//! coordinator's gateway and service. Synthetic principals, threads and runs.

use std::rc::Rc;

use orrery_auth::method::MethodContext;
use orrery_base::{Json, Result, json};
use orrery_core::peers::{PeerCaller, PeerClaimOptions, peer_run_scope_id, principal_peer_participant_id};
use orrery_model::{
    ActorVia, CoordinatorVia, HookVia, MutationActor, PeerDeliveredVia, PeerDelivery, PeerDeliveryMode,
    PeerDeliveryState, PeerParticipantState,
};
use orrery_protocol::generated::peers::PEER_PRINCIPAL_CONTENT_NOTICE;
use orrery_protocol::{
    PeersAckParams, PeersInboxParams, PeersInboxResult, PeersJoinParams, PeersParticipantsListParams, PeersSendParams,
};
use orrery_ui::peers_methods::{PeersMethodSources, peers_methods};
use orrery_ui::peers_model::{PeerRunFacts, PeersModel, PeersModelOptions, peers_model};
use orrery_ui::peers_principal::{
    PrincipalPeersCaller, PrincipalPeersModel, PrincipalPeersOptions, principal_peers_model, principal_send_key,
};
use pretty_assertions::assert_eq;

use crate::peer_support::{Changed, Peers, with_the_flag};

const ROOT: &str = "run_root";
const THREAD: &str = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const OTHER_THREAD: &str = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TC";
const SECOND_THREAD: &str = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TE";
const CLOSED_THREAD: &str = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TD";

struct Setup {
    peers: Peers,
    /// The service the model calls: the peers' own, whose `confirm` a test can fail.
    service: Rc<Changed>,
    reads: PeersModel,
    model: PrincipalPeersModel,
    api: PeerCaller,
}

/// Two agent steps already collaborate in the run's scope.
async fn setup() -> Setup {
    let peers = Peers::new();
    let api = peers.join(ROOT, ROOT, "api").await;
    peers.join(ROOT, ROOT, "web").await;
    let service = Rc::new(Changed::new(peers.service.clone()));
    let run = Rc::new(|run_id: String| {
        let parent = (run_id == "run_child").then(|| ROOT.to_owned());
        let facts = (run_id == ROOT || parent.is_some()).then_some(PeerRunFacts { parent_run_id: parent });
        Box::pin(async move { Ok(facts) }) as _
    });
    let reads = peers_model(PeersModelOptions::new(Rc::new(peers.service.clone()), run));
    let scopes = reads.clone();
    let model = principal_peers_model(PrincipalPeersOptions {
        service: service.clone(),
        scope_of: Rc::new(move |run_id| {
            let scopes = scopes.clone();
            Box::pin(async move { scopes.scope_of(&run_id).await })
        }),
        thread_owner: Rc::new(|thread| {
            let owner = match thread.as_str() {
                THREAD | SECOND_THREAD => Some("casey".to_owned()),
                OTHER_THREAD => Some("robin".to_owned()),
                _ => None,
            };
            Box::pin(async move { Ok(owner) })
        }),
        group_bound: None,
    });
    Setup {
        peers,
        service,
        reads,
        model,
        api,
    }
}

/// A read made for a thread.
fn reading(principal: &str, thread: &str) -> PrincipalPeersCaller {
    PrincipalPeersCaller {
        principal_id: Some(principal.to_owned()),
        via: None,
        thread: Some(thread.to_owned()),
    }
}

/// An approved action of a thread's.
fn acting(principal: &str, action: &str, thread: &str) -> PrincipalPeersCaller {
    PrincipalPeersCaller {
        principal_id: Some(principal.to_owned()),
        via: Some(CoordinatorVia::new(thread.to_owned(), action.to_owned())),
        thread: None,
    }
}

/// The address of the thread's participant in the run's scope.
fn address(thread: &str) -> String {
    principal_peer_participant_id(&peer_run_scope_id(ROOT), "casey", thread)
}

/// The code a call is refused with, or `resolved`.
fn code<T>(result: Result<T>) -> String {
    result.map_or_else(|error| error.code().as_str().to_owned(), |_| "resolved".to_owned())
}

impl Setup {
    async fn join(&self, caller: &PrincipalPeersCaller, run_id: &str, group: &str) -> String {
        let params = PeersJoinParams {
            run_id: run_id.to_owned(),
            groups: vec![group.to_owned()],
        };
        code(self.model.join(params, caller).await)
    }

    async fn joined(&self, thread: &str) {
        let caller = acting("casey", "act_1", thread);
        assert_eq!(self.join(&caller, ROOT, "build-team").await, "resolved");
    }

    async fn inbox(&self, caller: &PrincipalPeersCaller) -> Result<PeersInboxResult> {
        self.model.inbox(PeersInboxParams::new(ROOT.to_owned()), caller).await
    }

    /// The messages of a read of the thread's own, and whether each is a repeat.
    async fn read(&self, thread: &str) -> Vec<(String, bool)> {
        let inbox = self.inbox(&reading("casey", thread)).await.unwrap();
        (inbox.messages.into_iter())
            .map(|message| (message.message_id, message.redelivery))
            .collect()
    }

    /// The ids that were acknowledged, and the ones that were not.
    async fn ack(&self, caller: &PrincipalPeersCaller, ids: &[&str]) -> Result<(Vec<String>, Vec<String>)> {
        let params = PeersAckParams {
            run_id: ROOT.to_owned(),
            message_ids: ids.iter().map(|&id| id.to_owned()).collect(),
        };
        let result = self.model.ack(params, caller).await?;
        Ok((result.acknowledged, result.not_acknowledged))
    }

    fn to_api(&self, body: &str) -> PeersSendParams {
        PeersSendParams::new(ROOT.to_owned(), vec![self.api.participant_id.clone()], body.to_owned())
    }

    /// A message from an agent to the thread's participant.
    async fn send_to(&self, thread: &str, body: &str) -> String {
        let to = PeerCaller {
            participant_id: address(thread),
            ..self.api.clone()
        };
        self.peers.send(&self.api, &[&to], body).await.message_id
    }

    async fn delivery(&self, message_id: &str) -> PeerDelivery {
        use orrery_core::peers::PeerService;
        let record = self.peers.service.message(&self.api.scope_id, message_id).await;
        record.unwrap().unwrap().deliveries[&address(THREAD)].clone()
    }
}

fn owned(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|&id| id.to_owned()).collect()
}

#[test]
fn joins_as_its_owner_appears_in_the_participant_list_and_talks_like_any_participant() {
    with_the_flag(async {
        use orrery_core::peers::PeerService;
        let t = setup().await;
        let params = PeersJoinParams {
            run_id: ROOT.to_owned(),
            groups: owned(&["build-team"]),
        };
        let joined = t.model.join(params, &acting("casey", "act_1", THREAD)).await.unwrap();
        assert_eq!(joined.participant.participant_id, address(THREAD));
        assert_eq!(joined.participant.principal_id, "casey");
        let mut peers: Vec<_> = joined.peers.iter().map(|peer| peer.label.as_str()).collect();
        peers.sort_unstable();
        assert_eq!(peers, ["api", "web"]);
        // The participant list shows it apart, with its binding kind; the step rows are unchanged.
        let listed = PeersParticipantsListParams {
            run_id: "run_child".to_owned(),
        };
        let listed = t.reads.participants(listed).await.unwrap();
        let steps: Vec<_> = listed.participants.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(steps, ["api", "web"]);
        let [principal] = &listed.principals.unwrap()[..] else {
            panic!("not one principal participant");
        };
        assert_eq!(principal.participant_id, address(THREAD));
        assert_eq!(principal.delivery_mode, PeerDeliveryMode::Pull);
        assert_eq!(principal.state, PeerParticipantState::Registered);

        // An agent's message reaches the thread's inbox through a read, durable and in order.
        let first = t.send_to(THREAD, "first").await;
        t.send_to(THREAD, "second").await;
        let reader = reading("casey", THREAD);
        let inbox = t.inbox(&reader).await.unwrap();
        assert_eq!(inbox.notice, PEER_PRINCIPAL_CONTENT_NOTICE);
        let bodies: Vec<_> = inbox.messages.iter().map(|message| message.body.as_str()).collect();
        assert_eq!(bodies, ["first", "second"]);
        let acked = t.ack(&reader, &[&first]).await.unwrap();
        assert_eq!(acked, (owned(&[&first]), Vec::new()));
        assert_eq!(t.delivery(&first).await.state, PeerDeliveryState::Acknowledged);

        // Its approved send is admitted once under the action's key, and reaches the agent.
        let action = acting("casey", "act_2", THREAD);
        let sent = t.model.send(t.to_api("rebase on main"), &action).await.unwrap();
        assert_eq!((sent.replayed, sent.recipients), (false, 1));
        let again = t.model.send(t.to_api("rebase on main"), &action).await.unwrap();
        assert!(again.replayed);
        let claim = PeerClaimOptions::via(PeerDeliveredVia::Tools);
        let delivered = t.peers.service.claim(&t.api, claim).await.unwrap();
        let [message] = &delivered.messages[..] else {
            panic!("not one message");
        };
        assert_eq!(message.body, "rebase on main");
        assert_eq!(message.sender.participant_id, address(THREAD));
        assert_eq!(message.sender.label, "Coordinator");
        let record = t.peers.service.message(&t.api.scope_id, &sent.message_id).await;
        assert_eq!(
            record.unwrap().unwrap().envelope.idempotency_key,
            principal_send_key("act_2")
        );
    });
}

#[test]
fn participates_only_as_the_threads_owner_another_principal_thread_or_route_answers_as_missing() {
    with_the_flag(async {
        let t = setup().await;
        // Another principal naming the owner's thread, as an action or as a read.
        let robin = acting("robin", "act_1", THREAD);
        assert_eq!(t.join(&robin, ROOT, "build-team").await, "PEER_NOT_FOUND");
        t.joined(THREAD).await;
        let inbox = async |caller: PrincipalPeersCaller| code(t.inbox(&caller).await);
        assert_eq!(inbox(reading("robin", THREAD)).await, "PEER_NOT_FOUND");
        let sent = t.model.send(t.to_api("x"), &acting("robin", "act_2", THREAD)).await;
        assert_eq!(code(sent), "PEER_NOT_FOUND");
        // Robin's own thread is Robin's own participant, which has not joined: never Casey's.
        assert_eq!(inbox(reading("robin", OTHER_THREAD)).await, "PEER_NOT_FOUND");
        // Casey's other thread is another participant; a closed or unknown thread is no thread.
        assert_eq!(inbox(reading("casey", OTHER_THREAD)).await, "PEER_NOT_FOUND");
        assert_eq!(inbox(reading("casey", SECOND_THREAD)).await, "PEER_NOT_FOUND");
        assert_eq!(inbox(reading("casey", CLOSED_THREAD)).await, "PEER_NOT_FOUND");
        // A read and an action naming different threads.
        let crossed = PrincipalPeersCaller {
            thread: Some(OTHER_THREAD.to_owned()),
            ..acting("casey", "act_3", THREAD)
        };
        assert_eq!(inbox(crossed).await, "PEER_NOT_FOUND");
        // No thread at all (a person's own client), or a join or send that is not an approved action.
        let client = PrincipalPeersCaller {
            principal_id: Some("casey".to_owned()),
            ..PrincipalPeersCaller::default()
        };
        assert_eq!(inbox(client).await, "PEER_UNSUPPORTED");
        let read = reading("casey", THREAD);
        assert_eq!(t.join(&read, ROOT, "build-team").await, "PEER_UNSUPPORTED");
        assert_eq!(code(t.model.send(t.to_api("x"), &read).await), "PEER_UNSUPPORTED");
    });
}

#[test]
fn joins_only_an_existing_collaborations_groups_of_a_run_that_exists() {
    with_the_flag(async {
        let t = setup().await;
        let caller = acting("casey", "act_1", THREAD);
        assert_eq!(t.join(&caller, ROOT, "ops-team").await, "PEER_NOT_FOUND");
        assert_eq!(t.join(&caller, "run_nowhere", "build-team").await, "RUN_NOT_FOUND");
    });
}

#[test]
fn delivers_a_batch_returns_it_again_until_acked_and_never_after() {
    with_the_flag(async {
        let t = setup().await;
        t.joined(THREAD).await;
        let reader = reading("casey", THREAD);
        let (first, second) = (t.send_to(THREAD, "first").await, t.send_to(THREAD, "second").await);
        let ids = [first.as_str(), second.as_str()];
        let flagged = |repeat: bool| ids.map(|id| (id.to_owned(), repeat));
        assert_eq!(t.read(THREAD).await, flagged(false));
        // Not acknowledged: the same batch again, flagged, and newer messages wait behind it.
        let third = t.send_to(THREAD, "third").await;
        assert_eq!(t.read(THREAD).await, flagged(true));
        assert_eq!(t.inbox(&reader).await.unwrap().remaining, 1);
        // An id never handed to the thread is not acknowledged; the handed ones are, once and idempotently.
        let refused = t.ack(&reader, &[&third]).await.unwrap();
        assert_eq!(refused, (Vec::new(), owned(&[&third])));
        for _ in 0..2 {
            assert_eq!(t.ack(&reader, &ids).await.unwrap(), (owned(&ids), Vec::new()));
        }
        assert_eq!(t.read(THREAD).await, [(third.clone(), false)]);
        let acked = t.ack(&reader, &[&third]).await.unwrap();
        assert_eq!(acked.0, owned(&[&third]));
        let empty = t.inbox(&reader).await.unwrap();
        assert_eq!((empty.messages.len(), empty.remaining), (0, 0));
        // Replays spent no delivery attempt.
        for id in ids {
            let delivery = t.delivery(id).await;
            assert_eq!(
                (delivery.state, delivery.attempts),
                (PeerDeliveryState::Acknowledged, 1)
            );
        }
    });
}

#[test]
fn leaves_the_batch_waiting_unmarked_and_not_ackable_when_marking_the_batch_received_fails() {
    with_the_flag(async {
        let t = setup().await;
        t.joined(THREAD).await;
        let reader = reading("casey", THREAD);
        let id = t.send_to(THREAD, "first").await;
        t.service.refuses_confirm.set(true);
        let refused = t.inbox(&reader).await.unwrap_err();
        assert_eq!(refused.message(), "the journal refused the write");
        assert_eq!(t.delivery(&id).await.state, PeerDeliveryState::Pending);
        let acked = t.ack(&reader, &[&id]).await.unwrap();
        assert_eq!(acked, (Vec::new(), owned(&[&id])));
        // Given back unused: claimable again at once, and not flagged.
        assert_eq!(t.read(THREAD).await, [(id, false)]);
    });
}

#[test]
fn lets_no_other_thread_or_principal_read_or_acknowledge_the_batch() {
    with_the_flag(async {
        let t = setup().await;
        t.joined(THREAD).await;
        let id = t.send_to(THREAD, "first").await;
        assert_eq!(t.read(THREAD).await, [(id.clone(), false)]);
        // The owner's other thread is its own participant, with its own (empty) inbox.
        t.joined(SECOND_THREAD).await;
        assert_eq!(t.read(SECOND_THREAD).await, []);
        let acked = t.ack(&reading("casey", SECOND_THREAD), &[&id]).await.unwrap();
        assert_eq!(acked, (Vec::new(), owned(&[&id])));
        // Another principal naming the thread is refused outright.
        let robin = reading("robin", THREAD);
        assert_eq!(code(t.inbox(&robin).await), "PEER_NOT_FOUND");
        assert_eq!(code(t.ack(&robin, &[&id]).await), "PEER_NOT_FOUND");
        // Still the thread's, unacknowledged.
        assert_eq!(t.delivery(&id).await.state, PeerDeliveryState::Received);
        assert_eq!(t.read(THREAD).await, [(id, true)]);
    });
}

/// Not a case of the TypeScript's: the methods take the principal from the guard and the thread from
/// the daemon's own coordinator paths, and a hook's `via` names no thread.
#[test]
fn the_methods_name_the_participant_from_the_call_and_never_from_its_params() {
    with_the_flag(async {
        let t = setup().await;
        let methods = peers_methods(PeersMethodSources {
            peers: t.reads.clone(),
            control: true,
            steer: None,
            principals: Some(t.model.clone()),
        });
        let called = async |method: &str, params: Json, via: Option<ActorVia>, thread: Option<&str>| {
            let mut context = MethodContext::default();
            context.mutation_actor = Some(MutationActor {
                via,
                ..MutationActor::new("casey".to_owned())
            });
            context.coordinator_thread = thread.map(str::to_owned);
            code((methods[method].handle)(params, context).await)
        };
        let via = CoordinatorVia::new(THREAD.to_owned(), "act_1".to_owned());
        let action = ActorVia::CoordinatorVia(via);
        let hook = ActorVia::HookVia(HookVia {
            hook: "notify".to_owned(),
            delivery: "dlv_1".to_owned(),
        });
        let join = json!({ "runId": ROOT, "groups": ["build-team"] });
        assert_eq!(
            called("peers.join", join.clone(), None, Some(THREAD)).await,
            "PEER_UNSUPPORTED"
        );
        let hooked = called("peers.join", join.clone(), Some(hook), Some(THREAD)).await;
        assert_eq!(hooked, "PEER_UNSUPPORTED");
        assert_eq!(called("peers.join", join, Some(action), None).await, "resolved");
        let inbox = json!({ "runId": ROOT });
        assert_eq!(
            called("peers.inbox", inbox.clone(), None, Some(THREAD)).await,
            "resolved"
        );
        assert_eq!(
            called("peers.inbox", inbox.clone(), None, Some(OTHER_THREAD)).await,
            "PEER_NOT_FOUND"
        );
        assert_eq!(called("peers.inbox", inbox, None, None).await, "PEER_UNSUPPORTED");
    });
}
