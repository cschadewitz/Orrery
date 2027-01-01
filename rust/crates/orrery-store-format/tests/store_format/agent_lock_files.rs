//! From packages/store/test/store-backup-coverage-2429.test.ts: a backup of the store holds everything
//! durable in it, an agent's own `.lock` files included, and what an earlier Orrery recorded without them
//! still counts. The conversion into another directory, the recovery inventory and the scan of the sources
//! for new store locations stay in TypeScript.

use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::{Json, Result, json, node_path};
use orrery_js::json as js;
use orrery_store::STORE_FORMAT_FILE;
use orrery_store_format::backup_archive::{ArchiveEntry, read_archive, write_archive_slot};
use orrery_store_format::store_format::{
    Injected, STORE_FORMAT_EPOCH, STORE_FORMAT_HISTORY, StoreFormatOutcome, StoreFormatReason,
};
use orrery_store_format::store_format_carryover::{STORE_FORMAT_BACKUP_MANIFEST, snapshot_store};
use orrery_sys::fs::sync as fs;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::*;

/// A work item may be called like a lock file, and `Cargo.lock` is one that a program needs.
const AGENTS_OWN: [&str; 2] = ["work/bump-yarn.lock/spec.md", "program/req_1/Cargo.lock"];

const MEDIA: &str = "media/0f4a2c1b0f4a2c1b0f4a2c1b0f4a2c1b0f4a2c1b0f4a2c1b0f4a2c1b0f4a2c1b";

/// The store of an earlier format, with a file where each feature keeps its own.
fn store_with_everything() -> TempStore {
    let store = TempStore::made();
    store.legacy();
    for path in [
        "coordinator/thr_1.jsonl",
        "ui-views/view_1.jsonl",
        "peers/scope_1.jsonl",
        "evals/exp_1.jsonl",
        "hooks/trust.json",
        "hook-journal/run_1.jsonl",
        "hook-effects/run_1.jsonl",
        "hook-mcp-effects/run_1.jsonl",
        "memory/ws-1.jsonl",
        "delegations/run_1.jsonl",
        // Media that a run's log names (#2536).
        MEDIA,
    ]
    .into_iter()
    .chain(AGENTS_OWN)
    {
        fs::mkdir_all(node_path::dirname(&store.at(path))).unwrap();
        store.write(path, format!("what {path} holds\n"));
    }
    let previous = STORE_FORMAT_HISTORY[STORE_FORMAT_HISTORY.len() - 2].epoch;
    assert_ne!(previous, STORE_FORMAT_EPOCH);
    let marker =
        json!({ "format": 1, "epoch": previous, "writtenBy": "0.6.0", "updatedAt": "2026-11-22T00:00:00.000Z" });
    store.write(STORE_FORMAT_FILE, js::stringify(&marker));
    store
}

/// The files of the store that a backup has to hold.
fn durable(store: &TempStore) -> BTreeMap<String, Vec<u8>> {
    let mut files = store.contents();
    files.remove(STORE_FORMAT_FILE).unwrap();
    assert!(AGENTS_OWN.iter().all(|path| files.contains_key(*path)));
    files
}

#[test]
fn keeps_what_every_feature_stored_and_agents_own_lock_files() {
    let store = store_with_everything();
    let before = durable(&store);
    // One of Orrery's own locks, which a backup leaves out.
    fs::mkdir(store.at("runs/run_old.jsonl.lock")).unwrap();
    // And one on a picture that a crash left.
    fs::mkdir(store.at(&format!("{MEDIA}.lock"))).unwrap();
    let (_, backup) = carried(local(carry_forward(&store.dir, Carry::default())));
    let mut kept = files_in(&backup);
    assert!(kept.remove(STORE_FORMAT_BACKUP_MANIFEST).is_some());
    kept.remove(STORE_FORMAT_FILE);
    assert_eq!(kept, before);
    assert_eq!(
        fs::readdir(node_path::join(&[&backup, "runs"])).unwrap(),
        ["run_old.jsonl"]
    );
    let media = fs::readdir(node_path::join(&[&backup, "media"])).unwrap();
    assert_eq!(media, [MEDIA.strip_prefix("media/").unwrap()]);
}

/// A start on Windows in the session with this boot id.
async fn carry_in(store: &TempStore, boot: i64) -> Result<StoreFormatOutcome> {
    let injected = Injected {
        platform: Some("win32"),
        boot_id: Some(Rc::new(move || Some(boot))),
        ..Injected::default()
    };
    let carry = Carry {
        injected,
        ..Carry::default()
    };
    carry_forward(&store.dir, carry).await
}

#[test]
fn finishes_a_windows_carryover_from_the_archive_an_earlier_orrery_wrote() {
    let store = store_with_everything();
    local(async {
        let (reason, _) = refusal(carry_in(&store, 1).await);
        assert_eq!(reason, StoreFormatReason::Undurable);
        let marker = store.read(STORE_FORMAT_FILE);
        let (_, backup) = carried(carry_in(&store, 2).await);
        let mut archive = read_archive(&backup, &[STORE_FORMAT_BACKUP_MANIFEST], None)
            .await
            .unwrap();
        assert!(archive.entries.contains_key(AGENTS_OWN[1]));

        // The same archive as an earlier Orrery wrote it: nothing with a name that ends in `.lock` was a
        // file of the store to it, and it did not say by which rule it chose.
        let manifest = archive.texts.remove(STORE_FORMAT_BACKUP_MANIFEST).unwrap();
        let mut manifest: Json = js::parse_slice(&manifest).unwrap();
        assert_eq!(manifest.as_object_mut().unwrap().shift_remove("rule"), Some(json!(2)));
        let snapshot = snapshot_store(&store.dir).await.unwrap();
        let old = snapshot
            .into_iter()
            .filter(|(path, _)| !path.split('/').any(|name| name.ends_with(".lock")));
        let entry = |path: String, kind| ArchiveEntry {
            path,
            kind,
            mtime: None,
        };
        let mut entries: Vec<_> = old.map(|(path, found)| entry(path, found.kind)).collect();
        assert!(!entries.iter().any(|entry| AGENTS_OWN.contains(&&*entry.path)));
        store.write(STORE_FORMAT_BACKUP_MANIFEST, js::stringify(&manifest));
        entries.push(entry(
            STORE_FORMAT_BACKUP_MANIFEST.to_owned(),
            orrery_store::EntryKind::File,
        ));
        write_archive_slot(&backup, &store.dir, entries).await.unwrap();
        fs::unlink(store.at(STORE_FORMAT_BACKUP_MANIFEST)).unwrap();

        // The marker was lost to a power cut.
        store.write(STORE_FORMAT_FILE, &marker);
        let archived = fs::read_file(&backup).unwrap();
        let (_, again) = carried(carry_in(&store, 3).await);
        assert_eq!(again, backup);
        // It was finished from that record, not written again.
        assert_eq!(fs::read_file(&backup).unwrap(), archived);
    });
}
