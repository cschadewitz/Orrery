//! Generated from packages/engine/src/program/request-admission-event.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestAdmissionCorrelation {
    pub request_admission_id: String,
}

/// `RequestAdmissionCorrelationSchema`
pub static REQUEST_ADMISSION_CORRELATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2);
orrery_schema::parsed!(RequestAdmissionCorrelation, REQUEST_ADMISSION_CORRELATION_SCHEMA);
