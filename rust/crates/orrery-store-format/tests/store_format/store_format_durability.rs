//! From packages/store/test/store-format-durability.test.ts. Crash ordering of a carryover: what is
//! durable before the backup is published and before the marker (#897). The TypeScript test notes each
//! call of `durable-file.ts`; here each flush of a file or directory is noted as it is made.

use std::sync::{Arc, Mutex};

use orrery_base::node_path;
use orrery_store_format::store_format::read_store_format;
use orrery_sys::NodeError;
use orrery_sys::fs::faults;
use orrery_testkit::local;

use crate::support::*;

fn legacy() -> TempStore {
    let store = TempStore::made();
    std::fs::create_dir(store.at("runs")).unwrap();
    store.write("runs/run_old.jsonl", "");
    store.write(".workspace-identified", "1\n");
    store
}

/// What is flushed under `store` from now on, in order; the call named `crash_at` fails instead.
fn flushes(store: &TempStore, crash_at: Option<&'static str>) -> (faults::Guard, Arc<Mutex<Vec<String>>>) {
    let noted: Arc<Mutex<Vec<String>>> = Arc::default();
    let (kept, root) = (noted.clone(), store.dir.clone());
    let guard = faults::on(move |call| {
        if call.syscall != "fsync" || !call.path.starts_with(&root) {
            return None;
        }
        let name = match node_path::basename(call.path) {
            ".orrery" => "store".to_owned(),
            "format-backups" => "backups".to_owned(),
            name if name.starts_with(".partial") => "partial".to_owned(),
            name if name.starts_with("store-format.json.") => "marker-tmp".to_owned(),
            name => name.to_owned(),
        };
        let crash = crash_at == Some(&*name);
        kept.lock().unwrap().push(name);
        crash.then(|| NodeError::of("EIO", "fsync"))
    });
    (guard, noted)
}

#[test]
fn flushes_the_copy_then_its_manifest_publishes_it_durably_and_only_then_writes_the_marker_durably() {
    let store = legacy();
    let (_guard, noted) = flushes(&store, None);
    local(async { carried(carry_forward(&store.dir, Carry::default()).await) });
    let events = noted.lock().unwrap();
    let first = |name: &str| events.iter().position(|event| event == name).unwrap();
    let last = |name: &str| events.iter().rposition(|event| event == name).unwrap();
    // The backup's own copy (the first), its manifest, the staging folder, then publication.
    let manifest = first("format-backup.json");
    assert!(first("run_old.jsonl") < manifest, "{events:?}");
    assert!(events[manifest..].iter().any(|event| event == "partial"), "{events:?}");
    let published = last("backups");
    assert!(last("format-backup.json") < published, "{events:?}");
    // The marker is written and flushed after the published backup, and its rename flushed last.
    assert!(published < first("marker-tmp"), "{events:?}");
    assert_eq!(events.last().unwrap(), "store");
}

#[test]
fn leaves_the_prior_format_in_charge_when_the_process_dies_on_the_way() {
    for point in ["format-backup.json", "backups", "marker-tmp"] {
        let store = legacy();
        local(async {
            let (guard, _) = flushes(&store, Some(point));
            let error = carry_forward(&store.dir, Carry::default()).await.unwrap_err();
            assert!(error.is_errno("EIO"), "{point}: {error:?}");
            drop(guard);
            assert_eq!(read_store_format(&store.dir).await.unwrap(), None, "{point}");
            // The next start carries it forward and clears any scratch the crash left.
            carried(carry_forward(&store.dir, Carry::default()).await);
            assert!(!store.backups().iter().any(|name| name.starts_with('.')), "{point}");
        });
    }
}
