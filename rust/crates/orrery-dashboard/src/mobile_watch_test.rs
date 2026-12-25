//! From packages/daemon/test/mobile-watch.test.ts: the feed alone and the buckets alone. What it
//! checks of `mobile.watch`, `mobile.renew` and the socket over a running daemon is in orrery-server's
//! tests/it/mobile/watch.rs.
//!
//! What is held here: invalidations for one collection and run are coalesced to one per window; a
//! device revoked while a change is being authorized gets nothing and loses the feed; a run outside
//! the device's scope never produces an invalidation, and a flood of such runs changes nothing a
//! run-scoped device can observe, overflow included; and each bucket refuses past its size and
//! refills.

use std::collections::HashMap;
use std::time::Duration;

use orrery_auth::devices::ArtifactBodies;
use orrery_auth::principal::{
    DeviceAudience, DeviceBinding, Grant, MobilePermission, PrincipalKind, ResourceScope, RunScope,
};
use orrery_base::{FakeClock, LocalBoxFuture, OrreryError};
use orrery_js::json::{from_value, stringify};
use orrery_model::OrreryEvent;
use orrery_protocol::mobile::{
    MOBILE_ARTIFACT_READS_PER_MINUTE, MOBILE_READS_PER_MINUTE, MOBILE_RENEWALS_PER_MINUTE, MobileErrorCode,
};
use orrery_protocol::{ArtifactsGetResult, HelloResultIdentity, LiveDecisionTarget, wire_error};
use orrery_reads::run_detail::{RunDetailIndex, RunHead};
use orrery_testkit::{local, local_paused, settle};
use pretty_assertions::assert_eq;

use super::*;
use crate::mobile_facade::{
    MobileArtifactProjection, MobileBucket, MobileFacade, MobileFacadeOptions, MobileProjectionSource,
    MobileRateLimiter, MobileRunAccess, MobileRunsProjection, MobileSourceRun, mobile_error,
};

// ------------------------------------------------------------------ the feed, alone

fn owned(workflows: Grant<String>) -> ResourceScope {
    ResourceScope {
        workflows,
        runs: RunScope::Owned,
        plans: None,
    }
}

fn viewer() -> MobileViewer {
    MobileViewer {
        principal: Principal {
            id: "alice".to_owned(),
            kind: PrincipalKind::Credential,
            credential_id: Some("cred-1".to_owned()),
            permissions: [].into_iter().collect(),
            scope: owned(Grant::All),
            secrets: None,
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            expires_at: None,
            device: Some(DeviceBinding {
                enrollment_id: "enrollment-1".to_owned(),
                audience: DeviceAudience::Mobile,
            }),
            mobile_permissions: Some([MobilePermission::Read].into_iter().collect()),
        },
        enrollment_id: "enrollment-1".to_owned(),
        policy_revision: "policy-1".to_owned(),
        artifact_bodies: None,
        credential_expires_at: "2027-01-01T00:00:00.000Z".to_owned(),
        last_seen_at: None,
        policy: None,
        confirm_key: None,
    }
}

fn event(kind: &str, run_id: &str, seq: i64, payload: Json) -> OrreryEvent {
    from_value(json!({
        "id": format!("event-{run_id}-{seq}"),
        "type": kind,
        "runId": run_id,
        "seq": seq,
        "at": "2026-01-01T00:00:00.000Z",
        "payload": payload,
    }))
    .expect("an event")
}

fn step_event(run_id: &str, seq: i64) -> OrreryEvent {
    let step = format!("{run_id}-step");
    event(
        "step.started",
        run_id,
        seq,
        json!({ "stepRunId": step, "inputArtifactIds": [] }),
    )
}

fn failed_event(run_id: &str, seq: i64, message: &str) -> OrreryEvent {
    let error = json!({ "code": "X", "message": message });
    event("run.failed", run_id, seq, json!({ "error": error }))
}

type EventListener = Rc<dyn Fn(&OrreryEvent)>;
type LiveListener = Rc<dyn Fn(&LiveDecisionTarget)>;

/// The engine's feed and the live asks', as one source.
#[derive(Default)]
struct Source {
    listeners: Rc<RefCell<Vec<EventListener>>>,
    live: Rc<RefCell<Vec<LiveListener>>>,
}

fn attach<L: ?Sized + 'static>(listeners: &Rc<RefCell<Vec<Rc<L>>>>, listener: Rc<L>) -> Subscription {
    listeners.borrow_mut().push(listener.clone());
    let listeners = listeners.clone();
    Subscription::new(move || listeners.borrow_mut().retain(|one| !Rc::ptr_eq(one, &listener)))
}

#[async_trait(?Send)]
impl SubscriptionSource for Source {
    fn subscribe(&self, listener: EventListener, run_id: Option<&str>) -> Subscription {
        assert_eq!(run_id, None);
        attach(&self.listeners, listener)
    }
    async fn events_range(&self, _: &str, _: Option<i64>, _: Option<i64>) -> Result<Vec<OrreryEvent>> {
        panic!("a feed replays nothing")
    }
}

impl LiveInputChangeSource for Source {
    fn on_invalidated(&self, listener: Box<dyn Fn(&LiveDecisionTarget)>) -> Subscription {
        attach(&self.live, Rc::from(listener))
    }
}

/// The device's authority, as a test moves it.
struct Device {
    now: RefCell<MobileViewer>,
    revoked: Cell<bool>,
    /// How often it was read.
    reads: Cell<usize>,
}

impl MobileReadAuthority for Device {
    fn current(&self) -> Result<MobileViewer> {
        self.reads.set(self.reads.get() + 1);
        if self.revoked.get() {
            return Err(mobile_error(MobileErrorCode::AuthForbidden));
        }
        Ok(self.now.borrow().clone())
    }
}

/// What a test answers of `(principal, method, run_id)`.
type Allows = Rc<dyn Fn(&Principal, &str, String) -> LocalBoxFuture<'static, Result<bool>>>;

struct Check(Allows);

#[async_trait(?Send)]
impl MobileInvalidationCheck for Check {
    async fn allows_mobile_invalidation(&self, principal: &Principal, method: &str, params: &Json) -> Result<bool> {
        let run_id = params["runId"].as_str().expect("a run").to_owned();
        assert_eq!(*params, json!({ "runId": run_id }));
        (self.0)(principal, method, run_id).await
    }
}

/// A check that answers `decide(run_id)` after one turn, as an async function does.
fn deciding(decide: impl Fn(&str) -> bool + 'static) -> Allows {
    let decide = Rc::new(decide);
    Rc::new(move |_, _, run_id| {
        let decide = decide.clone();
        Box::pin(async move {
            tokio::task::yield_now().await;
            Ok(decide(&run_id))
        })
    })
}

struct Fixture {
    watch: MobileWatch,
    source: Rc<Source>,
    device: Rc<Device>,
    sent: Rc<RefCell<Vec<Json>>>,
    ended: Rc<RefCell<Vec<MobileWatchEnd>>>,
}

fn feed(allows: Allows) -> Fixture {
    let source = Rc::new(Source::default());
    let device = Rc::new(Device {
        now: RefCell::new(viewer()),
        revoked: Cell::default(),
        reads: Cell::default(),
    });
    let (sent, ended) = (Rc::<RefCell<Vec<Json>>>::default(), Rc::<RefCell<Vec<_>>>::default());
    let watch = MobileWatch::new(MobileWatchOptions {
        source: source.clone(),
        live_inputs: Some(source.clone()),
        authority: device.clone(),
        check: Rc::new(Check(allows)),
        send: {
            let sent = sent.clone();
            Rc::new(move |message| {
                assert_eq!(message.method, "mobile.invalidated");
                let params = message.params.expect("parameters");
                // Every frame is one the contract's own decoder accepts unchanged.
                assert_eq!(parse_mobile_invalidated(&params).expect("a frame"), params);
                sent.borrow_mut().push(params);
            })
        },
        on_ended: {
            let ended = ended.clone();
            Rc::new(move |reason| ended.borrow_mut().push(reason))
        },
        interval_ms: Some(1000),
    });
    watch.start(viewer());
    Fixture {
        watch,
        source,
        device,
        sent,
        ended,
    }
}

/// The feed whose Authorizer hides one run, `hidden`.
fn plain_feed() -> Fixture {
    feed(deciding(|run_id| run_id != "hidden"))
}

impl Fixture {
    fn emit(&self, event: &OrreryEvent) {
        let listeners = self.source.listeners.borrow().clone();
        for listener in listeners {
            listener(event);
        }
    }
    fn lapse(&self, run_id: &str) {
        let target = json!({
            "instanceId": "i",
            "sessionId": "s",
            "turnId": "t",
            "invocationId": "v",
            "runId": run_id,
            "stepRunId": "step",
            "requestId": "ask",
        });
        let target: LiveDecisionTarget = from_value(target).expect("a target");
        let listeners = self.source.live.borrow().clone();
        for listener in listeners {
            listener(&target);
        }
    }
    fn listeners(&self) -> usize {
        self.source.listeners.borrow().len()
    }
    /// How many frames were sent.
    fn count(&self) -> usize {
        self.sent.borrow().len()
    }
    /// The frames after the first `skipped`.
    fn after(&self, skipped: usize) -> Vec<Json> {
        self.sent.borrow()[skipped..].to_vec()
    }
    fn frames(&self) -> Vec<Json> {
        self.after(0)
    }
    /// Frames that name a run, or that name none.
    fn naming_a_run(&self, naming: bool) -> Vec<Json> {
        let mut frames = self.frames();
        frames.retain(|frame| frame.get("runId").is_some() == naming);
        frames
    }
    fn become_viewer(&self, next: MobileViewer) {
        self.device.now.replace(next);
    }
}

fn frame(collection: &str, run_id: &str, seq: i64) -> Json {
    json!({ "collection": collection, "runId": run_id, "seq": seq, "reason": "changed" })
}

/// `vi.advanceTimersByTime`, and let what the timers started settle.
async fn advance(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    settle().await;
}

#[test]
fn says_what_each_run_notification_invalidates_and_nothing_for_agent_output() {
    let of = |method, params: Json| -> Vec<String> {
        invalidations_for(&DaemonNotification::new(method, params))
            .iter()
            .map(|one| format!("{}:{}", one.collection, one.reason))
            .collect()
    };
    let none = || json!({});
    use NotificationMethod as M;
    assert_eq!(of(M::RunChanged, none()), ["runs:changed", "attention:changed"]);
    assert_eq!(of(M::StepChanged, none()), ["runs:changed"]);
    assert_eq!(of(M::InputOpened, none()), ["attention:changed"]);
    assert_eq!(of(M::InputAnswered, none()), ["attention:changed"]);
    assert_eq!(of(M::InputInvalidated, none()), ["attention:live-expired"]);
    let appended = |kind: &str| of(M::EventAppended, json!({ "event": { "type": kind } }));
    assert_eq!(appended("artifact.created"), ["runs:changed"]);
    assert!(appended("step.started").is_empty());
    assert!(of(M::EventAppended, none()).is_empty());
    assert!(of(M::AgentUpdate, none()).is_empty());
    assert!(of(M::ConfigChanged, none()).is_empty());
}

#[test]
fn sends_the_first_invalidation_at_once_and_folds_the_rest_of_the_window_into_one() {
    local_paused(async {
        let f = plain_feed();
        for seq in 1..=6 {
            f.emit(&step_event("run-a", seq));
        }
        f.emit(&step_event("run-b", 3));
        f.watch.settled().await;
        // One per run so far: the first of each, whatever followed inside the window.
        assert_eq!(f.frames(), [frame("runs", "run-a", 1), frame("runs", "run-b", 3)]);
        advance(999).await;
        f.watch.settled().await;
        assert_eq!(f.count(), 2);
        advance(1).await;
        f.watch.settled().await;
        // The window closed: one more for run-a, at the highest position seen. Nothing for run-b.
        assert_eq!(f.after(2), [frame("runs", "run-a", 6)]);
        // That one opened a window of its own, so a change right after it waits again.
        f.emit(&step_event("run-a", 7));
        f.watch.settled().await;
        assert_eq!(f.count(), 3);
        advance(1000).await;
        f.watch.settled().await;
        assert_eq!(f.after(3), [frame("runs", "run-a", 7)]);
        // A quiet run starts fresh: its next change goes at once.
        advance(5000).await;
        f.emit(&step_event("run-a", 8));
        f.watch.settled().await;
        assert_eq!(f.after(4), [frame("runs", "run-a", 8)]);
        // Never more than one per collection and run per window, over the whole exchange.
        let of_b = f.frames().iter().filter(|frame| frame["runId"] == "run-b").count();
        assert_eq!(of_b, 1);
        f.watch.stop();
    });
}

#[test]
fn invalidates_runs_and_attention_separately_when_a_runs_status_moves() {
    local_paused(async {
        let f = plain_feed();
        f.emit(&failed_event("run-a", 4, "secret words"));
        f.watch.settled().await;
        assert_eq!(f.frames(), [frame("runs", "run-a", 4), frame("attention", "run-a", 4)]);
        assert!(!stringify(&f.frames()).contains("secret"));
        f.watch.stop();
    });
}

#[test]
fn never_produces_an_invalidation_a_window_or_a_timer_for_a_run_outside_the_scope() {
    local_paused(async {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let log = asked.clone();
        let f = feed(Rc::new(move |_, method, run_id| {
            log.borrow_mut().push(format!("{method}:{run_id}"));
            Box::pin(async move { Ok(run_id != "hidden") })
        }));
        for seq in 1..=5 {
            f.emit(&step_event("hidden", seq));
        }
        f.emit(&failed_event("hidden", 6, "m"));
        f.watch.settled().await;
        // Folded before the check: the one in flight, the rest of `runs` as one, and `attention`.
        assert_eq!(
            *asked.borrow(),
            ["step.changed:hidden", "run.changed:hidden", "run.changed:hidden"]
        );
        assert!(f.frames().is_empty());
        assert_eq!(f.watch.timers(), 0);
        // Nor was the device's authority read for it.
        assert_eq!(f.device.reads.get(), 0);
        advance(5000).await;
        f.watch.settled().await;
        assert!(f.frames().is_empty());
        // A visible run beside it is unaffected, and the hidden run's id is in no frame.
        f.emit(&step_event("run-a", 1));
        f.watch.settled().await;
        assert_eq!(f.frames(), [frame("runs", "run-a", 1)]);
        assert!(!stringify(&f.frames()).contains("hidden"));
        f.watch.stop();
    });
}

#[test]
fn drops_a_held_invalidation_when_the_run_left_the_scope_before_its_window_closed() {
    local_paused(async {
        let visible = Rc::new(Cell::new(true));
        let now = visible.clone();
        let f = feed(deciding(move |_| now.get()));
        f.emit(&step_event("run-a", 1));
        f.emit(&step_event("run-a", 2));
        f.watch.settled().await;
        visible.set(false);
        advance(1000).await;
        f.watch.settled().await;
        assert_eq!(f.frames(), [frame("runs", "run-a", 1)]);
        f.watch.stop();
    });
}

/// One question the Authorizer was asked, and how a test answers it.
struct Asked {
    run_id: String,
    answer: orrery_base::Resolver<bool>,
}

/// A feed whose Authorizer never answers until told to: every check it was asked, in order.
fn stalled() -> (Fixture, Rc<RefCell<Vec<Asked>>>) {
    let checks = Rc::<RefCell<Vec<Asked>>>::default();
    let asked = checks.clone();
    let f = feed(Rc::new(move |_, _, run_id| {
        let (promise, answer) = Promise::with_resolver();
        asked.borrow_mut().push(Asked { run_id, answer });
        Box::pin(async move { Ok(promise.await) })
    }));
    (f, checks)
}

/// Answer the latest question.
fn release(checks: &RefCell<Vec<Asked>>, allowed: bool) {
    let checks = checks.borrow();
    checks.last().expect("a check").answer.resolve(allowed);
}

#[test]
fn closes_the_feed_and_sends_nothing_when_the_device_is_revoked_during_the_checks_await() {
    local_paused(async {
        let (f, checks) = stalled();
        f.emit(&step_event("run-a", 1));
        settle().await;
        assert_eq!(checks.borrow().len(), 1);
        // Revoked while the Authorizer is still deciding. The answer, when it comes, is "allowed".
        f.device.revoked.set(true);
        release(&checks, true);
        f.watch.settled().await;
        assert!(f.frames().is_empty());
        assert_eq!(*f.ended.borrow(), [MobileWatchEnd::Forbidden]);
        // The feed is detached: nothing later is heard, and nothing is left to fire.
        assert_eq!(f.listeners(), 0);
        assert_eq!(f.watch.timers(), 0);
        f.emit(&step_event("run-a", 2));
        f.watch.settled().await;
        assert!(f.frames().is_empty());
        assert_eq!(f.ended.borrow().len(), 1);
    });
}

#[test]
fn closes_an_idle_feed_on_the_sockets_revalidation_and_one_held_open_across_a_revocation() {
    local_paused(async {
        let f = plain_feed();
        f.emit(&step_event("run-a", 1));
        f.emit(&step_event("run-a", 2));
        f.watch.settled().await;
        assert_eq!(f.count(), 1);
        f.watch.check();
        assert!(f.ended.borrow().is_empty());
        f.device.revoked.set(true);
        // The held invalidation is never sent once the device is gone.
        advance(1000).await;
        f.watch.settled().await;
        assert_eq!(f.count(), 1);
        assert_eq!(*f.ended.borrow(), [MobileWatchEnd::Forbidden]);
        f.watch.check();
        assert_eq!(f.ended.borrow().len(), 1);
        // And an idle one, on the revalidation alone.
        let idle = plain_feed();
        idle.device.revoked.set(true);
        idle.watch.check();
        assert_eq!(*idle.ended.borrow(), [MobileWatchEnd::Forbidden]);
        assert_eq!(idle.listeners(), 0);
    });
}

#[test]
fn tells_a_device_whose_scope_or_policy_moved_to_reread_its_session_and_drops_what_the_old_scope_decided() {
    local_paused(async {
        let (f, checks) = stalled();
        f.emit(&step_event("run-a", 1));
        settle().await;
        f.become_viewer(MobileViewer {
            policy_revision: "policy-2".to_owned(),
            ..viewer()
        });
        release(&checks, true);
        f.watch.settled().await;
        assert_eq!(f.frames(), [json!({ "collection": "session", "reason": "policy" })]);
        assert!(f.ended.borrow().is_empty());
        // The feed goes on under the new authority.
        f.emit(&step_event("run-a", 2));
        settle().await;
        release(&checks, true);
        f.watch.settled().await;
        assert_eq!(f.after(1), [frame("runs", "run-a", 2)]);
        f.watch.stop();
    });
}

#[test]
fn ends_as_failed_not_forbidden_when_a_change_cannot_be_decided() {
    local_paused(async {
        let f = feed(Rc::new(|_, _, _| {
            Box::pin(async { Err(OrreryError::plain("store went away: /srv/secret")) })
        }));
        f.emit(&step_event("run-a", 1));
        f.watch.settled().await;
        assert!(f.frames().is_empty());
        assert_eq!(*f.ended.borrow(), [MobileWatchEnd::Failed]);
    });
}

#[test]
fn folds_runs_past_the_tracking_bound_into_one_invalidation_of_the_collection() {
    local_paused(async {
        let f = plain_feed();
        // In bursts the pending set holds, so this is the tracking bound and not the pending one.
        for index in 0..MOBILE_WATCH_MAX_KEYS + 40 {
            f.emit(&step_event(&format!("run-{index}"), 1));
            if index % 100 == 99 {
                f.watch.settled().await;
            }
        }
        f.watch.settled().await;
        assert_eq!(f.naming_a_run(true).len(), MOBILE_WATCH_MAX_KEYS);
        let coarse = json!({ "collection": "runs", "reason": "changed" });
        assert_eq!(f.naming_a_run(false), [coarse]);
        advance(1000).await;
        f.watch.settled().await;
        // The forty that overflowed were one frame, then one more when its window closed.
        assert_eq!(f.naming_a_run(false).len(), 2);
        f.watch.stop();
        assert_eq!(f.watch.timers(), 0);
    });
}

#[test]
fn bounds_the_unchecked_intake_under_a_stalled_check_and_drops_past_it_with_no_frame_at_all() {
    local_paused(async {
        let (f, checks) = stalled();
        // A synthetic burst: far more events, over far more runs, than the intake holds.
        let runs = MOBILE_WATCH_MAX_PENDING * 8;
        for round in 0..5 {
            for index in 0..runs {
                f.emit(&step_event(&format!("run-{index}"), (round * runs + index + 1) as i64));
            }
        }
        settle().await;
        // One check in flight, the intake full, and the rest dropped and counted, not owed.
        assert_eq!(checks.borrow().len(), 1);
        assert_eq!(f.watch.backlog(), MOBILE_WATCH_MAX_PENDING);
        assert!(f.watch.unheard() > 0);
        assert!(f.frames().is_empty());
        // The check in flight finishes: its run is announced, and nothing coarse follows it. No
        // `session` resync is owed for what was never checked.
        release(&checks, true);
        settle().await;
        assert_eq!(checks.borrow().len(), 2);
        assert_eq!(f.frames(), [frame("runs", "run-0", 1)]);
        assert_eq!(f.watch.backlog(), MOBILE_WATCH_MAX_PENDING - 1);
        assert!(f.ended.borrow().is_empty());
        f.watch.stop();
        assert_eq!(f.watch.backlog(), 0);
        // A burst under the bound is folded per run: one check per run, highest seq.
        let (g, checks) = stalled();
        for seq in 1..=50 {
            for run_id in ["run-a", "run-b", "run-c"] {
                g.emit(&step_event(run_id, seq));
            }
        }
        // run-a's first change is in flight; the other 149 events are three entries.
        assert_eq!(g.watch.backlog(), 3);
        for asked in 1..=4 {
            settle().await;
            assert_eq!(checks.borrow().len(), asked);
            release(&checks, true);
        }
        g.watch.settled().await;
        let order: Vec<String> = checks.borrow().iter().map(|asked| asked.run_id.clone()).collect();
        assert_eq!(order, ["run-a", "run-b", "run-c", "run-a"]);
        // run-a's later changes wait for its window, as any fold does.
        assert_eq!(
            g.frames(),
            [
                frame("runs", "run-a", 1),
                frame("runs", "run-b", 50),
                frame("runs", "run-c", 50),
            ]
        );
        g.watch.stop();
    });
}

#[test]
fn discards_pending_work_on_close_and_sends_nothing_when_the_stalled_check_returns() {
    local_paused(async {
        let (f, checks) = stalled();
        for index in 0..100 {
            f.emit(&step_event(&format!("run-{index}"), index + 1));
        }
        settle().await;
        assert_eq!(checks.borrow().len(), 1);
        assert_eq!(f.watch.backlog(), 99);
        f.watch.stop();
        assert_eq!(f.watch.backlog(), 0);
        assert_eq!(f.listeners(), 0);
        release(&checks, true);
        f.watch.settled().await;
        assert!(f.frames().is_empty());
        assert_eq!(checks.borrow().len(), 1);
        assert_eq!(f.watch.timers(), 0);
        assert!(f.ended.borrow().is_empty());
    });
}

/// What one run of the boundary script left behind.
struct Observed {
    log: Vec<Json>,
    asked: Vec<String>,
    unheard: u64,
    sent: Vec<Json>,
}

struct Script {
    f: Fixture,
    flooded: bool,
    flood_seq: i64,
    log: Vec<Json>,
}

impl Script {
    const FLOOD: usize = MOBILE_WATCH_MAX_PENDING * 4;

    fn flood(&mut self) {
        if !self.flooded {
            return;
        }
        for index in 0..Self::FLOOD {
            self.flood_seq += 1;
            let run_id = format!("other-{index}");
            self.f.emit(&step_event(&run_id, self.flood_seq));
            if index % 7 == 0 {
                self.f.emit(&failed_event(&run_id, self.flood_seq, "m"));
            }
        }
    }

    async fn look(&mut self, phase: &str) {
        self.f.watch.settled().await;
        let ended: Vec<String> = self.f.ended.borrow().iter().map(|end| format!("{end:?}")).collect();
        let timers = self.f.watch.timers();
        self.log
            .push(json!({ "phase": phase, "sent": self.f.frames(), "ended": ended, "timers": timers }));
    }
}

/// One fixed script for a device that may read `mine-*` runs and nothing else.
async fn boundary_script(flooded: bool) -> Observed {
    let run_scoped = owned(Grant::Only(vec!["wf-mine".to_owned()]));
    let asked = Rc::<RefCell<Vec<String>>>::default();
    // A check for a run the device may read can be held open, to stall the feed behind it.
    let gate = Rc::<RefCell<Option<Promise<()>>>>::default();
    let f = feed({
        let (asked, gate, scope) = (asked.clone(), gate.clone(), run_scoped.clone());
        Rc::new(move |principal, _, run_id| {
            asked.borrow_mut().push(run_id.clone());
            assert_eq!(principal.scope, scope);
            let gate = gate.borrow().clone();
            Box::pin(async move {
                tokio::task::yield_now().await;
                if !run_id.starts_with("mine-") {
                    return Ok(false);
                }
                if let Some(gate) = gate {
                    gate.await;
                }
                Ok(true)
            })
        })
    });
    let close_gate = || {
        let (held, open) = Promise::with_resolver();
        gate.replace(Some(held));
        open
    };
    let mut scoped = viewer();
    scoped.principal.scope = run_scoped;
    f.become_viewer(scoped.clone());
    // The authority the feed started under had the default scope: reconcile before the script.
    f.watch.check();
    f.sent.borrow_mut().clear();
    let mut script = Script {
        f,
        flooded,
        flood_seq: 0,
        log: Vec::new(),
    };

    // 1. A visible change, then a burst past the intake bound, all in one turn.
    script.f.emit(&step_event("mine-1", 1));
    script.flood();
    script.look("burst").await;
    // 2. More of the same run inside its window, and a second run, with floods between.
    script.f.emit(&step_event("mine-1", 2));
    script.flood();
    script.f.watch.settled().await;
    script.f.emit(&step_event("mine-2", 1));
    script.flood();
    script.look("window").await;
    // 3. The window closes and its follow-up waits for its recheck while the intake is full.
    // (The gate holds that recheck in flight until the flood is in, as one synchronous turn does in
    // the TypeScript.)
    let open = close_gate();
    advance(1000).await;
    script.flood();
    open.resolve(());
    gate.take();
    script.look("closed").await;
    // 4. A visible check stalls, and the flood piles up behind it.
    let open = close_gate();
    script.f.emit(&failed_event("mine-3", 4, "m"));
    settle().await;
    script.flood();
    script.flood();
    open.resolve(());
    gate.take();
    script.look("stalled").await;
    // 5. The device's policy moves while only unrelated runs are busy, then a visible change.
    script.f.become_viewer(MobileViewer {
        policy_revision: "policy-2".to_owned(),
        ..scoped
    });
    script.flood();
    script.look("policy-quiet").await;
    advance(1000).await;
    script.f.emit(&step_event("mine-1", 9));
    script.look("policy").await;
    // 6. Revalidation, more flooding, then every window runs out.
    script.f.watch.check();
    script.flood();
    advance(5000).await;
    script.look("idle").await;
    let Script { f, mut log, .. } = script;
    f.watch.stop();
    log.push(json!({
        "phase": "stopped",
        "timers": f.watch.timers(),
        "listeners": f.listeners(),
        "backlog": f.watch.backlog(),
    }));
    Observed {
        log,
        asked: asked.take(),
        unheard: f.watch.unheard(),
        sent: f.frames(),
    }
}

/// The #2104 boundary, as a synthetic fixture: a run-scoped device that may read `mine-*` runs and
/// nothing else, run through one fixed script twice, once alone and once with a flood of runs it may
/// not read pushed through every phase. What the device can observe (each frame, in order, whether
/// and why the feed ended, and the timers it holds) must be the same.
#[test]
fn shows_a_run_scoped_device_the_same_frames_and_lifecycle_with_or_without_a_flood_it_cannot_read() {
    let alone = local_paused(boundary_script(false));
    let busy = local_paused(boundary_script(true));
    // The flood was real: many times the intake put to the check, and more dropped past its bound.
    let others = busy.asked.iter().filter(|run| run.starts_with("other-")).count();
    assert!(others > MOBILE_WATCH_MAX_PENDING * 4);
    assert!(busy.unheard > 0);
    assert_eq!(alone.unheard, 0);
    // And the device cannot tell: the same frames, at the same points, and the same lifecycle.
    assert_eq!(busy.log, alone.log);
    let wire = stringify(&busy.sent);
    assert!(!wire.contains("other-") && !wire.contains("overflow"));
    // The script did exercise the feed: first frames, a folded follow-up, attention, a resync.
    assert_eq!(
        alone.sent,
        [
            frame("runs", "mine-1", 1),
            frame("runs", "mine-2", 1),
            frame("runs", "mine-1", 2),
            frame("runs", "mine-3", 4),
            frame("attention", "mine-3", 4),
            json!({ "collection": "session", "reason": "policy" }),
        ]
    );
}

/// The live asks' own lapse, which the TypeScript suite leaves to the daemon's: it has no position,
/// and joined by a plain change it is one.
#[test]
fn announces_a_lapsed_ask_and_folds_its_reason_into_a_plain_change() {
    local_paused(async {
        let f = plain_feed();
        f.lapse("run-a");
        f.watch.settled().await;
        let lapsed = json!({ "collection": "attention", "runId": "run-a", "reason": "live-expired" });
        assert_eq!(f.frames(), std::slice::from_ref(&lapsed));
        f.lapse("run-a");
        f.watch.settled().await;
        advance(1000).await;
        assert_eq!(f.after(1), [lapsed]);
        f.lapse("run-a");
        f.emit(&failed_event("run-a", 3, "m"));
        f.watch.settled().await;
        advance(1000).await;
        assert_eq!(f.after(2), [frame("runs", "run-a", 3), frame("attention", "run-a", 3)]);
        f.lapse("hidden");
        f.watch.settled().await;
        assert_eq!(f.count(), 4);
    });
}

/// `mobile.watch` ends with its connection: whoever drops the feed has stopped it.
#[test]
fn stops_when_it_is_dropped() {
    local_paused(async {
        let f = plain_feed();
        f.emit(&step_event("run-a", 1));
        f.emit(&step_event("run-a", 2));
        f.watch.settled().await;
        let Fixture {
            watch,
            source,
            sent,
            ended,
            ..
        } = f;
        drop(watch);
        assert!(source.listeners.borrow().is_empty() && source.live.borrow().is_empty());
        advance(5000).await;
        assert_eq!(sent.borrow().len(), 1);
        assert!(ended.borrow().is_empty());
    });
}

/// Each member of a device's authority that moves is a reason to reread the session.
#[test]
fn announces_every_move_of_the_authority_it_was_started_with_and_no_other() {
    local_paused(async {
        let f = plain_feed();
        // When it was last seen is no part of a device's authority.
        f.become_viewer(MobileViewer {
            last_seen_at: Some("2026-01-01T00:00:00.000Z".to_owned()),
            ..viewer()
        });
        f.watch.check();
        assert_eq!(f.count(), 0);
        let mut moved = viewer();
        let moves: [fn(&mut MobileViewer); 6] = [
            |viewer| viewer.principal.credential_id = Some("cred-2".to_owned()),
            |viewer| viewer.principal.scope.runs = RunScope::All,
            |viewer| viewer.enrollment_id = "enrollment-2".to_owned(),
            |viewer| viewer.policy_revision = "policy-2".to_owned(),
            |viewer| viewer.artifact_bodies = Some(ArtifactBodies::Allowlisted),
            |viewer| viewer.credential_expires_at = "2028-01-01T00:00:00.000Z".to_owned(),
        ];
        for (index, change) in moves.iter().enumerate() {
            change(&mut moved);
            f.become_viewer(moved.clone());
            f.watch.check();
            assert_eq!(f.count(), index + 1);
            f.watch.check();
            advance(1000).await;
            f.watch.settled().await;
            assert_eq!(f.count(), index + 1);
        }
        let resync = json!({ "collection": "session", "reason": "policy" });
        assert!(f.frames().iter().all(|frame| *frame == resync));
        f.watch.stop();
    });
}

// ------------------------------------------------------------------ the buckets, alone

const EVERY_READ: i64 = MOBILE_READS_PER_MINUTE;

#[test]
fn holds_a_bucket_to_its_size_refills_it_evenly_over_a_minute_and_keeps_enrollments_apart() {
    let clock = FakeClock::at(1_000_000);
    let limiter = MobileRateLimiter::new(HashMap::new(), Rc::new(clock.clone()));
    let take = |enrollment: &str| limiter.take(enrollment, &[MobileBucket::Reads]);
    for _ in 0..EVERY_READ {
        assert!(take("a"));
    }
    assert!(!take("a"));
    assert!(take("b"));
    // Half a second is one read at 120 a minute.
    clock.advance(499);
    assert!(!take("a"));
    clock.advance(1);
    assert!(take("a"));
    assert!(!take("a"));
    // A full minute refills it, and no more than that.
    clock.advance(600_000);
    for _ in 0..EVERY_READ {
        assert!(take("a"));
    }
    assert!(!take("a"));
    // A clock that goes back takes nothing away and gives nothing.
    clock.advance(-120_000);
    assert!(!take("a"));
}

#[test]
fn spends_an_artifact_read_from_both_buckets_or_from_neither() {
    let limiter = MobileRateLimiter::new(HashMap::new(), Rc::new(FakeClock::at(5_000)));
    let both = [MobileBucket::Reads, MobileBucket::Artifacts];
    for _ in 0..MOBILE_ARTIFACT_READS_PER_MINUTE {
        assert!(limiter.take("a", &both));
    }
    // The artifact bucket is empty: refused, and no read was spent on the refusal.
    for _ in 0..50 {
        assert!(!limiter.take("a", &both));
    }
    for _ in 0..EVERY_READ - MOBILE_ARTIFACT_READS_PER_MINUTE {
        assert!(limiter.take("a", &[MobileBucket::Reads]));
    }
    assert!(!limiter.take("a", &[MobileBucket::Reads]));
    for _ in 0..MOBILE_RENEWALS_PER_MINUTE {
        assert!(limiter.take("a", &[MobileBucket::Renewals]));
    }
    assert!(!limiter.take("a", &[MobileBucket::Renewals]));
}

/// A source with nothing in it, that counts what was looked up.
#[derive(Default)]
struct Empty(Cell<usize>);

impl Empty {
    fn looked_up(&self) {
        self.0.set(self.0.get() + 1);
    }
}

#[async_trait(?Send)]
impl MobileRunsProjection for Empty {
    async fn list(&self, _: &Principal, _: Option<&str>) -> Result<Vec<MobileSourceRun>> {
        self.looked_up();
        Ok(vec![])
    }
    async fn head(&self, _: &str) -> Result<Option<RunHead>> {
        Ok(None)
    }
    async fn detail(&self, _: &str, _: usize) -> Result<Option<RunDetailIndex>> {
        Ok(None)
    }
}

#[async_trait(?Send)]
impl MobileArtifactProjection for Empty {
    async fn run(&self, _: &str) -> Result<Option<String>> {
        self.looked_up();
        Ok(None)
    }
    async fn read(&self, _: &str, _: &str, _: i64) -> Result<Option<ArtifactsGetResult>> {
        Ok(None)
    }
}

#[async_trait(?Send)]
impl MobileRunAccess for Empty {
    async fn allows_run(&self, _: &Principal, _: &str) -> Result<bool> {
        Ok(true)
    }
}

struct Gone;

impl MobileReadAuthority for Gone {
    fn current(&self) -> Result<MobileViewer> {
        Err(mobile_error(MobileErrorCode::AuthInvalid))
    }
}

#[track_caller]
fn assert_refused<T: std::fmt::Debug>(result: Result<T>, code: MobileErrorCode) {
    assert_eq!(wire_error(&result.expect_err("a refusal")).code, code.as_str());
}

#[test]
fn refuses_a_read_past_the_limit_with_the_fixed_error_before_parameters_and_before_any_lookup() {
    local(async {
        const INSTANCE: &str = "22222222-2222-4222-8222-222222222222";
        let clock = FakeClock::at(orrery_js::date::parse("2026-06-01T00:00:00Z").expect("a date"));
        let source = Rc::new(Empty::default());
        let identity = HelloResultIdentity {
            workspace_id: "11111111-1111-4111-8111-111111111111".to_owned(),
            instance_id: INSTANCE.to_owned(),
        };
        let projections = MobileProjectionSource {
            runs: source.clone(),
            attention: vec![],
            artifact: Some(source.clone()),
        };
        let mut options = MobileFacadeOptions::new(identity, projections, source.clone());
        options.clock = Rc::new(clock.clone());
        options.watch = true;
        let facade = MobileFacade::new(options);
        let authority_of = |enrollment_id: &str| -> Rc<dyn MobileReadAuthority> {
            Rc::new(Device {
                now: RefCell::new(MobileViewer {
                    enrollment_id: enrollment_id.to_owned(),
                    ..viewer()
                }),
                revoked: Cell::default(),
                reads: Cell::default(),
            })
        };
        let one = authority_of("enrollment-1");
        let by = &*one;
        let named = json!({ "runId": "r", "artifactId": "a" });
        for _ in 0..MOBILE_ARTIFACT_READS_PER_MINUTE {
            assert_refused(facade.artifact(&named, by).await, MobileErrorCode::ArtifactMissing);
        }
        let before = source.0.get();
        let limited = facade.artifact(&named, by).await.expect_err("past the limit");
        assert_eq!(
            to_value(&wire_error(&limited)),
            json!({
                "code": "MOBILE_RATE_LIMITED",
                "message": MobileErrorCode::MobileRateLimited.message(),
                "details": { "retryable": true },
            })
        );
        // Unparseable parameters get the same answer: the limit is decided first.
        let nonsense = json!({ "nonsense": 1 });
        assert_refused(facade.artifact(&nonsense, by).await, MobileErrorCode::MobileRateLimited);
        assert_eq!(source.0.get(), before);
        // Other reads still have their allowance: 120 in all, the 20 artifact reads among them.
        for _ in 0..EVERY_READ - MOBILE_ARTIFACT_READS_PER_MINUTE - 1 {
            let runs = facade.runs(&json!({}), by).await.expect("runs");
            assert_eq!(runs["kind"], "runs");
        }
        // `mobile.watch` is a read too, and the last one.
        let admitted = facade.watch(&json!({}), &one).expect("admitted");
        assert_eq!(to_value(&admitted.result), json!({ "instanceId": INSTANCE }));
        assert_refused(facade.session(&json!({}), by).await, MobileErrorCode::MobileRateLimited);
        let refused = facade.watch(&json!({}), &one).expect_err("past the limit");
        assert_eq!(refused.message(), MobileErrorCode::MobileRateLimited.message());
        // Another enrollment is not held to this one's use.
        let other = authority_of("enrollment-2");
        let session = facade.session(&json!({}), &*other).await.expect("a session");
        assert_eq!(session["kind"], "session");
        // A caller who may not read is refused as that, never as rate limited, and spends nothing.
        assert_refused(facade.session(&json!({}), &Gone).await, MobileErrorCode::AuthInvalid);
        // Time gives it back.
        clock.advance(60_000);
        let session = facade.session(&json!({}), by).await.expect("a session");
        assert_eq!(session["kind"], "session");
        assert_refused(facade.artifact(&named, by).await, MobileErrorCode::ArtifactMissing);
    });
}
