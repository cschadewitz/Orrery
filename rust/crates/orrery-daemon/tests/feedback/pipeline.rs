//! The stages after intake as `serve` composes them (#2152). Nothing runs while the flag is off, and
//! nothing holds a lease while no repository is enrolled; a daemon that does not poll the store stands by;
//! each holding of the dispatch lease takes the next durable lane fence. The end-to-end cases
//! (`acceptance`, `failure_matrix`) drive the same composition.
//!
//! From packages/cli/test/feedback-pipeline-2152.test.ts.

use std::fs;
use std::path::Path;
use std::rc::Rc;

use orrery_base::ErrorCode;
use orrery_core::features::only_features;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::{LeaseStore, feedback_effect_key};
use orrery_triggers::feedback_pipeline::{
    FEEDBACK_DISPATCH_LEASE, FeedbackPipelineCycle, FeedbackPipelineOptions, FeedbackPipelineWiring,
    FeedbackTriggersWiring, create_feedback_pipeline, start_feedback_triggers,
};
use orrery_triggers::github::FEEDBACK_INTAKE_LEASE;
use pretty_assertions::assert_eq;

use crate::daemon::{FeedbackDaemon, FeedbackDaemonOptions};
use crate::world::{BINDING_ID, FeedbackWorld};

async fn held_by(world: &FeedbackWorld, holder: &str) -> FeedbackDaemon {
    let options = FeedbackDaemonOptions {
        holder: Some(holder.to_owned()),
        ..FeedbackDaemonOptions::default()
    };
    FeedbackDaemon::open(world, options).await
}

fn leases(daemon: &FeedbackDaemon) -> Rc<dyn LeaseStore> {
    daemon.app.orchestrator.stores().leases.clone()
}

/// As `serve` starts the triggers, with what `wiring` connects.
fn as_served(world: &FeedbackWorld, wiring: &FeedbackPipelineWiring) -> FeedbackTriggersWiring {
    let wiring = wiring.clone();
    FeedbackTriggersWiring {
        config_dir: world.config_dir.clone(),
        store_dir: wiring.store_dir,
        workspace_id: wiring.workspace_id,
        config: wiring.catalog,
        credentials: wiring.credentials,
        audit: None,
        leases: wiring.leases,
        holder: wiring.holder,
        logger: wiring.logger,
        orchestrator: wiring.orchestrator,
        admissions: Some(wiring.admissions),
        authorizer: wiring.authorizer,
        profile_digest: wiring.profile_digest,
        control: None,
        reads: None,
        sealed_verify_host: None,
    }
}

#[tokio::test(flavor = "local")]
async fn is_not_built_while_the_flag_is_off_and_serve_starts_nothing() {
    let _flags = only_features(&[]);
    let world = FeedbackWorld::new().await;
    let daemon = held_by(&world, "solo").await;
    // The daemon's own pipeline is told to be on; this one asks the flag.
    let unasked = FeedbackPipelineWiring {
        options: FeedbackPipelineOptions::default(),
        ..daemon.wiring.clone()
    };
    assert!(create_feedback_pipeline(unasked).is_none());
    let started = start_feedback_triggers(as_served(&world, &daemon.wiring)).await;
    assert!(started.unwrap().is_none());
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn holds_no_lease_and_does_nothing_while_no_repository_is_enrolled() {
    let _flags = only_features(&["feedback-triggers"]);
    let world = FeedbackWorld::new().await;
    let daemon = held_by(&world, "solo").await;
    let binding = daemon.binding().await;
    daemon.bindings.remove(BINDING_ID, binding.revision).await.unwrap();
    let cycle = daemon.pipeline.cycle().await.unwrap();
    assert!(matches!(cycle, FeedbackPipelineCycle::Idle), "{cycle:?}");
    assert_eq!(leases(&daemon).get(FEEDBACK_DISPATCH_LEASE).await.unwrap(), None);
    assert_eq!(daemon.lanes.list().await.unwrap(), []);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn takes_the_next_durable_lane_fence_on_each_holding_of_the_dispatch_lease() {
    let _flags = only_features(&["feedback-triggers"]);
    let world = FeedbackWorld::new().await;
    let first = held_by(&world, "first").await;
    assert!(first.leased);
    assert_eq!(first.stages().writer.fence, 1);
    first.cycle().await;
    assert_eq!(first.lanes.list().await.unwrap(), []);
    first.close().await;
    let second = held_by(&world, "second").await;
    assert_eq!(second.stages().writer.fence, 2);
    // The counter is in the store: a third process reads it there.
    second.close().await;
    let third = held_by(&world, "third").await;
    assert_eq!(third.stages().writer.fence, 3);
    third.close().await;
}

#[tokio::test(flavor = "local")]
async fn stands_by_holding_no_dispatch_lease_while_another_process_polls_the_store() {
    let _flags = only_features(&["feedback-triggers"]);
    let world = FeedbackWorld::new().await;
    let polling = held_by(&world, "polling").await;
    polling.intake.tick().await.unwrap();
    let leases = leases(&polling);
    let intake = leases.get(FEEDBACK_INTAKE_LEASE).await.unwrap();
    assert_eq!(intake.map(|lease| lease.holder).as_deref(), Some("polling"));
    // It gives up the dispatch lease, as it would once another daemon polls; the other still waits.
    polling.pipeline.close().await;
    let other = held_by(&world, "other").await;
    assert!(!other.leased);
    let cycle = other.pipeline.cycle().await.unwrap();
    assert!(matches!(cycle, FeedbackPipelineCycle::Standby), "{cycle:?}");
    assert_eq!(leases.get(FEEDBACK_DISPATCH_LEASE).await.unwrap(), None);
    other.close().await;
    polling.close().await;
}

#[tokio::test(flavor = "local")]
async fn keeps_one_comment_tag_key_in_the_auth_directory_owner_only_and_refuses_a_damaged_one() {
    let world = FeedbackWorld::new().await;
    let dir = world.auth_dir();
    let key = feedback_effect_key(&dir).await.unwrap();
    assert_eq!(key.len(), 32);
    assert_eq!(feedback_effect_key(&dir).await.unwrap(), key);
    let race = world.root.join("race");
    let race = race.to_str().unwrap();
    let (a, b) = tokio::join!(feedback_effect_key(race), feedback_effect_key(race));
    assert_eq!(a.unwrap(), b.unwrap());
    let file = Path::new(&dir).join("feedback-effect-key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    fs::write(&file, "short").unwrap();
    let damaged = feedback_effect_key(&dir).await.unwrap_err();
    assert!(damaged.is(ErrorCode::ConfigInvalid), "{damaged:?}");
}
