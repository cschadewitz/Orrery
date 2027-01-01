//! Peer collaboration's operator reads over the daemon (#377, protocol 2.100): the three methods and
//! `peers.changed` through the real transport and guard, and the operator's `peers.messages.cancel`
//! (2.101), audited, with its typed refusals. Hidden equals missing for ids, counts, lists and
//! notifications; inert with the flag off. From packages/daemon/test/peers-reads-377.test.ts.
//! Synthetic credentials and ids only.

use std::cell::RefCell;
use std::ops::Deref;
use std::rc::Rc;

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::changes::PeersChange;
use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{Json, json};
use orrery_core::peers::*;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::features::only_features;
use orrery_model::{
    PeerCancelledBy, PeerDeliveredVia, PeerDeliveryMode, PeerDeliveryState, PeerMessageKind, PeerPresence,
};
use orrery_protocol::generated::peers::{
    PEER_READ_METHODS, PEER_WIRE_ERROR_CODES, PEERS_CHANGED, PEERS_MESSAGES_CANCEL_METHOD,
};
use orrery_protocol::{
    PROTOCOL_VERSION, PeersMessagesCancelResult, PeersMessagesGetResult, PeersMessagesListParams,
    PeersMessagesListResult, PeersParticipantsListParams, PeersParticipantsListResult,
};
use orrery_schema::Parse;
use orrery_testkit::{assert_includes, until};
use orrery_ui::peers_model::{PeerRunFacts, PeerRunLookup, PeersModelOptions, peers_model};
use pretty_assertions::assert_eq;

use crate::peer_support::{Changed, Participants, Peers, peer_service, registration, with_the_flag};
use crate::support::{Daemon, Frames, Models, World, names};

struct Tokens {
    owner: String,
    bot: String,
    eve: String,
    /// `runs.read` only, every run, no `artifacts.read`: references are withheld.
    reader: String,
}

struct Setup {
    daemon: Daemon,
    tokens: Tokens,
    peers: Peers,
    world: World,
    audit: Rc<MemoryAuditSink>,
}

impl Deref for Setup {
    type Target = Peers;

    fn deref(&self) -> &Peers {
        &self.peers
    }
}

/// A daemon with the peer service, that takes control calls or only reads.
async fn setup(control: bool) -> Setup {
    setup_with(control, true).await
}

async fn setup_with(control: bool, served: bool) -> Setup {
    let world = World::new();
    world.created("run-root", None).await;
    world.created("run-child", Some("run-root")).await;
    world.created("run-other", None).await;
    world.ownership.record("run-root", "bot").unwrap();
    world.ownership.record("run-other", "eve").unwrap();
    let tokens = Tokens {
        owner: world.issue("laptop", PresetName::Owner).await.token,
        bot: world.issue("bot", PresetName::Client).await.token,
        eve: world.issue("eve", PresetName::Client).await.token,
        reader: world.granted("reader", &[Permission::RunsRead]).await.token,
    };
    let peers = Peers::new();
    let service: Rc<dyn PeerService> = Rc::new(peers.service.clone());
    let daemon = world.serve(Models {
        control,
        peers: served.then_some(service),
        ..Models::default()
    });
    Setup {
        daemon: daemon.await,
        tokens,
        peers,
        audit: world.audit.clone(),
        world,
    }
}

impl Setup {
    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        self.daemon.call(token, method, params).await
    }

    async fn result(&self, token: &str, method: &str, params: Json) -> Json {
        self.daemon.result(token, method, params).await
    }

    async fn lists(&self, method: &str) -> bool {
        let methods = self.daemon.methods(&self.tokens.owner).await;
        methods.iter().any(|listed| listed == method)
    }

    /// A socket subscription's `peers.changed` frames as they arrive.
    async fn listen(&self, token: &str, params: Json) -> Frames {
        self.daemon.listen(token, params, PEERS_CHANGED).await
    }

    async fn cancel(&self, token: &str, run_id: &str, message_id: &str) -> Json {
        let params = json!({ "runId": run_id, "messageId": message_id });
        self.call(token, PEERS_MESSAGES_CANCEL_METHOD, params).await
    }

    async fn message(&self, token: &str, run_id: &str, message_id: &str) -> Json {
        let params = json!({ "runId": run_id, "messageId": message_id });
        self.result(token, "peers.messages.get", params).await["message"].clone()
    }

    /// The state of each delivery of a message in run-root's tree, as the owner reads it.
    async fn states(&self, message_id: &str) -> Vec<String> {
        let message = self.message(&self.tokens.owner, "run-root", message_id).await;
        let deliveries = message["deliveries"].as_array().unwrap().iter();
        deliveries
            .map(|delivery| from_value(delivery["state"].clone()).unwrap())
            .collect()
    }

    /// An artifact the store places in `run_id`, for references that leave their run out.
    async fn place(&self, id: &str, run_id: &str) {
        let artifact = json!({
            "id": id,
            "kind": "notes",
            "name": "notes",
            "path": format!("/work/peers/.orrery/artifacts/{id}.md"),
            "mediaType": "text/markdown",
            "contentHash": format!("sha256:{id}"),
            "size": 4,
            "version": 1,
            "producedBy": { "runId": run_id, "stepRunId": format!("step-{id}"), "agentId": "claude" },
            "parents": [],
            "data": {},
            "createdAt": "2026-12-10T09:00:00.000Z",
        });
        let artifact = from_value(artifact).unwrap();
        self.world
            .stores
            .artifacts
            .put(artifact, b"note".to_vec())
            .await
            .unwrap();
    }
}

/// One member of every frame.
fn each<'a>(frames: &'a [Json], member: &str) -> Vec<&'a Json> {
    frames.iter().map(|frame| &frame[member]).collect()
}

// describe("peer reads (#377)")

#[test]
fn are_listed_in_hello_and_answer_participants_summaries_and_one_message_with_its_body() {
    with_the_flag(async {
        let t = setup(false).await;
        let owner = t.tokens.owner.as_str();
        let hello = t.daemon.hello(owner).await;
        for method in PEER_READ_METHODS {
            assert!(
                hello["methods"].as_array().unwrap().contains(&json!(method)),
                "{method}"
            );
        }
        assert_eq!(hello["protocol"], to_value(&PROTOCOL_VERSION));

        let api = t.join("run-root", "run-root", "api").await;
        let mut web = registration("run-root", "run-child", "web");
        web.delivery_mode = PeerDeliveryMode::Checkpoint;
        web.role = Some("frontend".to_owned());
        let web = t.register(web).await;
        let to = [&web];
        let sent = t.send_with(&api, &to, "what port?", |input| {
            input.kind = Some(PeerMessageKind::Question);
            input.artifact_refs = from_value(json!([{ "artifactId": "art-1" }])).unwrap();
        });
        let sent = sent.await;

        // A child run names the same scope as its root.
        let listed = json!({ "runId": "run-child" });
        let listed = t.result(owner, "peers.participants.list", listed).await;
        let participants = PeersParticipantsListResult::parse(&listed).unwrap().participants;
        let row = |at: usize| {
            let row = &participants[at];
            (
                row.label.as_str(),
                row.run_id.as_str(),
                row.delivery_mode,
                row.queue_depth,
            )
        };
        assert_eq!(participants.len(), 2);
        assert_eq!(row(0), ("api", "run-root", PeerDeliveryMode::Tools, Some(0)));
        assert_eq!(row(1), ("web", "run-child", PeerDeliveryMode::Checkpoint, Some(1)));
        let second = &participants[1];
        assert_eq!(second.role.as_deref(), Some("frontend"));
        assert_eq!(second.step_run_id, "step-web");
        assert_eq!((second.generation, second.presence), (1, PeerPresence::Idle));

        let listed = json!({ "runId": "run-root" });
        let listed = t.result(owner, "peers.messages.list", listed).await;
        let messages = PeersMessagesListResult::parse(&listed).unwrap().messages;
        assert_eq!(messages.len(), 1);
        assert_includes(
            &listed["messages"][0],
            json!({
                "messageId": sent.message_id,
                "kind": "question",
                "bodyBytes": 10,
                "artifactRefCount": 1,
                "deliveries": [{ "recipient": web.participant_id, "state": "pending" }],
            }),
        );
        assert_eq!(listed["messages"][0].get("body"), None);

        let got = json!({ "runId": "run-root", "messageId": sent.message_id });
        let got = t.result(owner, "peers.messages.get", got).await;
        let message = PeersMessagesGetResult::parse(&got).unwrap().message;
        assert_eq!(message.body, "what port?");
        assert_eq!(to_value(&message.artifact_refs), json!([{ "artifactId": "art-1" }]));
    });
}

#[test]
fn filter_by_participant_and_state_and_page_with_a_cursor() {
    with_the_flag(async {
        let t = setup(false).await;
        let a = t.join("run-root", "run-root", "a").await;
        let b = t.join("run-root", "run-root", "b").await;
        let c = t.join("run-root", "run-root", "c").await;
        for i in 0..5 {
            t.send(&a, &[&b], &format!("m{i}")).await;
        }
        t.send(&b, &[&c], "to c").await;
        let page = async |mut params: Json| {
            params["runId"] = json!("run-root");
            let page = t.result(&t.tokens.owner, "peers.messages.list", params).await;
            let messages = page["messages"].as_array().unwrap().len();
            (messages, page.get("nextCursor").cloned())
        };
        let (messages, next) = page(json!({ "limit": 2 })).await;
        assert_eq!(messages, 2);
        assert_eq!(page(json!({ "limit": 10, "cursor": next })).await, (4, None));
        assert_eq!(page(json!({ "participantId": c.participant_id })).await.0, 1);
        assert_eq!(page(json!({ "state": "acknowledged" })).await.0, 0);
    });
}

#[test]
fn answer_a_hidden_run_a_guessed_id_and_a_cross_scope_id_exactly_as_missing_ones() {
    with_the_flag(async {
        let t = setup(false).await;
        let (owner, bot) = (t.tokens.owner.as_str(), t.tokens.bot.as_str());
        let a = t.join("run-root", "run-root", "a").await;
        let b = t.join("run-root", "run-root", "b").await;
        let x = t.join("run-other", "run-other", "x").await;
        let y = t.join("run-other", "run-other", "y").await;
        let mine = t.send(&a, &[&b], "visible to bot").await;
        let theirs = t.send(&x, &[&y], "eve's").await;

        // bot owns run-root and sees it; eve's run answers as a run that does not exist.
        let participants = async |token, run_id: &str| {
            t.call(token, "peers.participants.list", json!({ "runId": run_id }))
                .await
        };
        assert_eq!(participants(bot, "run-root").await["ok"], true);
        let hidden = participants(bot, "run-other").await;
        let mut absent = participants(owner, "run-nope").await;
        absent["error"]["message"] = json!("run run-other not found");
        absent["error"]["details"] = json!({ "runId": "run-other" });
        assert_eq!(hidden["error"], absent["error"]);
        assert_eq!(hidden["error"]["code"], "RUN_NOT_FOUND");
        for method in PEER_READ_METHODS {
            let mut params = json!({ "runId": "run-root" });
            if *method == "peers.messages.get" {
                params["messageId"] = json!(mine.message_id);
            }
            let answer = t.call(&t.tokens.eve, method, params).await;
            assert_eq!(answer["error"]["code"], "RUN_NOT_FOUND", "{method}");
        }

        // A message of another scope, named through a run the caller can see, is a message never issued.
        let get = async |message_id: &str| {
            let params = json!({ "runId": "run-root", "messageId": message_id });
            t.call(owner, "peers.messages.get", params).await["error"].clone()
        };
        let cross = get(&theirs.message_id).await;
        let guessed = get(&format!("msg_{}", "Z".repeat(26))).await;
        assert_eq!(cross, guessed);
        assert_eq!(cross["code"], "PEER_NOT_FOUND");
        // A participant filter naming someone in another scope: an empty page, as for no messages.
        let filter = json!({ "runId": "run-root", "participantId": x.participant_id });
        let filtered = t.result(bot, "peers.messages.list", filter).await;
        assert_eq!(filtered, json!({ "messages": [] }));
    });
}

#[test]
fn withhold_artifact_references_from_a_caller_without_artifacts_read() {
    with_the_flag(async {
        let t = setup(false).await;
        let reader = t.tokens.reader.as_str();
        let a = t.join("run-root", "run-root", "a").await;
        let b = t.join("run-root", "run-root", "b").await;
        let refs = [("art-1", Some("run-root"))];
        let sent = t.send_refs(&a, &b, "see this", &refs).await;
        let got = t.message(reader, "run-root", &sent.message_id).await;
        // The count is the list's: withheld, and said to be.
        assert_includes(
            &got,
            json!({ "body": "see this", "artifactRefs": [], "artifactRefCount": 1 }),
        );
        let listed = json!({ "runId": "run-root" });
        let listed = t.result(reader, "peers.messages.list", listed).await;
        assert_includes(&listed["messages"], json!([{ "artifactRefCount": 1 }]));
    });
}

#[test]
fn judge_each_reference_by_the_run_that_holds_the_artifact_not_the_run_it_claims() {
    with_the_flag(async {
        let t = setup(false).await;
        t.place("art-mine", "run-child").await;
        t.place("art-eve", "run-other").await;
        let a = t.join("run-root", "run-root", "a").await;
        let b = t.join("run-root", "run-child", "b").await;
        let refs = [
            ("art-mine", None),
            // No run named, but the artifact is in a run bot cannot read.
            ("art-eve", None),
            // A run bot can read is claimed; the artifact is not in it.
            ("art-eve", Some("run-root")),
            // The store places no such artifact.
            ("art-ghost", None),
        ];
        let sent = t.send_refs(&a, &b, "see these", &refs).await;
        let bot = t.message(&t.tokens.bot, "run-root", &sent.message_id).await;
        assert_eq!(bot["artifactRefs"], json!([{ "artifactId": "art-mine" }]));
        assert_eq!(bot["artifactRefCount"], 4);
        // The owner's credential is not restricted: every reference, as sent.
        let owner = t.message(&t.tokens.owner, "run-root", &sent.message_id).await;
        assert_eq!(
            owner["artifactRefs"],
            json!([
                { "artifactId": "art-mine" },
                { "artifactId": "art-eve" },
                { "artifactId": "art-eve", "runId": "run-root" },
                { "artifactId": "art-ghost" },
            ])
        );
        assert_eq!(owner["artifactRefCount"], 4);
    });
}

#[test]
fn count_a_withheld_reference_but_never_name_it_for_a_caller_who_may_read_only_part_of_the_tree() {
    with_the_flag(async {
        // bot reads run-root's tree; the message also points into eve's run-other, which bot cannot.
        let t = setup(false).await;
        t.place("art-mine", "run-child").await;
        t.place("art-eve", "run-other").await;
        let a = t.join("run-root", "run-root", "a").await;
        let b = t.join("run-root", "run-child", "b").await;
        let refs = [("art-mine", None), ("art-eve", Some("run-other"))];
        let sent = t.send_refs(&a, &b, "two references", &refs).await;
        let bot = t.tokens.bot.as_str();
        let got = t.message(bot, "run-root", &sent.message_id).await;
        let listed = json!({ "runId": "run-root" });
        let listed = t.result(bot, "peers.messages.list", listed).await;
        // The count is the message's own, in the list and in the detail alike: a reader learns that
        // one reference was withheld, never which artifact or run it named.
        assert_eq!(got["artifactRefs"], json!([{ "artifactId": "art-mine" }]));
        assert_eq!(got["artifactRefCount"], 2);
        let mut rows = listed["messages"].as_array().unwrap().iter();
        let row = rows.find(|row| row["messageId"] == sent.message_id.as_str()).unwrap();
        assert_eq!(row["artifactRefCount"], 2);
        for answer in [&got, &listed] {
            assert!(!stringify(answer).contains("art-eve"));
            assert!(!stringify(answer).contains("run-other"));
        }
    });
}

#[test]
fn push_peers_changed_to_a_run_stream_on_a_child_run_naming_that_run() {
    with_the_flag(async {
        let t = setup(false).await;
        let bot = t.tokens.bot.as_str();
        let child_stream = t.listen(bot, json!({ "runId": "run-child" })).await;
        let root_stream = t.listen(bot, json!({ "runId": "run-root" })).await;
        let a = t.join("run-root", "run-root", "a").await;
        let b = t.join("run-root", "run-child", "b").await;
        t.send(&a, &[&b], "hello").await;
        // Three changes: two registrations and one admission.
        until(|| child_stream.borrow().len() == 3 && root_stream.borrow().len() == 3).await;
        let (child, root) = (child_stream.borrow(), root_stream.borrow());
        assert_eq!(each(&child, "mailboxSeq"), each(&root, "mailboxSeq"));
        assert_eq!(each(&child, "runId"), ["run-child"; 3]);
        assert_eq!(each(&root, "runId"), ["run-root"; 3]);
    });
}

#[test]
fn push_peers_changed_only_to_subscribers_that_can_read_the_run_and_to_a_run_stream_of_that_root() {
    with_the_flag(async {
        let t = setup(false).await;
        let owner = t.tokens.owner.as_str();
        let owner_frames = t.listen(owner, json!({})).await;
        let bot_frames = t.listen(&t.tokens.bot, json!({})).await;
        let eve_frames = t.listen(&t.tokens.eve, json!({})).await;
        let root_stream = t.listen(owner, json!({ "runId": "run-root" })).await;
        let other_stream = t.listen(owner, json!({ "runId": "run-other" })).await;
        let count = |frames: &Frames| frames.borrow().len();
        let a = t.join("run-root", "run-root", "a").await;
        let b = t.join("run-root", "run-child", "b").await;
        t.send(&a, &[&b], "hello").await;
        until(|| [&owner_frames, &bot_frames, &root_stream].map(count) == [3; 3]).await;
        assert_eq!(each(&owner_frames.borrow(), "runId"), ["run-root"; 3]);
        assert!(
            owner_frames
                .borrow()
                .iter()
                .all(|frame| frame["mailboxSeq"].is_number())
        );
        // A sentinel every stream that can read run-other hears, after run-root's changes: frames
        // arrive in order on a socket, so once it is here anything about run-root would be too.
        t.join("run-other", "run-other", "x").await;
        until(|| [&owner_frames, &eve_frames, &other_stream].map(count) == [4, 1, 1]).await;
        assert_eq!(each(&eve_frames.borrow(), "runId"), ["run-other"]);
        assert_eq!(each(&other_stream.borrow(), "runId"), ["run-other"]);
        assert_eq!(count(&bot_frames), 3);
        assert_eq!(count(&root_stream), 3);
        // Names no participant or message, and carries no run cursor.
        assert_eq!(
            names(&owner_frames.borrow()[0]),
            ["mailboxSeq", "runId", "subscriptionId"]
        );
    });
}

#[test]
fn are_not_served_with_the_flag_off_or_without_a_peer_service() {
    with_the_flag(async {
        let params = json!({ "runId": "run-root" });
        let refused = {
            let _off = only_features(&[]);
            let off = setup(false).await;
            assert!(!off.lists(PEER_READ_METHODS[0]).await);
            let answer = off.call(&off.tokens.owner, "peers.participants.list", params.clone());
            answer.await
        };
        assert_eq!(refused["ok"], false);
        let none = setup_with(false, false).await;
        let unknown = none.call(&none.tokens.owner, "peers.participants.list", params).await;
        assert_eq!(unknown["ok"], false);
        assert_eq!(unknown["error"]["code"], refused["error"]["code"]);
    });
}

// describe("peers.messages.cancel (#377, 2.101)")

const MISSING: &str = "msg_00000000000000000000000000";

/// A message from `api` that waits for `web` and `db`.
struct Pending {
    setup: Setup,
    web: PeerCaller,
    message_id: String,
}

impl Deref for Pending {
    type Target = Setup;

    fn deref(&self) -> &Setup {
        &self.setup
    }
}

async fn pending() -> Pending {
    let setup = setup(true).await;
    let api = setup.join("run-root", "run-root", "api").await;
    let web = setup.join("run-root", "run-child", "web").await;
    let db = setup.join("run-root", "run-root", "db").await;
    let sent = setup.send(&api, &[&web, &db], "schema v2 is ready").await;
    Pending {
        setup,
        web,
        message_id: sent.message_id,
    }
}

#[test]
fn is_served_beside_control_only_and_never_by_a_read_only_daemon() {
    with_the_flag(async {
        assert!(setup(true).await.lists(PEERS_MESSAGES_CANCEL_METHOD).await);
        let read_only = setup(false).await;
        assert!(!read_only.lists(PEERS_MESSAGES_CANCEL_METHOD).await);
        let refused = read_only.cancel(&read_only.tokens.owner, "run-root", MISSING).await;
        assert_eq!(refused["ok"], false);
    });
}

#[test]
fn cancels_every_delivery_not_yet_received_as_an_operator_and_audits_it() {
    with_the_flag(async {
        let t = pending().await;
        // One recipient has it already: receipt wins, and stays.
        let claim = PeerClaimOptions::via(PeerDeliveredVia::Tools);
        let batch = t.service.claim(&t.web, claim).await.unwrap();
        let claim_id = batch.claim_id.unwrap();
        t.service.confirm(&t.web, &claim_id).await.unwrap();

        let answer = t.cancel(&t.tokens.owner, "run-child", &t.message_id).await;
        assert_eq!(answer["ok"], true, "{answer}");
        let message = PeersMessagesCancelResult::parse(&answer["result"]).unwrap().message;
        assert_eq!(message.message_id, t.message_id);
        let deliveries = message.deliveries.iter();
        let ended: Vec<_> = deliveries
            .map(|delivery| (delivery.state, delivery.cancelled_by))
            .collect();
        assert!(ended.contains(&(PeerDeliveryState::Received, None)), "{ended:?}");
        let cancelled = (PeerDeliveryState::Cancelled, Some(PeerCancelledBy::Operator));
        assert!(ended.contains(&cancelled), "{ended:?}");
        assert!(!stringify(&answer["result"]).contains("schema v2 is ready"));
        let records = to_value(&*t.audit.records.borrow());
        let mut records = records.as_array().unwrap().iter();
        assert_includes(
            records
                .find(|record| record["operation"] == PEERS_MESSAGES_CANCEL_METHOD)
                .unwrap(),
            json!({ "event": "operation", "outcome": "succeeded", "actor": { "principal": "laptop" } }),
        );
    });
}

#[test]
fn refuses_a_message_already_past_receipt_with_peer_state_and_where_each_delivery_is() {
    with_the_flag(async {
        let t = pending().await;
        let owner = t.tokens.owner.as_str();
        assert_eq!(t.cancel(owner, "run-root", &t.message_id).await["ok"], true);
        let again = t.cancel(owner, "run-root", &t.message_id).await;
        assert_includes(
            &again["error"],
            json!({ "code": "PEER_STATE", "details": { "states": ["cancelled", "cancelled"] } }),
        );
        assert!(PEER_WIRE_ERROR_CODES.iter().any(|code| again["error"]["code"] == *code));
    });
}

#[test]
fn answers_a_hidden_run_a_guessed_id_and_a_cross_scope_id_as_missing_ones_and_needs_runs_control() {
    with_the_flag(async {
        let t = pending().await;
        let owner = t.tokens.owner.as_str();
        let other = t.join("run-other", "run-other", "solo").await;
        let pair = t.join("run-other", "run-other", "pair").await;
        let elsewhere = t.send(&other, &[&pair], "not yours").await;
        // eve cannot read run-root: the run is missing to her, not forbidden.
        let hidden = t.cancel(&t.tokens.eve, "run-root", &t.message_id).await;
        assert_eq!(hidden["error"]["code"], "RUN_NOT_FOUND");
        let guessed = t.cancel(owner, "run-root", MISSING).await;
        let crossed = t.cancel(owner, "run-root", &elsewhere.message_id).await;
        assert_eq!(
            guessed["error"],
            json!({ "code": "PEER_NOT_FOUND", "message": "no such peer or message" })
        );
        assert_eq!(crossed["error"], guessed["error"]);
        // A reader may look but not cancel.
        let reader = t.cancel(&t.tokens.reader, "run-root", &t.message_id).await;
        assert_eq!(reader["error"]["code"], "AUTH_FORBIDDEN");
        // Nothing above changed a delivery.
        assert_eq!(t.states(&t.message_id).await, ["pending", "pending"]);
    });
}

#[test]
fn the_bot_that_owns_the_run_tree_may_cancel_in_it_naming_the_root_or_a_child() {
    with_the_flag(async {
        let t = pending().await;
        let answer = t.cancel(&t.tokens.bot, "run-child", &t.message_id).await;
        assert_eq!(answer["ok"], true, "{answer}");
    });
}

#[test]
fn needs_control_of_the_trees_root_a_scoped_credential_cannot_cancel_through_a_child_run() {
    with_the_flag(async {
        let t = pending().await;
        // eve controls her own tree only; naming bot's child run does not reach its root's mailbox.
        let eve = t.cancel(&t.tokens.eve, "run-child", &t.message_id).await;
        assert_eq!(eve["error"]["code"], "RUN_NOT_FOUND");
        // runs.read on every run is not runs.control on any.
        let reader = t.cancel(&t.tokens.reader, "run-child", &t.message_id).await;
        assert_eq!(reader["error"]["code"], "AUTH_FORBIDDEN");
        let records = to_value(&*t.audit.records.borrow());
        let mut denied = records.as_array().unwrap().iter();
        assert!(
            !denied
                .any(|record| record["operation"] == PEERS_MESSAGES_CANCEL_METHOD && record["outcome"] == "succeeded")
        );
        assert_eq!(t.states(&t.message_id).await, ["pending", "pending"]);
    });
}

#[test]
fn is_not_served_with_the_flag_off() {
    with_the_flag(async {
        let _off = only_features(&[]);
        assert!(!setup(true).await.lists(PEERS_MESSAGES_CANCEL_METHOD).await);
    });
}

// describe("the peer read model (#377 review)")

/// Every run is a root.
fn roots() -> PeerRunLookup {
    Rc::new(|run_id| Box::pin(async move { Ok(run_id.starts_with("run-").then(PeerRunFacts::default)) }))
}

#[test]
fn leaves_out_a_message_gone_between_the_page_and_its_lookup_rather_than_sizing_it_0() {
    with_the_flag(async {
        let peers = Peers::new();
        let a = peers.join("run-root", "run-root", "a").await;
        let b = peers.join("run-root", "run-root", "b").await;
        let kept = peers.send(&a, &[&b], "kept").await;
        let gone = peers.send(&a, &[&b], "gone").await;
        let mut vanishing = Changed::new(peers.service);
        vanishing.gone = Some(gone.message_id);
        let model = peers_model(PeersModelOptions::new(Rc::new(vanishing), roots()));
        let messages = PeersMessagesListParams::new("run-root".to_owned());
        let messages = model.messages(messages).await.unwrap().messages;
        let sizes: Vec<_> = messages.iter().map(|m| (&m.message_id, m.body_bytes)).collect();
        assert_eq!(sizes, [(&kept.message_id, 4)]);
    });
}

#[test]
fn reports_a_change_whose_root_it_cannot_find_and_finds_it_on_the_next_change() {
    with_the_flag(async {
        let service = Rc::new(Changed::new(peer_service()));
        service.participants.set(Participants::None);
        let (warnings, heard) = (Rc::<RefCell<Vec<String>>>::default(), Rc::default());
        let warned = warnings.clone();
        let model = peers_model(PeersModelOptions {
            warn: Some(Rc::new(move |message| warned.borrow_mut().push(message.to_owned()))),
            ..PeersModelOptions::new(service.clone(), roots())
        });
        let hears: Rc<RefCell<Vec<PeersChange>>> = Rc::clone(&heard);
        let listener = Rc::new(move |change: &PeersChange| hears.borrow_mut().push(change.clone()));
        let _listening = model.changes().on_change(listener);
        let scope_id = peer_run_scope_id("run-root");

        // No step participant names the scope yet: nothing to push, and it says so.
        service.tell(&scope_id, 1);
        until(|| warnings.borrow().len() == 1).await;
        assert!(warnings.borrow()[0].contains(&scope_id));
        assert_eq!(*heard.borrow(), []);

        // A failing read is reported too, with its reason.
        service.participants.set(Participants::Unreadable);
        service.tell(&scope_id, 2);
        until(|| warnings.borrow().len() == 2).await;
        assert!(warnings.borrow()[1].contains("journal unreadable"));

        // Nothing was cached for either failure: the next change finds the root.
        let joining = registration("run-root", "run-root", "a");
        service.service.register(joining).await.unwrap();
        service.participants.set(Participants::Real);
        service.tell(&scope_id, 3);
        until(|| !heard.borrow().is_empty()).await;
        let found = PeersChange {
            run_id: "run-root".to_owned(),
            seq: 3,
            presence: false,
        };
        assert_eq!(*heard.borrow(), [found]);
        assert_eq!(warnings.borrow().len(), 2);
    });
}

#[test]
fn remembers_a_bounded_number_of_scope_roots() {
    with_the_flag(async {
        let peers = Peers::new();
        let (lookups, heard) = (
            Rc::<RefCell<Vec<String>>>::default(),
            Rc::<RefCell<Vec<String>>>::default(),
        );
        let (looked, find) = (lookups.clone(), roots());
        let run: PeerRunLookup = Rc::new(move |run_id| {
            looked.borrow_mut().push(run_id.clone());
            find(run_id)
        });
        let model = peers_model(PeersModelOptions {
            max_cached_roots: Some(2),
            ..PeersModelOptions::new(Rc::new(peers.service.clone()), run)
        });
        let hears = heard.clone();
        let listener = Rc::new(move |change: &PeersChange| hears.borrow_mut().push(change.run_id.clone()));
        let _listening = model.changes().on_change(listener);
        for root in ["run-a", "run-b", "run-c"] {
            let params = PeersParticipantsListParams {
                run_id: root.to_owned(),
            };
            model.participants(params).await.unwrap();
        }
        // run-a's root was the oldest and is forgotten: the change looks it up again from its participant.
        lookups.borrow_mut().clear();
        peers.join("run-a", "run-a", "a").await;
        until(|| *heard.borrow() == ["run-a"]).await;
        assert_eq!(*lookups.borrow(), ["run-a"]);
        // run-c is still remembered: a change there needs no lookup.
        peers.join("run-c", "run-c", "c").await;
        until(|| *heard.borrow() == ["run-a", "run-c"]).await;
        assert_eq!(*lookups.borrow(), ["run-a"]);
    });
}
