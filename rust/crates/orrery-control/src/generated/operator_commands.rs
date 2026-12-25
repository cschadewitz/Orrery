//! Generated from packages/daemon/src/operator-commands.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorAnswerCommand {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub option_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_revision: Option<String>,
}

impl OperatorAnswerCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, step_run_id: String, request_id: String, option_id: String) -> Self {
        Self {
            run_id,
            step_run_id,
            request_id,
            option_id,
            note: None,
            presentation_revision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorCancelCommand {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl OperatorCancelCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self { run_id, reason: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl Binding {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            request_id: None,
        }
    }
}

/// `AnswerCommandSchema`
pub static ANSWER_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 20);
/// `CancelCommandSchema`
pub static CANCEL_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 21);
/// `BindingSchema`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 22);
orrery_schema::parsed!(OperatorAnswerCommand, ANSWER_COMMAND_SCHEMA);
orrery_schema::parsed!(OperatorCancelCommand, CANCEL_COMMAND_SCHEMA);
orrery_schema::parsed!(Binding, BINDING_SCHEMA);
