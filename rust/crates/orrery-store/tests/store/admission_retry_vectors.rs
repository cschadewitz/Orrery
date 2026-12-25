//! Retry journals that TypeScript wrote, whole or stopped half way, and what both make of them:
//! rust/vectors/store/admission-retry.rec.mjs.

use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::{CompactedRetryClaim, Json, Result, json};
use orrery_js::json as js;
use orrery_model::admission_retry::{
    AdmissionRetryFaults, RetryClaimFinder as _, RetryClaimStore as _, RetryOperationKind, RetryRecord, RetryScope,
    RetryTombstones as _,
};
use orrery_store::{
    ContinuationLocatorStore as _, ContinuationLocatorStoreOptions, FileContinuationLocatorStore, FileExecutionStore,
    FileRetryClaimStore, RetryClaimStoreOptions, RetryClosedWork,
};
use pretty_assertions::assert_eq;
use serde::Deserialize;

use crate::support::{Written, names_in, read, restore};

#[derive(Deserialize)]
struct Journal {
    scope: Scope,
    claims: Vec<Claim>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scope {
    workspace_id: String,
    principal_id: String,
}

#[derive(Deserialize)]
struct Claim {
    kind: RetryOperationKind,
    key: Option<String>,
    command: Json,
}

#[derive(Deserialize)]
struct Answer {
    files: Vec<Written>,
    reads: Json,
}

fn answer(lookup: Result<Option<RetryRecord>>) -> Json {
    match lookup {
        Ok(record) => json!({ "record": record }),
        Err(error) => {
            let compacted = error.downcast_ref::<CompactedRetryClaim>().expect("a compacted claim");
            json!({ "compacted": compacted.operation_id, "matches": compacted.matches })
        }
    }
}

/// What the recorder's `readAll` reads, in the same order: it repairs a journal that was stopped half way.
async fn read_all(dir: &str, given: Journal) -> Json {
    let execution = Rc::new(FileExecutionStore::new(dir));
    let retries = FileRetryClaimStore::new(RetryClaimStoreOptions {
        store_dir: dir.to_owned(),
        execution: execution.clone(),
        faults: Rc::new(AdmissionRetryFaults),
        limits: None,
        lock_timeout_ms: Some(5_000),
    })
    .unwrap();
    let locators = FileContinuationLocatorStore::new(ContinuationLocatorStoreOptions {
        store_dir: dir.to_owned(),
        execution,
        retries: Rc::new(retries.clone()),
        lock_timeout_ms: Some(5_000),
    });
    let closed = match retries.closed_work_state().await {
        RetryClosedWork::Empty => "empty",
        RetryClosedWork::Parked => "parked",
        RetryClosedWork::UnsupportedGeneration => "unsupported-generation",
    };
    let batch = retries.batch().await.unwrap();
    let (mut journal, mut operations) = (BTreeMap::new(), BTreeMap::new());
    let public = format!("{dir}/admission-retries");
    for name in names_in(&public) {
        journal.insert(name.clone(), read(&format!("{public}/{name}")));
        let Some(id) = name.strip_suffix(".json").filter(|id| id.starts_with("retry_")) else {
            continue;
        };
        let record = retries.read(id).await.unwrap();
        let tombstone = retries.tombstone(id).await.unwrap();
        operations.insert(id.to_owned(), json!({ "record": record, "tombstone": tombstone }));
    }
    let mut keys = Vec::new();
    for Claim { kind, key, command } in given.claims {
        let Some(key) = key else { continue };
        let scope = RetryScope {
            workspace_id: given.scope.workspace_id.clone(),
            principal_id: given.scope.principal_id.clone(),
            kind,
        };
        let replay = async |canonical: &str| {
            let claim = retries
                .claim(&scope, Some(&key), command.clone(), canonical, None)
                .await;
            answer(claim.map(|claim| Some(claim.record)))
        };
        keys.push(json!({
            "found": answer(retries.find(&scope, &key).await),
            "same": replay(&js::stringify(&command)).await,
            "changed": replay("changed").await,
        }));
    }
    let locators = locators.batch().await.unwrap();
    json!({
        "closed": closed,
        "batch": batch,
        "journal": journal,
        "operations": operations,
        "keys": keys,
        "locators": js::to_value(&locators),
    })
}

/// A replay of a claim that was never published makes a new one, under a random id.
fn without_random_ids(reads: &mut Json, known: &Json) {
    let keys = reads["keys"].as_array_mut().unwrap();
    for (key, known) in keys.iter_mut().zip(known["keys"].as_array().unwrap()) {
        if known["found"]["record"].is_null() && known["found"].get("compacted").is_none() {
            for replay in ["same", "changed"] {
                key[replay]["record"]["operationId"] = known[replay]["record"]["operationId"].clone();
            }
        }
    }
}

#[tokio::test(flavor = "local")]
async fn makes_of_a_journal_what_typescript_makes_of_it() {
    let vectors = orrery_vectors::load("store/admission-retry.journal");
    for case in vectors.cases() {
        let Answer { files, reads: expected } = case.answer.output();
        let dir = restore(&files);
        let mut reads = read_all(dir.path(), case.input()).await;
        without_random_ids(&mut reads, &expected);
        for (name, expected) in expected.as_object().unwrap() {
            assert_eq!(&reads[name], expected, "{}: {name}", case.name);
        }
    }
}
