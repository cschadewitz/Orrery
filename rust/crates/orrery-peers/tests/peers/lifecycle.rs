//! packages/engine/test/peers-lifecycle.test.ts: an agent step whose node selects `collaboration` is
//! one participant for the step visit, registered once its session opened, the same participant at
//! the next generation for a replaced session, and let go when the step ends. What the orchestrator
//! does with the seam is tested with the orchestrator.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::{
    AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpStdioFallback, LocalMcpTool,
    LocalMcpToolResult,
};
use orrery_core::features::only_features;
use orrery_core::peers::*;
use orrery_model::*;
use orrery_peers::*;
use orrery_testkit::{FakeSession, local};
use pretty_assertions::assert_eq;

use super::runs::{Runs, config, session, session_with, step_input};
use super::support::{Peers, code};

const PEERS: &[&str] = &["orrery-peers"];

type Seat = Rc<dyn Fn() -> Option<PeerStepSeat>>;

fn input() -> PeerStepInput {
    step_input("run_ROOT", "step_1", "work")
}

/// The next attempt of the same step.
fn retried(step_run_id: &str) -> PeerStepInput {
    PeerStepInput {
        step_run_id: step_run_id.into(),
        ..input()
    }
}

/// A local server with a name and no tools.
struct Named(&'static str, LocalMcpServerInfo);

#[async_trait(?Send)]
impl LocalMcpServer for Named {
    fn name(&self) -> &str {
        self.0
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.1
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &[]
    }
    async fn call(&self, _: &str, _: Json, _: AbortSignal, _: LocalMcpCallContext) -> Result<LocalMcpToolResult> {
        Ok(LocalMcpToolResult::text(""))
    }
}

fn server(name: &'static str) -> PeerSessionServer {
    let info = LocalMcpServerInfo {
        name: name.into(),
        version: "1".into(),
    };
    PeerSessionServer::Other(Rc::new(Named(name, info)))
}

struct Seam {
    peers: Peers,
    seam: PeerStepSeam,
    seats: Rc<RefCell<Vec<Seat>>>,
}

impl Seam {
    fn new(set: impl FnOnce(&mut PeerStepSeamOptions)) -> Self {
        let peers = Peers::new();
        let seats: Rc<RefCell<Vec<Seat>>> = Rc::default();
        let mut options = PeerStepSeamOptions::new(Rc::new(peers.service.clone()));
        options.collaboration = Some(Rc::new(config));
        options.servers = Some({
            let seats = seats.clone();
            Rc::new(move |input| {
                seats.borrow_mut().push(input.seat);
                vec![server("orrery-peers"), server("other")]
            })
        });
        set(&mut options);
        Seam {
            peers,
            seam: PeerStepSeam::new(options),
            seats,
        }
    }

    /// Over the same service, with other options.
    fn beside(&self, set: impl FnOnce(&mut PeerStepSeamOptions)) -> PeerStepSeam {
        let mut options = (*self.seam.options).clone();
        set(&mut options);
        PeerStepSeam::new(options)
    }

    fn turn_of(&self, step: &PeerStepParticipant, generation: i64) -> Option<String> {
        turn_at(&self.seam, step, generation, &step.input.step_run_id)
    }

    async fn participants(&self) -> Vec<PeerParticipantSnapshot> {
        self.peers
            .service
            .participants(&super::support::scope_id())
            .await
            .unwrap()
    }
}

fn turn_at(seam: &PeerStepSeam, step: &PeerStepParticipant, generation: i64, step_run_id: &str) -> Option<String> {
    seam.turn_of(PeerSeatKey {
        participant_id: &step.participant_id,
        generation,
        step_run_id,
    })
}

// ------------------------------------------------------------ the seam

#[test]
fn answers_no_seat_before_the_session_opened_then_the_registered_participant() {
    local(async {
        let t = Seam::new(|_| {});
        let step = t.seam.for_step(input());
        assert_eq!(step.servers().len(), 2);
        let seat = t.seats.borrow()[0].clone();
        assert!(seat().is_none());
        step.opened(session("sess_1"), "local-a").await.unwrap();
        let seat = seat().unwrap();
        assert_eq!(
            (&seat.binding.participant_id, seat.binding.generation, &seat.can),
            (&step.participant_id, 1, &input().collaboration.can)
        );
        let caller = PeerCaller {
            scope_id: peer_run_scope_id("run_ROOT"),
            participant_id: step.participant_id.clone(),
            generation: 1,
        };
        assert_eq!((step.delivery().caller)(), Some(caller));
    });
}

#[test]
fn keeps_a_retried_or_replaced_sessions_identity_at_the_next_generation() {
    local(async {
        let t = Seam::new(|_| {});
        let first = t.seam.for_step(input());
        first.opened(session("sess_1"), "local-a").await.unwrap();
        // A replaced session of the same attempt, then the next attempt: same address, next
        // generations.
        first.opened(session("sess_2"), "local-a").await.unwrap();
        assert_eq!(first.caller().unwrap().generation, 2);
        let retry = t.seam.for_step(PeerStepInput {
            delegation_id: "step_1".into(),
            ..retried("step_2")
        });
        assert_eq!(retry.participant_id, first.participant_id);
        retry.opened(session("sess_3"), "local-a").await.unwrap();
        assert_eq!(retry.caller().unwrap().generation, 3);
        let stale = first.caller().unwrap();
        let found = t.peers.service.discover(&stale, PeerPageRequest::default()).await;
        assert_eq!(code(found), "PEER_STALE");
    });
}

#[test]
fn reads_the_delivery_mode_from_what_the_session_serves_and_refuses_a_sender_without_tools() {
    local(async {
        let t = Seam::new(|_| {});
        let bare = |id: &str| Rc::new(session_with(id, &[], None)) as Rc<dyn AgentSession>;
        let sender = t.seam.for_step(input());
        assert_eq!(
            code(sender.opened(bare("sess_1"), "plain-acp").await),
            "PEER_UNSUPPORTED"
        );
        let mut receives = step_input("run_ROOT", "step_r", "reader");
        receives.collaboration.can = vec![PeerAction::Receive];
        let reader = t.seam.for_step(receives);
        let registered = reader.opened(bare("sess_r"), "plain-acp").await.unwrap();
        assert_eq!(registered.delivery_mode, PeerDeliveryMode::Checkpoint);
        assert_eq!(t.participants().await.len(), 1);
    });
}

#[test]
fn a_node_that_may_send_and_not_receive_joins_on_a_session_that_serves_the_tools_and_only_there() {
    local(async {
        let t = Seam::new(|_| {});
        let send_only = |step: &str| {
            let mut input = step_input("run_ROOT", step, "reporter");
            input.collaboration.can = vec![PeerAction::Send];
            input.collaboration.inbox_turns = 0;
            t.seam.for_step(input)
        };
        let reader = t.seam.for_step(step_input("run_ROOT", "step_r", "reader"));
        let to = reader
            .opened(session("sess_r"), "local-a")
            .await
            .unwrap()
            .participant_id;
        let reporter = send_only("step_s");
        let registered = reporter.opened(session("sess_s"), "local-a").await.unwrap();
        assert_eq!(
            (registered.delivery_mode, registered.can),
            (PeerDeliveryMode::None, vec![PeerAction::Send])
        );
        let done = PeerSendInput {
            to: vec![to],
            body: "done".into(),
            idempotency_key: "send-only-1".into(),
            ..Default::default()
        };
        let sent = t.peers.service.send(&reporter.caller().unwrap(), done).await.unwrap();
        assert!(!sent.replayed);
        // Nothing is claimed for its prompts; the service would refuse the claim.
        assert!(!reporter.delivery().receives && reader.delivery().receives);
        assert!(claim_checkpoint(&reporter.delivery()).await.unwrap().is_none());
        assert!(claim_checkpoint(&reader.delivery()).await.unwrap().is_some());
        let refused = PeerClaimOptions::via(PeerDeliveredVia::Checkpoint);
        let refused = t.peers.service.claim(&reporter.caller().unwrap(), refused).await;
        assert_eq!(code(refused), "PEER_FORBIDDEN");

        let bare = Rc::new(session_with("sess_x", &[], None)) as Rc<dyn AgentSession>;
        let refused = send_only("step_x").opened(bare, "plain-acp").await.unwrap_err();
        assert_eq!(refused.code().as_str(), "PEER_UNSUPPORTED");
        assert_eq!(refused.detail("needs"), Some(&json!(["send"])));
    });
}

#[test]
fn closes_once_and_never_reopens() {
    local(async {
        let t = Seam::new(|_| {});
        let step = t.seam.for_step(input());
        step.opened(session("sess_1"), "local-a").await.unwrap();
        step.close(PeerCloseReason::StepCompleted).await.unwrap();
        step.close(PeerCloseReason::RunEnded).await.unwrap();
        assert!(step.seat().is_none());
        let closed = &t.participants().await[0].participant;
        assert_eq!(
            (closed.state, closed.close_reason),
            (PeerParticipantState::Closed, Some(PeerCloseReason::StepCompleted))
        );
        assert_eq!(code(step.opened(session("sess_2"), "local-a").await), "PEER_CLOSED");
    });
}

// ------------------------------------------------------------ the stdio shim (#1855)

/// One launch, with what happened to its token.
struct Launch {
    seat: PeerStepSeat,
    env: IndexMap<String, String>,
    bound: RefCell<Vec<i64>>,
    released: Cell<bool>,
}

#[async_trait(?Send)]
impl LocalMcpStdioFallback for Launch {
    fn command(&self) -> &str {
        "node"
    }
    fn args(&self) -> &[String] {
        &[]
    }
    fn env(&self) -> &IndexMap<String, String> {
        &self.env
    }
    fn release(&self) {
        self.released.set(true);
    }
}

impl PeerShimLaunch for Launch {
    fn bind(&self, generation: i64) -> bool {
        self.bound.borrow_mut().push(generation);
        !self.released.get()
    }
}

#[derive(Default)]
struct Shim(RefCell<Vec<Rc<Launch>>>);

#[async_trait(?Send)]
impl PeerShim for Shim {
    async fn launch(&self, seat: PeerStepSeat) -> Result<Option<Rc<dyn PeerShimLaunch>>> {
        let mut launches = self.0.borrow_mut();
        let launch = Rc::new(Launch {
            seat,
            env: IndexMap::from([("T".to_owned(), (launches.len() + 1).to_string())]),
            bound: RefCell::default(),
            released: Cell::default(),
        });
        launches.push(launch.clone());
        Ok(Some(launch))
    }
}

impl Shim {
    /// The generations each launch's token was bound to, and whether it was revoked.
    fn told(&self) -> Vec<(Vec<i64>, bool)> {
        let launches = self.0.borrow();
        launches
            .iter()
            .map(|launch| (launch.bound.borrow().clone(), launch.released.get()))
            .collect()
    }
}

fn shimmed() -> (Seam, Rc<Shim>) {
    let shim = Rc::new(Shim::default());
    let t = Seam::new(|options| options.shim = Some(shim.clone()));
    (t, shim)
}

/// The agent asks for the stand-in of the step's peer tools.
async fn fallback(step: &PeerStepParticipant) -> Rc<dyn LocalMcpStdioFallback> {
    step.servers()[0].stdio_fallback().await.unwrap().unwrap()
}

/// A session whose live turn the test drives, as the ACP session reports it.
fn turning(id: &str) -> Rc<FakeSession> {
    Rc::new(session_with(id, PEERS, None))
}

fn turn(session: &FakeSession, turn: Option<&str>) {
    *session.active_turn.borrow_mut() = turn.map(str::to_owned);
}

#[test]
fn binds_the_shims_token_to_the_generation_the_open_reserved_not_one_predicted_before_it() {
    local(async {
        let (t, shim) = shimmed();
        let first = t.seam.for_step(input());
        let servers = first.servers();
        assert!(!servers[1].has_stdio_fallback());
        let launched = servers[0].stdio_fallback().await.unwrap().unwrap();
        assert_eq!(launched.env()["T"], "1");
        // Launched before the session opens: no generation yet.
        let seat = shim.0.borrow()[0].seat.binding.clone();
        assert_eq!((&seat.participant_id, seat.generation), (&first.participant_id, 0));
        first.opened(session("sess_1"), "plain-acp").await.unwrap();
        assert_eq!(shim.told(), [(vec![1], false)]);

        // The next attempt's launch. Another session advances the participant meanwhile (generation
        // 2), so this open reserves generation 3: the token is bound to 3, which a prediction would
        // miss.
        first.detach();
        let retry = t.seam.for_step(retried("step_2"));
        let next = retry.servers()[0].clone();
        next.stdio_fallback().await.unwrap();
        assert_eq!(shim.0.borrow()[1].seat.binding.generation, 0);
        let advance = PeerAdvance {
            scope_id: first.scope_id.clone(),
            participant_id: first.participant_id.clone(),
            attempt: PeerAttempt::new("step_other".into()),
            delivery_mode: PeerDeliveryMode::Tools,
        };
        t.peers.service.advance_generation(advance).await.unwrap();
        let opened = retry.opened(session("sess_2"), "plain-acp").await.unwrap();
        assert_eq!(opened.generation, 3);
        assert_eq!(shim.told()[1], (vec![3], false));
        retry.close(PeerCloseReason::StepCompleted).await.unwrap();
        assert_eq!(code(next.stdio_fallback().await), "PEER_CLOSED");
    });
}

#[test]
fn revokes_the_launchs_token_when_the_open_fails_or_the_step_lets_go_before_it_opens() {
    local(async {
        let (t, shim) = shimmed();
        let refusing = t.beside(|options| {
            let refused =
                |_: &PeerSessionRefusalInput<'_>| Some(OrreryError::new(ErrorCode::PeerUnavailable, "refused"));
            options.refusal = Some(Rc::new(refused));
        });
        let refused = refusing.for_step(input());
        fallback(&refused).await;
        assert_eq!(
            code(refused.opened(session("sess_1"), "plain-acp").await),
            "PEER_UNAVAILABLE"
        );
        assert_eq!(shim.told(), [(vec![], true)]);

        let cancelled = t.seam.for_step(step_input("run_ROOT", "step_2", "work"));
        fallback(&cancelled).await;
        cancelled.detach();
        assert_eq!(shim.told()[1], (vec![], true));
    });
}

#[test]
fn answers_a_shim_calls_turn_from_the_sessions_own_live_turn_and_never_the_next_turn() {
    local(async {
        let (t, _) = shimmed();
        let step = t.seam.for_step(input());
        fallback(&step).await;
        let s = turning("sess_1");
        assert_eq!(t.turn_of(&step, 1), None);
        step.opened(s.clone(), "plain-acp").await.unwrap();
        // Open, but no turn running: a call is outside a turn.
        assert_eq!(t.turn_of(&step, 1), None);
        turn(&s, Some("turn-a"));
        assert_eq!(t.turn_of(&step, 1).as_deref(), Some("turn-a"));
        // A call that arrived in turn-a is still running when turn-a ends and turn-b starts: the turn
        // it was captured with is not the live one, so its answer is withheld rather than given to
        // turn-b.
        turn(&s, None);
        assert_eq!(t.turn_of(&step, 1), None);
        turn(&s, Some("turn-b"));
        assert_eq!(t.turn_of(&step, 1).as_deref(), Some("turn-b"));
        // Another generation or step never gets this step's turn.
        assert_eq!(t.turn_of(&step, 2), None);
        assert_eq!(turn_at(&t.seam, &step, 1, "step_9"), None);
        // The step puts its session back (to a pool): that session's later turns are not this step's.
        step.session_released(&(s as Rc<dyn AgentSession>));
        assert_eq!(t.turn_of(&step, 1), None);
    });
}

#[test]
fn finds_no_turn_once_the_step_detaches_or_closes_even_while_the_session_still_runs_one() {
    local(async {
        let t = Seam::new(|_| {});
        let a = t.seam.for_step(input());
        let session = turning("sess_1");
        a.opened(session.clone(), "plain-acp").await.unwrap();
        turn(&session, Some("turn-1"));
        assert_eq!(t.turn_of(&a, 1).as_deref(), Some("turn-1"));
        a.detach();
        assert_eq!(t.turn_of(&a, 1), None);
        let b = t.seam.for_step(retried("step_2"));
        let session = turning("sess_2");
        b.opened(session.clone(), "plain-acp").await.unwrap();
        turn(&session, Some("turn-2"));
        assert_eq!(t.turn_of(&b, 2).as_deref(), Some("turn-2"));
        b.close(PeerCloseReason::StepCompleted).await.unwrap();
        assert_eq!(t.turn_of(&b, 2), None);
    });
}

#[test]
fn revokes_a_bound_shims_token_with_the_session_it_was_issued_for_while_the_participant_stays_registered() {
    local(async {
        let (t, shim) = shimmed();
        // The step puts its session back (to a pool, or closed it): the token ends there, although
        // the participant is still open at that generation.
        let step = t.seam.for_step(input());
        fallback(&step).await;
        let first = session("sess_1");
        step.opened(first.clone(), "plain-acp").await.unwrap();
        assert_eq!(shim.told(), [(vec![1], false)]);
        step.session_released(&session("sess_other"));
        assert_eq!(shim.told(), [(vec![1], false)]);
        step.session_released(&first);
        assert_eq!(shim.told(), [(vec![1], true)]);
        assert_eq!(step.seat().unwrap().binding.generation, 1);

        // A replaced session in the same step: the earlier session's shim is let go at the new open.
        for id in ["sess_2", "sess_3"] {
            fallback(&step).await;
            step.opened(session(id), "plain-acp").await.unwrap();
        }
        assert_eq!(shim.told()[1..], [(vec![2], true), (vec![3], false)]);

        // A retry follows, or the run paused at a gate: the step detaches and the participant stays
        // registered for the next drive, but the token of the session it held ends now.
        step.detach();
        assert!(shim.told()[2].1);
        let state = t.participants().await[0].participant.state;
        assert_eq!(state, PeerParticipantState::Registered);

        // And a close lets the bound one go too.
        let next = t.seam.for_step(retried("step_2"));
        fallback(&next).await;
        next.opened(session("sess_4"), "plain-acp").await.unwrap();
        assert_eq!(shim.told()[3], (vec![4], false));
        next.close(PeerCloseReason::StepCompleted).await.unwrap();
        assert_eq!(shim.told()[3], (vec![4], true));
    });
}

// ------------------------------------------------------------ create_peer_runtime

#[test]
fn is_nothing_with_the_flag_off_and_refuses_a_store_that_cannot_keep_a_mailbox_durably() {
    let create = || create_peer_runtime(PeerRuntimeOptions::new(Runs::new(), Rc::new(config)));
    let off = only_features(&[]);
    assert!(create().unwrap().is_none());
    drop(off);
    let _on = only_features(&["peer-collaboration"]);
    assert_eq!(code(create()), "PEER_UNAVAILABLE");
}

#[test]
fn gives_the_orchestrator_its_seam_once_recovered_and_takes_it_back_at_stop() {
    let _on = only_features(&["peer-collaboration"]);
    local(async {
        let runs = Runs::new();
        let mut options = PeerRuntimeOptions::new(runs.clone(), Rc::new(config));
        options.allow_memory = true;
        let runtime = create_peer_runtime(options).unwrap().unwrap();
        assert!(runs.peers().is_none());
        assert_eq!(
            runtime.start().await.unwrap(),
            PeerRecoveryReport {
                scopes: 0,
                swept: 0,
                closed: 0
            }
        );
        assert!(Rc::ptr_eq(&runs.peers().unwrap(), &runtime.seam));
        runtime.stop().await;
        assert!(runs.peers().is_none());
    });
}
