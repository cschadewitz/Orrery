//! Generated from packages/engine/src/continuation-admission.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationCommand {
    pub run_id: String,
    pub expected_boundary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<ContinuationCommandDecision>,
}

impl ContinuationCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, expected_boundary: String) -> Self {
        Self {
            run_id,
            expected_boundary,
            decision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub continuation_id: String,
    pub principal_id: String,
    pub workspace_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationCommandDecision {
    pub request_id: String,
    pub option_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ContinuationCommandDecision {
    /// The fields without a default. The others have theirs.
    pub fn new(request_id: String, option_id: String) -> Self {
        Self {
            request_id,
            option_id,
            note: None,
        }
    }
}
