//! The claim seam.

use std::cell::Cell;

use futures_util::future::join_all;
use orrery_base::Work;
use orrery_store::WorkItemClaim;
use pretty_assertions::assert_eq;

use super::*;

fn claim(run_id: &str) -> WorkItemClaim {
    WorkItemClaim {
        work_item_id: "wi_1".to_owned(),
        run_id: run_id.to_owned(),
        branch: "b".to_owned(),
        step_run_id: None,
        at: "2026-01-01T00:00:00.000Z".to_owned(),
    }
}

pub async fn exactly_one_of_several_concurrent_claimants_wins_and_every_one_is_told_who<B: Backend>() {
    let backend = B::create();
    let handles = [backend.stores().claims, backend.stores().claims];
    let claims = (0..6).map(|i| handles[i % 2].claim(claim(&format!("run_{i}"))));
    let results = all(join_all(claims).await);
    let winner = &results[0].run_id;
    assert!(results.iter().all(|result| result.run_id == *winner), "{results:?}");
    let held = backend.stores().claims.get("wi_1").await.unwrap().unwrap();
    assert_eq!(held.run_id, *winner);
}

pub async fn a_retried_claim_by_the_same_owner_is_idempotent<B: Backend>() {
    let backend = B::create();
    let claims = backend.stores().claims;
    let first = claims.claim(claim("run_a")).await.unwrap();
    assert_eq!(claims.claim(claim("run_a")).await.unwrap(), first);
    assert_eq!(claims.list().await.unwrap(), [first]);
}

pub async fn a_non_owner_cannot_release_the_owner_can_and_the_item_is_free_again<B: Backend>() {
    let backend = B::create();
    let claims = backend.stores().claims;
    claims.claim(claim("run_a")).await.unwrap();
    let fenced = Cell::new(false);
    let fence: Work<'_> = Box::new(|| {
        fenced.set(true);
        Box::pin(async { Ok(()) })
    });
    claims.release("wi_1", "run_b", Some(fence)).await.unwrap();
    assert!(!fenced.get());
    assert_eq!(claims.get("wi_1").await.unwrap(), Some(claim("run_a")));
    claims.release("wi_1", "run_a", None).await.unwrap();
    assert_eq!(claims.get("wi_1").await.unwrap(), None);
    assert_eq!(claims.claim(claim("run_b")).await.unwrap().run_id, "run_b");
}
