//! packages/engine/test/peers-presence-2254.test.ts: live presence is derived from what this daemon
//! owns, the run's lease and the session its step holds, never from history or an agent's say-so.
//! How the orchestrator answers who holds a run is tested with the orchestrator.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use orrery_base::{AbortController, Promise, Resolver, Subscription};
use orrery_contracts::agents::AgentSession;
use orrery_core::features::only_features;
use orrery_core::peers::*;
use orrery_model::*;
use orrery_peers::*;
use orrery_run::orchestrator::PeerRunHolder;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use super::runs::{Runs, config, session, session_with, step_input};
use super::support::{Peers, registration, scope_id, start};

struct Fixture {
    runs: Rc<Runs>,
    runtime: PeerRuntime,
}

impl Fixture {
    async fn new(presence_interval_ms: Option<u64>) -> Self {
        let runs = Runs::new();
        let mut options = PeerRuntimeOptions::new(runs.clone(), Rc::new(config));
        options.allow_memory = true;
        options.service = Box::new(move |service| service.presence_interval_ms = presence_interval_ms);
        let runtime = {
            let _on = only_features(&["peer-collaboration"]);
            create_peer_runtime(options).unwrap().unwrap()
        };
        runtime.start().await.unwrap();
        Fixture { runs, runtime }
    }

    async fn presence(&self, step: &PeerStepParticipant) -> PeerPresence {
        let all = self.runtime.service.participants(&step.scope_id).await.unwrap();
        let mine = all.iter().find(|s| s.participant.participant_id == step.participant_id);
        mine.unwrap().presence
    }

    /// A step whose session's turns end when the resolver says so.
    async fn step(&self, run_id: &str) -> (Rc<PeerStepParticipant>, Rc<dyn AgentSession>, Resolver<()>) {
        let step = self.runtime.seam.for_step(step_input(run_id, "step_1", "step_1"));
        step.servers();
        let (turn, end) = Promise::with_resolver();
        let base: Rc<dyn AgentSession> = Rc::new(session_with("sess_1", &["orrery-peers"], Some(turn)));
        step.opened(base.clone(), "local-a").await.unwrap();
        (step, base, end)
    }

    /// The participant's blocking wait, until it is aborted.
    fn wait(&self, step: &PeerStepParticipant) -> (AbortController, tokio::task::JoinHandle<PeerWaitOutcome>) {
        let (service, caller) = (self.runtime.service.clone(), step.caller().unwrap());
        let abort = AbortController::new();
        let options = PeerWaitOptions {
            timeout_ms: 60_000,
            signal: Some(abort.signal()),
        };
        let waited = start(async move { service.wait(&caller, options).await.unwrap() });
        (abort, waited)
    }
}

/// Start a turn of `session` and let it run.
fn prompt(session: &Rc<dyn AgentSession>) -> tokio::task::JoinHandle<()> {
    let session = session.clone();
    start(async move { drop(session.prompt("go".into(), Default::default()).await.unwrap()) })
}

#[test]
fn reads_idle_while_the_step_holds_its_session_between_turns_busy_only_during_one_of_its_own() {
    local(async {
        let t = Fixture::new(None).await;
        t.runs.held("run_HELD", PeerRunHolder::Here);
        let (step, base, end) = t.step("run_HELD").await;
        let view = step.tracked(base.clone());
        assert_eq!(t.presence(&step).await, PeerPresence::Idle);
        let prompted = prompt(&view);
        orrery_testkit::settle().await;
        assert_eq!(t.presence(&step).await, PeerPresence::Busy);
        // A blocking wait of the current generation, made in the turn: listening until it ends.
        let (abort, waited) = t.wait(&step);
        orrery_testkit::settle().await;
        assert_eq!(t.presence(&step).await, PeerPresence::Listening);
        abort.abort_default();
        assert_eq!(waited.await.unwrap(), PeerWaitOutcome::Cancelled);
        assert_eq!(t.presence(&step).await, PeerPresence::Busy);
        end.resolve(());
        prompted.await.unwrap();
        assert_eq!(t.presence(&step).await, PeerPresence::Idle);
        // A turn on the session that the step did not send (the session's own, or another view's) is
        // not counted: only the step's own turns make it busy.
        let other = prompt(&base);
        assert_eq!(t.presence(&step).await, PeerPresence::Idle);
        other.await.unwrap();
        // The step puts its session back: nothing here answers for the participant now.
        step.session_released(&base);
        assert_eq!(t.presence(&step).await, PeerPresence::Disconnected);
        step.close(PeerCloseReason::StepCompleted).await.unwrap();
        assert_eq!(t.presence(&step).await, PeerPresence::Terminal);
        t.runtime.stop().await;
    });
}

#[test]
fn reads_disconnected_with_no_live_lease_and_unknown_when_another_process_holds_it() {
    local(async {
        let t = Fixture::new(None).await;
        let run_id = "run_AWAY";
        let step = t.runtime.seam.for_step(step_input(run_id, "step_1", "step_1"));
        step.servers();
        step.opened(session("sess_1"), "local-a").await.unwrap();
        // No process holds the run's lease (the daemon that drove it stopped): disconnected, even
        // though a stale step object here still holds a session.
        assert_eq!(t.presence(&step).await, PeerPresence::Disconnected);
        // Another live process holds it: that process drives the run and its sessions, so unknown.
        t.runs.held(run_id, PeerRunHolder::Elsewhere);
        assert_eq!(t.presence(&step).await, PeerPresence::Unknown);
        // This process takes the run over but its step holds no session for the participant yet
        // (before its session opens, or between attempts): disconnected, never idle.
        t.runs.held(run_id, PeerRunHolder::Here);
        assert_eq!(t.presence(&step).await, PeerPresence::Idle);
        step.detach();
        assert_eq!(t.presence(&step).await, PeerPresence::Disconnected);
        t.runtime.stop().await;
    });
}

// ------------------------------------------------------------ live_peer_presence

async fn participant() -> PeerParticipant {
    let service = Peers::new().service;
    let mut registration = registration("work");
    registration.binding = PeerBinding::Step(PeerBindingStep::new("run_A".into(), "step_A".into(), "work".into()));
    service.register(registration).await.unwrap()
}

#[test]
fn asks_the_lease_first_then_what_the_step_holds_and_never_calls_a_wait_outside_a_turn_listening() {
    local(async {
        let base = Arc::new(participant().await);
        let read = async |holder: PeerRunHolder, held: Option<HeldPresence>, waiting: bool| {
            let source = live_peer_presence(LivePeerPresenceOptions {
                holder: Rc::new(move |run_id| {
                    assert_eq!(run_id, "run_A");
                    Box::pin(async move { Ok(holder) })
                }),
                held: Rc::new(move |_| held),
            });
            source(base.clone(), PeerPresenceFacts { waiting }).await.unwrap()
        };
        let (busy, idle) = (Some(HeldPresence::Busy), Some(HeldPresence::Idle));
        use PeerRunHolder::{Elsewhere, Here, None as Nobody};
        assert_eq!(read(Here, busy, true).await, PeerPresence::Listening);
        assert_eq!(read(Here, busy, false).await, PeerPresence::Busy);
        assert_eq!(read(Here, idle, true).await, PeerPresence::Idle);
        assert_eq!(read(Here, None, true).await, PeerPresence::Disconnected);
        assert_eq!(read(Nobody, busy, true).await, PeerPresence::Disconnected);
        assert_eq!(read(Elsewhere, busy, true).await, PeerPresence::Unknown);
    });
}

#[test]
fn answers_unknown_for_a_participant_no_step_of_this_daemon_drives_and_terminal_once_closed() {
    local(async {
        let base = participant().await;
        let source = live_peer_presence(LivePeerPresenceOptions {
            holder: Rc::new(|_| panic!("not asked")),
            held: Rc::new(|_| Some(HeldPresence::Busy)),
        });
        let read = async |participant: PeerParticipant| {
            let facts = PeerPresenceFacts { waiting: false };
            source(Arc::new(participant), facts).await.unwrap()
        };
        let principal = PeerParticipant {
            binding: PeerBinding::Principal(PeerBindingPrincipal {
                thread_id: Some("t".into()),
                ..PeerBindingPrincipal::new("owner".into())
            }),
            ..base.clone()
        };
        assert_eq!(read(principal).await, PeerPresence::Unknown);
        let bridged = PeerParticipant {
            bridged: Some(PeerBridgedOrigin {
                workspace_id: "ws_remote".into(),
                remote_participant_id: "peer_R".into(),
            }),
            ..base.clone()
        };
        assert_eq!(read(bridged).await, PeerPresence::Unknown);
        let closed = PeerParticipant {
            state: PeerParticipantState::Closed,
            ..base
        };
        assert_eq!(read(closed).await, PeerPresence::Terminal);
    });
}

// ------------------------------------------------------------ presence-only changes, with nothing written

type Told = Rc<RefCell<Vec<PeerChange>>>;

fn follow(on: impl FnOnce(Rc<dyn Fn(&PeerChange)>) -> Subscription) -> (Told, Subscription) {
    let told = Told::default();
    let heard = told.clone();
    let subscription = on(Rc::new(move |change| heard.borrow_mut().push(change.clone())));
    (told, subscription)
}

#[test]
fn tells_idle_busy_listening_busy_and_each_reads_so_with_no_message_traffic() {
    local(async {
        let t = Fixture::new(Some(10)).await;
        t.runs.held("run_LIVE", PeerRunHolder::Here);
        let (step, base, end) = t.step("run_LIVE").await;
        let view = step.tracked(base);
        sleep(Duration::from_millis(30)).await;

        let service = &t.runtime.service;
        let (told, _presence) = follow(|on| service.on_presence_change(on).unwrap());
        let (written, _journal) = follow(|on| service.on_change(on));
        let seen = Cell::new(0);
        // Told of a change since the last time, after which the participant reads `presence`.
        let reads = async |presence: PeerPresence| {
            let changed = async {
                while told.borrow().len() == seen.get() || t.presence(&step).await != presence {
                    sleep(Duration::from_millis(5)).await;
                }
            };
            let waited = tokio::time::timeout(Duration::from_secs(5), changed).await;
            waited.unwrap_or_else(|_| panic!("never told of {presence:?}"));
            sleep(Duration::from_millis(15)).await;
            seen.set(told.borrow().len());
        };
        assert_eq!(t.presence(&step).await, PeerPresence::Idle);
        // busy: the step's turn began.
        let prompted = prompt(&view);
        reads(PeerPresence::Busy).await;
        // listening: a blocking inbox_wait of the current generation began inside the turn.
        let (abort, waited) = t.wait(&step);
        reads(PeerPresence::Listening).await;
        // busy again: the wait ended, the turn goes on.
        abort.abort_default();
        assert_eq!(waited.await.unwrap(), PeerWaitOutcome::Cancelled);
        reads(PeerPresence::Busy).await;
        end.resolve(());
        prompted.await.unwrap();
        reads(PeerPresence::Idle).await;
        // Nothing was written: every change told was presence alone, at the scope's last sequence.
        assert!(written.borrow().is_empty());
        let told = told.take();
        assert!(
            told.iter()
                .all(|change| (&change.scope_id, change.seq) == (&step.scope_id, told[0].seq))
        );
        t.runtime.stop().await;
    });
}

#[test]
fn coalesces_a_burst_per_scope_once_at_once_once_at_its_end_and_a_write_stands_in_for_the_one_due() {
    orrery_testkit::local_paused(async {
        let peers = Peers::with(|options| {
            options.presence = Some(Rc::new(|_, _| Box::pin(async { Ok(PeerPresence::Busy) })));
            options.presence_interval_ms = Some(200);
        });
        let (service, scope_id) = (&peers.service, scope_id());
        let pause = |ms| sleep(Duration::from_millis(ms));
        // Nobody listens: nothing is kept for a scope.
        service.presence_changed(&scope_id);
        service.register(registration("api")).await.unwrap();
        let (told, _presence) = follow(|on| service.on_presence_change(on).unwrap());
        let (written, _journal) = follow(|on| service.on_change(on));

        // A busy agent: a hundred changes at once are told once now and once when the interval ends.
        (0..100).for_each(|_| service.presence_changed(&scope_id));
        pause(20).await;
        assert_eq!(told.borrow().len(), 1);
        pause(300).await;
        assert_eq!(told.borrow().len(), 2);
        pause(300).await;
        // The sequence told is the scope's last: registering wrote seq 1 (the scope opened at 0).
        let seqs: Vec<_> = told.borrow().iter().map(|change| change.seq).collect();
        assert_eq!(seqs, [1, 1]);

        // Inside an interval, a journal write's own change makes the one due unnecessary.
        service.presence_changed(&scope_id);
        pause(20).await;
        assert_eq!(told.borrow().len(), 3);
        service.presence_changed(&scope_id);
        service.register(registration("web")).await.unwrap();
        assert_eq!(written.borrow().len(), 1);
        pause(300).await;
        assert_eq!(told.borrow().len(), 3);
    });
}
