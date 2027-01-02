//! From packages/store/test/private-listing-408.test.ts. Readers of the public log, and writers that look
//! for a record to authenticate, take no list of every record (#408).

use std::rc::Rc;
use std::sync::atomic::Ordering;

use orrery_base::json;
use orrery_store::{
    EventRange, EventStore as _, ExecutionObserveLimits, ExecutionStore as _, InMemoryEventStore, ProtectedEventStore,
    observe,
};
use orrery_sys::fs::sync as fs;
use pretty_assertions::assert_eq;

use crate::protected_fixture::*;
use crate::support::{at, count, names_in};

/// A run whose payload `sealed` names one overlay.
async fn sealed() -> Protected {
    let own = Protected::empty();
    own.store.put_inputs(inputs("run")).await.unwrap();
    own.store
        .add_sensitivity("run", sensitivity("next", "next-secret"))
        .await
        .unwrap();
    payload(&own, "sealed").await.unwrap();
    own
}

async fn payload(own: &Protected, name: &str) -> orrery_base::Result<()> {
    let input = vars_set("run", json!({ "secret": SECRET }));
    own.store.put_payload(name, input).await
}

async fn check(own: &Protected) -> orrery_base::Result<()> {
    own.store.check_payload("run", "sealed", "vars.set").await
}

#[tokio::test(flavor = "local")]
async fn checks_a_payload_its_inputs_and_its_sealed_overlays_without_a_list_of_every_record() {
    let own = sealed().await;
    let (lists, _guard) = count("scandir", at(&own.dir()));
    check(&own).await.unwrap();
    assert!(own.store.has_inputs("run").await.unwrap());
    assert!(!own.store.has_inputs("another").await.unwrap());
    refused(own.store.check_payload("another", "sealed", "vars.set").await, INVALID);
    refused(own.store.check_payload("run", "sealed", "run.started").await, INVALID);
    refused(own.store.check_payload("run", "missing", "vars.set").await, UNREADABLE);
    assert_eq!(lists.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "local")]
async fn refuses_what_is_changed_or_gone() {
    let own = sealed().await;
    let files = [
        own.path("sealed.payload.json"),
        own.path("run.inputs.json"),
        own.overlay(),
        own.path(KEY),
    ];
    for file in files {
        let bytes = fs::read_file(&file).unwrap();
        flip(&file, bytes.len() / 2);
        check(&own).await.expect_err(&file);
        fs::write_file(&file, &bytes).unwrap();
        check(&own).await.unwrap();
        fs::unlink(&file).unwrap();
        check(&own).await.expect_err(&file);
        fs::write_file(&file, &bytes).unwrap();
        #[cfg(unix)]
        fs::chmod(&file, 0o600).unwrap();
    }
}

#[tokio::test(flavor = "local")]
async fn leaves_an_overlay_that_no_payload_names_to_those_who_read_or_write_the_secrets() {
    let own = sealed().await;
    let first = own.overlay();
    own.store
        .add_sensitivity("run", sensitivity("late", "late-secret"))
        .await
        .unwrap();
    let late = names_in(&own.dir())
        .into_iter()
        .map(|name| own.path(&name))
        .find(|path| path.contains(".sensitivity.") && *path != first)
        .unwrap();
    fs::write_file(late, "not a record").unwrap();
    check(&own).await.unwrap();
    refused(own.store.get_inputs("run").await, UNREADABLE);
    refused(own.store.get_payload("run", "sealed", "vars.set").await, UNREADABLE);
    refused(payload(&own, "next").await, UNREADABLE);
}

#[tokio::test(flavor = "local")]
async fn still_vouches_for_which_overlays_there_are_in_an_observation() {
    let own = sealed().await;
    let observer = own.store.observer().unwrap();
    let limits = ExecutionObserveLimits { max_records: 32 };
    let ((), observed) = observe(observer, async || check(&own).await, limits).await.unwrap();
    observed.verify_unchanged().await.unwrap();
    own.store
        .add_sensitivity("run", sensitivity("late", "late-secret"))
        .await
        .unwrap();
    refused(observed.verify_unchanged().await, UNREADABLE);
}

#[tokio::test(flavor = "local")]
async fn reads_a_runs_public_log_without_a_list_of_every_record() {
    let own = sealed().await;
    let public = Rc::new(InMemoryEventStore::default());
    let events = ProtectedEventStore::new(public, Rc::new(own.store.clone()), None);
    let input = vars_set("run", json!({ "secret": SECRET }));
    events.append(input).await.unwrap();
    let (lists, _guard) = count("scandir", at(&own.dir()));
    events.read("run").await.unwrap();
    events.read_range("run", EventRange::default()).await.unwrap();
    assert_eq!(lists.load(Ordering::SeqCst), 0);
    fs::unlink(own.overlay()).unwrap();
    refused(events.read("run").await, INVALID);
}

#[tokio::test(flavor = "local")]
async fn authenticates_the_record_it_wrote_last_before_it_writes_and_another_where_that_one_is_gone() {
    let own = sealed().await;
    let write = async |id: &str| own.store.put_generation(id, json!({ "id": id })).await;
    let (lists, _guard) = count("scandir", at(&own.dir()));
    let listed = || lists.swap(0, Ordering::SeqCst);
    write("one").await.unwrap();
    write("two").await.unwrap();
    assert_eq!(listed(), 0);
    // One that does not vouch for the key is no reason to trust the key, nor to refuse it.
    fs::write_file(own.path("two.generation.json"), "no longer a record").unwrap();
    write("three").await.unwrap();
    assert_eq!(listed(), 1);
    fs::unlink(own.path("three.generation.json")).unwrap();
    write("four").await.unwrap();
    assert_eq!(listed(), 1);

    let key = fs::read_file(own.path(KEY)).unwrap();
    flip(&own.path(KEY), 0);
    write("five").await.unwrap_err();
    fs::unlink(own.path("four.generation.json")).unwrap();
    write("five").await.unwrap_err();
    fs::write_file(own.path(KEY), key).unwrap();
    write("five").await.unwrap();
}
