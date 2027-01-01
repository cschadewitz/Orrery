//! Two writers over one collection file: the interleavings that used to lose a document (#196).

use orrery_store::{DocumentStore, JsonFileDocumentStore};
use pretty_assertions::assert_eq;

use crate::support::{Doc, TempDir, child, child_role, doc, doc_store, docs, docs_on_disk, write};

fn ids(docs: Vec<Doc>) -> Vec<String> {
    let mut ids: Vec<_> = docs.into_iter().map(|doc| doc.id).collect();
    ids.sort();
    ids
}

async fn ids_of(store: &JsonFileDocumentStore<Doc>) -> Vec<String> {
    ids(store.list().await.unwrap())
}

#[tokio::test(flavor = "local")]
async fn keeps_both_documents_when_two_instances_load_then_each_puts() {
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let (a, b) = (doc_store(&file), doc_store(&file));
    // Both instances read the (empty) collection before either writes: the interleaving that used
    // to leave whichever wrote second holding a collection of one document.
    assert!(a.list().await.unwrap().is_empty());
    assert!(b.list().await.unwrap().is_empty());
    a.put(doc("a", 1)).await.unwrap();
    b.put(doc("b", 2)).await.unwrap();
    assert_eq!(ids(docs_on_disk(&file)), ["a", "b"]);
    assert_eq!(ids_of(&doc_store(&file)).await, ["a", "b"]);
}

#[tokio::test(flavor = "local")]
async fn loses_nothing_across_put_many_from_both_sides_and_the_last_writer_wins_on_one_id() {
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let (a, b) = (doc_store(&file), doc_store(&file));
    a.put_many(docs(&[("a1", 1), ("shared", 1)])).await.unwrap();
    b.put_many(docs(&[("b1", 2), ("b2", 2)])).await.unwrap();
    a.put_many(docs(&[("a2", 3)])).await.unwrap();
    b.put(doc("shared", 99)).await.unwrap();
    assert_eq!(ids(docs_on_disk(&file)), ["a1", "a2", "b1", "b2", "shared"]);
    for store in [doc_store(&file), a] {
        assert_eq!(store.get("shared").await.unwrap(), Some(doc("shared", 99)));
    }
}

#[tokio::test(flavor = "local")]
async fn sees_another_instances_document_on_a_read_without_being_reconstructed() {
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let (a, b) = (doc_store(&file), doc_store(&file));
    b.put(doc("b", 0)).await.unwrap();
    assert_eq!(b.get("a").await.unwrap(), None);
    a.put(doc("a", 1)).await.unwrap();
    assert_eq!(b.get("a").await.unwrap(), Some(doc("a", 1)));
    assert_eq!(ids_of(&b).await, ["a", "b"]);
    a.delete("a").await.unwrap();
    assert_eq!(b.get("a").await.unwrap(), None);
}

#[tokio::test(flavor = "local")]
async fn keeps_every_document_two_real_child_processes_write() {
    if let Some(role) = child_role() {
        let (prefix, file) = role.split_once(' ').unwrap();
        let store = doc_store(file);
        for i in 0..15 {
            store.put(doc(&format!("{prefix}{i}"), i)).await.unwrap();
        }
        return;
    }
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let run = |prefix: &str| {
        let name = "document_store_multiprocess::keeps_every_document_two_real_child_processes_write";
        child(name, &format!("{prefix} {file}")).output()
    };
    let (a, b) = futures_util::join!(run("a"), run("b"));
    for writer in [a.unwrap(), b.unwrap()] {
        assert!(writer.status.success(), "{writer:?}");
    }
    let mut expected: Vec<_> = (0..15).flat_map(|i| [format!("a{i}"), format!("b{i}")]).collect();
    expected.sort();
    assert_eq!(ids(docs_on_disk(&file)), expected);
}

#[tokio::test(flavor = "local")]
async fn ignores_a_tmp_file_a_crashed_writer_left_behind() {
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let a = doc_store(&file);
    a.put(doc("a", 1)).await.unwrap();
    write(&format!("{file}.4242.tmp"), r#"[{"id":"ghost","n":0}]"#);
    assert_eq!(ids_of(&doc_store(&file)).await, ["a"]);
    doc_store(&file).put(doc("b", 2)).await.unwrap();
    assert_eq!(ids(docs_on_disk(&file)), ["a", "b"]);
    assert_eq!(ids_of(&a).await, ["a", "b"]);
}
