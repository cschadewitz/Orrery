//! Generated from packages/protocol/src/artifacts.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::views::ArtifactView;

pub const ARTIFACTS_LIST_METHOD: &str = "artifacts.list";

pub const ARTIFACTS_GET_METHOD: &str = "artifacts.get";

/// The default body cap: enough for any artifact a person wrote, short of a machine's dump.
pub const ARTIFACT_TEXT_LIMIT_BYTES: i64 = 1_000_000;

pub const ARTIFACT_OMITTED_REASONS: &[&str] = &["binary", "tooLarge"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactsListParams {
    /// One run's artifacts. Absent: every artifact in the store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// One logical name - every version of it, which is the panel's version list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Only what this step run produced: the artifact chips on a step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub produced_by_step_run_id: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ArtifactsListParams {
    fn default() -> Self {
        Self {
            run_id: None,
            name: None,
            kind: None,
            produced_by_step_run_id: None,
            limit: 200,
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactsListResult {
    /// Grouped by `name`, oldest version first: `v1, v2, v3` reads in that order.
    pub artifacts: Vec<ArtifactView>,
    /// How many match the filter, so a client can page without asking again.
    pub total: i64,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactsGetParams {
    /// Address by id, or by the (`runId`, `name`, `version?`) triple below - one or the other.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Absent means the latest version of that name in that run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// Bodies bigger than this are declined with `omitted.reason: "tooLarge"`.
    pub max_bytes: i64,
}

impl Default for ArtifactsGetParams {
    fn default() -> Self {
        Self {
            artifact_id: None,
            run_id: None,
            name: None,
            version: None,
            max_bytes: 1000000,
        }
    }
}

/// Why a body is not in the result. The size is on the `ArtifactView` beside it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactOmitted {
    pub reason: ArtifactOmittedReason,
    /// In words, because it is what a panel shows where the body would have been.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactsGetResult {
    pub artifact: ArtifactView,
    /// The body, verbatim. Present exactly when `omitted` is absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Protocol 2.11 (#363): present when `text` is the body with the run's protected values
    /// replaced by `\[REDACTED]`, so not the bytes `artifact.size` and `artifact.contentHash`
    /// describe. `size` and `contentHash` here are the producing daemon's own figures for `text`
    /// as sent: what a copy is checked against for transport integrity. They are not evidence
    /// that the projection was redacted correctly or completely. `maxBytes` applies to `text` as
    /// sent, so a body that redaction makes longer than the limit is `omitted` (`tooLarge`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redacted: Option<ArtifactsGetResultRedacted>,
    /// Present exactly when `text` is absent: the body exists and is not being shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted: Option<ArtifactOmitted>,
    pub as_of: String,
}

impl ArtifactsGetResult {
    /// The fields without a default. The others have theirs.
    pub fn new(artifact: ArtifactView, as_of: String) -> Self {
        Self {
            artifact,
            text: None,
            redacted: None,
            omitted: None,
            as_of,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ArtifactOmittedReason {
        Binary = "binary",
        TooLarge = "tooLarge",
    }
}

/// Protocol 2.11 (#363): present when `text` is the body with the run's protected values
/// replaced by `\[REDACTED]`, so not the bytes `artifact.size` and `artifact.contentHash`
/// describe. `size` and `contentHash` here are the producing daemon's own figures for `text`
/// as sent: what a copy is checked against for transport integrity. They are not evidence
/// that the projection was redacted correctly or completely. `maxBytes` applies to `text` as
/// sent, so a body that redaction makes longer than the limit is `omitted` (`tooLarge`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactsGetResultRedacted {
    pub size: i64,
    pub content_hash: String,
}

/// `ArtifactsListParamsSchema`
pub static ARTIFACTS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1532);
/// `ArtifactsListResultSchema`
pub static ARTIFACTS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1533);
/// `ArtifactsGetParamsSchema`
pub static ARTIFACTS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1536);
/// `ArtifactOmittedSchema`
pub static ARTIFACT_OMITTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 1538);
/// `ArtifactsGetResultSchema`
pub static ARTIFACTS_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1542);
orrery_schema::parsed!(ArtifactsListParams, ARTIFACTS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(ArtifactsListResult, ARTIFACTS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(ArtifactsGetParams, ARTIFACTS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(ArtifactOmitted, ARTIFACT_OMITTED_SCHEMA);
orrery_schema::parsed!(ArtifactsGetResult, ARTIFACTS_GET_RESULT_SCHEMA);
