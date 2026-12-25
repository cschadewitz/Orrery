//! `plan.changed`: what a subscriber of the running daemon hears of a plan's journal.
//!
//! From packages/daemon/test/plan-methods.test.ts, its case about `plan.changed`.

use orrery_base::json;
use orrery_model::{PlanOrigin, PlanOriginKind, RiskStatus};
use orrery_plan::RiskChanges;
use orrery_plan::fixture::PlanFixture;
use orrery_server::{DaemonOptions, start_daemon};
use pretty_assertions::assert_eq;

use crate::support::{Client, Feed, loopback, run, sources};

#[test]
fn reaches_a_store_wide_subscriber_after_a_write_and_never_a_run_scoped_one() {
    run(async {
        let fixture = PlanFixture::new().await;
        let mut sources = sources();
        sources.source = Some(Feed::new());
        sources.plan_changes = Some(fixture.stores.plan.journal.clone());
        let daemon = start_daemon(DaemonOptions::new(sources, loopback())).await.unwrap();
        let mut client = Client::open(&daemon).await;
        let (wide, _) = client.subscribe(json!({ "methods": ["plan.changed"] })).await;
        client.subscribe(json!({ "runId": "run-metrics" })).await;

        let accepted = RiskChanges {
            status: Some(RiskStatus::Accepted),
            ..RiskChanges::default()
        };
        fixture
            .plan
            .update_risk(
                &fixture.plan_id,
                "key-leak",
                accepted,
                &PlanOrigin::new(PlanOriginKind::Human),
            )
            .await
            .unwrap();
        // The answer comes after every frame that was sent before it.
        client.call("hello", json!({})).await;

        // One frame per journal entry, all on the store-wide subscription.
        let written = fixture.stores.plan.journal.read(&fixture.plan_id).await.unwrap();
        let entry = written.last().unwrap();
        assert_eq!(entry.event_type().as_str(), "risk.updated");
        // No `runId`: a plan outlives every run in it, so there is none to scope it to.
        assert_eq!(
            client.notifications,
            [json!({
                "kind": "notification",
                "method": "plan.changed",
                "params": {
                    "subscriptionId": wide,
                    "planId": fixture.plan_id,
                    "kinds": ["risks", "schedule", "journal"],
                    "seq": entry.seq,
                    "at": entry.at,
                },
            })]
        );
        daemon.close().await.unwrap();
    });
}
