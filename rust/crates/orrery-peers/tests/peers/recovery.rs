//! packages/engine/test/peers-recovery.test.ts: a process killed at each boundary of a write, restart
//! recovery and the sweeper, concurrent senders in one process and in two, cancel against deliver, a
//! lease taken away mid-delivery, and the owner's grant revoked.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{ErrorCode, FakeClock, OrreryError, Result, json};
use orrery_core::peers::*;
use orrery_model::*;
use orrery_peers::{
    JournalPeerService, JournalPeerServiceOptions, PeerRecoveryReport, PeerSweeper, PeerSweeperOptions,
};
use orrery_run::orchestrator::PeerRunStatus;
use orrery_store::MailboxJournal;
use orrery_testkit::{local, settle};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::support::*;

const TOOLS: PeerDeliveredVia = PeerDeliveredVia::Tools;

fn caller(name: &str) -> PeerCaller {
    PeerCaller {
        scope_id: scope_id(),
        participant_id: peer_participant_id(&scope_id(), &format!("step_{name}")),
        generation: 1,
    }
}

fn from(peers: &Peers) -> PeerSweeperOptions {
    let mut options = PeerSweeperOptions::new(peers.service.clone(), peers.journal.clone());
    options.clock = Rc::new(peers.clock.clone());
    options
}

fn report(scopes: usize, swept: usize, closed: usize) -> PeerRecoveryReport {
    PeerRecoveryReport { scopes, swept, closed }
}

/// The one message a test sent, as the store holds it.
async fn stored(journal: &Journal, scope_id: &str, to: &PeerCaller) -> PeerDelivery {
    let state = journal.state(scope_id).await.unwrap();
    let message = state.messages.values().next().unwrap();
    message.deliveries[&to.participant_id].clone()
}

// ------------------------------------------------------------ a peer process killed at each boundary

const CHILD: &str = "recovery::the_peer_process";

/// The peer service process of the tests below, over the test's store directory. It registers `api`
/// and `web` in one run scope, then stops dead at one boundary:
/// - `after-admit`: a send was admitted durably, and the process dies before it could answer;
/// - `in-lock`: dies inside the journal's lock, under the lease fence, before the event is written;
/// - `after-claim`: a message was claimed (handed to the agent), and the process dies before the
///   claim was confirmed;
/// - `torn`: dies halfway through writing a line after an admitted send.
///
/// An abort runs no cleanup and releases no lock, so the store holds exactly what a crash there
/// leaves behind.
#[test]
fn the_peer_process() {
    let (Some(dir), Ok(mode)) = (std::env::var_os("ORRERY_PEER_DIR"), std::env::var("ORRERY_PEER_MODE")) else {
        return;
    };
    let dir = dir.into_string().unwrap();
    local(async move {
        let armed = Rc::new(Cell::new(false));
        let clock = orrery_base::system_clock();
        let journal = orrery_store::JsonlMailboxJournal::new(&dir, clock, None);
        let mut options = JournalPeerServiceOptions::new(Rc::new(journal));
        options.guard = Some({
            let armed = armed.clone();
            Rc::new(move |_| if armed.get() { std::process::abort() } else { Ok(()) })
        });
        let service = JournalPeerService::new(options);
        for name in ["api", "web"] {
            service.register(registration(name)).await.unwrap();
        }
        armed.set(mode == "in-lock");
        let survives = message(&[&caller("web")], "survives", "k1");
        service.send(&caller("api"), survives).await.unwrap();
        if mode == "after-claim" {
            service
                .claim(&caller("web"), PeerClaimOptions::via(TOOLS))
                .await
                .unwrap();
        }
        if mode == "torn" {
            use std::io::Write;
            let logs = std::fs::read_dir(format!("{dir}/peers"))
                .unwrap()
                .map(|entry| entry.unwrap().path());
            let log = logs
                .into_iter()
                .find(|path| path.extension().is_some_and(|e| e == "jsonl"))
                .unwrap();
            let mut log = std::fs::OpenOptions::new().append(true).open(log).unwrap();
            log.write_all(br#"{"key":"seq:9","body":{"type":"message.adm"#).unwrap();
        }
        std::process::abort();
    });
}

/// The store a peer process left when it died at `mode`.
fn killed(mode: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", CHILD, "--nocapture"]);
    child.env("ORRERY_PEER_DIR", dir.path()).env("ORRERY_PEER_MODE", mode);
    let ended = child.output().unwrap();
    let said = String::from_utf8_lossy(&ended.stderr);
    assert!(!ended.status.success() && !said.contains("panicked"), "{mode}: {said}");
    dir
}

fn on_disk(dir: &TempDir) -> Peers {
    let now = orrery_base::Clock::now(&orrery_base::SystemClock);
    Peers::over(Journal::on_disk(dir), FakeClock::at(now), |_| {})
}

#[test]
fn killed_after_admission_a_retried_send_is_answered_with_the_one_message_it_admitted() {
    local(async {
        let dir = killed("after-admit");
        let t = on_disk(&dir);
        let survives = message(&[&caller("web")], "survives", "k1");
        assert!(t.service.send(&caller("api"), survives).await.unwrap().replayed);
        let all = t
            .service
            .messages(&scope_id(), PeerMessageFilter::default())
            .await
            .unwrap();
        assert_eq!(all.items.len(), 1);
        assert_eq!(bodies(&t.claim(&caller("web"), TOOLS).await), ["survives"]);
    });
}

#[test]
fn killed_inside_the_journals_lock_nothing_was_written_and_the_send_goes_through_once() {
    local(async {
        let dir = killed("in-lock");
        let t = on_disk(&dir);
        let events = t.journal.read(&scope_id()).await.unwrap();
        let kinds: Vec<_> = events.iter().map(|event| event.r#type()).collect();
        assert_eq!(
            kinds,
            ["scope.opened", "participant.registered", "participant.registered"]
        );
        let survives = message(&[&caller("web")], "survives", "k1");
        assert!(!t.service.send(&caller("api"), survives).await.unwrap().replayed);
        let all = t
            .service
            .messages(&scope_id(), PeerMessageFilter::default())
            .await
            .unwrap();
        assert_eq!(all.items.len(), 1);
    });
}

#[test]
fn killed_between_claim_and_confirm_the_message_comes_back_as_a_possible_duplicate() {
    local(async {
        let dir = killed("after-claim");
        let t = on_disk(&dir);
        let claimed = stored(&t.journal, &scope_id(), &caller("web")).await;
        assert_eq!(claimed.state, PeerDeliveryState::Claimed);
        // Restarted after the claim's deadline: recovery lapses it.
        let deadline = orrery_js::date::parse(&claimed.claim.unwrap().deadline).unwrap();
        t.clock.set(deadline + 1);
        assert_eq!(PeerSweeper::new(from(&t)).recover().await.unwrap(), report(1, 1, 0));
        // The resumed step is the same participant at its next generation.
        let next = t.advance_generation(&caller("web"), "step_web_2").await.unwrap();
        let web = PeerCaller {
            generation: next.generation,
            ..caller("web")
        };
        let batch = t.claim(&web, TOOLS).await;
        assert_eq!(bodies(&batch), ["survives"]);
        assert!(batch.messages[0].redelivery);
    });
}

#[test]
fn killed_halfway_through_a_line_the_torn_tail_is_not_an_event_and_the_journal_goes_on() {
    local(async {
        let dir = killed("torn");
        let t = on_disk(&dir);
        let before = t.journal.read(&scope_id()).await.unwrap();
        assert_eq!(before.last().unwrap().r#type(), "message.admitted");
        let next = message(&[&caller("web")], "next", "k2");
        assert!(!t.service.send(&caller("api"), next).await.unwrap().replayed);
        let after = t.journal.read(&scope_id()).await.unwrap();
        let seqs: Vec<_> = after.iter().map(|event| event.seq()).collect();
        assert_eq!(seqs, (0..after.len() as i64).collect::<Vec<_>>());
        assert_eq!(bodies(&t.claim(&caller("web"), TOOLS).await), ["survives", "next"]);
    });
}

// ------------------------------------------------------------ restart recovery and the sweeper

/// A participant whose step runs in this run.
fn in_run(name: &str, run_id: &str) -> PeerRegistration {
    let step = PeerBindingStep::new(run_id.into(), format!("step_{name}"), name.into());
    PeerRegistration {
        binding: PeerBinding::Step(step),
        ..registration(name)
    }
}

#[test]
fn closes_the_participants_of_finished_runs_keeps_those_to_be_driven_again_and_reopens_nothing() {
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let first = on_disk(&dir);
        let join = async |name, run_id| first.try_join(in_run(name, run_id)).await.unwrap();
        let a = join("api", "run_A").await;
        let b = join("web", "run_B").await;
        let c = join("db", "run_C").await;
        let sent = first.send(&a, &[&b], "for web").await;

        let second = on_disk(&dir);
        let mut options = from(&second);
        options.run_status = Some(Rc::new(|run_id| {
            Box::pin(async move {
                Ok(match run_id.as_str() {
                    "run_A" => PeerRunStatus::Live,
                    "run_B" => PeerRunStatus::Cancelled,
                    "run_C" => PeerRunStatus::Missing,
                    other => panic!("{other}"),
                })
            })
        }));
        let sweeper = PeerSweeper::new(options);
        assert_eq!(sweeper.recover().await.unwrap(), report(1, 0, 2));
        let all = second.service.participants(&scope_id()).await.unwrap();
        let of = |caller: &PeerCaller| {
            let mut all = all.iter().map(|snapshot| &snapshot.participant);
            let found = all.find(|p| p.participant_id == caller.participant_id).unwrap();
            (found.state, found.close_reason)
        };
        let closed = |reason| (PeerParticipantState::Closed, Some(reason));
        assert_eq!(of(&a), (PeerParticipantState::Registered, None));
        assert_eq!(of(&b), closed(PeerCloseReason::Cancelled));
        assert_eq!(of(&c), closed(PeerCloseReason::RunEnded));
        assert_eq!(second.delivery_state(&sent, &b).await, PeerDeliveryState::Undeliverable);
        // A replayed registration of a closed participant does not reopen it.
        assert_eq!(code(second.try_join(in_run("web", "run_B")).await), "PEER_CLOSED");
        // Recovery is idempotent.
        assert_eq!(sweeper.recover().await.unwrap(), report(1, 0, 0));
    });
}

#[test]
fn writes_expiry_and_lapsed_claims_on_time_and_wakes_a_waiter_whose_backoff_ended() {
    local(async {
        let t = Peers::with(|options| {
            options.limits = Some(limits_of(json!({ "ttlMs": 60_000, "claimTtlMs": 5_000 })));
            options.backoff_ms = Some(2_000);
        });
        let (a, b, c) = (t.join("api").await, t.join("web").await, t.join("db").await);
        t.send(&a, &[&b], "expires").await;
        t.claim(&b, TOOLS).await;
        let sweeper = PeerSweeper::new(from(&t));
        sweeper.recover().await.unwrap();
        assert_eq!(sweeper.tick().await, 0);
        t.clock.advance(5_000);
        assert_eq!(sweeper.tick().await, 1);
        let lapsed = stored(&t.journal, &scope_id(), &b).await;
        assert_eq!(
            (lapsed.state, lapsed.redelivery),
            (PeerDeliveryState::Pending, Some(true))
        );
        t.clock.advance(55_000);
        assert_eq!(sweeper.tick().await, 1);
        let expired = stored(&t.journal, &scope_id(), &b).await;
        assert_eq!(expired.state, PeerDeliveryState::Expired);
        // A released claim's backoff: the waiter wakes when the sweeper sees it end, with nothing
        // written.
        t.send(&a, &[&c], "later").await;
        let claim = t.claim(&c, TOOLS).await.claim_id.unwrap();
        t.service
            .release(&c, &claim, PeerReleaseOptions::default())
            .await
            .unwrap();
        let (service, waiter) = (t.service.clone(), c.clone());
        let waiting = start(async move {
            let options = PeerWaitOptions {
                timeout_ms: 60_000,
                signal: None,
            };
            service.wait(&waiter, options).await
        });
        sweeper.recover().await.unwrap();
        t.clock.advance(2_000);
        assert_eq!(sweeper.tick().await, 0);
        assert_eq!(waiting.await.unwrap().unwrap(), PeerWaitOutcome::Ready { pending: 1 });
    });
}

#[test]
fn runs_on_its_own_timer_once_started_and_stops() {
    local(async {
        let t = Peers::limited(json!({ "claimTtlMs": 1_000 }));
        let (a, b) = (t.join("api").await, t.join("web").await);
        t.send(&a, &[&b], "x").await;
        t.claim(&b, TOOLS).await;
        let mut options = from(&t);
        options.max_sleep_ms = Some(20);
        let sweeper = PeerSweeper::new(options);
        sweeper.start().await.unwrap();
        t.clock.advance(1_000);
        let pending = async {
            while stored(&t.journal, &scope_id(), &b).await.state != PeerDeliveryState::Pending {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), pending).await.unwrap();
        sweeper.stop().await;
        // Stopped: time decides nothing more here.
        let uses = t.journal.uses_of(&scope_id());
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(t.journal.uses_of(&scope_id()), uses);
    });
}

/// Two scopes in one store, each with a claimed message.
struct TwoScopes {
    t: Peers,
    b: PeerCaller,
    other: String,
    cb: PeerCaller,
}

impl TwoScopes {
    async fn new() -> Self {
        let t = Peers::limited(json!({ "claimTtlMs": 1_000 }));
        let (a, b) = (t.join("api").await, t.join("web").await);
        t.send(&a, &[&b], "x").await;
        t.claim(&b, TOOLS).await;
        let other = peer_run_scope_id("run_OTHER");
        let join = async |name: &str| {
            let registration = PeerRegistration {
                scope: PeerScope::Run(PeerScopeRun {
                    scope_id: other.clone(),
                    root_run_id: "run_OTHER".into(),
                }),
                ..in_run(name, "run_OTHER")
            };
            t.try_join(registration).await.unwrap()
        };
        let (ca, cb) = (join("api").await, join("web").await);
        t.send(&ca, &[&cb], "y").await;
        t.claim(&cb, TOOLS).await;
        TwoScopes { t, b, other, cb }
    }

    fn break_first(&self, broken: bool) {
        *self.t.journal.broken_scope.borrow_mut() = broken.then(scope_id);
    }
}

type Reported = Rc<RefCell<Vec<(String, u32)>>>;

fn reporting(options: &mut PeerSweeperOptions) -> Reported {
    let reported = Reported::default();
    let told = reported.clone();
    options.on_error = Some(Rc::new(move |_, scope_id, attempts| {
        told.borrow_mut().push((scope_id.to_owned(), attempts));
    }));
    reported
}

#[test]
fn backs_off_a_scope_whose_sweep_keeps_failing_reports_it_sparingly_and_still_sweeps_the_others() {
    local(async {
        let s = TwoScopes::new().await;
        let (t, first) = (&s.t, scope_id());
        let mut options = from(t);
        options.retry_base_ms = Some(1_000);
        options.retry_max_ms = Some(8_000);
        let reported = reporting(&mut options);
        let sweeper = PeerSweeper::new(options);
        sweeper.recover().await.unwrap();
        s.break_first(true);
        t.clock.advance(1_000);
        // Both claims lapse now; the first scope's sweep fails, the other's goes through.
        assert_eq!(sweeper.tick().await, 1);
        assert_eq!((sweeper.failures(&first), sweeper.failures(&s.other)), (1, 0));
        let lapsed = stored(&t.journal, &s.other, &s.cb).await;
        assert_eq!(lapsed.state, PeerDeliveryState::Pending);
        // Not due again until its backoff ends: no tight loop.
        for _ in 0..5 {
            assert_eq!(sweeper.tick().await, 0);
        }
        assert_eq!(sweeper.failures(&first), 1);

        // Keep failing for a while: retries back off 1s, 2s, 4s, then hold at 8s; errors on 1, 2, 4,
        // 8, 16.
        let ticks = 240;
        for _ in 0..ticks {
            t.clock.advance(500);
            sweeper.tick().await;
        }
        let failures = sweeper.failures(&first);
        assert!(failures > 10 && failures < ticks / 4, "{failures}");
        let expected: Vec<_> = [1, 2, 4, 8, 16].into_iter().filter(|&n| n <= failures).collect();
        let reports = reported.take();
        assert!(reports.iter().all(|(scope_id, _)| *scope_id == first));
        assert_eq!(reports.iter().map(|&(_, n)| n).collect::<Vec<_>>(), expected);

        // The journal heals: the next retry sweeps the lapsed claim and the retry state clears.
        s.break_first(false);
        t.clock.advance(8_000);
        assert_eq!(sweeper.tick().await, 1);
        assert_eq!(sweeper.failures(&first), 0);
        let swept = stored(&t.journal, &first, &s.b).await;
        assert_eq!(
            (swept.state, swept.redelivery),
            (PeerDeliveryState::Pending, Some(true))
        );
        // A later failure starts again from the first backoff and is reported again.
        s.break_first(true);
        sweeper.recover().await.unwrap();
        assert_eq!(sweeper.failures(&first), 1);
        assert_eq!(*reported.borrow(), [(first, 1)]);
    });
}

#[test]
fn defers_change_notifications_for_a_scope_waiting_on_a_retry() {
    local(async {
        let s = TwoScopes::new().await;
        let (t, first) = (&s.t, scope_id());
        let reads = |scope_id: &str| t.journal.uses_of(scope_id);
        let mut options = from(t);
        options.retry_base_ms = Some(4_000);
        options.retry_max_ms = Some(60_000);
        // The timer never runs on its own here: the test drives every tick.
        options.max_sleep_ms = Some(600_000);
        let reported = reporting(&mut options);
        let sweeper = PeerSweeper::new(options);
        let notify = |scope_id: &str, times: usize| (0..times).for_each(|_| sweeper.changed(scope_id));
        sweeper.start().await.unwrap();
        s.break_first(true);
        t.clock.advance(1_000);
        // The other scope's claim lapses.
        assert_eq!(sweeper.tick().await, 1);
        assert_eq!(sweeper.failures(&first), 1);
        let deadline = sweeper.retry_at(&first).unwrap();
        assert_eq!(deadline, T0 + 5_000);
        settle().await;
        let at_failure = reads(&first);

        // A burst of changes before the deadline reads nothing, counts nothing and moves nothing.
        for _ in 0..5 {
            notify(&first, 10);
            t.clock.advance(500);
        }
        settle().await;
        assert_eq!(reads(&first), at_failure);
        assert_eq!(sweeper.failures(&first), 1);
        assert_eq!(sweeper.retry_at(&first), Some(deadline));
        assert_eq!(reported.borrow().len(), 1);

        // A healthy scope keeps progressing meanwhile, its burst coalesced into few reads.
        t.claim(&s.cb, TOOLS).await;
        settle().await;
        let before = reads(&s.other);
        notify(&s.other, 50);
        settle().await;
        assert!(reads(&s.other) - before <= 4);
        t.clock.advance(1_000);
        assert_eq!(sweeper.tick().await, 1);
        let lapsed = stored(&t.journal, &s.other, &s.cb).await;
        assert_eq!(
            (lapsed.state, lapsed.redelivery),
            (PeerDeliveryState::Pending, Some(true))
        );
        assert_eq!(reads(&first), at_failure);

        // At the deadline the timer's retry is the read; it fails again and backs off once.
        t.clock.set(deadline);
        assert_eq!(sweeper.tick().await, 0);
        assert_eq!(sweeper.failures(&first), 2);
        assert_eq!(sweeper.retry_at(&first), Some(deadline + 8_000));
        let at_retry = reads(&first);
        assert!(at_retry > at_failure);
        notify(&first, 20);
        settle().await;
        assert_eq!(reads(&first), at_retry);
        assert_eq!(sweeper.retry_at(&first), Some(deadline + 8_000));

        // Healed: the next retry sweeps the lapsed claim, and notifications are read again.
        s.break_first(false);
        t.clock.set(deadline + 8_000);
        assert_eq!(sweeper.tick().await, 1);
        assert_eq!(sweeper.failures(&first), 0);
        assert_eq!(sweeper.retry_at(&first), None);
        notify(&first, 1);
        settle().await;
        assert!(reads(&first) > at_retry + 1);
        sweeper.stop().await;
    });
}

// ------------------------------------------------------------ contention

#[test]
fn admits_concurrent_senders_once_each_with_gap_free_per_recipient_order() {
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let t = on_disk(&dir);
        let target = t.join("lead").await;
        let mut sends = Vec::new();
        for (i, name) in ["api", "web", "db", "docs"].into_iter().enumerate() {
            let sender = t.join(name).await;
            for j in 0..6 {
                let (service, sender) = (t.service.clone(), sender.clone());
                let input = message(&[&target], &format!("{i}-{j}"), &format!("k{j}"));
                sends.push(start(async move { service.send(&sender, input).await }));
            }
        }
        for sent in sends {
            sent.await.unwrap().unwrap();
        }
        let state = Journal::on_disk(&dir).state(&scope_id()).await.unwrap();
        let mut seqs: Vec<_> = (state.messages.values())
            .map(|message| message.deliveries[&target.participant_id].seq)
            .collect();
        seqs.sort_unstable();
        assert_eq!(seqs, (0..24).collect::<Vec<_>>());
        // Every message is handed over once.
        let mut handed = Vec::new();
        loop {
            let batch = t.claim(&target, TOOLS).await;
            handed.extend(bodies(&batch).into_iter().map(str::to_owned));
            let Some(claim_id) = batch.claim_id else { break };
            t.service.confirm(&target, &claim_id).await.unwrap();
        }
        assert_eq!(handed.len(), 24);
        assert_eq!(handed.iter().collect::<HashSet<_>>().len(), 24);
    });
}

#[test]
fn keeps_two_processes_writers_to_one_store_consistent() {
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (on_disk(&dir), on_disk(&dir));
        let (a, b) = (one.join("api").await, two.join("web").await);
        assert_eq!(one.join("web").await.participant_id, b.participant_id);
        let mut sends = Vec::new();
        for i in 0..10 {
            let service = if i % 2 == 1 { &one } else { &two }.service.clone();
            let (a, input) = (
                a.clone(),
                message(&[&b], &format!("m{}", i % 5), &format!("k{}", i % 5)),
            );
            sends.push(start(async move { service.send(&a, input).await }));
        }
        // The same key from either process is one message: five admitted, five replays, whichever
        // process wrote first.
        let mut ids: HashMap<String, usize> = HashMap::new();
        for sent in sends {
            *ids.entry(sent.await.unwrap().unwrap().message_id).or_default() += 1;
        }
        assert_eq!(ids.into_values().collect::<Vec<_>>(), [2; 5]);
        let all = one
            .service
            .messages(&scope_id(), PeerMessageFilter::default())
            .await
            .unwrap();
        assert_eq!(all.items.len(), 5);
        // The same key with other words is refused, never a second message.
        let other = message(&[&b], "other words", "k0");
        assert_eq!(code(two.service.send(&a, other).await), "PEER_IDEMPOTENCY_CONFLICT");
    });
}

#[test]
fn lets_exactly_one_of_cancel_and_delivery_win() {
    local(async {
        for round in 0..20 {
            let t = Peers::new();
            let (a, b) = (t.join("api").await, t.join("web").await);
            let sent = t.send(&a, &[&b], "race").await;
            let deliver = {
                let (service, b) = (t.service.clone(), b.clone());
                async move {
                    let batch = service.claim(&b, PeerClaimOptions::via(TOOLS)).await?;
                    let Some(claim_id) = batch.claim_id else {
                        return Ok("nothing");
                    };
                    service.confirm(&b, &claim_id).await?;
                    Ok::<_, OrreryError>("received")
                }
            };
            let cancel = {
                let (service, sent) = (t.service.clone(), sent.clone());
                let by = PeerCancelActor::Sender { caller: a.clone() };
                // Later in some rounds, so both get to win.
                async move {
                    for _ in 0..round {
                        tokio::task::yield_now().await;
                    }
                    service.cancel(&scope_id(), &sent, by).await.map(|()| "cancelled")
                }
            };
            let said =
                |result: Result<&'static str>| result.map_or_else(|e| e.code().as_str().to_owned(), str::to_owned);
            let (deliver, cancel) = (start(deliver), start(cancel));
            let (delivered, cancelled) = (said(deliver.await.unwrap()), said(cancel.await.unwrap()));
            match t.delivery_state(&sent, &b).await {
                PeerDeliveryState::Received => {
                    assert_eq!((delivered.as_str(), cancelled.as_str()), ("received", "PEER_STATE"));
                }
                PeerDeliveryState::Cancelled => {
                    assert_eq!(cancelled, "cancelled");
                    assert!(["nothing", "PEER_STALE"].contains(&delivered.as_str()), "{delivered}");
                }
                other => panic!("{other:?}"),
            }
        }
    });
}

#[test]
fn refuses_a_process_whose_lease_was_taken_mid_delivery_and_the_new_owner_redelivers() {
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let leased = Rc::new(Cell::new(true));
        let holds = leased.clone();
        let clock = on_disk(&dir).clock;
        let old = Peers::over(Journal::on_disk(&dir), clock, |options| {
            options.guard = Some(Rc::new(move |_| match holds.get() {
                true => Ok(()),
                false => Err(OrreryError::new(ErrorCode::RunLeased, "ownership of the run was lost")),
            }));
        });
        let (a, b) = (old.join("api").await, old.join("web").await);
        old.send(&a, &[&b], "handed over").await;
        let claim_id = old.claim(&b, TOOLS).await.claim_id.unwrap();
        leased.set(false); // Another process took the run's lease.
        assert_eq!(code(old.service.confirm(&b, &claim_id).await), "RUN_LEASED");
        let fresh = on_disk(&dir);
        let next = fresh.advance_generation(&b, "step_web").await.unwrap();
        let claim = old.service.claim(&b, PeerClaimOptions::via(TOOLS)).await;
        assert_eq!(code(claim), "PEER_STALE");
        let b = PeerCaller {
            generation: next.generation,
            ..b
        };
        let again = fresh.claim(&b, TOOLS).await;
        assert_eq!(bodies(&again), ["handed over"]);
        assert!(again.messages[0].redelivery);
    });
}
