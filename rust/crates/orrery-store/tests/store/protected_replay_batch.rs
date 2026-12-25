//! From packages/store/test/protected-replay-batch.test.ts. Replay authority is local to one call and
//! checked again before any plaintext leaves it.
//!
//! The TypeScript pauses the store's own `getInputs` to change something under a batch. Here the change
//! is made on the way to a file call. A batch of records reads the key when it starts, again with the
//! run's inputs, and a last time once everything is validated; each read first looks for the key of a
//! switched store. So before the third such look is after all payload and input reads, and before the
//! terminal check of the key. A caller cannot change its references under a batch: it gives them away.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use orrery_base::json;
use orrery_model::OrreryEvent;
use orrery_store::{EventStore as _, ExecutionStore as _, FileExecutionStore, InMemoryEventStore, execution_events};
use orrery_sys::NodeError;
use orrery_sys::fs::faults::{self, freeze_times};
use orrery_sys::fs::sync as fs;
use pretty_assertions::assert_eq;

use crate::protected_fixture::*;
use crate::support::{CallFilter, act_before, at, count, hold_once, nth, run_started, under};

/// The first file call of the terminal key check.
fn terminal(own: &Protected) -> impl CallFilter + use<> {
    nth(3, at(&own.path(OTHER_KEY)))
}

#[tokio::test(flavor = "local")]
async fn reads_a_fresh_entry_and_terminal_key_per_multi_record_call_and_authenticates_every_record() {
    let own = Protected::new(12).await;
    own.read(12).await.unwrap();
    let (keys, _keys) = count("open", at(&own.path(KEY)));
    let (payloads, _payloads) = count("open", under(&own.dir(), ".payload.json"));
    assert_eq!(own.read(12).await.unwrap(), expected(12));
    // Entry, one fresh read of the inputs, and terminal, rather than one key read per payload.
    assert_eq!(keys.load(Ordering::SeqCst), 3);
    // Every ciphertext record is read from disk again; nothing is reused across calls.
    assert_eq!(payloads.load(Ordering::SeqCst), 12);
    assert_eq!(own.read(12).await.unwrap(), expected(12));
    assert_eq!(keys.load(Ordering::SeqCst), 6);
}

#[tokio::test(flavor = "local")]
async fn keeps_empty_single_record_and_unprotected_legacy_histories_on_their_existing_paths() {
    let own = Protected::new(2).await;
    let (opens, _opens) = count("open", under(&own.dir(), ""));
    let (keys, _keys) = count("open", at(&own.path(KEY)));
    assert_eq!(own.read(0).await.unwrap(), expected(0));
    assert_eq!(opens.load(Ordering::SeqCst), 0);
    let single = own.store.get_payload("run", "event-0", "vars.set").await.unwrap();
    assert_eq!(single, expected(1)[0]);
    assert_eq!(keys.load(Ordering::SeqCst), 2);

    let events = InMemoryEventStore::default();
    events.append(run_started("legacy")).await.unwrap();
    let history: Vec<OrreryEvent> = events.read("legacy").await.unwrap();
    let before = opens.load(Ordering::SeqCst);
    fs::unlink(own.path(KEY)).unwrap();
    assert_eq!(execution_events(history.clone(), &own.store).await.unwrap(), history);
    assert_eq!(own.read(0).await.unwrap(), expected(0));
    assert_eq!(opens.load(Ordering::SeqCst), before);
}

#[tokio::test(flavor = "local")]
async fn fresh_reads_key_bytes_on_a_second_batch_even_with_identical_inode_size_and_timestamps() {
    let own = Protected::new(2).await;
    let _frozen = freeze_times(&own.path(KEY)).unwrap();
    assert_eq!(own.read(2).await.unwrap(), expected(2));
    flip(&own.path(KEY), 0);
    refused(own.read(2).await, UNREADABLE);
    let independent = FileExecutionStore::new(own.root.path());
    refused(independent.get_payloads(own.references(2)).await, UNREADABLE);
    refused(own.store.put_generation("later", json!({})).await, UNWRITTEN);
}

#[tokio::test(flavor = "local")]
async fn rejects_a_key_changed_while_payloads_are_read() {
    let own = Protected::new(2).await;
    let key = own.path(KEY);
    let _frozen = freeze_times(&key).unwrap();
    let changed = act_before("lstat", at(&own.path("event-0.payload.json")), move || flip(&key, 0));
    refused(own.read(2).await, UNREADABLE);
    assert!(changed.happened());
    refused(own.read(2).await, UNREADABLE);
    let later = vars_set("run", json!({}));
    refused(own.store.put_payload("later", later).await, UNREADABLE);
}

#[tokio::test(flavor = "local")]
async fn rejects_any_change_after_all_payload_and_input_reads_before_any_plaintext_resolves() {
    type Change = fn(&Files);
    let changes: &[(&str, Change)] = &[
        ("same-tick bytes", |f| flip(&f.key, 0)),
        ("deleted", |f| fs::unlink(&f.key).unwrap()),
        #[cfg(unix)]
        ("unsafe key mode", |f| fs::chmod(&f.key, 0o644).unwrap()),
        #[cfg(unix)]
        ("key symlink", |f| {
            fs::rename(&f.key, &f.saved).unwrap();
            fs::symlink(&f.saved, &f.key, orrery_sys::fs::LinkKind::File).unwrap();
        }),
        #[cfg(unix)]
        ("directory mode", |f| fs::chmod(&f.dir, 0o755).unwrap()),
        #[cfg(unix)]
        ("directory symlink", |f| {
            fs::rename(&f.dir, &f.saved).unwrap();
            fs::symlink(&f.saved, &f.dir, orrery_sys::fs::LinkKind::Dir).unwrap();
        }),
        // Replacement with intact material is valid for a new call, never the interrupted one.
        ("key inode", |f| replace(&f.key, &f.saved)),
        ("directory inode", |f| {
            fs::rename(&f.dir, &f.saved).unwrap();
            copy_directory(&f.saved, &f.dir);
        }),
    ];
    for (name, change) in changes {
        let own = Protected::new(2).await;
        let files = Files {
            key: own.path(KEY),
            dir: own.dir(),
            saved: own.root.join("saved"),
        };
        let frozen = freeze_times(&files.key).unwrap();
        let changed = act_before("lstat", terminal(&own), move || change(&files));
        refused(own.read(2).await, UNREADABLE);
        assert!(changed.happened(), "{name}");
        if name.ends_with("inode") {
            drop(frozen);
            assert_eq!(own.read(2).await.unwrap(), expected(2), "{name}");
        } else {
            refused(own.read(2).await, UNREADABLE);
            refused(own.store.put_generation("later", json!({})).await, UNWRITTEN);
        }
    }
}

struct Files {
    key: String,
    dir: String,
    saved: String,
}

#[tokio::test(flavor = "local")]
async fn rejects_a_key_that_cannot_be_read_after_all_payload_and_input_reads() {
    let own = Protected::new(2).await;
    let key = own.path(KEY);
    let opens = AtomicUsize::new(0);
    // The key can be opened when the batch starts and with the run's inputs, and never again.
    let denied = faults::on(move |call| {
        let denies = call.syscall == "open" && call.path == key && opens.fetch_add(1, Ordering::SeqCst) >= 2;
        denies.then(|| NodeError::of("EACCES", "open"))
    });
    refused(own.read(2).await, UNREADABLE);
    refused(own.read(2).await, UNREADABLE);
    refused(own.store.put_generation("later", json!({})).await, UNWRITTEN);
    drop(denied);
    assert_eq!(own.read(2).await.unwrap(), expected(2));
}

#[tokio::test(flavor = "local")]
async fn rechecks_the_key_path_and_open_identity_even_if_replacement_bytes_are_unchanged() {
    let own = Protected::new(2).await;
    let (key, saved) = (own.path(KEY), own.root.join("replacement"));
    let replaced = act_before("open", at(&own.path(KEY)), move || replace(&key, &saved));
    refused(own.read(2).await, UNREADABLE);
    assert!(replaced.happened());
}

// Windows does not replace a file that is open.
#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn rejects_a_terminal_key_replacement_after_reading_its_bytes_but_before_checking_the_open_file() {
    let own = Protected::new(2).await;
    let (key, saved) = (own.path(KEY), own.root.join("replacement"));
    // Three reads of the key, of one piece each. The file is looked at again after its bytes were read.
    let reads = AtomicUsize::new(0);
    let watched = key.clone();
    let replaced = AtomicBool::new(false);
    let _guard = faults::on(move |call| {
        if call.path == watched {
            match call.syscall {
                "read" => {
                    reads.fetch_add(1, Ordering::SeqCst);
                }
                // The replacement itself reads the key too.
                "fstat" if reads.load(Ordering::SeqCst) == 3 && !replaced.swap(true, Ordering::SeqCst) => {
                    replace(&key, &saved);
                }
                _ => {}
            }
        }
        None
    });
    let before = fs::stat(own.path(KEY)).unwrap();
    refused(own.read(2).await, UNREADABLE);
    assert_ne!(fs::stat(own.path(KEY)).unwrap().ino, before.ino);
}

#[tokio::test(flavor = "local")]
async fn a_same_tick_transient_key_rewrite_is_not_seen() {
    let own = Protected::new(2).await;
    let key = own.path(KEY);
    let _frozen = freeze_times(&key).unwrap();
    let rewritten = act_before("lstat", terminal(&own), move || {
        flip(&key, 0);
        flip(&key, 0);
    });
    // The same key material and identity are observed at both boundaries. No claim of detecting every
    // unobserved transient edit is made by this reader or by per-record reads.
    assert_eq!(own.read(2).await.unwrap(), expected(2));
    assert!(rewritten.happened());
}

#[tokio::test(flavor = "local")]
async fn freshly_validates_inputs_and_sensitivity_removed_after_the_last_payload_read() {
    for overlay in [false, true] {
        let own = Protected::empty();
        own.store.put_inputs(inputs("run")).await.unwrap();
        own.store
            .add_sensitivity("run", sensitivity("late", "late-secret"))
            .await
            .unwrap();
        for name in ["event-0", "event-1"] {
            let input = vars_set("run", json!({ "ref": name, "secret": SECRET }));
            own.store.put_payload(name, input).await.unwrap();
        }
        assert_eq!(own.read(2).await.unwrap(), expected(2));
        let inputs = own.path("run.inputs.json");
        let gone = if overlay { own.overlay() } else { inputs.clone() };
        let removed = act_before("lstat", at(&inputs), move || fs::unlink(gone).unwrap());
        refused(own.read(2).await, INVALID);
        assert!(removed.happened());
    }
}

#[tokio::test(flavor = "local")]
async fn authenticates_and_validates_every_payload() {
    let name = "event-1.payload.json";
    for kind in [
        "ciphertext",
        "filename",
        "malformed",
        "schema",
        "run",
        "type",
        "missing overlay",
    ] {
        let own = Protected::new(2).await;
        own.read(2).await.unwrap();
        let file = own.path(name);
        let message = match kind {
            "ciphertext" => {
                tamper(&file);
                UNREADABLE
            }
            "filename" => {
                fs::write_file(&file, fs::read_file(own.path("event-0.payload.json")).unwrap()).unwrap();
                UNREADABLE
            }
            "malformed" => {
                fs::write_file(&file, format!("malformed {SECRET}")).unwrap();
                UNREADABLE
            }
            _ => {
                let record = json!({
                    "runId": if kind == "run" { "wrong" } else { "run" },
                    "type": if kind == "type" { "run.started" } else { "vars.set" },
                    "payload": if kind == "schema" { json!([]) } else { json!({ "vars": {} }) },
                    "sensitivityRefs": if kind == "missing overlay" { json!(["absent"]) } else { json!([]) },
                });
                own.reseal(name, record).await;
                INVALID
            }
        };
        refused(own.read(2).await, message);
    }
}

#[tokio::test(flavor = "local")]
async fn keeps_concurrent_batches_independent_and_inherits_no_other_calls_validation() {
    let own = Protected::new(2).await;
    let independent = FileExecutionStore::new(own.root.path());
    let held = hold_once("lstat", terminal(&own));
    let change = async {
        held.reached().await;
        let read = independent.get_payloads(own.references(2)).await;
        assert_eq!(read.unwrap(), expected(2));
        flip(&own.path(KEY), 0);
        held.release();
    };
    let (interrupted, ()) = tokio::join!(own.read(2), change);
    refused(interrupted, UNREADABLE);
    refused(independent.get_payloads(own.references(2)).await, UNREADABLE);
    let other = Protected::new(2).await;
    assert_eq!(other.read(2).await.unwrap(), expected(2));
}
