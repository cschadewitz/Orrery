//! The delegation bridge over the wire (#376, protocol 2.102): a parent's bridge pumping the
//! `peers.bridge.*` methods of the daemon that runs the delegated run. The caller acts only as one of the
//! mirrors it registered itself, even beside another principal that holds control too; a peer refusal comes
//! back as a refusal; a restarted parent still threads a reply to the message it answers. What the server
//! checks before the model (the method list, `runs.control`, the audit) is not here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::errors::code_of;
use orrery_base::{Json, OrreryError, Promise, Resolver, Result, json};
use orrery_core::peers::*;
use orrery_delegation::peer_bridge::PeerBridgeEnd;
use orrery_delegation::peer_bridge_remote::{BridgedRuns, PeerBridgeModel, RemotePeerBridgeEnd};
use orrery_delegation::remote_client::RemoteFault;
use orrery_js::json::{stringify, to_value};
use orrery_model::{PeerArtifactRef, PeerParticipant, PeerParticipantState, RunCollaboration};
use orrery_protocol::{
    PeerBridgeCaller, PeersBridgeClaimParams, PeersBridgeCloseMirrorParams, PeersBridgeConfirmParams,
    PeersBridgeMirrorParams, PeersBridgeParticipantsParams, PeersBridgeReleaseParams, PeersBridgeSendParams,
    ProtocolError,
};
use orrery_schema::Parse;
use orrery_testkit::local;

use crate::peer_bridge::{Daemon, GROUP, LIMITS, bridge, peer_service};

const HOME_ROOT: &str = "run-home";
const DELEGATED: &str = "run-delegated";
const NOBODY: &str = "ppt_0000000000000000000000000Z";

/// `run-delegated`, admitted into the group by `ws-home`, and `run-other`, admitted into none.
struct Runs;

#[async_trait(?Send)]
impl BridgedRuns for Runs {
    async fn root_of(&self, run_id: &str) -> Result<Option<String>> {
        Ok([DELEGATED, "run-other"].contains(&run_id).then(|| run_id.to_owned()))
    }
    async fn collaboration_of(&self, root_run_id: &str) -> Result<Option<RunCollaboration>> {
        Ok((root_run_id == DELEGATED).then(|| RunCollaboration {
            group: GROUP.into(),
            workspace_id: "ws-home".into(),
            scope_id: peer_run_scope_id(HOME_ROOT),
        }))
    }
}

/// The daemon that runs the delegated run, with a worker in the group.
#[derive(Clone)]
struct Remote {
    model: Rc<PeerBridgeModel>,
    daemon: Daemon,
    worker: PeerCaller,
}

impl Remote {
    async fn new(service: Rc<dyn PeerService>) -> Self {
        let daemon = Daemon::new(service.clone(), DELEGATED, "parent", "ws-remote");
        Remote {
            model: Rc::new(PeerBridgeModel {
                service,
                workspace_id: "ws-remote".into(),
                runs: Rc::new(Runs),
            }),
            worker: daemon.join("worker").await,
            daemon,
        }
    }

    /// What the server does with a request of `principal`.
    async fn answer(&self, principal: &str, method: &str, params: &Json) -> Result<Json> {
        let model = &self.model;
        Ok(match method.strip_prefix("peers.bridge.").unwrap() {
            "participants" => {
                let params = PeersBridgeParticipantsParams::parse(params)?;
                to_value(&model.participants(params, principal).await?)
            }
            "mirror" => to_value(&model.mirror(PeersBridgeMirrorParams::parse(params)?, principal).await?),
            "closeMirror" => {
                let params = PeersBridgeCloseMirrorParams::parse(params)?;
                to_value(&model.close_mirror(params, principal).await?)
            }
            "claim" => to_value(&model.claim(PeersBridgeClaimParams::parse(params)?, principal).await?),
            "confirm" => to_value(
                &model
                    .confirm(PeersBridgeConfirmParams::parse(params)?, principal)
                    .await?,
            ),
            "release" => to_value(
                &model
                    .release(PeersBridgeReleaseParams::parse(params)?, principal)
                    .await?,
            ),
            "send" => to_value(&model.send(PeersBridgeSendParams::parse(params)?, principal).await?),
            "counterparts" => {
                let params = PeersBridgeParticipantsParams::parse(params)?;
                to_value(&model.counterparts(params, principal).await?)
            }
            other => panic!("no such method: {other}"),
        })
    }

    /// The error a request of `principal` is answered with, as the wire has it.
    async fn refusal(&self, principal: &str, method: &str, params: Json) -> Json {
        let error = self.answer(principal, method, &params).await.unwrap_err();
        json!({ "code": code_of(&error), "message": error.message(), "details": error.details() })
    }

    /// The remote end as a bridge of `principal` has it.
    fn end(&self, principal: &'static str) -> RemotePeerBridgeEnd {
        let remote = self.clone();
        RemotePeerBridgeEnd {
            call: Rc::new(move |method, params| {
                let remote = remote.clone();
                Box::pin(async move {
                    remote.answer(principal, method, &params).await.map_err(|error| {
                        let answered = ProtocolError {
                            code: code_of(&error),
                            message: error.message().to_owned(),
                            details: None,
                        };
                        OrreryError::foreign(RemoteFault::new(method, &answered))
                    })
                })
            }),
            run_id: DELEGATED.into(),
            group: GROUP.into(),
            workspace_id: "ws-remote".into(),
        }
    }
}

/// A parent's daemon, with a lead.
async fn home(root: &str) -> (Daemon, PeerCaller) {
    let daemon = Daemon::new(peer_service(), root, "operator", "ws-home");
    let lead = daemon.join("lead").await;
    (daemon, lead)
}

fn on_the_run(more: Json) -> Json {
    let mut params = json!({ "runId": DELEGATED, "group": GROUP });
    let Json::Object(more) = more else { panic!("an object") };
    params.as_object_mut().unwrap().extend(more);
    params
}

fn claim_as(r#as: &Json) -> Json {
    on_the_run(json!({ "as": r#as, "maxMessages": 4, "maxBytes": 4096 }))
}

/// What a participant that does not exist is refused with.
async fn unknown(remote: &Remote, principal: &str) -> Json {
    let nobody = json!({ "scopeId": remote.daemon.scope_id(), "participantId": NOBODY, "generation": 1 });
    let refusal = remote.refusal(principal, "peers.bridge.claim", claim_as(&nobody)).await;
    assert_eq!(refusal["code"], "PEER_NOT_FOUND");
    refusal
}

#[test]
fn carries_a_question_and_its_threaded_answer_and_again_after_a_parent_restart() {
    local(async {
        let remote = Remote::new(peer_service()).await;
        let (home, lead) = home(HOME_ROOT).await;
        let first = bridge(home.end(), remote.end("parent"));
        assert_eq!(first.pump().await.mirrored, 2);

        let worker_here = home.mirror_of(&remote.worker).await;
        assert_eq!(worker_here.bridged.unwrap().workspace_id, "ws-remote");
        let question = home.send(&lead, &worker_here.participant_id, "which test fails?").await;
        assert_eq!(first.pump().await.forwarded, 1);
        let copy = remote.daemon.inbox(&remote.worker).await.remove(0);
        assert_eq!(copy.body, "which test fails?");

        let lead_there = remote.daemon.mirror_of(&lead).await;
        assert_eq!(lead_there.owner_principal_id, "parent");
        let reply = |input: &mut PeerSendInput| {
            input.in_reply_to = Some(copy.message_id.clone());
            input.artifact_refs = vec![PeerArtifactRef::new("art_1".into())];
        };
        let to = &lead_there.participant_id;
        let sent = remote
            .daemon
            .try_send(&remote.worker, to, "the parser one", reply)
            .await;
        sent.unwrap();
        first.pump().await;
        let answer = home.inbox(&lead).await.remove(0);
        assert!(
            answer
                .body
                .starts_with("the parser one\n\n(1 artifact reference(s) not forwarded")
        );
        assert_eq!(answer.in_reply_to.as_ref(), Some(&question));

        // A restarted parent: a fresh bridge with no memory still threads the next answer, from the copies
        // the remote records (`peers.bridge.counterparts`) and its own.
        let restarted = bridge(home.end(), remote.end("parent"));
        let reply = |input: &mut PeerSendInput| input.in_reply_to = Some(copy.message_id.clone());
        remote
            .daemon
            .try_send(&remote.worker, to, "fixed", reply)
            .await
            .unwrap();
        let pass = restarted.pump().await;
        assert_eq!((pass.mirrored, pass.forwarded), (0, 1));
        let again = home.inbox(&lead).await.remove(0);
        assert_eq!((again.body.as_str(), again.in_reply_to), ("fixed", Some(question)));
    });
}

#[test]
fn a_key_that_a_participant_chose_stops_no_other_participants_messages() {
    local(async {
        let remote = Remote::new(peer_service()).await;
        let (home, lead) = home(HOME_ROOT).await;
        let scribe = home.join("scribe").await;
        let bridge = bridge(home.end(), remote.end("parent"));
        bridge.pump().await;
        let worker_here = home.mirror_of(&remote.worker).await.participant_id;
        // `scribe` marks a message of its own as a forwarded copy of nothing, then refers to it.
        let mark = |input: &mut PeerSendInput| input.idempotency_key = "bridge:not-a-message".into();
        let marked = home.try_send(&scribe, &lead.participant_id, "marked", mark).await;
        let marked = marked.unwrap().message_id;
        let refer = |input: &mut PeerSendInput| input.in_reply_to = Some(marked);
        let sent = home.try_send(&scribe, &worker_here, "refers to it", refer).await;
        sent.unwrap();
        home.send(&lead, &worker_here, "from the lead").await;
        for _ in 0..8 {
            assert_eq!(bridge.pump().await.interrupted, None);
        }
        let received = remote.daemon.bodies(&remote.worker).await;
        assert_eq!(received, ["refers to it", "from the lead"]);
    });
}

#[test]
fn a_reply_to_a_message_that_a_chosen_key_claims_to_have_copied_is_delivered() {
    local(async {
        let remote = Remote::new(peer_service()).await;
        let (home, lead) = home(HOME_ROOT).await;
        let scribe = home.join("scribe").await;
        let bridge = bridge(home.end(), remote.end("parent"));
        bridge.pump().await;
        let worker_here = home.mirror_of(&remote.worker).await.participant_id;
        let note = home.send(&scribe, &lead.participant_id, "a note between us").await;
        let mark = |input: &mut PeerSendInput| input.idempotency_key = format!("bridge:{note}");
        let marked = home.try_send(&scribe, &lead.participant_id, "marked", mark).await;
        marked.unwrap();
        let refer = |input: &mut PeerSendInput| input.in_reply_to = Some(note.clone());
        let sent = home.try_send(&lead, &worker_here, "about that note", refer).await;
        sent.unwrap();
        let pass = bridge.pump().await;
        assert_eq!((pass.forwarded, pass.refused), (1, 0));
        // The remote never had the note, so the copy names no message there.
        let copy = remote.daemon.inbox(&remote.worker).await.remove(0);
        assert_eq!((copy.body.as_str(), copy.in_reply_to), ("about that note", None));
    });
}

#[test]
fn a_message_to_two_agents_of_the_other_end_is_copied_for_each_and_each_answer_names_it() {
    local(async {
        let remote = Remote::new(peer_service()).await;
        let (home, lead) = home(HOME_ROOT).await;
        let tester = remote.daemon.join("tester").await;
        let first = bridge(home.end(), remote.end("parent"));
        first.pump().await;
        let agents = [&remote.worker, &tester];
        let mut both = Vec::new();
        for agent in agents {
            both.push(home.mirror_of(agent).await.participant_id);
        }
        let to = both.clone();
        let asked = home.try_send(&lead, "", "both of you", |input| input.to = to).await;
        let asked = asked.unwrap().message_id;
        let pass = first.pump().await;
        assert_eq!((pass.forwarded, pass.refused), (2, 0));
        let mut copies = Vec::new();
        for agent in agents {
            let [copy] = <[_; 1]>::try_from(remote.daemon.inbox(agent).await).unwrap();
            assert_eq!(copy.body, "both of you");
            copies.push(copy.message_id.clone());
            let refer = |input: &mut PeerSendInput| input.in_reply_to = Some(copy.message_id);
            let sent = remote
                .daemon
                .try_send(agent, &copy.sender.participant_id, "done", refer);
            sent.await.unwrap();
        }
        assert_ne!(copies[0], copies[1]);
        let pass = first.pump().await;
        assert_eq!((pass.forwarded, pass.refused), (2, 0));
        // No refusal among them: the sender hears both answers, each to the message it sent.
        for answer in home.inbox(&lead).await {
            assert_eq!(
                (answer.body.as_str(), answer.in_reply_to),
                ("done", Some(asked.clone()))
            );
        }
        // A recovered session reads the copies from the journals; each agent is pointed at its own.
        for to in &both {
            let refer = |input: &mut PeerSendInput| input.in_reply_to = Some(asked.clone());
            home.try_send(&lead, to, "more", refer).await.unwrap();
        }
        let pass = bridge(home.end(), remote.end("parent")).pump().await;
        assert_eq!((pass.forwarded, pass.refused), (2, 0));
        for (agent, copy) in agents.into_iter().zip(copies) {
            let more = remote.daemon.inbox(agent).await.remove(0);
            assert_eq!(more.in_reply_to, Some(copy));
        }
    });
}

#[test]
fn lets_the_caller_act_only_as_a_registered_mirror() {
    local(async {
        let remote = Remote::new(peer_service()).await;
        let worker = PeerBridgeCaller {
            scope_id: remote.worker.scope_id.clone(),
            participant_id: remote.worker.participant_id.clone(),
            generation: 1,
        };
        let unknown = unknown(&remote, "parent").await;
        let r#as = to_value(&worker);
        let claim = remote.refusal("parent", "peers.bridge.claim", claim_as(&r#as)).await;
        assert_eq!(claim, unknown);
        let input = json!({ "to": [worker.participant_id], "body": "x", "idempotencyKey": "bridge:pmsg_x" });
        let send = on_the_run(json!({ "as": r#as, "input": input }));
        assert_eq!(remote.refusal("parent", "peers.bridge.send", send).await, unknown);
        // The client end turns that into a refusal the pump can tell from a lost connection.
        let refused = remote.end("parent").claim(&worker, LIMITS).await.unwrap_err();
        assert!(refused.is_orrery());
        assert_eq!(refused.code().as_str(), "PEER_NOT_FOUND");
    });
}

/// When two principals both hold control.
#[test]
fn binds_each_mirror_to_the_bridge_that_registered_it() {
    local(async {
        let remote = Remote::new(peer_service()).await;
        // Bridge X is the parent's (the run's owner); bridge Y is another principal's with runs.control on
        // the same run, bridging a home of its own into the same group. The same parent workspace the run's
        // admission recorded: only the principal differs.
        let (home_x, lead_x) = home(HOME_ROOT).await;
        let (home_y, lead_y) = home("run-home-y").await;
        let bridge_x = bridge(home_x.end(), remote.end("parent"));
        let bridge_y = bridge(home_y.end(), remote.end("other-bridge"));
        assert_eq!(bridge_x.pump().await.mirrored, 2);
        assert_eq!(bridge_y.pump().await.mirrored, 2);
        let x_there = remote.daemon.mirror_of(&lead_x).await;
        let y_there = remote.daemon.mirror_of(&lead_y).await;
        assert_eq!(x_there.owner_principal_id, "parent");
        assert_eq!(y_there.owner_principal_id, "other-bridge");

        // Each bridge's own operations still work: a question from each home reaches the worker.
        let at_x = home_x.mirror_of(&remote.worker).await.participant_id;
        let at_y = home_y.mirror_of(&remote.worker).await.participant_id;
        home_x.send(&lead_x, &at_x, "from x").await;
        home_y.send(&lead_y, &at_y, "from y").await;
        assert_eq!(bridge_x.pump().await.forwarded, 1);
        assert_eq!(bridge_y.pump().await.forwarded, 1);
        assert_eq!(remote.daemon.bodies(&remote.worker).await, ["from x", "from y"]);

        // An answer waits in X's mirror. Y holds runs.control on the run but is not X's bridge: as X's
        // mirror, every operation is refused exactly as for a participant that does not exist.
        remote
            .daemon
            .send(&remote.worker, &x_there.participant_id, "for x only")
            .await;
        let unknown = unknown(&remote, "other-bridge").await;
        let claim = "pcl_0000000000000000000000000Z";
        let spoof = json!({
            "to": [remote.worker.participant_id], "body": "spoof", "idempotencyKey": "bridge:pmsg_spoof",
        });
        for id in [x_there.participant_id.as_str(), NOBODY] {
            let r#as = json!({ "scopeId": remote.daemon.scope_id(), "participantId": id, "generation": 1 });
            let attempts = [
                ("claim", json!({ "as": r#as, "maxMessages": 4, "maxBytes": 4096 })),
                ("confirm", json!({ "as": r#as, "claimId": claim })),
                (
                    "release",
                    json!({ "as": r#as, "claimId": claim, "mayHaveReached": false }),
                ),
                ("send", json!({ "as": r#as, "input": spoof })),
                ("closeMirror", json!({ "mirror": r#as })),
            ];
            for (method, params) in attempts {
                let method = format!("peers.bridge.{method}");
                let refused = remote.refusal("other-bridge", &method, on_the_run(params)).await;
                assert_eq!(refused, unknown, "{method} as {id}");
            }
        }
        // Nor can Y take over X's mirror by registering the same origin under its own principal.
        let squat = on_the_run(json!({
            "of": { "participantId": lead_x.participant_id, "label": "lead", "can": ["discover", "send", "receive"] },
            "fromWorkspaceId": "ws-home",
        }));
        assert_eq!(
            remote.refusal("other-bridge", "peers.bridge.mirror", squat).await,
            unknown
        );
        // Y's reads show no mirror or forwarded copy of X's.
        let seen = remote.end("other-bridge").participants().await.unwrap();
        let ids: Vec<_> = seen.iter().map(|participant| &participant.participant_id).collect();
        assert_eq!(ids, [&remote.worker.participant_id, &y_there.participant_id]);
        let x_pairs = remote.end("parent").counterparts().await.unwrap();
        let y_pairs = remote.end("other-bridge").counterparts().await.unwrap();
        assert_eq!((x_pairs.len(), y_pairs.len()), (1, 1));
        assert_ne!(x_pairs[0].0, y_pairs[0].0);

        // X's mirror is untouched: still open, still X's, and X's bridge delivers the answer to X only.
        let untouched = remote.daemon.mirror_of(&lead_x).await;
        assert_eq!(untouched.state, PeerParticipantState::Registered);
        assert_eq!(untouched.owner_principal_id, "parent");
        assert_eq!(bridge_y.pump().await.forwarded, 0);
        assert_eq!(bridge_x.pump().await.forwarded, 1);
        assert_eq!(home_x.bodies(&lead_x).await, ["for x only"]);
        assert!(home_y.bodies(&lead_y).await.is_empty());
    });
}

/// A peer service that holds every bridged registration at a gate, by its owner, until the test lets it
/// through: two bridges' `mirror` calls both get past their ownership check before either registers, and the
/// test decides which registers first.
pub struct Gated {
    service: Rc<dyn PeerService>,
    waiting: RefCell<HashMap<String, Resolver<()>>>,
    /// Closes begun and never answered, for a service that gates nothing else.
    pub hung_closes: Option<Cell<usize>>,
}

impl Gated {
    /// `service`, whose closes never answer.
    pub fn never_closes(service: Rc<dyn PeerService>) -> Rc<Self> {
        Rc::new(Gated {
            service,
            waiting: RefCell::default(),
            hung_closes: Some(Cell::default()),
        })
    }
    async fn arrivals(&self, count: usize) {
        while self.waiting.borrow().len() < count {
            tokio::task::yield_now().await;
        }
    }
    fn open(&self, owner: &str) {
        self.waiting.borrow_mut().remove(owner).unwrap().resolve(());
    }
}

#[async_trait(?Send)]
impl PeerService for Gated {
    async fn register(&self, input: PeerRegistration) -> Result<PeerParticipant> {
        if input.bridged.is_some() && self.hung_closes.is_none() {
            let (gate, opens) = Promise::with_resolver();
            let owner = input.owner_principal_id.clone();
            self.waiting.borrow_mut().insert(owner, opens);
            gate.await;
        }
        self.service.register(input).await
    }
    async fn advance_generation(&self, input: PeerAdvance) -> Result<PeerParticipant> {
        self.service.advance_generation(input).await
    }
    async fn close(&self, scope_id: &str, id: &str, reason: orrery_model::PeerCloseReason) -> Result<()> {
        if let Some(hung) = &self.hung_closes {
            hung.set(hung.get() + 1);
            return std::future::pending().await;
        }
        self.service.close(scope_id, id, reason).await
    }
    async fn discover(&self, caller: &PeerCaller, page: PeerPageRequest) -> Result<PeerPage<PeerDirectoryEntry>> {
        self.service.discover(caller, page).await
    }
    async fn send(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult> {
        self.service.send(caller, input).await
    }
    async fn claim(&self, caller: &PeerCaller, options: PeerClaimOptions) -> Result<PeerClaimBatch> {
        self.service.claim(caller, options).await
    }
    async fn confirm(&self, caller: &PeerCaller, claim_id: &str) -> Result<()> {
        self.service.confirm(caller, claim_id).await
    }
    async fn release(&self, caller: &PeerCaller, claim_id: &str, options: PeerReleaseOptions) -> Result<()> {
        self.service.release(caller, claim_id, options).await
    }
    async fn unacknowledged(&self, caller: &PeerCaller, bounds: PeerBatchBounds) -> Result<PeerUnacknowledged> {
        self.service.unacknowledged(caller, bounds).await
    }
    async fn acknowledge(&self, caller: &PeerCaller, message_ids: &[String]) -> Result<PeerAckResult> {
        self.service.acknowledge(caller, message_ids).await
    }
    async fn wait(&self, caller: &PeerCaller, options: PeerWaitOptions) -> Result<PeerWaitOutcome> {
        self.service.wait(caller, options).await
    }
    async fn participants(&self, scope_id: &str) -> Result<Vec<PeerParticipantSnapshot>> {
        self.service.participants(scope_id).await
    }
    async fn messages(&self, scope_id: &str, filter: PeerMessageFilter) -> Result<PeerPage<PeerMessageRecord>> {
        self.service.messages(scope_id, filter).await
    }
    async fn message(&self, scope_id: &str, message_id: &str) -> Result<Option<PeerMessageRecord>> {
        self.service.message(scope_id, message_id).await
    }
    async fn cancel(&self, scope_id: &str, message_id: &str, actor: PeerCancelActor) -> Result<()> {
        self.service.cancel(scope_id, message_id, actor).await
    }
    fn on_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> orrery_base::Subscription {
        self.service.on_change(listener)
    }
}

/// Exactly as an unknown id.
#[test]
fn refuses_the_loser_of_two_controllers_racing_to_mirror_one_origin() {
    local(async {
        let gated = Rc::new(Gated {
            service: peer_service(),
            waiting: RefCell::default(),
            hung_closes: None,
        });
        let remote = Remote::new(gated.clone()).await;
        let origin = "ppt_0000000000000000000000000A";
        let params = on_the_run(json!({
            "of": { "participantId": origin, "label": "lead", "can": ["discover", "send", "receive"] },
            "fromWorkspaceId": "ws-home",
        }));
        // Each mirror call passes its check that no other bridge holds the origin, then waits at the gate
        // before registering.
        let mirror = |principal: &'static str| {
            let (remote, params) = (remote.clone(), params.clone());
            Promise::spawn(async move { remote.answer(principal, "peers.bridge.mirror", &params).await })
        };
        let (from_parent, from_other) = (mirror("parent"), mirror("other-bridge"));
        gated.arrivals(2).await;
        // The parent registers first; the other's registration then collides with the parent's mirror.
        gated.open("parent");
        let won = from_parent.await.unwrap();
        gated.open("other-bridge");
        let lost = from_other.await.unwrap_err();

        // The refusal for a participant that does not exist, and it names no participant.
        let unknown = unknown(&remote, "other-bridge").await;
        let lost = json!({ "code": code_of(&lost), "message": lost.message(), "details": lost.details() });
        assert_eq!(stringify(&lost), stringify(&unknown));
        // One mirror of the origin, the winner's, registered once.
        let everyone = gated.participants(&remote.daemon.scope_id()).await.unwrap();
        let mirrors: Vec<_> = everyone
            .into_iter()
            .map(|snapshot| snapshot.participant)
            .filter(|participant| participant.bridged.is_some())
            .collect();
        assert_eq!(mirrors.len(), 1);
        assert_eq!(won["caller"]["participantId"], mirrors[0].participant_id.as_str());
        assert_eq!(mirrors[0].owner_principal_id, "parent");
        assert_eq!(mirrors[0].state, PeerParticipantState::Registered);
    });
}

/// And mirrors only from the workspace that admission named.
#[test]
fn serves_only_a_run_admitted_into_the_group() {
    local(async {
        let remote = Remote::new(peer_service()).await;
        let unknown = unknown(&remote, "parent").await;
        let participants = "peers.bridge.participants";
        let missing = json!({ "runId": "run-missing", "group": GROUP });
        let missing = remote.refusal("parent", participants, missing).await;
        assert_eq!(
            (&missing["code"], &missing["details"]["runId"]),
            (&json!("RUN_NOT_FOUND"), &json!("run-missing"))
        );
        // A run that was admitted without the field: refused as an unknown mirror is.
        let not_bridged = json!({ "runId": "run-other", "group": GROUP });
        assert_eq!(remote.refusal("parent", participants, not_bridged).await, unknown);
        // The admitted run, but another group than its admission named.
        let other_group = json!({ "runId": DELEGATED, "group": "review" });
        assert_eq!(remote.refusal("parent", participants, other_group).await, unknown);
        // A mirror whose origin is another workspace than the parent's the admission recorded.
        let elsewhere = on_the_run(json!({
            "of": { "participantId": "ppt_0000000000000000000000000Y", "label": "intruder", "can": ["send", "receive"] },
            "fromWorkspaceId": "ws-elsewhere",
        }));
        assert_eq!(
            remote.refusal("parent", "peers.bridge.mirror", elsewhere).await,
            unknown
        );
        let seen = remote.end("parent").participants().await.unwrap();
        let labels: Vec<_> = seen.iter().map(|participant| participant.label.as_str()).collect();
        assert_eq!(labels, ["worker"]);
    });
}
