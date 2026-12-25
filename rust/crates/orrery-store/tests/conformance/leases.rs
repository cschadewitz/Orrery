//! The lease seam.

use futures_util::future::join_all;
use orrery_js::date;
use orrery_store::{Lease, LeaseRequest, with_ownership};
use pretty_assertions::assert_eq;

use super::*;

fn request(holder: &str) -> LeaseRequest {
    LeaseRequest {
        resource: "run:r".to_owned(),
        holder: holder.to_owned(),
        ttl_ms: None,
        note: None,
    }
}

fn holder(lease: Option<Lease>) -> Option<String> {
    lease.map(|lease| lease.holder)
}

pub async fn exactly_one_of_several_concurrent_holders_acquires_101<B: Backend>() {
    let backend = B::create();
    let handles = [backend.stores().leases, backend.stores().leases];
    let acquires = (0..6).map(|i| handles[i % 2].acquire(request(&format!("h{i}"))));
    let results = all(join_all(acquires).await);
    let winner = &results[0].holder;
    assert!(results.iter().all(|lease| lease.holder == *winner), "{results:?}");
}

pub async fn the_same_holder_re_acquires_by_refreshing_not_by_conflicting<B: Backend>() {
    let backend = B::create();
    let leases = backend.stores().leases;
    let first = leases.acquire(request("h")).await.unwrap();
    backend.clock().advance(1_000);
    let again = leases.acquire(request("h")).await.unwrap();
    assert_eq!((&*again.holder, &again.acquired_at), ("h", &first.acquired_at));
    let renewed = |lease: &Lease| date::parse(&lease.renewed_at).unwrap();
    assert!(renewed(&again) > renewed(&first));
}

pub async fn a_lapsed_holder_is_taken_over_and_fenced_out_of_every_write_267<B: Backend>() {
    let backend = B::create();
    let leases = backend.stores().leases;
    let short = LeaseRequest {
        ttl_ms: Some(1_000),
        ..request("old")
    };
    let stale = leases.acquire(short).await.unwrap();
    assert_eq!(leases.acquire(request("new")).await.unwrap().holder, "old");
    backend.clock().advance(1_000);
    let successor = backend.stores().leases.acquire(request("new")).await.unwrap();
    assert_eq!(successor.holder, "new");
    let mut wrote = false;
    let write = with_ownership(&*leases, &stale, async || {
        wrote = true;
        Ok(())
    });
    refused(write.await, ErrorCode::RunLeased);
    assert!(!wrote);
    assert_eq!(leases.renew(&stale).await.unwrap(), None);
    leases.release(&stale).await.unwrap();
    assert_eq!(holder(leases.get("run:r").await.unwrap()).as_deref(), Some("new"));
    let written = with_ownership(&*leases, &successor, async || Ok("written")).await;
    assert_eq!(written.unwrap(), "written");
}

pub async fn force_release_removes_whatever_holds_the_resource<B: Backend>() {
    let backend = B::create();
    let leases = backend.stores().leases;
    leases.acquire(request("h")).await.unwrap();
    assert_eq!(
        holder(leases.force_release("run:r").await.unwrap()).as_deref(),
        Some("h")
    );
    assert_eq!(leases.get("run:r").await.unwrap(), None);
    assert_eq!(leases.force_release("run:r").await.unwrap(), None);
}
