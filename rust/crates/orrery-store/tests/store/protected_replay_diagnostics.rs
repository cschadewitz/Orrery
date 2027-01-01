//! From packages/store/test/protected-replay-diagnostics.test.ts. Synthetic replay failures retain
//! only fixed internal diagnostics, never protected values: [`refused`] looks at all of an error.
//!
//! The TypeScript also makes the store's own `getInputs` throw forged errors and hostile objects. There is
//! no way to put such an error into this store; what the reader does with a validator's error is tested
//! beside it, in orrery-sys, and so is the terminal check that overrides a validator's refusal. Key
//! bytes are cleared by their type there.

use orrery_base::json;
use orrery_store::{ExecutionObserveLimits, ExecutionStore as _, observe};
use orrery_sys::fs::sync as fs;

use crate::protected_fixture::*;
use crate::support::fail_once;

const LIMIT: &str = "protected execution observation exceeds record limit";

async fn watch<T>(
    own: &Protected,
    max_records: i64,
    work: impl AsyncFnOnce() -> orrery_base::Result<T>,
) -> orrery_base::Result<T> {
    let observed = observe(&own.store, work, ExecutionObserveLimits { max_records }).await?;
    Ok(observed.0)
}

#[tokio::test(flavor = "local")]
async fn preserves_the_fixed_validator_diagnostic() {
    let own = Protected::new(2).await;
    for records in [1, 2] {
        let mut references = own.references(records);
        for reference in &mut references {
            reference.r#type = "run.started".to_owned();
        }
        refused(own.store.get_payloads(references).await, INVALID);
    }
}

#[tokio::test(flavor = "local")]
async fn rejects_malformed_tampered_swapped_and_missing_payloads() {
    for records in [1, 2] {
        for kind in ["malformed", "tampered", "swapped", "missing"] {
            let own = Protected::new(2).await;
            let target = own.path(&format!("event-{}.payload.json", records - 1));
            match kind {
                "malformed" => fs::write_file(&target, SECRET).unwrap(),
                "tampered" => tamper(&target),
                "swapped" => {
                    let other = own.path(&format!("event-{}.payload.json", records % 2));
                    fs::write_file(&target, fs::read_file(other).unwrap()).unwrap();
                }
                _ => fs::unlink(&target).unwrap(),
            }
            refused(own.read(records).await, UNREADABLE);
        }
    }
}

#[tokio::test(flavor = "local")]
async fn retains_fixed_authenticated_schema_input_and_sensitivity_refusals() {
    for records in [1, 2] {
        for kind in ["schema", "inputs", "sensitivity"] {
            let own = Protected::new(2).await;
            let record = json!({
                "runId": "run",
                "type": "vars.set",
                "payload": if kind == "schema" { json!([SECRET]) } else { json!({ "vars": { "secret": SECRET } }) },
                "sensitivityRefs": if kind == "sensitivity" { json!([SECRET]) } else { json!([]) },
            });
            let name = format!("event-{}.payload.json", records - 1);
            own.reseal(&name, record).await;
            if kind == "inputs" {
                fs::unlink(own.path("run.inputs.json")).unwrap();
            }
            refused(own.read(records).await, INVALID);
        }
    }
}

#[tokio::test(flavor = "local")]
async fn poisons_an_observation_even_when_a_validator_refusal_is_swallowed() {
    for records in [1, 2] {
        let own = Protected::new(2).await;
        let work = async || {
            let mut references = own.references(records);
            for reference in &mut references {
                reference.run_id = "wrong".to_owned();
            }
            refused(own.store.get_payloads(references).await, INVALID);
            Ok(json!({ "secret": SECRET }))
        };
        refused(watch(&own, 20, work).await, INVALID);
    }
}

#[tokio::test(flavor = "local")]
async fn poisons_observations_for_storage_failures() {
    for records in [1, 2] {
        for corrupt in [true, false] {
            let own = Protected::new(2).await;
            let file = own.path("event-0.payload.json");
            let fault = (!corrupt).then(|| fail_once("open", crate::support::at(&file)));
            if corrupt {
                fs::write_file(&file, SECRET).unwrap();
            }
            let work = async || {
                refused(own.read(records).await, UNREADABLE);
                Ok(json!({ "secret": SECRET }))
            };
            refused(watch(&own, 20, work).await, UNREADABLE);
            assert!(fault.is_none_or(|fault| fault.happened()));
        }
    }
}

#[tokio::test(flavor = "local")]
async fn retains_the_fixed_observation_limit_and_prevents_a_swallowed_limit_from_returning_output() {
    let own = Protected::new(2).await;
    let work = async || {
        refused(own.read(2).await, LIMIT);
        Ok(json!({ "secret": SECRET }))
    };
    refused(watch(&own, 0, work).await, LIMIT);
}

#[tokio::test(flavor = "local")]
async fn freshly_reads_a_replaced_key_on_the_next_replay() {
    for records in [1, 2] {
        let own = Protected::new(2).await;
        assert_eq!(own.read(records).await.unwrap(), expected(records));
        fs::write_file(own.path(KEY), [17; 32]).unwrap();
        refused(own.read(records).await, UNREADABLE);
    }
}

#[tokio::test(flavor = "local")]
async fn verification_still_checks_ciphertext_identity_without_returning_plaintext() {
    let own = Protected::new(2).await;
    let limits = ExecutionObserveLimits { max_records: 20 };
    let (_, observed) = observe(&own.store, async || own.read(2).await, limits).await.unwrap();
    observed.verify_unchanged().await.unwrap();
    fs::write_file(own.path("event-0.payload.json"), SECRET).unwrap();
    refused(observed.verify_unchanged().await, UNREADABLE);
}
