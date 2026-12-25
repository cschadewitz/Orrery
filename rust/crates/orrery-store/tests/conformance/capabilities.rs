//! The capability matrix, and the unit of work it gates.

use orrery_model::{Decision, Plan};
use orrery_schema::Parse as _;
use orrery_store::{STORE_CAPABILITIES, STORE_CONTRACT_VERSIONS, require_store_capability, run_unit_of_work};
use pretty_assertions::assert_eq;

use super::*;

/// That there is a value for every seam and every capability is in the matrix's type.
pub async fn declares_a_contract_version_for_every_seam<B: Backend>() {
    assert_eq!(B::CAPABILITIES.contracts, STORE_CONTRACT_VERSIONS);
}

pub async fn the_stores_it_opens_carry_the_same_matrix<B: Backend>() {
    assert_eq!(B::create().stores().capabilities, Some(B::CAPABILITIES));
}

pub async fn refuses_every_unsupported_capability_explicitly<B: Backend>() {
    for capability in STORE_CAPABILITIES {
        let answer = require_store_capability(&B::CAPABILITIES, capability);
        if offers::<B>(capability) {
            answer.unwrap();
        } else {
            let error = refused(answer, ErrorCode::NotSupported);
            assert_eq!(error.details(), not_supported::<B>(capability).as_object());
        }
    }
}

fn not_supported<B: Backend>(capability: StoreCapability) -> Json {
    json!({ "capability": capability.as_str(), "backend": B::CAPABILITIES.backend })
}

pub async fn the_optional_event_store_methods_exist_exactly_when_the_matrix_says_so<B: Backend>() {
    let events = B::create().stores().events;
    assert_eq!(
        events.journal().is_some(),
        offers::<B>(StoreCapability::EventDurableUnique)
    );
    assert_eq!(
        events.observations().is_some(),
        offers::<B>(StoreCapability::EventObservation)
    );
}

fn plan() -> Plan {
    typed(json!({
        "id": "plan_1",
        "key": "p",
        "name": "P",
        "description": "",
        "status": "active",
        "requestIds": [],
        "riskMatrix": { "scale": 5, "thresholds": { "medium": 5, "high": 10, "critical": 16 } },
        "policy": orrery_js::json::to_value(&orrery_model::SchedulingPolicy::default()),
        "meta": {},
        "createdAt": "t",
        "updatedAt": "t",
    }))
}

fn decision() -> Decision {
    let decision = json!({
        "id": "d",
        "planId": "plan_1",
        "key": "d",
        "title": "D",
        "question": "Which?",
        "origin": { "kind": "human" },
        "createdAt": "t",
        "updatedAt": "t",
    });
    Decision::parse(&decision).unwrap()
}

pub async fn a_unit_of_work_commits_every_collection_together_or_is_refused<B: Backend>() {
    let backend = B::create();
    let stores = backend.stores();
    if !offers::<B>(StoreCapability::MetadataUnitOfWork) {
        let mut ran = false;
        let refusal = run_unit_of_work(&stores, async |_| {
            ran = true;
            Ok(())
        });
        let error = refused(refusal.await, ErrorCode::NotSupported);
        let details = not_supported::<B>(StoreCapability::MetadataUnitOfWork);
        assert_eq!(error.details(), details.as_object());
        // Refused, rather than run without atomicity.
        assert!(!ran);
        return;
    }
    // None of it, when the work fails.
    let aborted: Result<()> = run_unit_of_work(&stores, async |tx| {
        tx.plans.put(plan()).await?;
        tx.decisions.put(decision()).await?;
        Err(OrreryError::plain("abort"))
    })
    .await;
    assert_eq!(aborted.unwrap_err().message(), "abort");
    assert_eq!(stores.plan.plans.get("plan_1").await.unwrap(), None);
    assert_eq!(stores.plan.decisions.get("d").await.unwrap(), None);
    run_unit_of_work(&stores, async |tx| tx.plans.put(plan()).await)
        .await
        .unwrap();
    assert_eq!(stores.plan.plans.get("plan_1").await.unwrap(), Some(plan()));
}
