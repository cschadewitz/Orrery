//! The compare-and-set that stops two dispatchers from launching the same work item.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use futures_util::future::join_all;
use orrery_base::Promise;
use orrery_store::{ClaimStore, FileClaimStore, InMemoryClaimStore, WorkItemClaim, owns_claim};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, names_in};

fn claim(work_item_id: &str, run_id: &str) -> WorkItemClaim {
    claim_by(work_item_id, run_id, "b")
}

fn claim_by(work_item_id: &str, run_id: &str, branch: &str) -> WorkItemClaim {
    WorkItemClaim {
        work_item_id: work_item_id.to_owned(),
        run_id: run_id.to_owned(),
        branch: branch.to_owned(),
        step_run_id: Some("step_1".to_owned()),
        at: "2026-01-01T00:00:00.000Z".to_owned(),
    }
}

async fn on_each(check: impl AsyncFn(Rc<dyn ClaimStore>)) {
    let dir = TempDir::new();
    check(Rc::new(InMemoryClaimStore::new())).await;
    check(Rc::new(FileClaimStore::new(dir.path()))).await;
}

async fn holder(store: &dyn ClaimStore, work_item_id: &str) -> Option<String> {
    store.get(work_item_id).await.unwrap().map(|held| held.run_id)
}

#[tokio::test(flavor = "local")]
async fn a_successor_cannot_acquire_while_release_repairs_the_projection() {
    on_each(async |store| {
        store.claim(claim("wi_1", "run_a")).await.unwrap();
        let (entered, enter) = Promise::with_resolver();
        let (barrier, finish) = Promise::with_resolver();
        let releasing = tokio::task::spawn_local({
            let store = store.clone();
            async move {
                let repair = Box::new(move || -> orrery_base::LocalBoxFuture<'static, _> {
                    Box::pin(async move {
                        enter.resolve(());
                        barrier.await;
                        Ok(())
                    })
                });
                store.release("wi_1", "run_a", Some(repair)).await
            }
        });
        entered.await;
        let successor = tokio::task::spawn_local({
            let store = store.clone();
            async move { store.claim(claim("wi_1", "run_b")).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!successor.is_finished());
        assert_eq!(holder(&*store, "wi_1").await.unwrap(), "run_a");
        finish.resolve(());
        releasing.await.unwrap().unwrap();
        assert_eq!(successor.await.unwrap().unwrap().run_id, "run_b");
        let stale_callback = Cell::new(false);
        let stale = Box::new(|| -> orrery_base::LocalBoxFuture<'_, _> {
            stale_callback.set(true);
            Box::pin(async { Ok(()) })
        });
        store.release("wi_1", "run_a", Some(stale)).await.unwrap();
        assert!(!stale_callback.get());
        assert_eq!(holder(&*store, "wi_1").await.unwrap(), "run_b");
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn a_failed_repair_keeps_the_claim() {
    on_each(async |store| {
        store.claim(claim("wi_1", "run_a")).await.unwrap();
        let failing = Box::new(|| -> orrery_base::LocalBoxFuture<'_, _> {
            Box::pin(async { Err(orrery_base::OrreryError::plain("no repair")) })
        });
        let released = store.release("wi_1", "run_a", Some(failing)).await;
        assert_eq!(released.unwrap_err().message(), "no repair");
        assert_eq!(holder(&*store, "wi_1").await.unwrap(), "run_a");
        store.release("wi_1", "run_a", None).await.unwrap();
        assert_eq!(holder(&*store, "wi_1").await, None);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn the_first_claim_wins_and_later_ones_see_the_incumbent() {
    on_each(async |store| {
        assert_eq!(store.get("wi_1").await.unwrap(), None);
        let first = store.claim(claim("wi_1", "run_a")).await.unwrap();
        assert!(owns_claim(&first, "run_a", "b"));

        let second = store.claim(claim_by("wi_1", "run_z", "other")).await.unwrap();
        assert_eq!(second.run_id, "run_a");
        assert!(!owns_claim(&second, "run_z", "other"));
        assert_eq!(store.get("wi_1").await.unwrap(), Some(claim("wi_1", "run_a")));
        // A different item is unaffected.
        let other = store.claim(claim("wi_2", "run_z")).await.unwrap();
        assert!(owns_claim(&other, "run_z", "b"));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn the_owner_re_claims_its_own_item_a_sibling_branch_of_the_same_run_does_not() {
    on_each(async |store| {
        store.claim(claim_by("wi_1", "run_a", "api")).await.unwrap();
        // Same run, same branch: a re-attempted or resumed step must still own what it launched.
        let again = store.claim(claim_by("wi_1", "run_a", "api")).await.unwrap();
        assert!(owns_claim(&again, "run_a", "api"));
        // Same run, second branch bound to the same item: still one launch only.
        let sibling = store.claim(claim_by("wi_1", "run_a", "ui")).await.unwrap();
        assert!(!owns_claim(&sibling, "run_a", "ui"));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn release_only_drops_the_holders_own_claim() {
    on_each(async |store| {
        store.claim(claim("wi_1", "run_a")).await.unwrap();
        store.release("wi_1", "run_other", None).await.unwrap();
        assert_eq!(holder(&*store, "wi_1").await.unwrap(), "run_a");
        store.release("wi_1", "run_a", None).await.unwrap();
        assert_eq!(store.get("wi_1").await.unwrap(), None);
        // Released items are claimable again, and releasing an unclaimed item is a no-op.
        store.release("wi_1", "run_a", None).await.unwrap();
        let next = store.claim(claim("wi_1", "run_b")).await.unwrap();
        assert!(owns_claim(&next, "run_b", "b"));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn list_shows_every_held_claim_and_nothing_once_released() {
    on_each(async |store| {
        assert_eq!(store.list().await.unwrap(), []);
        store.claim(claim_by("wi_1", "run_a", "api")).await.unwrap();
        store.claim(claim_by("wi_2", "run_b", "ui")).await.unwrap();
        // Loses; not a second entry.
        store.claim(claim_by("wi_2", "run_c", "ui")).await.unwrap();
        let mut listed = store.list().await.unwrap();
        listed.sort_by(|a, b| a.work_item_id.cmp(&b.work_item_id));
        assert_eq!(
            listed,
            [claim_by("wi_1", "run_a", "api"), claim_by("wi_2", "run_b", "ui")]
        );
        store.release("wi_1", "run_a", None).await.unwrap();
        assert_eq!(store.list().await.unwrap(), [claim_by("wi_2", "run_b", "ui")]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn concurrent_claims_on_one_item_elect_a_single_owner() {
    on_each(async |store| {
        let runs = ["run_a", "run_b", "run_c", "run_d", "run_e"];
        let held: Vec<_> = join_all(runs.map(|run| store.claim(claim("wi_1", run))))
            .await
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(held.iter().map(|own| &own.run_id).collect::<HashSet<_>>().len(), 1);
        let owners = runs.iter().zip(&held).filter(|(run, held)| owns_claim(held, run, "b"));
        assert_eq!(owners.count(), 1);
        assert_eq!(holder(&*store, "wi_1").await.as_ref(), Some(&held[0].run_id));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn file_store_leaves_no_temporary_files_behind_and_survives_a_restart() {
    let dir = TempDir::new();
    let store = FileClaimStore::new(dir.path());
    let claims = [claim("wi_1", "run_a"), claim("wi_1", "run_b"), claim("wi_2", "run_b")];
    for claimed in join_all(claims.map(|claim| store.claim(claim))).await {
        claimed.unwrap();
    }
    assert_eq!(names_in(&dir.join("claims")), ["wi_1.json", "wi_2.json"]);
    // A second process over the same directory reads the claims, it does not re-elect.
    let restarted = FileClaimStore::new(dir.path());
    let owner = holder(&restarted, "wi_1").await.unwrap();
    assert_eq!(restarted.claim(claim("wi_1", "run_c")).await.unwrap().run_id, owner);
}

#[tokio::test(flavor = "local")]
async fn file_store_keeps_ids_inside_the_claims_directory() {
    let dir = TempDir::new();
    let store = FileClaimStore::new(dir.path());
    store.claim(claim("../escape", "run_a")).await.unwrap();
    assert_eq!(names_in(&dir.join("claims")), ["..%2Fescape.json"]);
    assert_eq!(holder(&store, "../escape").await.unwrap(), "run_a");
}
