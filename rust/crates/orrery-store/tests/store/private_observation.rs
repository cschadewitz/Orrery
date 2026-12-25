//! Request-local protected reads retain opaque fingerprints and verify without rehydration.

use std::cell::RefCell;

use orrery_base::{ErrorCode, OrreryError, Promise, Result, json};
use orrery_model::OrreryEventInput;
use orrery_store::generated::{ExecutionInputs, ExecutionSensitivity};
use orrery_store::{ExecutionObservation, ExecutionObserveLimits, ExecutionStore, InMemoryExecutionStore, observe};
use pretty_assertions::assert_eq;
use tokio::sync::oneshot;

use crate::support::{assert_code, typed};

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

fn vars_set(vars: orrery_base::Json) -> OrreryEventInput {
    typed(json!({ "runId": "run", "type": "vars.set", "payload": { "vars": vars } }))
}

async fn memory() -> InMemoryExecutionStore {
    let store = InMemoryExecutionStore::new();
    store.put_inputs(inputs("run")).await.unwrap();
    store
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
    outer.await.unwrap();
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

/// The merged view: names once, secrets in the order they were added, and what a payload was
/// written under.
#[tokio::test(flavor = "local")]
async fn sensitivity_only_grows_and_payloads_keep_what_they_were_written_under() {
    let store = memory().await;
    let overlay = |name: &str| typed(json!({ "sensitiveNames": ["secret", name], "secrets": [name] }));
    store.add_sensitivity("run", overlay("one")).await.unwrap();
    store.add_sensitivity("run", overlay("two")).await.unwrap();
    let merged = store.get_inputs("run").await.unwrap().unwrap();
    assert_eq!(merged.sensitive_names, ["secret", "one", "two"]);
    assert_eq!(merged.secrets, [SECRET, "one", "two"]);
    let refs = merged.sensitivity_refs.unwrap();
    assert_eq!(refs.len(), 2);
    assert!(refs.is_sorted());

    store.put_payload("ref", vars_set(json!({ "a": 1 }))).await.unwrap();
    assert_code(store.put_payload("ref", vars_set(json!({}))).await, ErrorCode::RunState);
    let payload = store.get_payload("run", "ref", "vars.set").await.unwrap();
    assert_eq!(payload, json!({ "vars": { "a": 1 } }));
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

#[tokio::test(flavor = "local")]
async fn a_retry_snapshot_is_the_only_generation_that_can_be_removed() {
    const REF: &str = "0b9f2f5e-5d0c-4c39-9a57-0f2f6f6a1c11";
    let store = memory().await;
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
