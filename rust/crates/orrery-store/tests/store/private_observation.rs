//! Request-local protected reads retain opaque fingerprints and verify without rehydration.

use std::cell::RefCell;

use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_model::OrreryEventInput;
use orrery_store::generated::{ExecutionInputs, ExecutionSensitivity};
use orrery_store::{
    ExecutionObservation, ExecutionObserveLimits, ExecutionPayloadReference, ExecutionStore, FileExecutionStore,
    InMemoryExecutionStore, observe,
};
use pretty_assertions::assert_eq;
use tokio::sync::oneshot;

use crate::support::{TempDir, assert_code, count, fail_once, names_in, typed, under, write};

const SECRET: &str = "observation-private-synthetic-value";

fn inputs(run_id: &str) -> ExecutionInputs {
    typed(json!({
        "runId": run_id,
        "workflowId": "workflow",
        "workflowVersion": "1",
        "vars": { "secret": SECRET },
        "sensitiveNames": ["secret"],
        "secrets": [SECRET],
    }))
}

fn sensitivity(secrets: &[&str]) -> ExecutionSensitivity {
    typed(json!({ "sensitiveNames": [], "secrets": secrets }))
}

fn vars_set(vars: Json) -> OrreryEventInput {
    typed(json!({ "runId": "run", "type": "vars.set", "payload": { "vars": vars } }))
}

async fn memory() -> InMemoryExecutionStore {
    let store = InMemoryExecutionStore::new();
    store.put_inputs(inputs("run")).await.unwrap();
    store
}

struct Fixture {
    root: TempDir,
    store: FileExecutionStore,
    dir: String,
}

async fn fixture() -> Fixture {
    let root = TempDir::new();
    let store = FileExecutionStore::new(root.path());
    store.put_inputs(inputs("run")).await.unwrap();
    store
        .put_generation("generation", json!({ "secret": SECRET }))
        .await
        .unwrap();
    for own in references() {
        let vars = json!({ "ref": own.r#ref, "secret": SECRET });
        store.put_payload(&own.r#ref, vars_set(vars)).await.unwrap();
    }
    let dir = root.join("private-execution");
    Fixture { root, store, dir }
}

fn references() -> Vec<ExecutionPayloadReference> {
    let reference = |r#ref: &str| ExecutionPayloadReference {
        run_id: "run".into(),
        r#ref: r#ref.into(),
        r#type: "vars.set".into(),
    };
    vec![reference("first"), reference("second")]
}

async fn observe_all(store: &FileExecutionStore) -> Result<ExecutionObservation> {
    let work = async || {
        store.get_generation("generation").await?;
        store.get_payloads(references()).await
    };
    Ok(watch(store, 100, work).await?.1)
}

async fn watch<T>(
    store: &dyn ExecutionStore,
    max_records: i64,
    work: impl AsyncFnOnce() -> Result<T>,
) -> Result<(T, ExecutionObservation)> {
    observe(store.observer().unwrap(), work, ExecutionObserveLimits { max_records }).await
}

async fn unchanged(observed: &ExecutionObservation) {
    observed.verify_unchanged().await.unwrap();
}

async fn changed(observed: &ExecutionObservation) {
    assert_code(observed.verify_unchanged().await, ErrorCode::RunState);
}

/// Each of these holds for every store that can observe.
macro_rules! every_store {
    ($($name:ident),* $(,)?) => {
        mod in_memory {
            $(#[tokio::test(flavor = "local")]
            async fn $name() {
                super::$name(&super::memory().await).await;
            })*
        }
        mod on_files {
            $(#[tokio::test(flavor = "local")]
            async fn $name() {
                let own = super::fixture().await;
                super::$name(&own.store).await;
            })*
        }
    };
}

every_store!(
    returns_isolated_values_and_a_verifier,
    observes_a_missing_record_and_missing_membership,
    rejects_overbudget_observations_and_cannot_swallow_the_limit,
    preserves_the_callers_errors,
    blocks_all_writes_in_scope,
    isolates_concurrent_scopes_and_unrelated_writes,
    detects_added_overlays_and_ignores_other_runs_membership,
    refuses_an_observation_inside_another,
    refuses_a_read_that_differs_from_the_one_before_it,
    sensitivity_only_grows_and_payloads_keep_what_they_were_written_under,
    a_retry_snapshot_is_the_only_generation_that_can_be_removed,
);

async fn returns_isolated_values_and_a_verifier(store: &dyn ExecutionStore) {
    let (value, observation) = watch(store, 100, async || {
        let mut value = store.get_inputs("run").await?.unwrap();
        value.vars.insert("secret".into(), "caller changed its copy".into());
        Ok("public-result")
    })
    .await
    .unwrap();
    assert_eq!(value, "public-result");
    observation.assert_unchanged().expect("a synchronous check").unwrap();
    unchanged(&observation).await;
    let kept = store.get_inputs("run").await.unwrap().unwrap();
    assert_eq!(kept.vars["secret"], SECRET);
}

async fn observes_a_missing_record_and_missing_membership(store: &dyn ExecutionStore) {
    let ((), observed) = watch(store, 100, async || {
        assert_eq!(store.get_generation("absent").await?, None);
        assert_eq!(store.get_inputs("absent").await?, None);
        Ok(())
    })
    .await
    .unwrap();
    store.put_generation("absent", json!({ "value": "new" })).await.unwrap();
    changed(&observed).await;
    let (_, missing) = watch(store, 100, async || store.get_inputs("absent").await)
        .await
        .unwrap();
    store.put_inputs(inputs("absent")).await.unwrap();
    changed(&missing).await;
}

async fn rejects_overbudget_observations_and_cannot_swallow_the_limit(store: &dyn ExecutionStore) {
    let swallowed = watch(store, 0, async || {
        let _ = store.get_inputs("run").await;
        Ok(())
    });
    let error = assert_code(swallowed.await, ErrorCode::RunState);
    assert!(error.message().contains("limit"), "{error:?}");
    assert_code(watch(store, -1, async || Ok(())).await, ErrorCode::RunState);
}

async fn preserves_the_callers_errors(store: &dyn ExecutionStore) {
    let error = OrreryError::plain("revision-publication-uncertain");
    let result = watch(store, 100, async || Err::<(), _>(error.clone())).await;
    assert_eq!(format!("{:?}", result.err().unwrap()), format!("{error:?}"));
}

async fn blocks_all_writes_in_scope(store: &dyn ExecutionStore) {
    for write in 0..4 {
        let observed = watch(store, 100, async || {
            let refused = match write {
                0 => store.put_generation("new", json!({})).await,
                1 => store.put_inputs(inputs("new")).await,
                2 => store.add_sensitivity("run", sensitivity(&["new"])).await,
                _ => store.put_payload("new", vars_set(json!({}))).await,
            };
            assert_code(refused, ErrorCode::RunState);
            Ok(())
        });
        assert_code(observed.await, ErrorCode::RunState);
    }
    assert_eq!(store.get_generation("new").await.unwrap(), None);
    assert_eq!(store.get_inputs("new").await.unwrap(), None);
    assert_eq!(store.get_inputs("run").await.unwrap().unwrap().secrets, [SECRET]);
}

async fn isolates_concurrent_scopes_and_unrelated_writes(store: &dyn ExecutionStore) {
    let (ready, is_ready) = oneshot::channel();
    let (release, is_released) = oneshot::channel();
    let first = watch(store, 100, async move || {
        store.get_inputs("run").await?;
        ready.send(()).unwrap();
        is_released.await.unwrap();
        Ok(())
    });
    let rest = async {
        is_ready.await.unwrap();
        let (_, second) = watch(store, 1, async || store.get_generation("independent").await)
            .await
            .unwrap();
        store.put_generation("independent", json!({})).await.unwrap();
        release.send(()).unwrap();
        second
    };
    let (first, second) = tokio::join!(first, rest);
    unchanged(&first.unwrap().1).await;
    changed(&second).await;
}

async fn detects_added_overlays_and_ignores_other_runs_membership(store: &dyn ExecutionStore) {
    store.put_inputs(inputs("other")).await.unwrap();
    let (_, observed) = watch(store, 100, async || store.get_inputs("run").await).await.unwrap();
    store
        .add_sensitivity("other", sensitivity(&["other-secret"]))
        .await
        .unwrap();
    unchanged(&observed).await;
    store
        .add_sensitivity("run", sensitivity(&["new-secret"]))
        .await
        .unwrap();
    changed(&observed).await;
}

async fn refuses_an_observation_inside_another(store: &dyn ExecutionStore) {
    let inner = RefCell::new(None);
    let outer = watch(store, 100, async || {
        inner.replace(watch(store, 100, async || Ok(())).await.err());
        Ok(())
    });
    // On files the refusal also fails the outer observation; in memory it does not.
    let _ = outer.await;
    assert!(inner.take().unwrap().is(ErrorCode::RunState));
}

/// A scope sees one state of the store, even when another caller writes between its reads.
async fn refuses_a_read_that_differs_from_the_one_before_it(store: &dyn ExecutionStore) {
    let (read, is_read) = oneshot::channel();
    let (written, is_written) = oneshot::channel();
    let observed = watch(store, 100, async move || {
        store.get_inputs("run").await?;
        read.send(()).unwrap();
        is_written.await.unwrap();
        assert_code(store.get_inputs("run").await, ErrorCode::RunState);
        Ok(())
    });
    let write = async {
        is_read.await.unwrap();
        store
            .add_sensitivity("run", sensitivity(&["new-secret"]))
            .await
            .unwrap();
        written.send(()).unwrap();
    };
    let (observed, ()) = tokio::join!(observed, write);
    assert_code(observed, ErrorCode::RunState);
}

/// Work left running after its observation ended reads nothing more under it.
#[tokio::test(flavor = "local")]
async fn a_read_after_the_observation_has_ended_is_refused() {
    let store = memory().await;
    let (end, is_ended) = oneshot::channel();
    let (late, _) = watch(&store, 100, async || {
        let own = store.clone();
        Ok(Promise::spawn(async move {
            is_ended.await.unwrap();
            own.get_inputs("run").await.map(|_| ())
        }))
    })
    .await
    .unwrap();
    end.send(()).unwrap();
    assert_code(late.await, ErrorCode::RunState);
}

/// The merged view: names once, secrets with their overlay, and what a payload was written under.
async fn sensitivity_only_grows_and_payloads_keep_what_they_were_written_under(store: &dyn ExecutionStore) {
    let overlay = |name: &str| typed(json!({ "sensitiveNames": ["secret", name], "secrets": [name] }));
    store.add_sensitivity("run", overlay("one")).await.unwrap();
    store.add_sensitivity("run", overlay("two")).await.unwrap();
    let merged = store.get_inputs("run").await.unwrap().unwrap();
    // The overlays of a file store come in the order of their names, which are random.
    let own = merged.sensitive_names[1..].to_vec();
    assert!(own == ["one", "two"] || own == ["two", "one"], "{own:?}");
    assert_eq!(merged.sensitive_names[0], "secret");
    assert_eq!(merged.secrets[0], SECRET);
    assert_eq!(merged.secrets[1..], own);
    let refs = merged.sensitivity_refs.unwrap();
    assert_eq!(refs.len(), 2);
    assert!(refs.is_sorted());

    store.put_payload("ref", vars_set(json!({ "a": 1 }))).await.unwrap();
    assert_code(store.put_payload("ref", vars_set(json!({}))).await, ErrorCode::RunState);
    let payload = store.get_payload("run", "ref", "vars.set").await.unwrap();
    assert_eq!(payload, json!({ "vars": { "a": 1 } }));
    let reference = |r#ref: &str| ExecutionPayloadReference {
        run_id: "run".into(),
        r#ref: r#ref.into(),
        r#type: "vars.set".into(),
    };
    store.put_payload("ref/2", vars_set(json!({ "a": 2 }))).await.unwrap();
    let batch = store
        .get_payloads(vec![reference("ref/2"), reference("ref")])
        .await
        .unwrap();
    assert_eq!(batch, [json!({ "vars": { "a": 2 } }), json!({ "vars": { "a": 1 } })]);
    assert_eq!(store.get_payloads(vec![]).await.unwrap(), [] as [Json; 0]);
    let some_missing = store.get_payloads(vec![reference("ref"), reference("absent")]).await;
    assert_code(some_missing, ErrorCode::RunState);
    assert_code(store.get_payload("other", "ref", "vars.set").await, ErrorCode::RunState);
    assert_code(
        store.get_payload("run", "ref", "run.started").await,
        ErrorCode::RunState,
    );
    assert_code(
        store.get_payload("run", "absent", "vars.set").await,
        ErrorCode::RunState,
    );
}

async fn a_retry_snapshot_is_the_only_generation_that_can_be_removed(store: &dyn ExecutionStore) {
    const REF: &str = "0b9f2f5e-5d0c-4c39-9a57-0f2f6f6a1c11";
    let snapshots = store.retry_snapshots().unwrap();
    let id = format!("admission-retry-{REF}");
    store.put_generation(&id, json!({})).await.unwrap();
    for other in [
        "",
        "../x",
        &REF.to_uppercase(),
        &REF.replace('-', ""),
        &format!("{REF}\n"),
    ] {
        assert_code(snapshots.remove_retry_snapshot(other).await, ErrorCode::RunState);
    }
    assert!(snapshots.remove_retry_snapshot(REF).await.unwrap());
    assert!(!snapshots.remove_retry_snapshot(REF).await.unwrap());
    assert_eq!(store.get_generation(&id).await.unwrap(), None);
}

mod file_observation_verification {
    use std::sync::atomic::Ordering;

    use pretty_assertions::assert_eq;

    use super::*;

    /// Refused, and nothing of the record gets out with the refusal.
    async fn refused(observed: &ExecutionObservation) {
        for error in [
            observed.verify_unchanged().await,
            observed.assert_unchanged().expect("a synchronous check"),
        ] {
            let error = assert_code(error, ErrorCode::RunState);
            assert!(!format!("{error:?}").contains(SECRET), "{error:?}");
        }
    }

    #[tokio::test(flavor = "local")]
    async fn hydrates_each_record_once_and_verification_reads_it_once_more() {
        let Fixture {
            root: _root,
            store,
            dir,
        } = fixture().await;
        let (opened, _guard) = count("open", under(&dir, ".json"));
        let observed = observe_all(&store).await.unwrap();
        // The generation, both payloads, and the run's inputs a single time for the two of them.
        assert_eq!(opened.swap(0, Ordering::SeqCst), 4);
        unchanged(&observed).await;
        assert_eq!(opened.load(Ordering::SeqCst), 4);
    }

    #[tokio::test(flavor = "local")]
    async fn streams_verification_with_bounded_reads() {
        let Fixture {
            root: _root,
            store,
            dir,
        } = fixture().await;
        let large = json!({ "secret": SECRET.repeat(10_000) });
        store.put_generation("large", large).await.unwrap();
        let (_, observed) = watch(&store, 100, async || store.get_generation("large").await)
            .await
            .unwrap();
        let (chunks, _guard) = count("read", under(&dir, "large.generation.json"));
        unchanged(&observed).await;
        assert!(chunks.load(Ordering::SeqCst) > 3, "{chunks:?}");
    }

    #[tokio::test(flavor = "local")]
    async fn rejects_same_size_rewrites_with_the_same_time() {
        let Fixture {
            root: _root,
            store,
            dir,
        } = fixture().await;
        let observed = observe_all(&store).await.unwrap();
        let target = format!("{dir}/first.payload.json");
        let before = std::fs::metadata(&target).unwrap();
        let mut bytes = std::fs::read(&target).unwrap();
        let start = br#""ciphertext":""#;
        let at = bytes.windows(start.len()).position(|part| part == start).unwrap() + start.len();
        bytes[at] ^= 1;
        write(&target, bytes);
        let file = std::fs::File::options().write(true).open(&target).unwrap();
        file.set_modified(before.modified().unwrap()).unwrap();
        refused(&observed).await;
    }

    #[tokio::test(flavor = "local")]
    async fn fails_closed_after_any_change() {
        type Change = fn(&Fixture, &str, &str);
        let changes: &[(&str, Change)] = &[
            ("key rotation", |_, key, _| write(key, [2; 32])),
            ("key removal", |_, key, _| std::fs::remove_file(key).unwrap()),
            ("key truncation", |_, key, _| write(key, [0; 3])),
            ("record replacement", |_, _, record| {
                let copy = format!("{record}.copy");
                std::fs::copy(record, &copy).unwrap();
                std::fs::rename(copy, record).unwrap();
            }),
            ("directory replacement", |own, _, _| {
                let old = own.root.join("old");
                std::fs::rename(&own.dir, &old).unwrap();
                std::fs::create_dir(&own.dir).unwrap();
                std::fs::set_permissions(&own.dir, std::fs::metadata(&old).unwrap().permissions()).unwrap();
                for name in names_in(&old) {
                    std::fs::copy(format!("{old}/{name}"), format!("{}/{name}", own.dir)).unwrap();
                }
            }),
            ("corrupt ciphertext", |_, _, record| {
                write(record, format!("invalid-{SECRET}"));
            }),
        ];
        for (name, change) in changes {
            println!("{name}");
            let own = fixture().await;
            let observed = observe_all(&own.store).await.unwrap();
            let (key, record) = (
                format!("{}/.execution-key", own.dir),
                format!("{}/first.payload.json", own.dir),
            );
            change(&own, &key, &record);
            refused(&observed).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "local")]
    async fn fails_closed_after_a_change_of_mode_or_a_symlink() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        for name in [".execution-key", "first.payload.json", ""] {
            for linked in [false, true] {
                println!("{name:?}, linked: {linked}");
                let Fixture { root, store, dir } = fixture().await;
                let observed = observe_all(&store).await.unwrap();
                let target = if name.is_empty() { dir } else { format!("{dir}/{name}") };
                if linked {
                    let other = root.join("symlink-target");
                    std::fs::rename(&target, &other).unwrap();
                    symlink(&other, &target).unwrap();
                } else {
                    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o777)).unwrap();
                }
                refused(&observed).await;
            }
        }
    }

    #[tokio::test(flavor = "local")]
    async fn rejects_removed_sensitivity_and_new_files_in_an_absent_directory() {
        let Fixture { root, store, dir } = fixture().await;
        store
            .add_sensitivity("run", sensitivity(&["overlay-secret"]))
            .await
            .unwrap();
        let (_, observed) = watch(&store, 100, async || store.get_inputs("run").await)
            .await
            .unwrap();
        let names = names_in(&dir);
        let overlay = names.iter().find(|name| name.contains(".sensitivity.")).unwrap();
        std::fs::remove_file(format!("{dir}/{overlay}")).unwrap();
        refused(&observed).await;

        let empty = FileExecutionStore::new(&root.join("empty"));
        let (_, missing) = watch(&empty, 100, async || empty.get_inputs("new").await)
            .await
            .unwrap();
        empty.put_inputs(inputs("new")).await.unwrap();
        refused(&missing).await;
    }

    #[tokio::test(flavor = "local")]
    async fn bounds_the_members_and_rejects_corrupt_ciphertext_at_the_first_pass() {
        let Fixture {
            root: _root,
            store,
            dir,
        } = fixture().await;
        store.add_sensitivity("run", sensitivity(&[])).await.unwrap();
        let over = watch(&store, 3, async || store.get_inputs("run").await).await;
        let error = assert_code(over, ErrorCode::RunState);
        assert!(error.message().contains("limit"), "{error:?}");
        write(&format!("{dir}/first.payload.json"), format!("corrupt-{SECRET}"));
        assert_code(observe_all(&store).await, ErrorCode::RunState);
    }

    #[tokio::test(flavor = "local")]
    async fn fails_closed_on_verification_io_errors() {
        let Fixture {
            root: _root,
            store,
            dir,
        } = fixture().await;
        store.get_payloads(references()).await.unwrap();
        let observed = observe_all(&store).await.unwrap();
        let fault = fail_once("open", under(&dir, ""));
        let error = assert_code(observed.verify_unchanged().await, ErrorCode::RunState);
        assert!(fault.happened());
        assert!(!format!("{error:?}").contains("EIO"), "{error:?}");
    }
}
