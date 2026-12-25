//! The document seam.

use std::cell::Cell;
use std::collections::BTreeSet;

use futures_util::future::join_all;
use futures_util::join;
use orrery_store::{
    ConditionalWriteResult, DocumentQuery, VersionedDocument, VersionedDocumentStore, as_versioned_document_store,
    compare_ids, query_documents,
};
use pretty_assertions::{assert_eq, assert_ne};

use super::*;

fn ids(docs: &[Doc]) -> Vec<&str> {
    docs.iter().map(Doc::id).collect()
}

/// The collection with versions; `None` once a backend without them has refused.
fn versioned<B: Backend>(backend: &B) -> Option<Rc<dyn VersionedDocumentStore<Doc>>> {
    let versioned = as_versioned_document_store(backend.docs());
    if offers::<B>(StoreCapability::DocumentVersioned) {
        return Some(versioned.unwrap());
    }
    refused(versioned.map(|_| ()), ErrorCode::NotSupported);
    None
}

async fn version_of(store: &dyn VersionedDocumentStore<Doc>, id: &str) -> String {
    store.get_versioned(id).await.unwrap().unwrap().version
}

/// The version a write that took place committed.
#[track_caller]
fn written(result: Result<ConditionalWriteResult<Doc>>) -> String {
    match result.unwrap() {
        ConditionalWriteResult::Written(Some(version)) => version,
        other => panic!("{other:?}"),
    }
}

/// What a write that lost found in its place.
#[track_caller]
fn lost_to(result: Result<ConditionalWriteResult<Doc>>) -> Option<VersionedDocument<Doc>> {
    match result.unwrap() {
        ConditionalWriteResult::Conflict { current } => current,
        ConditionalWriteResult::Written(_) => panic!("the write took place"),
    }
}

pub async fn creates_reads_replaces_lists_and_deletes<B: Backend>() {
    let backend = B::create();
    let a = backend.docs();
    assert_eq!(a.get("x").await.unwrap(), None);
    a.put(doc("x", "a", 1)).await.unwrap();
    a.put(doc("y", "b", 2)).await.unwrap();
    assert_eq!(a.get("x").await.unwrap(), Some(doc("x", "a", 1)));
    a.put(doc("x", "a", 3)).await.unwrap();
    assert_eq!(a.get("x").await.unwrap().unwrap().n, 3);
    assert_eq!(ids(&a.list().await.unwrap()), ["x", "y"]);
    a.delete("x").await.unwrap();
    a.delete("never-existed").await.unwrap();
    assert_eq!(a.get("x").await.unwrap(), None);
    assert_eq!(ids(&a.list().await.unwrap()), ["y"]);
}

pub async fn an_acknowledged_write_is_visible_through_another_handle<B: Backend>() {
    let backend = B::create();
    let docs = vec![doc("p", "a", 0), doc("q", "a", 0)];
    backend.docs().put_many(docs.clone()).await.unwrap();
    assert_eq!(backend.docs().list().await.unwrap(), docs);
}

/// A key order and a field left out are not things a typed document can differ in, so those two parts of
/// the TypeScript are in the tests of `document_version`.
pub async fn versions_follow_content_stable_across_handles_and_new_on_change<B: Backend>() {
    let backend = B::create();
    let Some(a) = versioned(&backend) else { return };
    a.put(doc("x", "a", 1)).await.unwrap();
    let first = version_of(&*a, "x").await;
    assert!(!first.is_empty());
    let other = versioned(&backend).unwrap();
    assert_eq!(version_of(&*other, "x").await, first);
    a.put(doc("x", "a", 1)).await.unwrap();
    assert_eq!(version_of(&*a, "x").await, first);
    a.put(doc("x", "a", 2)).await.unwrap();
    assert_ne!(version_of(&*a, "x").await, first);
    assert_eq!(a.get_versioned("missing").await.unwrap(), None);
    // A write reports the version its next read will see.
    let wrote = written(a.put_if_version(doc("y", "a", 1), None).await);
    assert_eq!(version_of(&*other, "y").await, wrote);
}

pub async fn create_if_absent_succeeds_once_and_a_second_create_sees_the_winner<B: Backend>() {
    let backend = B::create();
    let Some(a) = versioned(&backend) else { return };
    let version = written(a.put_if_version(doc("x", "first", 0), None).await);
    let winner = VersionedDocument {
        doc: doc("x", "first", 0),
        version,
    };
    assert_eq!(
        lost_to(a.put_if_version(doc("x", "second", 0), None).await),
        Some(winner)
    );
    assert_eq!(a.get("x").await.unwrap().unwrap().owner, "first");
}

pub async fn of_two_concurrent_compare_and_swaps_on_one_version_exactly_one_succeeds<B: Backend>() {
    let backend = B::create();
    let Some(a) = versioned(&backend) else { return };
    a.put(doc("x", "base", 0)).await.unwrap();
    let base = version_of(&*a, "x").await;
    let other = || versioned(&backend).unwrap();
    let writers = [a.clone(), other(), other(), a];
    let writes = writers.iter().enumerate().map(|(i, writer)| {
        let doc = doc("x", &format!("w{i}"), 0);
        writer.put_if_version(doc, Some(&base))
    });
    let results = all(join_all(writes).await);
    let winners: Vec<_> = (0..results.len()).filter(|i| results[*i].ok()).collect();
    assert_eq!(winners.len(), 1);
    let stored = other().get("x").await.unwrap();
    assert_eq!(stored.as_ref().unwrap().owner, format!("w{}", winners[0]));
    for result in results.into_iter().filter(|result| !result.ok()) {
        assert_eq!(lost_to(Ok(result)).map(|current| current.doc), stored);
    }
}

/// One winner is what state-changing writes get.
pub async fn a_no_op_write_does_not_consume_the_version<B: Backend>() {
    let backend = B::create();
    let Some(a) = versioned(&backend) else { return };
    let base = written(a.put_if_version(doc("x", "a", 1), None).await);
    // Writing back exactly what is stored changes nothing, so the version holds and both succeed.
    for _ in 0..2 {
        assert_eq!(written(a.put_if_version(doc("x", "a", 1), Some(&base)).await), base);
    }
    // The first state-changing write consumes it.
    assert!(a.put_if_version(doc("x", "a", 2), Some(&base)).await.unwrap().ok());
    assert!(!a.put_if_version(doc("x", "a", 3), Some(&base)).await.unwrap().ok());
}

pub async fn a_stale_version_cannot_update_or_delete_and_the_current_one_can<B: Backend>() {
    let backend = B::create();
    let Some(a) = versioned(&backend) else { return };
    let v1 = written(a.put_if_version(doc("x", "a", 1), None).await);
    let v2 = written(a.put_if_version(doc("x", "a", 2), Some(&v1)).await);
    assert!(!a.put_if_version(doc("x", "a", 9), Some(&v1)).await.unwrap().ok());
    assert!(!a.delete_if_version("x", &v1).await.unwrap().ok());
    assert_eq!(a.get("x").await.unwrap().unwrap().n, 2);
    let deleted = a.delete_if_version("x", &v2).await.unwrap();
    assert_eq!(deleted, ConditionalWriteResult::Written(None));
    assert_eq!(a.get("x").await.unwrap(), None);
    // Deleting what is already gone is a conflict that reports absence, not an error.
    assert_eq!(lost_to(a.delete_if_version("x", &v2).await), None);
}

pub async fn a_duplicate_conditional_request_is_detectable_and_a_rebased_retry_succeeds<B: Backend>() {
    let backend = B::create();
    let Some(a) = versioned(&backend) else { return };
    let base = written(a.put_if_version(doc("x", "a", 1), None).await);
    let applied = written(a.put_if_version(doc("x", "a", 2), Some(&base)).await);
    // The same request delivered twice: it loses, and what it loses to is its own write.
    let duplicate = lost_to(a.put_if_version(doc("x", "a", 2), Some(&base)).await);
    assert_eq!(duplicate.unwrap().version, applied);
    // A writer that lost rebases on the reported current version and retries.
    let current = lost_to(a.put_if_version(doc("x", "b", 3), Some(&base)).await).unwrap();
    written(a.put_if_version(doc("x", "b", 3), Some(&current.version)).await);
    assert_eq!(a.get("x").await.unwrap().unwrap().owner, "b");
}

pub async fn put_cas_and_delete_queued_together_on_one_handle_resolve_in_call_order<B: Backend>() {
    let backend = B::create();
    let Some(a) = versioned(&backend) else { return };
    a.put_many(vec![doc("x", "a", 0), doc("y", "a", 0)]).await.unwrap();
    let (x0, y0) = (version_of(&*a, "x").await, version_of(&*a, "y").await);
    let (put_x, cas_x, delete_y, put_y, cas_y, delete_x) = join!(
        a.put(doc("x", "a", 1)),
        a.put_if_version(doc("x", "a", 2), Some(&x0)),
        a.delete_if_version("y", &y0),
        a.put(doc("y", "b", 5)),
        a.put_if_version(doc("y", "c", 6), Some(&y0)),
        a.delete("x"),
    );
    put_x.and(put_y).and(delete_x).unwrap();
    // The CAS on x expected x@0 but follows put(x@1) in call order, so it loses to it.
    assert_eq!(lost_to(cas_x).unwrap().doc, doc("x", "a", 1));
    assert_eq!(delete_y.unwrap(), ConditionalWriteResult::Written(None));
    // y was deleted then re-put: the stale y0 no longer matches.
    assert_eq!(lost_to(cas_y).unwrap().doc, doc("y", "b", 5));
    let reader = backend.docs();
    assert_eq!(reader.get("x").await.unwrap(), None);
    assert_eq!(reader.get("y").await.unwrap(), Some(doc("y", "b", 5)));
}

/// A document that goes in is the store's from then on, so only the ones that come back out are left to
/// change.
pub async fn owns_its_documents_mutating_a_returned_one_changes_neither_the_store_nor_a_version<B: Backend>() {
    let backend = B::create();
    let Some(a) = versioned(&backend) else { return };
    a.put(doc("x", "a", 1)).await.unwrap();
    let base = a.get_versioned("x").await.unwrap().unwrap();
    assert_eq!(base.doc, doc("x", "a", 1));

    // Every way a document comes back out, mutated in place.
    let spoil = |mut doc: Doc| doc.tags.push("mine".to_owned());
    spoil(a.get("x").await.unwrap().unwrap());
    a.list().await.unwrap().into_iter().for_each(spoil);
    spoil(base.doc.clone());
    let all = DocumentQuery::default();
    a.query(all).await.unwrap().items.into_iter().for_each(spoil);
    let lost = lost_to(a.put_if_version(doc("x", "z", 0), Some("not-the-version")).await);
    spoil(lost.unwrap().doc);

    for reader in [a.clone(), versioned(&backend).unwrap()] {
        assert_eq!(reader.get_versioned("x").await.unwrap().as_ref(), Some(&base));
    }
    // The version the caller holds still wins the next CAS: nothing moved it without a write.
    written(a.put_if_version(doc("x", "a", 2), Some(&base.version)).await);
}

pub async fn unconditional_writes_from_several_handles_are_never_lost_196<B: Backend>() {
    let backend = B::create();
    let handles = [backend.docs(), backend.docs(), backend.docs()];
    let writes = (0..30).map(|i| handles[i % 3].put(doc(&format!("d{i:02}"), "a", 0)));
    all(join_all(writes).await);
    assert_eq!(backend.docs().list().await.unwrap().len(), 30);
}

pub async fn typed_queries_filter_on_fields_and_paginate_deterministically_by_id<B: Backend>() {
    let backend = B::create();
    let a = backend.docs();
    let written = ["k", "b", "B", "a10", "a2", "z", "m", "é"];
    let owner = |i: usize| if i % 2 == 1 { "odd" } else { "even" };
    let docs = written.iter().enumerate().map(|(i, id)| doc(id, owner(i), i as i64));
    a.put_many(docs.collect()).await.unwrap();
    let mut in_order = written;
    in_order.sort_by(|a, b| compare_ids(a, b));

    let mut walked = Vec::new();
    let mut after = None;
    for _ in 0..10 {
        let query = DocumentQuery {
            limit: Some(3),
            after: after.take(),
            ..DocumentQuery::default()
        };
        let page = query_documents(&*backend.docs(), query).await.unwrap();
        walked.extend(page.items.into_iter().map(|doc| doc.id));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(walked, in_order);

    let filtered = |r#where| DocumentQuery {
        r#where,
        ..DocumentQuery::default()
    };
    let odd = query_documents(&*a, filtered(vec![("owner", json!("odd"))]))
        .await
        .unwrap();
    let odd_ids = in_order
        .iter()
        .filter(|id| written.iter().position(|own| own == *id).unwrap() % 2 == 1);
    assert_eq!(ids(&odd.items), odd_ids.copied().collect::<Vec<_>>());
    assert_eq!(odd.next, None);
    let both = filtered(vec![("owner", json!("even")), ("n", json!(2))]);
    assert_eq!(ids(&query_documents(&*a, both).await.unwrap().items), ["B"]);
    let past_the_end = DocumentQuery {
        after: Some("\u{10ffff}".to_owned()),
        ..DocumentQuery::default()
    };
    let end = query_documents(&*a, past_the_end).await.unwrap();
    assert_eq!((end.items, end.next), (vec![], None));
    let no_page = DocumentQuery {
        limit: Some(0),
        ..DocumentQuery::default()
    };
    query_documents(&*a, no_page).await.unwrap_err();
}

pub async fn a_batch_is_all_or_nothing_to_a_concurrent_reader<B: Backend>() {
    if !offers::<B>(StoreCapability::DocumentBatchAtomic) {
        return;
    }
    let backend = B::create();
    let (a, reader) = (backend.docs(), backend.docs());
    let done = Cell::new(false);
    let writing = async {
        let batch = (0..40).map(|i| doc(&format!("b{i}"), "a", 0));
        a.put_many(batch.collect()).await.unwrap();
        done.set(true);
    };
    let watching = async {
        let mut seen = BTreeSet::new();
        while !done.get() {
            seen.insert(reader.list().await.unwrap().len());
            tokio::task::yield_now().await;
        }
        seen.insert(reader.list().await.unwrap().len());
        seen
    };
    let ((), seen) = join!(writing, watching);
    assert!(seen.iter().all(|n| [0, 40].contains(n)), "{seen:?}");
    assert!(seen.contains(&40));
}
