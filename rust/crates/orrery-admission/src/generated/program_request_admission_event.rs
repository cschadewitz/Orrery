//! Generated from packages/engine/src/program/request-admission-event.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestAdmissionCorrelation {
    pub request_admission_id: String,
}
