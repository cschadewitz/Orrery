//! When the judge is asked, and what a failure is: from
//! packages/agents/test/plain-rule-judge-701.test.ts. What it sends and decides is in `vectors`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, AbortSignal, Promise, Resolver, Result};
use orrery_contracts::agents::{JudgePermission, PlainRuleOutcome, PlainRuleVerdict, ProtectedPaths};
use orrery_guards::verified_targets::{SystemTargetIo, verify_plain_rule_targets};
use orrery_judge::plain_rule::{
    PlainRuleJudgeLimits, PlainRuleJudgeOptions, PlainRuleSend, PlainRuleTransport, create_plain_rule_judge,
};
use orrery_sys::fs::{LinkKind, sync};
use orrery_testkit::{local, local_paused, settle};
use tokio::time::sleep;

use crate::support::{aborted, answer, boom, read_input, signal};

fn judge_over(send: PlainRuleSend, limits: PlainRuleJudgeLimits) -> JudgePermission {
    create_plain_rule_judge(PlainRuleJudgeOptions {
        limits,
        ..PlainRuleJudgeOptions::new(PlainRuleTransport {
            version: "fixture/v1".into(),
            send,
        })
    })
}

async fn verdict(judge: &JudgePermission, signal: &AbortSignal) -> PlainRuleVerdict {
    judge(read_input(), signal.clone()).await.unwrap().verdict
}

/// A transport that ignores its abort, and settles only when the test says so.
#[derive(Default)]
struct Stubborn {
    waiting: RefCell<Vec<Resolver<Result<String>>>>,
    signals: RefCell<Vec<AbortSignal>>,
}

impl Stubborn {
    fn send(self: &Rc<Self>) -> PlainRuleSend {
        let this = Rc::clone(self);
        Rc::new(move |frame, signal| {
            let (settled, settle) = Promise::<Result<String>>::with_resolver();
            this.waiting.borrow_mut().push(settle);
            this.signals.borrow_mut().push(signal);
            Box::pin(async move { settled.await.map(|_| answer(&frame, "covered")) })
        })
    }

    fn sent(&self) -> usize {
        self.signals.borrow().len()
    }

    async fn settle_next(&self) {
        let waiting = self.waiting.borrow_mut().remove(0);
        waiting.resolve(Ok(String::new()));
        settle().await;
    }
}

#[test]
fn times_out_and_stops_the_transport_and_drops_a_late_reply() {
    local_paused(async {
        let seen = Rc::new(RefCell::new(None));
        let kept = Rc::clone(&seen);
        let send: PlainRuleSend = Rc::new(move |frame, signal| {
            *kept.borrow_mut() = Some(signal);
            Box::pin(async move {
                sleep(Duration::from_secs(10)).await;
                Ok(answer(&frame, "covered"))
            })
        });
        let limits = PlainRuleJudgeLimits {
            timeout_ms: 100,
            ..PlainRuleJudgeLimits::default()
        };
        let out = judge_over(send, limits)(read_input(), signal()).await.unwrap();
        assert_eq!(
            (out.outcome, out.verdict),
            (PlainRuleOutcome::NoMatch, PlainRuleVerdict::Timeout)
        );
        assert!(seen.borrow().as_ref().unwrap().aborted());
    });
}

#[test]
fn is_unavailable_when_cancelled_or_when_the_transport_fails() {
    local(async {
        let controller = AbortController::new();
        let hang: PlainRuleSend = Rc::new(|_, signal| {
            Box::pin(async move {
                signal.wait().await;
                Err(boom())
            })
        });
        let judge = judge_over(hang, PlainRuleJudgeLimits::default());
        let signal = controller.signal();
        let (seen, ()) = tokio::join!(verdict(&judge, &signal), async {
            settle().await;
            controller.abort_default();
        });
        assert_eq!(seen, PlainRuleVerdict::Unavailable);

        let calls = Rc::new(Cell::new(0));
        let counted = Rc::clone(&calls);
        let failing: PlainRuleSend = Rc::new(move |_, _| {
            counted.set(counted.get() + 1);
            Box::pin(async { Err(orrery_base::OrreryError::plain("provider said: secret-token-123")) })
        });
        let judge = judge_over(failing, PlainRuleJudgeLimits::default());
        assert_eq!(verdict(&judge, &aborted()).await, PlainRuleVerdict::Unavailable);
        assert_eq!(calls.get(), 0);
        let out = judge(read_input(), crate::support::signal()).await.unwrap();
        assert_eq!(
            (out.outcome, out.verdict),
            (PlainRuleOutcome::NoMatch, PlainRuleVerdict::Unavailable)
        );
        assert!(!format!("{out:?}").contains("secret-token-123"));
    });
}

#[test]
fn asks_nothing_with_limits_it_cannot_keep_or_an_unnamed_transport() {
    local(async {
        let transport = Rc::new(Stubborn::default());
        let limits = PlainRuleJudgeLimits {
            timeout_ms: 0,
            ..PlainRuleJudgeLimits::default()
        };
        let judge = judge_over(transport.send(), limits);
        assert_eq!(verdict(&judge, &signal()).await, PlainRuleVerdict::Unavailable);
        let unnamed = create_plain_rule_judge(PlainRuleJudgeOptions::new(PlainRuleTransport {
            version: String::new(),
            send: transport.send(),
        }));
        assert_eq!(verdict(&unnamed, &signal()).await, PlainRuleVerdict::Unavailable);
        assert_eq!(transport.sent(), 0);
    });
}

#[test]
fn keeps_to_its_cap_and_its_budget_without_queueing() {
    local(async {
        let transport = Rc::new(Stubborn::default());
        let limits = PlainRuleJudgeLimits {
            max_pending: 1,
            max_calls: 2,
            ..PlainRuleJudgeLimits::default()
        };
        let judge = judge_over(transport.send(), limits);
        let live = signal();
        for _ in 0..2 {
            let (first, second) = tokio::join!(verdict(&judge, &live), async {
                settle().await;
                let second = verdict(&judge, &live).await;
                transport.settle_next().await;
                second
            });
            assert_eq!(
                (first, second),
                (PlainRuleVerdict::Covered, PlainRuleVerdict::OverBudget)
            );
        }
        assert_eq!(verdict(&judge, &live).await, PlainRuleVerdict::OverBudget);
        assert_eq!(transport.sent(), 2);
    });
}

#[test]
fn a_send_holds_its_slot_until_it_settles_not_until_the_caller_stops_waiting() {
    local_paused(async {
        let transport = Rc::new(Stubborn::default());
        let limits = PlainRuleJudgeLimits {
            timeout_ms: 100,
            max_pending: 1,
            ..PlainRuleJudgeLimits::default()
        };
        let judge = judge_over(transport.send(), limits);
        let live = signal();
        assert_eq!(verdict(&judge, &live).await, PlainRuleVerdict::Timeout);
        assert!(transport.signals.borrow()[0].aborted());
        // The send ignored its abort and is still outstanding: no second send may start.
        assert_eq!(verdict(&judge, &live).await, PlainRuleVerdict::OverBudget);
        assert_eq!(transport.sent(), 1);
        transport.settle_next().await;
        let (second, ()) = tokio::join!(verdict(&judge, &live), async {
            settle().await;
            transport.settle_next().await;
        });
        assert_eq!(second, PlainRuleVerdict::Covered);
    });
}

#[test]
fn ends_the_wait_at_once_when_cancelled_and_keeps_the_slot() {
    local(async {
        let transport = Rc::new(Stubborn::default());
        let limits = PlainRuleJudgeLimits {
            max_pending: 1,
            ..PlainRuleJudgeLimits::default()
        };
        let judge = judge_over(transport.send(), limits);
        let controller = AbortController::new();
        let cancelled = controller.signal();
        let (first, ()) = tokio::join!(verdict(&judge, &cancelled), async {
            settle().await;
            controller.abort_default();
        });
        assert_eq!(first, PlainRuleVerdict::Unavailable);
        assert!(transport.signals.borrow()[0].aborted());
        assert_eq!(verdict(&judge, &signal()).await, PlainRuleVerdict::OverBudget);
        transport.settle_next().await;
        let live = signal();
        let (next, ()) = tokio::join!(verdict(&judge, &live), async {
            settle().await;
            transport.settle_next().await;
        });
        assert_eq!(next, PlainRuleVerdict::Covered);
    });
}

#[test]
fn a_caller_that_goes_away_still_frees_the_slot_when_the_send_settles() {
    local(async {
        let transport = Rc::new(Stubborn::default());
        let limits = PlainRuleJudgeLimits {
            max_pending: 1,
            ..PlainRuleJudgeLimits::default()
        };
        let judge = judge_over(transport.send(), limits);
        let live = signal();
        let mut gone = Box::pin(verdict(&judge, &live));
        tokio::select! {
            biased;
            _ = &mut gone => unreachable!("nothing answered"),
            () = settle() => {}
        }
        drop(gone);
        assert_eq!(verdict(&judge, &live).await, PlainRuleVerdict::OverBudget);
        transport.settle_next().await;
        let (next, ()) = tokio::join!(verdict(&judge, &live), async {
            settle().await;
            transport.settle_next().await;
        });
        assert_eq!(next, PlainRuleVerdict::Covered);
    });
}

/// From packages/agents/test/verified-targets-701.test.ts.
#[test]
fn never_shows_the_transport_a_target_that_is_not_verified() {
    local(async {
        let base = tempfile::tempdir().unwrap();
        let at = |name: &str| base.path().join(name).to_str().unwrap().to_owned();
        std::fs::create_dir_all(at("ws/src")).unwrap();
        std::fs::create_dir(at("outside")).unwrap();
        std::fs::write(at("ws/src/a.ts"), "a").unwrap();
        std::fs::write(at("outside/passwd"), "p").unwrap();
        sync::symlink(at("outside"), at("ws/src/p"), LinkKind::Junction).unwrap();
        let ask = |location: &str| {
            let locations = vec![location.to_owned()];
            let protected = ProtectedPaths::default();
            let found =
                verify_plain_rule_targets("read", &locations, Some(&at("ws")), Some(&protected), &SystemTargetIo);
            let mut input = read_input();
            input.action.targets_verified = found.is_ok();
            input.action.locations = found.map_or(locations, |found| found.locations);
            input
        };
        let sent = Rc::new(Cell::new(0));
        let counted = Rc::clone(&sent);
        let send: PlainRuleSend = Rc::new(move |_, _| {
            counted.set(counted.get() + 1);
            Box::pin(async { Err(boom()) })
        });
        let judge = judge_over(send, PlainRuleJudgeLimits::default());
        let out = judge(ask("src/p/passwd"), signal()).await.unwrap();
        assert_eq!(
            (out.outcome, out.verdict),
            (PlainRuleOutcome::NoMatch, PlainRuleVerdict::OutsideEnvelope)
        );
        assert_eq!(sent.get(), 0);
        judge(ask("src/a.ts"), signal()).await.unwrap();
        assert_eq!(sent.get(), 1);
    });
}
