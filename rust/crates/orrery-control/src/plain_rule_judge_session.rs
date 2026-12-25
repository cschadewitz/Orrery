//! The active half of [`with_plain_rule_judge`](crate::plain_rule_judge::with_plain_rule_judge) (#701):
//! what a session factory does once the judge is switched on. Kept in its own module, private to this
//! crate, so the only way to reach it is `with_plain_rule_judge`, behind the build switch
//! `PLAIN_RULE_JUDGE_ACTIVE`.
//!
//! - Bounded: preparation gets the run's cancellation and [`PLAIN_RULE_JUDGE_PREPARE_MS`], and the factory
//!   stops waiting at either, whether or not the source does. A cancelled run opens no session on any
//!   path; past the deadline the session opens without a judge, and a judge prepared after it is dropped.
//! - Pinned: the judge settings are the run's own generation's (`SessionOrigin::review`), and preparation
//!   refuses them when the active generation now says otherwise.
//! - Floors kept: without a judge the session opens with exactly the options it was asked for, and a
//!   session that already carries a judge is never given another.
//!
//! From packages/daemon/src/plain-rule-judge-session.ts.

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Promise, Result};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin, session_cancelled_before_open};

use crate::plain_rule_judge::{
    PinnedReview, PlainRuleJudgeSession, PlainRuleJudgeSource, PlainRuleJudgeUnavailable,
    PlainRuleJudgeUnavailableInfo, PlainRuleJudgeUnavailableListener,
};

/// How long preparing one session's judge may take before the session opens without one.
pub const PLAIN_RULE_JUDGE_PREPARE_MS: u64 = 10_000;

pub(crate) fn judged_session_factory(
    open: Rc<dyn SessionFactory>,
    source: Rc<dyn PlainRuleJudgeSource>,
    on_unavailable: Option<PlainRuleJudgeUnavailableListener>,
) -> Rc<dyn SessionFactory> {
    Rc::new(JudgedSessions {
        open,
        source,
        on_unavailable,
    })
}

struct JudgedSessions {
    open: Rc<dyn SessionFactory>,
    source: Rc<dyn PlainRuleJudgeSource>,
    on_unavailable: Option<PlainRuleJudgeUnavailableListener>,
}

#[async_trait(?Send)]
impl SessionFactory for JudgedSessions {
    async fn open(
        &self,
        mut options: OpenSessionOptions,
        origin: Option<SessionOrigin>,
    ) -> Result<Rc<dyn AgentSession>> {
        let Some(from) = &origin else {
            return self.open.open(options, origin).await;
        };
        let run = from.signal.clone().unwrap_or_else(AbortSignal::never);
        // A cancelled run opens nothing, on every path below.
        // Not a failed open: the agent was never started, so its health is not marked down.
        let cancelled = || session_cancelled_before_open("the run was cancelled while its session was being prepared");
        if run.aborted() {
            return Err(cancelled());
        }
        // Never substitute: a session that already carries a judge keeps it.
        if options.judge_permission.is_some() || options.judge_kinds.is_some() {
            return self.open.open(options, origin).await;
        }
        let deadline = AbortSignal::timeout(Duration::from_millis(PLAIN_RULE_JUDGE_PREPARE_MS));
        let stop = AbortSignal::any([&run, &deadline]);
        let (run_id, agent_id) = (from.run_id.clone(), options.agent.id.clone());
        let session = PlainRuleJudgeSession {
            run_id: run_id.clone(),
            agent_id: agent_id.clone(),
            host: options.host.spec().clone(),
            secrets: options.secrets.clone(),
            pinned: from.generation_id.is_some().then(|| PinnedReview {
                review: from.review.clone(),
            }),
        };
        // The wait is bounded here, whether or not the source honours `stop`. Past it, the preparation is
        // left to settle alone.
        let preparing = {
            let (source, stop) = (Rc::clone(&self.source), stop.clone());
            Promise::start(async move { source.prepare(session, stop).await })
        };
        let prepared = stop.race(preparing).await;
        if run.aborted() {
            return Err(cancelled());
        }
        let prepared = match prepared {
            // `prepare` never fails; if one did, it gave no judge.
            Ok(prepared) if !deadline.aborted() => prepared.unwrap_or(Err(PlainRuleJudgeUnavailable::RunNotAuthorized)),
            // Past the deadline, or no answer in time: a judge that turns up late is not used.
            _ => Err(PlainRuleJudgeUnavailable::PrepareDeadline),
        };
        let tell = |reason, kind| {
            if let Some(listener) = &self.on_unavailable {
                listener(PlainRuleJudgeUnavailableInfo {
                    run_id: run_id.clone(),
                    agent_id: agent_id.clone(),
                    reason,
                    kind,
                });
            }
        };
        // Without a judge the session is the one the caller asked for, unchanged: every typed rule and the
        // human ask stand.
        match prepared {
            Err(PlainRuleJudgeUnavailable::NotConfigured) => {}
            Err(reason) => tell(reason, None),
            Ok(prepared) => {
                for (kind, reason) in prepared.kinds_unavailable {
                    tell(reason, Some(kind));
                }
                options.judge_permission = Some(prepared.prepared.judge);
                options.judge_kinds = Some(prepared.kinds);
            }
        }
        self.open.open(options, origin).await
    }
}
