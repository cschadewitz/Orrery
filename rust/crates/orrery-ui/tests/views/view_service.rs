//! Not in the TypeScript's tests: what a promise gives for nothing there and the view service writes out.
//! A write queued behind another, a write whose caller went away, the hourly sweep, and a refusing guard.

use std::future::ready;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{ErrorCode, FakeClock, OrreryError, json};
use orrery_protocol::generated::agent_ui::{UI_VIEWS_LIST_PARAMS_SCHEMA, UI_VIEWS_SAVE_PARAMS_SCHEMA};
use orrery_protocol::{UI_VIEW_QUOTAS, UiViewsSaveParams};
use orrery_store::{InMemoryUiViewJournal, UiViewJournalOptions};
use orrery_ui::view_service::{UiViewOwnerQuotas, UiViewSaveOptions, UiViewService, UiViewServiceOptions};
use pretty_assertions::assert_eq;

use crate::support::*;

/// The params of a new view whose title says `n`.
fn numbered(n: i64) -> UiViewsSaveParams {
    let spec = titled(&format!("View {n} of many"));
    params(&UI_VIEWS_SAVE_PARAMS_SCHEMA, json!({ "spec": spec }))
}

async fn save(views: &UiViewService, n: i64) -> orrery_base::Result<orrery_protocol::UiViewsSaveResult> {
    let casey = as_person("casey");
    views
        .save(numbered(n), Some(&casey), UiViewSaveOptions::default())
        .await
}

/// How many views casey has.
async fn count(views: &UiViewService) -> usize {
    let every = params(&UI_VIEWS_LIST_PARAMS_SCHEMA, json!({}));
    let listed = views.list(every, Some(&as_person("casey").actor)).await;
    listed.unwrap().views.len()
}

#[test]
fn writes_that_come_together_run_one_at_a_time_in_the_order_they_came() {
    with_the_flag(async {
        let views = UiViewService::new(UiViewServiceOptions {
            quotas: UiViewOwnerQuotas {
                drafts: 2,
                ..UiViewOwnerQuotas::default()
            },
            ..UiViewServiceOptions::new(memory_journal())
        });
        // The third finds the two before it, and is refused though none was there when it was asked.
        let (one, two, three) = tokio::join!(save(&views, 1), save(&views, 2), save(&views, 3));
        assert!(one.unwrap().created && two.unwrap().created);
        rejects(
            three,
            "UI_VIEW_INVALID",
            json!({ "reason": "quota", "quota": "drafts" }),
        );
        assert_eq!(count(&views).await, 2);
    });
}

#[test]
fn a_write_whose_caller_went_away_is_finished_and_close_waits_for_it() {
    with_the_flag(async {
        let views = service();
        // Polled once, as far as its place in the queue, and dropped.
        tokio::select! {
            biased;
            _ = save(&views, 1) => panic!("saved at once"),
            () = ready(()) => {}
        }
        views.close().await;
        assert_eq!(count(&views).await, 1);
    });
}

#[test]
fn a_started_service_looks_for_expired_drafts_at_once_and_every_hour_until_it_is_closed() {
    const HOUR: Duration = Duration::from_secs(60 * 60);
    const SECOND: Duration = Duration::from_secs(1);
    let _on = orrery_model::features::only_features(&["agent-ui"]);
    orrery_testkit::local_paused(async {
        let clock = FakeClock::new();
        let journal = InMemoryUiViewJournal::new(UiViewJournalOptions {
            clock: Some(Rc::new(clock.clone())),
            ..UiViewJournalOptions::default()
        });
        let views = UiViewService::new(UiViewServiceOptions {
            clock: Rc::new(clock.clone()),
            ..UiViewServiceOptions::new(Rc::new(journal))
        });
        // A draft that nobody kept, and that is too old by now.
        let expired = async |n: i64| {
            save(&views, n).await.unwrap();
            clock.advance(UI_VIEW_QUOTAS.draft_days * 24 * 60 * 60 * 1000);
        };
        expired(1).await;
        views.start();
        orrery_testkit::settle().await;
        assert_eq!(count(&views).await, 0);
        for n in 2..=3 {
            expired(n).await;
            tokio::time::sleep(HOUR - SECOND).await;
            assert_eq!(count(&views).await, 1);
            tokio::time::sleep(SECOND).await;
            orrery_testkit::settle().await;
            assert_eq!(count(&views).await, 0);
        }
        expired(4).await;
        views.close().await;
        tokio::time::sleep(3 * HOUR).await;
        assert_eq!(count(&views).await, 1);
    });
}

#[test]
fn a_guard_that_refuses_leaves_the_view_as_it_was() {
    with_the_flag(async {
        let journal = memory_journal();
        let views = service_over(&journal);
        let view_id = save(&views, 1).await.unwrap().view.id;
        let second = json!({ "spec": titled("Second"), "viewId": view_id, "expectedRevision": 1 });
        let refusing = UiViewSaveOptions {
            guard: Some(Rc::new(|| {
                Err(OrreryError::new(ErrorCode::NotSupported, "the caller was revoked"))
            })),
        };
        let second = params(&UI_VIEWS_SAVE_PARAMS_SCHEMA, second);
        let saved = views.save(second, Some(&as_proposer("casey")), refusing).await;
        assert_eq!(saved.err().unwrap().message(), "the caller was revoked");
        assert_eq!(journal.read(&view_id).await.unwrap().len(), 1);
        let [view] = &views
            .list(
                params(&UI_VIEWS_LIST_PARAMS_SCHEMA, json!({})),
                Some(&as_person("casey").actor),
            )
            .await
            .unwrap()
            .views[..]
        else {
            panic!("one view");
        };
        assert_eq!((view.latest_revision, &*view.title), (1, "View 1 of many"));
    });
}
