//! From packages/store/test/protected-execution-store.test.ts. Encrypted private records survive
//! restart and restore, and fail closed on missing keys, tampering and unsafe files.

use std::sync::atomic::Ordering;

use futures_util::future::try_join_all;
use orrery_base::{ErrorCode, json};
use orrery_core::workflow::parse_workflow;
use orrery_js::json::stringify;
use orrery_store::{
    EventStore as _, ExecutionStore, FileExecutionStore, FileWorkflowVersionStore, InMemoryEventStore,
    InMemoryExecutionStore, WorkflowVersionStore as _, execution_events,
};
use orrery_sys::SysResultExt as _;
use orrery_sys::fs::{WriteOptions, sync as fs};
use pretty_assertions::assert_eq;

use crate::protected_fixture::*;
use crate::support::{TempDir, act_before, assert_code, at, count, names_in, run_started, typed, under};

async fn never_overwrites_authoritative_inputs(store: &dyn ExecutionStore) {
    store.put_inputs(inputs("run-1")).await.unwrap();
    let mut read = store.get_inputs("run-1").await.unwrap().unwrap();
    assert_eq!(read.vars["secret"], json!(SECRET));
    read.vars.insert("secret".into(), json!("changed after read"));
    assert_eq!(store.get_inputs("run-1").await.unwrap(), Some(inputs("run-1")));
    assert_code(store.put_inputs(read).await, ErrorCode::RunState);
    assert_eq!(store.get_inputs("run-1").await.unwrap(), Some(inputs("run-1")));
}

#[tokio::test(flavor = "local")]
async fn memory_never_overwrites_authoritative_inputs() {
    never_overwrites_authoritative_inputs(&InMemoryExecutionStore::new()).await;
}

#[tokio::test(flavor = "local")]
async fn file_never_overwrites_authoritative_inputs() {
    never_overwrites_authoritative_inputs(&Protected::empty().store).await;
}

#[tokio::test(flavor = "local")]
async fn authenticates_replay_inputs_once_per_run_and_refreshes_them_for_every_batch() {
    let own = Protected::empty();
    let public = InMemoryEventStore::default();
    for run in ["run-1", "run-2"] {
        own.store.put_inputs(inputs(run)).await.unwrap();
    }
    public.append(run_started("run-1")).await.unwrap();
    for index in 0..12 {
        let run = if index % 2 == 1 { "run-1" } else { "run-2" };
        let input = vars_set(run, json!({ "echoed": SECRET, "index": index }));
        let r#ref = format!("event-{index}");
        own.store.put_payload(&r#ref, input).await.unwrap();
        let shown = json!({
            "type": "vars.set", "runId": run, "payload": { "vars": {} }, "executionPayloadRef": r#ref,
        });
        public.append(typed(shown)).await.unwrap();
    }
    let mut events = public.read("run-1").await.unwrap();
    events.extend(public.read("run-2").await.unwrap());

    let (reads, _guard) = count("open", under(&own.dir(), ".inputs.json"));
    let restored = execution_events(events.clone(), &own.store).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(restored[0], events[0]);
    let echoed: Vec<_> = restored[1..]
        .iter()
        .map(|event| json!(event)["payload"]["vars"]["echoed"].clone())
        .collect();
    assert_eq!(echoed, vec![json!(SECRET); 12]);
    execution_events(events.clone(), &own.store).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 4);
    fs::unlink(own.path("run-1.inputs.json")).unwrap();
    refused(execution_events(events, &own.store).await, INVALID);
}

#[tokio::test(flavor = "local")]
async fn checks_every_batched_payload_identity_type_and_sealed_sensitivity_overlay() {
    let own = Protected::empty();
    own.store.put_inputs(inputs("run-1")).await.unwrap();
    own.store
        .add_sensitivity("run-1", sensitivity("next", "next-secret"))
        .await
        .unwrap();
    for name in ["first", "second"] {
        let input = vars_set("run-1", json!({ "ref": name }));
        own.store.put_payload(name, input).await.unwrap();
    }
    let first = || reference("run-1", "first", "vars.set");
    let both = || vec![first(), reference("run-1", "second", "vars.set")];
    let read = own.store.get_payloads(both()).await.unwrap();
    assert_eq!(
        read,
        [
            json!({ "vars": { "ref": "first" } }),
            json!({ "vars": { "ref": "second" } })
        ]
    );
    for (invalid, message) in [
        (reference("wrong", "second", "vars.set"), INVALID),
        (reference("run-1", "second", "run.started"), INVALID),
        (reference("run-1", "missing", "vars.set"), UNREADABLE),
    ] {
        refused(own.store.get_payloads(vec![first(), invalid]).await, message);
    }
    // Remove a previously authenticated overlay during the batch, before the fresh read of the inputs
    // and sensitivity. A previous call's success must not authorize this one.
    let overlay = own.overlay();
    let removed = act_before("lstat", at(&own.path("run-1.inputs.json")), move || {
        fs::unlink(overlay).unwrap()
    });
    refused(own.store.get_payloads(both()).await, INVALID);
    assert!(removed.happened());
}

#[tokio::test(flavor = "local")]
async fn encrypts_inputs_and_payloads_with_owner_only_records_and_key_and_a_fresh_store_reads_them() {
    let own = Protected::empty();
    own.store.put_inputs(inputs("run-1")).await.unwrap();
    let input = vars_set("run-1", json!({ "echoed": SECRET }));
    own.store.put_payload("event-ref", input).await.unwrap();
    let names = names_in(&own.dir());
    assert_eq!(names, [KEY, "event-ref.payload.json", "run-1.inputs.json"]);
    for name in names {
        let bytes = fs::read_file(own.path(&name)).unwrap();
        assert!(
            !bytes.windows(SECRET.len()).any(|window| window == SECRET.as_bytes()),
            "{name}"
        );
        #[cfg(unix)]
        assert_eq!(fs::stat(own.path(&name)).unwrap().mode & 0o777, 0o600, "{name}");
    }
    #[cfg(unix)]
    assert_eq!(fs::stat(own.dir()).unwrap().mode & 0o777, 0o700);
    let restored = FileExecutionStore::new(own.root.path());
    assert_eq!(restored.get_inputs("run-1").await.unwrap(), Some(inputs("run-1")));
    let payload = restored.get_payload("run-1", "event-ref", "vars.set").await.unwrap();
    assert_eq!(payload, json!({ "vars": { "echoed": SECRET } }));
    refused(
        restored.get_payload("run-other", "event-ref", "vars.set").await,
        INVALID,
    );
    refused(restored.get_payload("run-1", "event-ref", "run.created").await, INVALID);
}

#[tokio::test(flavor = "local")]
async fn creates_one_key_safely_for_concurrent_first_writes_across_independent_stores() {
    let root = TempDir::new();
    let write = async |index| {
        let store = FileExecutionStore::new(root.path());
        store.put_inputs(inputs(&format!("run-{index}"))).await
    };
    try_join_all((0..12).map(write)).await.unwrap();
    let dir = root.join("private-execution");
    assert_eq!(fs::stat(format!("{dir}/{KEY}")).unwrap().size, 32);
    let restored = FileExecutionStore::new(root.path());
    for index in 0..12 {
        let run = format!("run-{index}");
        assert_eq!(restored.get_inputs(&run).await.unwrap(), Some(inputs(&run)));
    }
    assert!(!names_in(&dir).iter().any(|name| name.ends_with(".tmp")));
}

#[tokio::test(flavor = "local")]
async fn fails_closed_with_a_missing_truncated_or_wrong_key_and_never_replaces_it() {
    for key in [None, Some(vec![1; 7]), Some(vec![1; 32])] {
        let own = Protected::empty();
        own.store.put_inputs(inputs("run-1")).await.unwrap();
        let path = own.path(KEY);
        match &key {
            Some(bytes) => fs::write_file(&path, bytes).unwrap(),
            None => fs::unlink(&path).unwrap(),
        }
        let store = FileExecutionStore::new(own.root.path());
        refused(store.get_inputs("run-1").await, UNREADABLE);
        refused(store.put_inputs(inputs("run-2")).await, UNWRITTEN);
        assert_eq!(fs::read_file(&path).unless("ENOENT").unwrap(), key);
    }
}

#[tokio::test(flavor = "local")]
async fn authenticates_ciphertext_and_its_filename_without_echoing_corrupt_bytes() {
    let own = Protected::empty();
    own.store.put_inputs(inputs("run-1")).await.unwrap();
    let first = own.path("run-1.inputs.json");
    let sealed = fs::read_file(&first).unwrap();
    fs::write_file_with(own.path("run-2.inputs.json"), sealed, WriteOptions::mode(0o600)).unwrap();
    refused(own.store.get_inputs("run-2").await, UNREADABLE);
    tamper(&first);
    refused(own.store.get_inputs("run-1").await, UNREADABLE);
    fs::write_file(&first, format!("malformed {SECRET}")).unwrap();
    refused(own.store.get_inputs("run-1").await, UNREADABLE);
}

/// A write authenticates an existing record before any publication. One existing record leaves no doubt
/// about which.
#[tokio::test(flavor = "local")]
async fn a_corrupt_key_check_record_refuses_later_publication_without_replacing_the_key_or_records() {
    for malformed in [true, false] {
        let own = Protected::empty();
        let existing = json!({ "purpose": "key-check-control" });
        own.store.put_generation("existing", existing).await.unwrap();
        let path = own.path("existing.generation.json");
        let key = fs::read_file(own.path(KEY)).unwrap();
        if malformed {
            let bytes = fs::read_file(&path).unwrap();
            assert!(bytes.ends_with(b"}\n"));
            flip(&path, bytes.len() - 2);
        } else {
            tamper(&path);
        }
        let corrupt = fs::read_file(&path).unwrap();
        refused(own.store.get_generation("existing").await, UNREADABLE);
        let fresh = json!({ "purpose": "must-not-publish" });
        refused(own.store.put_generation("fresh-capture", fresh).await, UNWRITTEN);
        assert_eq!(fs::read_file(own.path(KEY)).unwrap(), key);
        assert_eq!(fs::read_file(&path).unwrap(), corrupt);
        assert_eq!(names_in(&own.dir()), [KEY, "existing.generation.json"]);
    }
}

#[tokio::test(flavor = "local")]
async fn restores_from_an_encrypted_records_plus_key_backup_at_a_new_root() {
    let (original, backup) = (Protected::empty(), Protected::empty());
    original.store.put_inputs(inputs("run-1")).await.unwrap();
    copy_directory(&original.dir(), &backup.dir());
    assert_eq!(backup.store.get_inputs("run-1").await.unwrap(), Some(inputs("run-1")));
}

#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn does_not_follow_key_or_record_symlinks_or_relax_existing_permissions() {
    let own = Protected::empty();
    own.store.put_inputs(inputs("run-1")).await.unwrap();
    let (key, record) = (own.path(KEY), own.path("run-1.inputs.json"));
    for path in [&key, &record] {
        let outside = own.root.join("outside");
        fs::rename(path, &outside).unwrap();
        fs::symlink(&outside, path, orrery_sys::fs::LinkKind::File).unwrap();
        refused(own.store.get_inputs("run-1").await, UNREADABLE);
        fs::rename(&outside, path).unwrap();
    }
    assert_eq!(own.store.get_inputs("run-1").await.unwrap(), Some(inputs("run-1")));
    fs::chmod(&record, 0o644).unwrap();
    refused(own.store.get_inputs("run-1").await, UNREADABLE);
    assert_eq!(fs::stat(&record).unwrap().mode & 0o777, 0o644);
}

#[tokio::test(flavor = "local")]
async fn keeps_legacy_workflow_snapshots_readable_and_encrypts_only_newly_recorded_ones() {
    let root = TempDir::new();
    let text = "id: legacy\nname: Legacy\nversion: '1'\nstart: e\nnodes: { e: { type: end } }\nedges: []";
    let legacy = parse_workflow(text, "workflow.yaml").unwrap();
    fs::mkdir_mode(root.join("workflows"), 0o755).unwrap();
    let mode = fs::stat(root.join("workflows")).unwrap().mode;
    fs::write_file(root.join("workflows/legacy@v1.json"), stringify(&legacy)).unwrap();
    let store = FileWorkflowVersionStore::new(root.path());
    assert_eq!(store.get("legacy", "1").await.unwrap(), Some(legacy.clone()));
    let mut next = legacy;
    next.version = "2".to_owned();
    next.vars.insert("secret".into(), json!(SECRET));
    assert!(store.put(&next).await.unwrap());
    assert_eq!(store.versions("legacy").await.unwrap(), ["1", "2"]);
    let sealed = fs::read_text(root.join("private-workflows/legacy@v2.json")).unwrap();
    assert!(!sealed.contains(SECRET));
    let again = FileWorkflowVersionStore::new(root.path());
    assert_eq!(again.get("legacy", "2").await.unwrap(), Some(next));
    assert_eq!(fs::stat(root.join("workflows")).unwrap().mode, mode);
}
