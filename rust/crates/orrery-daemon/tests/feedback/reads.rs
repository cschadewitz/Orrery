//! The trigger reads `serve` answers with the flag on (#2152): `triggers.list` and `triggers.get` over the
//! stores the production pipeline writes, read without writing, with the poller's health and the
//! pipeline's changes.
//!
//! From packages/cli/test/feedback-reads-2152.test.ts, its case on a whole daemon; the others are in
//! orrery-triggers.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use orrery_base::{Json, json};
use orrery_core::features::only_features;
use orrery_js::json::{from_value, to_value};
use orrery_protocol::generated::{RunSummaryView, TriggersChangedParamsKind, TriggersGetParams, TriggersListParams};
use orrery_testkit::assert_includes;
use orrery_triggers::publish::publication::feedback_effect_ids;
use orrery_triggers::triggers_model::TriggersModel;
use pretty_assertions::assert_eq;

use crate::daemon::{FeedbackDaemon, FeedbackDaemonOptions};
use crate::world::{BINDING_ID, FeedbackWorld};

/// Every file under `dir` with its size and modification time: what a write would change.
pub fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let is = entry.metadata().unwrap();
            if is.is_dir() {
                dirs.push(entry.path());
            } else if is.is_file() {
                files.insert(entry.path(), (is.len(), is.modified().unwrap()));
            }
        }
    }
    files
}

/// A run as a list shows it.
fn run_view(id: &str) -> RunSummaryView {
    let run = json!({
        "id": id,
        "name": "address-feedback",
        "workflowId": "address-feedback",
        "workflowVersion": "1",
        "status": "succeeded",
        "createdAt": "2026-01-01T00:00:00.000Z",
    });
    from_value(run).unwrap()
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "local")]
async fn shows_a_held_lane_with_its_batch_run_and_effects_from_the_stores_and_writes_nothing() {
    let _flags = only_features(&["feedback-triggers"]);
    let world = FeedbackWorld::new().await;
    let options = FeedbackDaemonOptions {
        fence: Some(1),
        ..FeedbackDaemonOptions::default()
    };
    let daemon = FeedbackDaemon::open(&world, options).await;
    daemon.cycle().await;
    world.review("CHANGES_REQUESTED", "", &[]);
    let cycled = daemon.cycle().await;
    let batch_id = &cycled.batches()[0].batch_id;
    let runs = daemon.runs().await;
    let run_id = &runs[0].id;

    let before = snapshot(Path::new(&world.config_dir));
    let model = TriggersModel::new(daemon.reads.source(), None);
    let listed = model.list(&TriggersListParams::default()).await.unwrap();
    assert_includes(
        &listed.triggers,
        json!([{
            "bindingId": BINDING_ID,
            "state": "enabled",
            "events": { "accepted": 1 },
            "source": { "state": "healthy" },
        }]),
    );
    assert_eq!(to_value(&listed.triggers[0].lanes), json!({ "held": 1 }));
    let params: TriggersGetParams = from_value(json!({ "bindingId": BINDING_ID, "laneStates": ["held"] })).unwrap();
    let detail = model.get(&params).await.unwrap().trigger;
    let ids = feedback_effect_ids(batch_id);
    assert_includes(
        &detail.lane_views,
        json!([{
            "prNumber": world.pr_number,
            "state": "held",
            "reason": "verify-provisional",
            "batches": [{
                "batchId": batch_id,
                "dispatch": { "runId": run_id },
                "effects": [
                    {
                        "effectId": ids.push,
                        "kind": "push",
                        "outcome": { "outcome": "held", "reason": "verify-provisional" },
                    },
                    { "effectId": ids.comment, "kind": "comment", "outcome": { "outcome": "success" } },
                ],
            }],
        }]),
    );
    // A run is a trigger's only when a dispatch intent recorded it as its admitted run.
    let mut runs = [run_id, "run-unrelated"].map(run_view);
    model.with_triggers(&mut runs).await.unwrap();
    let trigger = json!({
        "bindingId": BINDING_ID,
        "repositoryId": world.repository_id,
        "prNumber": world.pr_number,
        "batchId": batch_id,
    });
    let [admitted, unrelated] = runs.map(|run| to_value(&run.trigger));
    assert_eq!((admitted, unrelated), (trigger, Json::Null));
    // The pipeline said which pull request's lane it moved.
    let is_lane = |kind| matches!(kind, TriggersChangedParamsKind::Lane);
    let announced = daemon.changes.borrow().iter().any(|change| {
        change.binding_id == BINDING_ID && is_lane(change.kind) && change.pr_number == Some(world.pr_number)
    });
    assert!(announced, "{:?}", daemon.changes.borrow());
    // Reader paths never write.
    assert_eq!(snapshot(Path::new(&world.config_dir)), before);
    daemon.close().await;
}
