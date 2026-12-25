//! `XSchema.parse(raw)`, for the types this crate keeps.

use orrery_base::{Json, Result};
use orrery_js::json as js;
use orrery_model as model;
use orrery_schema::Schema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::generated;

/// A type that was made from a schema.
pub(crate) trait Checked: DeserializeOwned {
    fn schema() -> &'static Schema;
}

macro_rules! checked {
    ($($type:path => $schema:path,)*) => {
        $(impl Checked for $type {
            fn schema() -> &'static Schema {
                &$schema
            }
        })*
    };
}

checked! {
    model::Artifact => model::ARTIFACT_SCHEMA,
    model::Decision => model::DECISION_SCHEMA,
    model::Dependency => model::DEPENDENCY_SCHEMA,
    model::DiagnosticsRecord => model::DIAGNOSTICS_RECORD_SCHEMA,
    model::EventJournalCorrelation => model::EVENT_JOURNAL_CORRELATION_SCHEMA,
    model::FeedbackBatch => model::FEEDBACK_BATCH_SCHEMA,
    model::FeedbackBinding => model::FEEDBACK_BINDING_SCHEMA,
    model::FeedbackDispatchIntent => model::FEEDBACK_DISPATCH_INTENT_SCHEMA,
    model::FeedbackLane => model::FEEDBACK_LANE_SCHEMA,
    model::MemoryEvent => model::MEMORY_EVENT_SCHEMA,
    model::OrreryEvent => model::ORRERY_EVENT_SCHEMA,
    model::PeerEvent => model::PEER_EVENT_SCHEMA,
    model::Plan => model::PLAN_SCHEMA,
    model::PlanEvent => model::PLAN_EVENT_SCHEMA,
    model::Request => model::REQUEST_SCHEMA,
    model::Risk => model::RISK_SCHEMA,
    model::UiViewEvent => model::UI_VIEW_EVENT_SCHEMA,
    model::WorkItem => model::WORK_ITEM_SCHEMA,
    model::WorkflowDefinition => model::WORKFLOW_DEFINITION_SCHEMA,
    generated::ExecutionInputs => generated::execution_store::EXECUTION_INPUTS_SCHEMA,
    generated::Lease => generated::lease_store::LEASE_SCHEMA,
    generated::WorkItemClaim => generated::claim_store::WORK_ITEM_CLAIM_SCHEMA,
    generated::execution_store::Overlay => generated::execution_store::OVERLAY_SCHEMA,
    generated::execution_store::Payload => generated::execution_store::PAYLOAD_SCHEMA,
    generated::memory_usage::UsageFile => generated::memory_usage::USAGE_FILE_SCHEMA,
}

/// `Schema.parse(raw)`: the value with its defaults, or the thrown `ZodError`.
pub(crate) fn parse<T: Checked>(raw: Json) -> Result<T> {
    Ok(T::schema().read(&raw)?)
}

/// `Schema.parse(value)` of a value the program made.
pub(crate) fn check<T: Checked + Serialize>(value: &T) -> Result<T> {
    parse(js::to_value(value))
}
