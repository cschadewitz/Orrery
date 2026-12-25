//! Feedback triggers' failure matrix (#1852, C10; experimental flag `feedback-triggers`), on the same
//! composed pipeline as the end-to-end acceptance. From
//! packages/cli/test/feedback-failure-matrix-1852.test.ts.
//!
//! - **Crash and restart.** A daemon process (`child`) is killed at each named boundary of the write
//!   order; a daemon restarted over the same store with a higher fence runs on. After it, the same
//!   three invariants always hold: no accepted event lost, no second run for a batch, no second
//!   publication for an effect. Each point also has its expected end state.
//! - **Authority negatives.** A spoofed actor, a fork, a protected path, a revoked principal and a
//!   changed profile each produce a specific reason code and no run, or no push.
//! - **Loops.** Orrery's own comment and push start nothing, a review quoting Orrery's tagged comment is
//!   still only feedback, and the round limit holds the lane until an approval.
//! - **Two daemons** on one store: only the lease holder polls; a stale fence cannot seal or publish.
//!
//! Cases that push run verify on bound inputs (`bound`), so the run's own steps record the input-bound
//! evidence that publication needs; nothing marks it in the test. They need a host that offers bound
//! verify inputs (Linux with a usable system bubblewrap): elsewhere they do not run, and where
//! `ORRERY_REQUIRE_VERIFY_ISOLATION=1` its absence fails them. Without bound inputs every push is held
//! (`verify-provisional`), and the hold path has its own crash points here, which run everywhere.

use std::collections::{HashMap, HashSet};

use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Grant, ResourceScope, RunScope};
use orrery_model::{
    FeedbackBatch, FeedbackBindingPrincipal, FeedbackBindingState, FeedbackEventState, FeedbackLane, FeedbackLaneState,
    FeedbackReasonCode,
};
use orrery_protocol::generated::subscriptions::TriggersChangedParamsKind;
use orrery_protocol::generated::triggers::TriggersGetParams;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::EffectState;
use orrery_testkit::fake_github::{Pull, Review};
use orrery_testkit::local;
use orrery_triggers::batcher::FeedbackSealOutcome;
use orrery_triggers::dispatcher::FeedbackDispatchOutcome;
use orrery_triggers::github::{IntakeHealthState, IntakeTick};
use orrery_triggers::trigger_principal::{TRIGGER_PRINCIPAL_PERMISSIONS, trigger_principal_name};
use orrery_triggers::triggers_model::TriggersModel;
use pretty_assertions::assert_eq;

use crate::child::{Crash, crash_at};
use crate::daemon::{FeedbackDaemon, FeedbackDaemonOptions, pushes_here};
use crate::session::ScriptedEdit;
use crate::world::{BINDING_ID, BRANCH, FeedbackWorld, WORKFLOW_ID};

pub const HOUR: i64 = 3_600_000;
const FEEDBACK: &str = "Please mark what you addressed.";

/// The effect ids of the tagged comments on the pull request, one entry per comment.
fn comment_effects(w: &FeedbackWorld) -> Vec<String> {
    let effect = |body: &str| {
        let (_, tag) = body.strip_suffix(" -->")?.rsplit_once("<!-- orrery-effect v1 ")?;
        let (id, mac) = tag.split_once(' ')?;
        let is_mac = mac.len() == 64 && mac.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        is_mac.then(|| id.to_owned())
    };
    let comments = w.github.issue_comments(w.repository_id, w.pr_number);
    comments.iter().filter_map(|comment| effect(&comment.body)).collect()
}

fn distinct<T: std::hash::Hash + Eq>(items: &[T]) -> usize {
    items.iter().collect::<HashSet<_>>().len()
}

struct Found {
    batches: Vec<FeedbackBatch>,
    runs: usize,
    pushes: usize,
    comments: usize,
}

/// The three invariants, after any crash and restart.
async fn invariants(w: &FeedbackWorld, d: &FeedbackDaemon) -> Found {
    let batches = d.batches().await;
    let lanes = d.lanes.list().await.unwrap();
    // 1. No accepted event lost: each is in a sealed batch or still pending in its lane.
    let sealed = batches
        .iter()
        .flat_map(|batch| &batch.events)
        .map(|event| &event.event_id);
    let held: HashSet<&String> = sealed.chain(lanes.iter().flat_map(|lane| &lane.pending)).collect();
    for event in d.events().await {
        assert!(
            event.state != FeedbackEventState::Accepted || held.contains(&event.event_id),
            "lost: {event:?}"
        );
    }
    // 2. No second run for a batch.
    let runs = d.runs().await;
    let mut per_batch = HashMap::<String, usize>::new();
    for run in &runs {
        let state = d.app.orchestrator.get_state(&run.id).await.unwrap();
        let batch_id = state.run.vars["batchId"].as_str().unwrap().to_owned();
        *per_batch.entry(batch_id).or_default() += 1;
    }
    assert!(per_batch.values().all(|count| *count == 1), "{per_batch:?}");
    // 3. No second publication for an effect: each push effect moved the branch at most once, and each
    //    comment effect has at most one comment.
    let pushes = w.branch_log().split_off(1);
    assert_eq!(distinct(&pushes), pushes.len());
    assert!(pushes.len() <= batches.len());
    let comments = comment_effects(w);
    assert_eq!(distinct(&comments), comments.len());
    Found {
        batches,
        runs: runs.len(),
        pushes: pushes.len(),
        comments: comments.len(),
    }
}

fn fenced(fence: i64) -> FeedbackDaemonOptions {
    FeedbackDaemonOptions {
        fence: Some(fence),
        ..FeedbackDaemonOptions::default()
    }
}

fn bound(fence: i64) -> FeedbackDaemonOptions {
    FeedbackDaemonOptions {
        is_bound: true,
        ..fenced(fence)
    }
}

/// A world with an enabled binding and one review waiting to be read.
async fn reviewed() -> FeedbackWorld {
    let w = FeedbackWorld::new().await;
    let first = FeedbackDaemon::open(&w, fenced(1)).await;
    first.cycle().await;
    first.close().await;
    w.review("CHANGES_REQUESTED", FEEDBACK, &[]);
    w
}

/// Restart over the same store with a higher fence, and run until nothing moves.
async fn restart(w: &FeedbackWorld, is_bound: bool) -> FeedbackDaemon {
    let options = FeedbackDaemonOptions {
        skew_ms: 4 * HOUR,
        is_bound,
        ..fenced(3)
    };
    let d = FeedbackDaemon::open(w, options).await;
    for _ in 0..4 {
        d.cycle().await;
    }
    d
}

/// What the restarted daemon has settled at, per crash point.
struct Settled {
    lane: (FeedbackLaneState, Option<FeedbackReasonCode>),
    pushes: usize,
    comments: usize,
    /// The outbox's state per effect kind, where that says more than the counts.
    effects: Option<&'static [(&'static str, EffectState)]>,
}

const PUBLISHED: Settled = Settled {
    lane: (FeedbackLaneState::Idle, None),
    pushes: 1,
    comments: 1,
    effects: None,
};

/// One test for each named point: killed there and restarted, nothing is lost, there is one run, and one
/// publication per effect.
macro_rules! crashes {
    ($is_bound:literal: $($point:ident => $settled:expr,)*) => {$(
        #[test]
        fn $point() {
            crashes_and_settles(&stringify!($point).replace('_', "-"), $is_bound, &$settled);
        }
    )*};
}

/// On the push path (verify on bound inputs: the run's own input-bound evidence), so publication is
/// reached.
mod push_path {
    use super::*;

    crashes! { true:
        after_payload => PUBLISHED,
        after_record => PUBLISHED,
        after_checkpoint => PUBLISHED,
        after_batch => PUBLISHED,
        after_intent => PUBLISHED,
        // Killed inside admission, claim bound and nothing created: the dispatcher finds the claim
        // unfinished and hands it to the recovery sweep, which reconciles it and creates the run.
        after_admission_material => PUBLISHED,
        // Killed after admission reserved the run's execution policy and before the run existed: the
        // reconcile finds no run, so it creates the reserved one under the same reservation.
        after_policy_reserved => PUBLISHED,
        // Killed inside admission after the run was created and before its execution policy was
        // published: admission reserved that policy before creating the run (#2151), so the recovery
        // sweep's reconcile publishes exactly it and accepts the same run.
        after_run_created => PUBLISHED,
        after_admission => PUBLISHED,
        // The run's process died mid-step: the batch ends as interrupted, nothing is published.
        after_candidate_commit => Settled {
            lane: (FeedbackLaneState::Held, Some(FeedbackReasonCode::RunInterrupted)),
            pushes: 0,
            comments: 0,
            effects: None,
        },
        after_push_intent => PUBLISHED,
        before_push => PUBLISHED,
        after_push => PUBLISHED,
        after_push_outcome => PUBLISHED,
        // A comment intent with no comment found is never posted again on its own: it stays uncertain,
        // and the lane stays occupied, named for an operator (Attention).
        after_comment_intent => Settled {
            lane: (FeedbackLaneState::Publishing, Some(FeedbackReasonCode::EffectUncertain)),
            pushes: 1,
            comments: 0,
            effects: Some(&[
                ("push", EffectState::Success),
                ("comment", EffectState::Uncertain),
            ]),
        },
        after_comment => PUBLISHED,
        after_comment_outcome => PUBLISHED,
    }
}

/// On the hold path (provisional verify, no bound inputs): never pushed, at most one comment.
/// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
mod hold_path {
    use super::*;

    const HELD: Settled = Settled {
        lane: (FeedbackLaneState::Held, Some(FeedbackReasonCode::VerifyProvisional)),
        pushes: 0,
        comments: 1,
        effects: None,
    };

    crashes! { false:
        // A push intent opened before the hold was recorded stays open: it is never sent on provisional
        // evidence (blocked, `verify-provisional`), so no comment follows and the lane stays occupied,
        // named for an operator (Attention).
        after_push_intent => Settled {
            lane: (FeedbackLaneState::Publishing, Some(FeedbackReasonCode::VerifyProvisional)),
            pushes: 0,
            comments: 0,
            effects: Some(&[("push", EffectState::Pending)]),
        },
        after_push_outcome => HELD,
        after_comment => HELD,
        after_comment_outcome => HELD,
    }
}

fn crashes_and_settles(point: &str, is_bound: bool, expected: &Settled) {
    local(async {
        if is_bound && !pushes_here() {
            return;
        }
        let w = reviewed().await;
        assert_eq!(crash_at(&w, point, is_bound).await, Crash::Killed);
        let d = restart(&w, is_bound).await;
        settled(&w, &d, expected).await;
        d.close().await;
    });
}

async fn settled(w: &FeedbackWorld, d: &FeedbackDaemon, expected: &Settled) {
    let found = invariants(w, d).await;
    let effects = d.outbox.list(&d.outbox_id).await.unwrap();
    let lane = lane(d).await;
    assert_eq!((lane.state, lane.reason), expected.lane, "{effects:?}");
    assert_eq!((found.batches.len(), found.runs), (1, 1));
    assert_eq!((found.pushes, found.comments), (expected.pushes, expected.comments));
    if let Some(expected) = expected.effects {
        let effects: Vec<_> = effects.iter().map(|entry| (entry.intent.kind(), entry.state)).collect();
        assert_eq!(effects, expected);
    }
    if lane.state == FeedbackLaneState::Publishing {
        // What `serve` answers: the lane, with why its effect is open, and a change that says so.
        let asked = TriggersGetParams {
            lane_states: Some(vec![FeedbackLaneState::Publishing]),
            ..TriggersGetParams::new(BINDING_ID.to_owned())
        };
        let shown = TriggersModel::new(d.reads.source(), None).get(&asked).await.unwrap();
        let views = shown.trigger.lane_views.iter();
        let views: Vec<_> = views
            .map(|view| (view.pr_number, view.state, view.reason.as_deref()))
            .collect();
        assert_eq!(
            views,
            [(w.pr_number, lane.state, lane.reason.map(|reason| reason.as_str()))]
        );
        let changes = d.changes.borrow();
        let says_so = changes.iter().any(|change| {
            change.binding_id == BINDING_ID
                && change.kind == TriggersChangedParamsKind::Lane
                && change.pr_number == Some(w.pr_number)
        });
        assert!(says_so, "{changes:?}");
    }
    assert_eq!(*d.failed_executions.borrow(), [""; 0]);
}

/// The lane of the world's pull request.
async fn lane(d: &FeedbackDaemon) -> FeedbackLane {
    d.lanes.get(&d.key()).await.unwrap().expect("a lane")
}

async fn assert_idle(d: &FeedbackDaemon, rounds: i64) {
    let lane = lane(d).await;
    assert_eq!(
        (lane.state, lane.reason, lane.rounds),
        (FeedbackLaneState::Idle, None, rounds)
    );
}

/// A world whose binding is enabled by its first cycle, with that daemon.
async fn enabled(options: FeedbackDaemonOptions) -> (FeedbackWorld, FeedbackDaemon) {
    let w = FeedbackWorld::new().await;
    let d = FeedbackDaemon::open(&w, options).await;
    d.cycle().await;
    assert_eq!(d.binding().await.state, FeedbackBindingState::Enabled);
    (w, d)
}

async fn accepted(d: &FeedbackDaemon) -> usize {
    let events = d.events().await;
    let accepted = events
        .iter()
        .filter(|event| event.state == FeedbackEventState::Accepted);
    accepted.count()
}

#[track_caller]
fn assert_blocked(d: &FeedbackDaemon) {
    let health = d.intake.health();
    let health: Vec<_> = health
        .iter()
        .map(|h| (h.binding_id.as_str(), h.state, h.reason))
        .collect();
    let reason = Some(FeedbackReasonCode::SourceSecretUnavailable);
    assert_eq!(health, [(BINDING_ID, IntakeHealthState::Blocked, reason)]);
}

/// Authority negatives: a reason code, and no run or no push.
mod authority {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn binds_the_reviewer_by_id_so_a_stranger_renamed_to_the_enrolled_login_is_never_journaled() {
        local(async {
            let (w, d) = enabled(fenced(1)).await;
            w.github.rename_user(w.reviewer_id, "cal-moved");
            w.github.rename_user(w.stranger_id, "cal");
            let spoofed = w.review_by(w.stranger_id, "CHANGES_REQUESTED", FEEDBACK, &[]);
            let real = w.review("CHANGES_REQUESTED", FEEDBACK, &[]);
            d.intake.tick().await.unwrap();
            // Accounts outside the enrollment are dropped before the journal; the enrolled id is not.
            let events = d.events().await;
            assert!(!events.iter().any(|event| event.native_id == spoofed.id));
            let event = events.iter().find(|event| event.native_id == real.id).unwrap();
            assert_eq!(event.state, FeedbackEventState::Accepted);
            assert_eq!(
                (event.actor.id, event.actor.login.as_str()),
                (w.reviewer_id, "cal-moved")
            );
            d.close().await;
        });
    }

    #[test]
    fn starts_nothing_for_a_pull_request_from_a_fork_which_is_never_scanned() {
        local(async {
            let (w, d) = enabled(fenced(1)).await;
            let fork = w.github.add_repository("mallory", "widgets");
            let pull = Pull {
                head: "feature/fork",
                sha: w.remote.head(BRANCH).unwrap(),
                head_repository: Some(Some(fork.id)),
                author_id: Some(w.stranger_id),
                ..Pull::default()
            };
            let pull = w.github.open_pull_request(w.repository_id, pull);
            let review = Review {
                user_id: w.reviewer_id,
                state: "CHANGES_REQUESTED",
                body: "From a fork.",
                ..Review::default()
            };
            w.github.submit_review(w.repository_id, pull.number, review);
            d.cycle().await;
            d.cycle().await;
            assert!(
                !d.events()
                    .await
                    .iter()
                    .any(|event| event.subject.pr_number == pull.number)
            );
            assert_eq!(d.lanes.get(&w.lane(pull.number)).await.unwrap(), None);
            assert_eq!(d.runs().await.len(), 0);
            d.close().await;
        });
    }

    #[test]
    fn holds_the_push_when_the_run_touched_a_protected_path_even_on_input_bound_evidence() {
        local(async {
            if !pushes_here() {
                return;
            }
            let options = FeedbackDaemonOptions {
                agent: ScriptedEdit::ProtectedPath,
                ..bound(1)
            };
            let (w, d) = enabled(options).await;
            let head = w.head();
            w.review("CHANGES_REQUESTED", FEEDBACK, &[]);
            d.cycle().await;
            assert_eq!(d.runs().await.len(), 1);
            let lane = lane(&d).await;
            let reason = Some(FeedbackReasonCode::ProtectedPath);
            assert_eq!((lane.state, lane.reason), (FeedbackLaneState::Held, reason));
            assert_eq!(w.branch_log(), [head]);
            assert_eq!(comment_effects(&w).len(), 1);
            d.close().await;
        });
    }

    #[test]
    fn asks_nothing_once_the_trigger_principal_is_revoked_after_the_batch_sealed() {
        local(async {
            let (w, d) = enabled(fenced(1)).await;
            w.review("CHANGES_REQUESTED", FEEDBACK, &[]);
            d.intake.tick().await.unwrap();
            let stages = d.stages();
            stages.batcher.intake(&d.binding().await).await.unwrap();
            d.advance(120_000);
            let sealed = stages.batcher.pass(&d.binding().await).await.unwrap();
            assert!(matches!(sealed[..], [FeedbackSealOutcome::Sealed(_)]), "{sealed:?}");
            // The dispatcher's gate suspends the binding, and no run is admitted.
            revoke(&d).await;
            let asked = stages.dispatcher.pass(&d.binding().await).await.unwrap();
            let reason = FeedbackReasonCode::PrincipalRevoked;
            assert!(
                matches!(asked[..], [FeedbackDispatchOutcome::Suspended { reason: r }] if r == reason),
                "{asked:?}"
            );
            let binding = d.binding().await;
            assert_eq!(
                (binding.state, binding.reason),
                (FeedbackBindingState::Suspended, Some(reason))
            );
            d.cycle().await;
            assert_eq!(d.runs().await.len(), 0);
            assert_eq!(lane(&d).await.state, FeedbackLaneState::Sealed);
            d.close().await;
        });
    }

    #[test]
    fn asks_nothing_once_the_trigger_principal_is_revoked_before_anything_is_read() {
        local(async {
            // No source secret for a revoked principal, so the source is blocked before any request and
            // nothing is journaled.
            let (w, d) = enabled(fenced(1)).await;
            revoke(&d).await;
            w.review("CHANGES_REQUESTED", FEEDBACK, &[]);
            w.github.clear_requests();
            d.cycle().await;
            assert_blocked(&d);
            assert_eq!(w.github.requests().len(), 0);
            assert_eq!(accepted(&d).await, 0);
            assert_eq!(d.runs().await.len(), 0);
            d.close().await;
        });
    }

    async fn revoke(d: &FeedbackDaemon) {
        let principal = d.binding().await.principal.unwrap();
        assert!(d.auth.credentials.revoke(&principal.credential_id).await.unwrap());
    }

    #[test]
    fn reads_no_source_token_for_a_trigger_principal_without_the_token_grant() {
        local(async {
            // #2152: a credential as a build before the grant issued it still resolves, and reads no token.
            let (w, d) = enabled(fenced(1)).await;
            revoke(&d).await;
            let id = trigger_principal_name(BINDING_ID);
            let issued = d.auth.credentials.issue(IssueOptions {
                principal: id.clone(),
                permissions: Some(TRIGGER_PRINCIPAL_PERMISSIONS.to_vec()),
                scope: Some(ResourceScope {
                    workflows: Grant::Only(vec![WORKFLOW_ID.to_owned()]),
                    runs: RunScope::Owned,
                    plans: None,
                }),
                ..IssueOptions::default()
            });
            let credential_id = issued.await.unwrap().credential.id;
            let revision = d.binding().await.revision;
            let reissued = d.bindings.update(BINDING_ID, revision, move |mut binding| {
                binding.principal = Some(FeedbackBindingPrincipal { id, credential_id });
                binding
            });
            reissued.await.unwrap();
            w.review("CHANGES_REQUESTED", FEEDBACK, &[]);
            d.cycle().await;
            assert_blocked(&d);
            assert_eq!(accepted(&d).await, 0);
            assert_eq!(d.runs().await.len(), 0);
            d.close().await;
        });
    }

    #[test]
    fn suspends_the_binding_when_its_profile_changed_and_admits_nothing() {
        use std::cell::Cell;
        use std::rc::Rc;

        local(async {
            let digest = Rc::new(Cell::new("d"));
            let now = digest.clone();
            let options = FeedbackDaemonOptions {
                profile_digest: Some(Rc::new(move || format!("sha256:{}", now.get().repeat(64)))),
                ..fenced(1)
            };
            let (w, d) = enabled(options).await;
            digest.set("e");
            w.review("CHANGES_REQUESTED", FEEDBACK, &[]);
            d.cycle().await;
            let binding = d.binding().await;
            let reason = Some(FeedbackReasonCode::ProfileChanged);
            assert_eq!(
                (binding.state, binding.reason),
                (FeedbackBindingState::Suspended, reason)
            );
            assert_eq!(d.runs().await.len(), 0);
            d.close().await;
        });
    }
}

mod loops {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn takes_a_review_quoting_a_tagged_comment_as_feedback_only_even_from_the_publishers_own_account() {
        local(async {
            if !pushes_here() {
                return;
            }
            let (w, d) = enabled(bound(1)).await;
            w.review("CHANGES_REQUESTED", FEEDBACK, &[]);
            d.cycle().await;
            w.sync_head();
            let own = w.github.issue_comments(w.repository_id, w.pr_number).remove(0);
            // Orrery's own comment and push: nothing accepted, nothing sealed.
            d.cycle().await;
            assert_eq!(accepted(&d).await, 1);
            assert_eq!(d.batches().await.len(), 1);

            // A review that quotes the tagged comment, tag and all, is a review: one more round.
            let quote = own.body.split('\n').collect::<Vec<_>>().join("\n> ");
            let quoted = w.review("CHANGES_REQUESTED", &format!("> {quote}\n\nAlso this."), &[]);
            d.cycle().await;
            let events = d.events().await;
            let event = events.iter().find(|event| event.native_id == quoted.id).unwrap();
            assert_eq!(event.state, FeedbackEventState::Accepted);
            assert_eq!(d.runs().await.len(), 2);
            assert_idle(&d, 2).await;
            assert_eq!(comment_effects(&w).len(), 2);
            d.close().await;
        });
    }

    #[test]
    fn holds_the_lane_at_the_round_limit_until_an_approval() {
        local(async {
            if !pushes_here() {
                return;
            }
            let (w, d) = enabled(bound(1)).await;
            for round in 1..=3 {
                w.review("CHANGES_REQUESTED", &format!("Round {round}."), &[]);
                d.cycle().await;
                w.sync_head();
                assert_idle(&d, round).await;
            }
            let pushed = w.branch_log();
            assert_eq!(pushed.len(), 4);
            // A fourth round is held: its event is kept, nothing runs.
            w.review("CHANGES_REQUESTED", "Round 4.", &[]);
            d.cycle().await;
            d.cycle().await;
            let held = lane(&d).await;
            let reason = Some(FeedbackReasonCode::RoundLimit);
            assert_eq!(
                (held.state, held.reason, held.rounds),
                (FeedbackLaneState::Held, reason, 3)
            );
            assert_eq!(d.runs().await.len(), 3);
            assert_eq!(w.branch_log(), pushed);
            assert_eq!(held.pending.len(), 1);

            // An approval resets the count: the kept review goes on, as the first round of a new count.
            w.review("APPROVED", "", &[]);
            d.cycle().await;
            assert_idle(&d, 1).await;
            assert_eq!(lane(&d).await.pending, [""; 0]);
            assert_eq!(d.runs().await.len(), 4);
            assert_eq!(w.branch_log().len(), 5);
            d.close().await;
        });
    }
}

mod two_daemons_on_one_store {
    use pretty_assertions::assert_eq;

    use super::*;

    fn named(holder: &str, fence: i64) -> FeedbackDaemonOptions {
        FeedbackDaemonOptions {
            holder: Some(holder.to_owned()),
            ..bound(fence)
        }
    }

    #[test]
    fn only_the_lease_holder_polls_and_writes_and_a_lower_fence_cannot_seal_or_publish_after_a_higher_one() {
        local(async {
            if !pushes_here() {
                return;
            }
            let (w, first) = enabled(named("first", 1)).await;
            let second = FeedbackDaemon::open(&w, named("second", 2)).await;
            assert_eq!((first.leased, second.leased), (true, false));
            assert_eq!(second.intake.tick().await.unwrap(), IntakeTick::Standby);

            w.review("CHANGES_REQUESTED", "Round 1.", &[]);
            // The second daemon reads nothing and writes nothing.
            let stood_by = second.cycle().await;
            assert_eq!(stood_by.tick, IntakeTick::Standby);
            assert!(
                stood_by.sealed.is_empty() && stood_by.dispatched.is_empty(),
                "{stood_by:?}"
            );
            assert_eq!(second.lanes.get(&second.key()).await.unwrap(), None);
            first.cycle().await;
            assert_eq!(first.runs().await.len(), 1);
            w.sync_head();
            first.close().await;

            // A daemon with a higher fence takes over and writes the lane.
            let third = FeedbackDaemon::open(&w, named("third", 3)).await;
            w.review("CHANGES_REQUESTED", "Round 2.", &[]);
            third.cycle().await;
            assert_idle(&third, 2).await;
            assert_eq!(lane(&third).await.fence, 3);
            w.sync_head();
            third.close().await;

            // A daemon that comes back with the lower fence holds the lease and still writes nothing.
            let stale = FeedbackDaemon::open(&w, named("stale", 2)).await;
            assert!(stale.leased);
            w.review("CHANGES_REQUESTED", "Round 3.", &[]);
            // A cycle of it, whose stages may be refused.
            stale.intake.tick().await.unwrap();
            let _ = stale.pipeline.cycle().await;
            stale.advance(120_000);
            let _ = stale.pipeline.cycle().await;
            stale.settle_runs().await;
            let _ = stale.pipeline.cycle().await;
            let kept = lane(&stale).await;
            assert_eq!((kept.fence, kept.rounds), (3, 2));
            assert_eq!(stale.runs().await.len(), 2);
            assert_eq!(w.branch_log().len(), 3);
            assert_eq!(comment_effects(&w).len(), 2);
            stale.close().await;
            second.close().await;
        });
    }
}
