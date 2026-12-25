//! From packages/store/test/protected-read-cache.test.ts. Read reuse must never turn missing,
//! replaced, unsafe or modified private files into valid authority.
//!
//! The TypeScript also moves its clock past any time after which a file could be taken as settled.
//! Nothing here reads the clock: the files are frozen at one time instead.

use std::sync::atomic::Ordering;

use orrery_base::{Json, Result, json};
use orrery_store::ExecutionStore as _;
use orrery_sys::fs::faults::freeze_times;
use orrery_sys::fs::{WriteOptions, sync as fs};
use pretty_assertions::assert_eq;

use crate::protected_fixture::*;
use crate::support::{at, count};

const FILES: [&str; 3] = [KEY, "run.inputs.json", "event-0.payload.json"];

/// A store that has read its one payload once.
async fn warm() -> Protected {
    let own = Protected::new(1).await;
    read(&own).await.unwrap();
    own
}

/// All that tells one state of a file from another. On Windows a write also moves the time of the last read.
fn shown(path: &str) -> [i128; 6] {
    let stat = fs::stat(path).unwrap();
    [
        stat.dev.into(),
        stat.ino.into(),
        stat.mode.into(),
        stat.size.into(),
        stat.mtime_ns.into(),
        stat.ctime_ns.into(),
    ]
}

async fn read(own: &Protected) -> Result<Json> {
    own.store.get_payload("run", "event-0", "vars.set").await
}

#[tokio::test(flavor = "local")]
async fn rereads_the_key_and_every_ciphertext_record_on_each_call_and_returns_isolated_values() {
    let own = warm().await;
    let opens = FILES.map(|name| count("open", at(&own.path(name))));
    for _ in 0..8 {
        let mut payload = read(&own).await.unwrap();
        assert_eq!(payload, expected(1)[0]);
        payload["vars"]["secret"] = json!("caller mutation");
    }
    for (name, (opens, _guard)) in FILES.iter().zip(opens) {
        assert!(opens.load(Ordering::SeqCst) >= 8, "{name}");
    }
}

#[tokio::test(flavor = "local")]
async fn authenticates_current_bytes_of_a_record_rewritten_in_place_within_one_timestamp_tick() {
    let own = warm().await;
    let path = own.path("event-0.payload.json");
    let _frozen = freeze_times(&path).unwrap();
    assert_eq!(read(&own).await.unwrap(), expected(1)[0]);
    let before = shown(&path);
    // One character of the ciphertext, in place.
    let text = fs::read_text(&path).unwrap();
    let start = text.find(r#""ciphertext":""#).unwrap() + r#""ciphertext":""#.len();
    let mut bytes = text.into_bytes();
    bytes[start] = if bytes[start] == b'A' { b'B' } else { b'A' };
    fs::write_file(&path, bytes).unwrap();
    assert_eq!(shown(&path), before);
    refused(read(&own).await, UNREADABLE);
}

#[tokio::test(flavor = "local")]
async fn does_not_reuse_a_file_after_its_deletion() {
    for name in FILES {
        let own = warm().await;
        fs::unlink(own.path(name)).unwrap();
        let message = if name == "run.inputs.json" { INVALID } else { UNREADABLE };
        refused(read(&own).await, message);
    }
}

#[tokio::test(flavor = "local")]
async fn does_not_reuse_a_file_after_a_same_size_edit_and_restored_mtime() {
    for name in FILES {
        let own = warm().await;
        let path = own.path(name);
        let before = fs::stat(&path).unwrap();
        flip(&path, 0);
        fs::utimes(&path, before.atime_ms() / 1000.0, before.mtime_ms() / 1000.0).unwrap();
        refused(read(&own).await, UNREADABLE);
        if name == KEY {
            refused(own.store.put_generation("later", json!({})).await, UNWRITTEN);
        }
    }
}

#[tokio::test(flavor = "local")]
async fn does_not_reuse_bytes_for_a_replacement_inode_even_with_matching_size_and_mtime() {
    let own = warm().await;
    let path = own.path(KEY);
    let before = fs::stat(&path).unwrap();
    let replacement = own.root.join("replacement");
    fs::write_file_with(&replacement, [2; 32], WriteOptions::mode(0o600)).unwrap();
    fs::utimes(&replacement, before.atime_ms() / 1000.0, before.mtime_ms() / 1000.0).unwrap();
    fs::rename(replacement, path).unwrap();
    refused(read(&own).await, UNREADABLE);
}

#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn does_not_reuse_bytes_after_unsafe_permissions() {
    for name in ["", KEY, "run.inputs.json", "event-0.payload.json"] {
        let own = warm().await;
        let path = own.path(name);
        let mode = if name.is_empty() { 0o755 } else { 0o644 };
        fs::chmod(&path, mode).unwrap();
        refused(read(&own).await, UNREADABLE);
        assert_eq!(fs::stat(&path).unwrap().mode & 0o777, mode);
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn does_not_reuse_bytes_after_a_symlink_takes_the_place() {
    for name in ["", KEY, "run.inputs.json", "event-0.payload.json"] {
        let own = warm().await;
        // Without the slash that `join` leaves for the directory itself.
        let path = if name.is_empty() { own.dir() } else { own.path(name) };
        let saved = own.root.join("saved-original");
        fs::rename(&path, &saved).unwrap();
        fs::symlink(&saved, &path, orrery_sys::fs::LinkKind::File).unwrap();
        refused(read(&own).await, UNREADABLE);
    }
}

#[tokio::test(flavor = "local")]
async fn rejects_an_in_place_key_rewrite_when_the_filesystem_reports_identical_nanosecond_timestamps() {
    let own = warm().await;
    let path = own.path(KEY);
    let _frozen = freeze_times(&path).unwrap();
    read(&own).await.unwrap();
    let before = shown(&path);
    flip(&path, 0);
    assert_eq!(shown(&path), before);
    let key = fs::read_file(&path).unwrap();
    refused(read(&own).await, UNREADABLE);
    refused(own.store.put_generation("after-rewrite", json!({})).await, UNWRITTEN);
    assert_eq!(fs::read_file(&path).unwrap(), key);
}

#[tokio::test(flavor = "local")]
async fn rejects_another_records_bytes_put_in_place_within_one_timestamp_tick() {
    let own = Protected::new(2).await;
    let (one, two) = (own.path("event-0.payload.json"), own.path("event-1.payload.json"));
    let _frozen = freeze_times(&one).unwrap();
    assert_eq!(read(&own).await.unwrap(), expected(1)[0]);
    let before = shown(&one);
    fs::write_file(&one, fs::read_file(two).unwrap()).unwrap();
    assert_eq!(shown(&one), before);
    refused(read(&own).await, UNREADABLE);
}
