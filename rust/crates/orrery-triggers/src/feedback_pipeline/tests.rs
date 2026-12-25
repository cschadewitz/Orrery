//! The pipeline over real stores, the fake GitHub and scripted admissions: when it holds the lease,
//! what one cycle does and tells, and what is refused once its tenure ended.
//!
//! packages/cli/test/feedback-publisher-token-1852.test.ts is in `publisher_token` and the cases of
//! `startFeedbackTriggers` of feedback-sealed-verify-1852.test.ts in `start`. The suites that run the
//! whole daemon (feedback-pipeline-2152, feedback-acceptance-1852, feedback-failure-matrix-1852) are
//! orrery-daemon's.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LogLevel, json};
use orrery_model::features::only_features;
use orrery_model::{
    FeedbackBatch, FeedbackBatchEvent, FeedbackDispatchIntent, FeedbackEventKind, FeedbackLaneState, FeedbackReasonCode,
};
use orrery_testkit::{settle, until};
use pretty_assertions::assert_eq;

use super::*;
use crate::dispatcher::feedback_idempotency_key;
use crate::feedback_files::feedback_lane_files;
use crate::publish::comment_publisher::{FeedbackCommentItem, FeedbackItemStatus};
use crate::publish::gates::FeedbackPublicationEvidence;
use crate::publish::publication::{FeedbackRunEndStatus, FeedbackRunEvidence};
use crate::testing::fake_github::{Fault, Pull};
use crate::testing::intake::{SHA_A, SHA_B};
use crate::testing::lanes;

mod host;
mod publisher_token;
mod start;
mod world;

use world::World;

/// Runs that completed, and whose report says the review's item was addressed without a candidate.
struct NoCandidate;

#[async_trait(?Send)]
impl FeedbackBatchRuns for NoCandidate {
    async fn run_end(&self, _: &FeedbackDispatchIntent) -> Result<Option<FeedbackRunEndStatus>> {
        Ok(Some(FeedbackRunEndStatus::Completed))
    }

    async fn evidence(&self, run_id: &str, batch: &FeedbackBatch) -> Result<Option<FeedbackRunEvidence>> {
        assert_eq!(run_id, "run_1");
        let item = |event: &FeedbackBatchEvent| FeedbackCommentItem {
            kind: event.kind,
            native_id: event.native_id,
            status: FeedbackItemStatus::NeedsDecision,
            note: None,
        };
        Ok(Some(FeedbackRunEvidence {
            publication: FeedbackPublicationEvidence {
                verify: vec![],
                candidate: None,
                inputs_bound: false,
            },
            items: batch.events.iter().map(item).collect(),
            verify_labels: vec![],
            candidate_reason: Some(FeedbackReasonCode::NoCandidate),
        }))
    }
}

fn is_held(cycle: &FeedbackPipelineCycle) -> bool {
    matches!(cycle, FeedbackPipelineCycle::Ran { .. })
}

fn reason(error: &OrreryError) -> Option<&str> {
    error.detail("reason")?.as_str()
}

#[tokio::test(flavor = "local")]
async fn is_made_only_while_the_flag_is_on() {
    let world = World::new().await;
    let made = async || {
        let options = FeedbackPipelineOptions::default();
        let wiring = world.wiring("daemon-1", Rc::default(), orrery_testkit::Lines::new(), options);
        create_feedback_pipeline(wiring.await).is_some()
    };
    {
        let _flags = only_features(&[]);
        assert!(!made().await);
    }
    let _flags = only_features(&["feedback-triggers"]);
    assert!(made().await);
}

#[tokio::test(flavor = "local")]
async fn holds_no_lease_without_an_enrolled_repository_and_gives_up_the_one_it_had() {
    let world = World::new().await;
    let daemon = world.daemon("daemon-1").await;
    assert!(is_held(&daemon.pipeline.cycle().await.unwrap()));
    assert_eq!(world.dispatcher().await.as_deref(), Some("daemon-1"));

    let binding = world.binding().await;
    world.disable(&binding).await;
    let revision = world.binding().await.revision;
    world.bindings.remove("fb-1", revision).await.unwrap();
    let cycle = daemon.pipeline.cycle().await.unwrap();
    assert!(matches!(cycle, FeedbackPipelineCycle::Idle), "{cycle:?}");
    assert_eq!(world.dispatcher().await, None);
    assert_eq!(reason(&daemon.pipeline.stages().err().unwrap()), Some("fenced"));
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn takes_the_next_durable_lane_fence_at_each_holding() {
    let world = World::new().await;
    let fence = |daemon: &world::Daemon| daemon.pipeline.stages().unwrap().writer.fence;
    let first = world.daemon("daemon-1").await;
    assert!(first.pipeline.hold().await.unwrap());
    assert!(first.pipeline.hold().await.unwrap());
    assert_eq!(fence(&first), 1);
    first.close().await;

    let second = world.daemon("daemon-2").await;
    assert!(second.pipeline.hold().await.unwrap());
    assert_eq!(fence(&second), 2);
    second.close().await;

    // A test's fixed fence takes none.
    let options = FeedbackPipelineOptions {
        fence: Some(9),
        ..FeedbackPipelineOptions::default()
    };
    let fixed = world.daemon_with("daemon-3", options).await;
    assert!(fixed.pipeline.hold().await.unwrap());
    assert_eq!(fence(&fixed), 9);
    fixed.close().await;
    let next = world.daemon("daemon-4").await;
    assert!(next.pipeline.hold().await.unwrap());
    assert_eq!(fence(&next), 3);
    next.close().await;
}

#[tokio::test(flavor = "local")]
async fn stands_by_while_another_process_holds_the_dispatch_lease() {
    let world = World::new().await;
    let lease = world.other_takes(FEEDBACK_DISPATCH_LEASE).await;
    let daemon = world.daemon("daemon-1").await;
    assert!(!daemon.pipeline.hold().await.unwrap());
    let cycle = daemon.pipeline.cycle().await.unwrap();
    assert!(matches!(cycle, FeedbackPipelineCycle::Standby), "{cycle:?}");
    assert!(!std::path::Path::new(&feedback_lane_files(&world.path("store")).fence).exists());

    world.leases.release(&lease).await.unwrap();
    assert!(is_held(&daemon.pipeline.cycle().await.unwrap()));
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn stands_by_and_gives_up_its_tenure_while_another_live_process_polls_the_store() {
    let world = World::new().await;
    let daemon = world.daemon("daemon-1").await;
    assert!(daemon.pipeline.hold().await.unwrap());

    let polling = world.other_takes(FEEDBACK_INTAKE_LEASE).await;
    let cycle = daemon.pipeline.cycle().await.unwrap();
    assert!(matches!(cycle, FeedbackPipelineCycle::Standby), "{cycle:?}");
    assert_eq!(world.dispatcher().await, None);

    // Its poller stopped renewing: it no longer moves a cursor.
    world.clock.advance(world::LATER);
    assert!(daemon.pipeline.hold().await.unwrap());
    assert_eq!(daemon.pipeline.stages().unwrap().writer.fence, 2);
    world.leases.release(&polling).await.unwrap();

    // Its own poller is no other.
    daemon.poll().await;
    assert!(daemon.pipeline.hold().await.unwrap());
    assert_eq!(daemon.pipeline.stages().unwrap().writer.fence, 2);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn releases_the_lease_once_closed_and_never_takes_it_again() {
    let world = World::new().await;
    let daemon = world.daemon("daemon-1").await;
    assert!(daemon.pipeline.hold().await.unwrap());
    daemon.pipeline.close().await;
    assert_eq!(world.dispatcher().await, None);
    assert!(!daemon.pipeline.hold().await.unwrap());
    let cycle = daemon.pipeline.cycle().await.unwrap();
    assert!(matches!(cycle, FeedbackPipelineCycle::Closed), "{cycle:?}");
    daemon.pipeline.start();
    settle().await;
    daemon.pipeline.close().await;
    assert_eq!(world.dispatcher().await, None);
    let stages = daemon.pipeline.stages().err().unwrap();
    assert_eq!(stages.message(), "no feedback dispatch tenure is held");
}

#[tokio::test(flavor = "local")]
async fn writes_no_lane_after_another_process_took_the_lease() {
    let world = World::new().await;
    let (first, second) = (world.daemon("daemon-1").await, world.daemon("daemon-2").await);
    assert!(first.pipeline.hold().await.unwrap());
    let stages = first.pipeline.stages().unwrap();
    let batch = lanes::batch_for(&world.key());
    first
        .pipeline
        .lanes()
        .put_batch(batch.clone(), &stages.writer)
        .await
        .unwrap();

    // It has not noticed yet: the lease store refuses its write.
    world.leases.force_release(FEEDBACK_DISPATCH_LEASE).await.unwrap();
    assert!(second.pipeline.hold().await.unwrap());
    let write = || first.pipeline.lanes().put_batch(batch.clone(), &stages.writer);
    let refused = write().await.unwrap_err();
    assert!(refused.is(ErrorCode::RunLeased), "{refused}");
    let successor = second.pipeline.stages().unwrap();
    assert_eq!(successor.writer.fence, 2);

    // It ended its tenure: refused before the store is asked, and its successor keeps the lease.
    first.close().await;
    let refused = write().await.unwrap_err();
    assert!(refused.is(ErrorCode::RevisionStale), "{refused}");
    assert_eq!(refused.message(), "the feedback dispatch tenure ended");
    assert_eq!(reason(&refused), Some("fenced"));
    assert_eq!(world.dispatcher().await.as_deref(), Some("daemon-2"));
    let kept = second.pipeline.lanes().put_batch(batch.clone(), &successor.writer);
    assert_eq!(kept.await.unwrap(), batch);
    second.close().await;
}

#[tokio::test(flavor = "local")]
async fn writes_nothing_of_an_earlier_tenure_of_its_own() {
    let world = World::new().await;
    let daemon = world.daemon("daemon-1").await;
    assert!(daemon.pipeline.hold().await.unwrap());
    let earlier = daemon.pipeline.stages().unwrap();
    let polling = world.other_takes(FEEDBACK_INTAKE_LEASE).await;
    assert!(!daemon.pipeline.hold().await.unwrap());
    world.leases.release(&polling).await.unwrap();
    assert!(daemon.pipeline.hold().await.unwrap());

    let batch = lanes::batch_for(&world.key());
    let write = daemon.pipeline.lanes().put_batch(batch, &earlier.writer);
    assert_eq!(reason(&write.await.unwrap_err()), Some("fenced"));
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn gives_the_lease_back_when_it_can_take_no_fence() {
    let world = World::new().await;
    let daemon = world.daemon("daemon-1").await;
    let counter = feedback_lane_files(&world.path("store")).fence;
    let dir = std::path::Path::new(&counter).parent().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(&counter, r#"{"dispatch": {"fence": "one"}}"#).unwrap();
    daemon.pipeline.hold().await.unwrap_err();
    assert_eq!(world.dispatcher().await, None);
    daemon.pipeline.stages().err().unwrap();

    std::fs::remove_file(&counter).unwrap();
    assert!(daemon.pipeline.hold().await.unwrap());
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn takes_one_fence_of_an_outbox_per_tenure_and_forgets_one_it_could_not_take() {
    let world = World::new().await;
    let daemon = world.daemon("daemon-1").await;
    assert!(daemon.pipeline.hold().await.unwrap());
    let wired = daemon.pipeline.0.wired.clone();
    let tenure = || {
        let current = daemon.pipeline.0.current.borrow();
        current.as_ref().unwrap().tenure.clone()
    };
    let first = tenure();

    let blocked = world.path("store/effects");
    std::fs::write(&blocked, "").unwrap();
    wired.outbox_fence(&first, "github-1").await.unwrap_err();
    std::fs::remove_file(&blocked).unwrap();

    let (one, two) = tokio::join!(
        wired.outbox_fence(&first, "github-1"),
        wired.outbox_fence(&first, "github-1")
    );
    let one = one.unwrap();
    assert_eq!(one.holder, "daemon-1");
    assert_eq!(two.unwrap(), one);
    assert_eq!(wired.outbox_fence(&first, "github-1").await.unwrap(), one);

    // The next tenure takes its own, and the ended one gets none, not even the one it took.
    daemon.pipeline.0.end_tenure().await;
    assert!(daemon.pipeline.hold().await.unwrap());
    let next = wired.outbox_fence(&tenure(), "github-1").await.unwrap();
    assert_eq!(next.token, one.token + 1);
    let refused = wired.outbox_fence(&first, "github-1").await.unwrap_err();
    assert_eq!(reason(&refused), Some("fenced"));
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn takes_a_review_through_every_stage_and_tells_which_lanes_moved() {
    let world = World::new().await;
    let ports = Rc::new(Cell::new(0));
    let built = ports.clone();
    let options = FeedbackPipelineOptions {
        runs: Some(Rc::new(NoCandidate)),
        comments: Some(Rc::new(move |port| {
            built.set(built.get() + 1);
            port
        })),
        ..FeedbackPipelineOptions::default()
    };
    let daemon = world.reviewed(options).await;
    assert_eq!(daemon.told(), []);

    let did = daemon.cycle().await;
    let [FeedbackSealOutcome::Sealed(batch)] = &did.sealed[..] else {
        panic!("{:?}", did.sealed);
    };
    assert_eq!((&*batch.head_sha, batch.events.len()), (SHA_A, 1));
    let dispatched = FeedbackDispatchOutcome::Running {
        batch_id: batch.batch_id.clone(),
        operation_id: "op_1".to_owned(),
        run_id: "run_1".to_owned(),
    };
    assert_eq!(did.dispatched, [dispatched]);
    let key = feedback_idempotency_key(&batch.batch_id);
    assert_eq!(daemon.admissions.admitted.borrow()[0].key, Some(key));
    assert_eq!(did.recovered.len(), 1);
    assert_eq!(did.recovered[0].kind, FeedbackRecovered::Unchanged);
    assert!(did.published.is_empty());
    assert_eq!(daemon.told(), [("fb-1".to_owned(), None)]);

    // Nothing moved: nothing is told.
    daemon.cycle().await;
    assert_eq!(daemon.told(), []);

    daemon.complete_run().await;
    let did = daemon.cycle().await;
    assert_eq!(did.recovered[0].kind, FeedbackRecovered::Publishing);
    let [published] = &did.published[..] else {
        panic!("{:?}", did.published);
    };
    assert!(matches!(published.kind, FeedbackPublished::Ended), "{published:?}");
    let on_the_pr = ("fb-1".to_owned(), Some(world.pr_number));
    assert_eq!(daemon.told(), [on_the_pr.clone(), on_the_pr]);
    let comments = world.gh.issue_comments(world.repository_id, world.pr_number);
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].user_id, world.publisher_id);
    assert_eq!(ports.get(), 1);
    let lane = daemon.lane(&world.key()).await;
    assert_eq!((lane.state, lane.active_batch_id), (FeedbackLaneState::Idle, None));
    assert_eq!(daemon.logged(), []);
    // Every token went to the provider it is read for.
    assert!(
        world
            .tokens
            .0
            .borrow()
            .iter()
            .all(|read| read.destination == world.gh.url())
    );
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn logs_a_stage_that_fails_for_one_binding_and_runs_the_others() {
    let world = World::new().await;
    let gadgets = world.gh.add_repository("octo", "gadgets").id;
    let pull = Pull {
        head: "feature",
        sha: SHA_B.to_owned(),
        ..Pull::default()
    };
    let pr_number = world.gh.open_pull_request(gadgets, pull).number;
    world.enroll("fb-2", gadgets, "octo/gadgets").await;
    let daemon = world.daemon("daemon-1").await;
    daemon.poll().await;
    world.submit_review();
    world.submit_review_on(gadgets, pr_number);
    daemon.poll().await;
    daemon.cycle().await;
    assert_eq!(daemon.logged(), []);

    world.gh.fail(Fault {
        path: Some(format!(
            "/repositories/{}/pulls/{}",
            world.repository_id, world.pr_number
        )),
        status: Some(422),
        times: 1,
        ..Fault::default()
    });
    let did = daemon.cycle().await;
    assert!(matches!(&did.sealed[..], [FeedbackSealOutcome::Sealed(batch)] if batch.binding_id == "fb-2"));
    assert_eq!(did.dispatched.len(), 1);
    assert_eq!(daemon.told(), [("fb-2".to_owned(), None)]);
    let [(level, message, fields)] = &daemon.logged()[..] else {
        panic!("one line is logged");
    };
    assert_eq!((*level, &**message), (LogLevel::Warn, "feedback sealing failed"));
    assert_eq!(fields["component"], "feedback-pipeline");
    assert_eq!(fields["bindingId"], "fb-1");
    assert_eq!(fields["repositoryId"], world.repository_id);
    assert!(fields["error"].as_str().unwrap().contains("422"), "{fields}");

    // The next cycle seals what this one could not.
    let did = daemon.cycle().await;
    assert!(matches!(
        &did.sealed[..],
        [.., FeedbackSealOutcome::Sealed(_)] | [FeedbackSealOutcome::Sealed(_), ..]
    ));
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn ends_a_cycle_whose_caller_is_gone() {
    let world = World::new().await;
    let daemon = world.reviewed(FeedbackPipelineOptions::default()).await;
    tokio::select! {
        biased;
        _ = daemon.pipeline.cycle() => panic!("a cycle reads files"),
        () = tokio::task::yield_now() => {}
    }
    until(|| !daemon.changes.borrow().is_empty()).await;
    assert_eq!(daemon.lane(&world.key()).await.state, FeedbackLaneState::Running);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn runs_cycles_once_started_and_closes_after_the_one_that_is_running() {
    let world = World::new().await;
    let daemon = world.reviewed(FeedbackPipelineOptions::default()).await;
    // Closed in the middle of its first cycle, while a batch is being admitted.
    let closed = Rc::new(Cell::new(false));
    let (closing, done) = (daemon.pipeline.clone(), closed.clone());
    *daemon.admissions.admitting.borrow_mut() = Some(Box::new(move || {
        tokio::task::spawn_local(async move {
            closing.close().await;
            done.set(true);
        });
    }));
    daemon.pipeline.start();
    daemon.pipeline.start();
    until(|| closed.get()).await;
    assert_eq!(daemon.lane(&world.key()).await.state, FeedbackLaneState::Running);
    assert_eq!(daemon.told(), [("fb-1".to_owned(), None)]);
    assert_eq!(daemon.admissions.admitted.borrow().len(), 1);
    assert_eq!(world.dispatcher().await, None);
    assert_eq!(daemon.logged(), []);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn logs_a_cycle_that_fails_and_stays_started() {
    let world = World::new().await;
    let daemon = world.daemon("daemon-1").await;
    std::fs::write(world.bindings.file(), "not json").unwrap();
    daemon.pipeline.start();
    until(|| !daemon.lines.all().is_empty()).await;
    let logged = daemon.logged();
    assert_eq!(logged[0].0, LogLevel::Warn);
    assert_eq!(logged[0].1, "feedback pipeline cycle failed");
    assert!(!daemon.pipeline.0.cycles.borrow().as_ref().unwrap().is_settled());
    daemon.close().await;
}
