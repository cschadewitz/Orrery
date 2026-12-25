//! Server-internal retry contracts, from packages/core/src/model/admission-retry.ts. Keys identify
//! intent, never authority or execution.
//!
//! A command, a binding and a result are JSON here: that is what the retry journal seals, compares
//! and hands back. Each operation reads its own command type out of it.

use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, JsonObject, LocalBoxFuture, OrreryError, Result, Work};
use orrery_js::json::to_value;
use orrery_js::string;
use serde::{Deserialize, Serialize, Serializer};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

impl RetryOptions {
    pub fn keyed(key: impl Into<String>) -> Self {
        RetryOptions {
            idempotency_key: Some(key.into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RetryOperationKind {
    #[serde(rename = "request.submit")]
    RequestSubmit,
    #[serde(rename = "run.admit")]
    RunAdmit,
    #[serde(rename = "revision.submit")]
    RevisionSubmit,
    #[serde(rename = "revision.replace")]
    RevisionReplace,
    #[serde(rename = "run.continue")]
    RunContinue,
    /// A checkpoint attempt of a failed run (#357).
    #[serde(rename = "run.recover")]
    RunRecover,
    /// A durable gate answer through `operator.answer` with a retry key (#474).
    #[serde(rename = "input.answer")]
    InputAnswer,
    /// A run cancellation through `operator.cancel` with a retry key (#474).
    #[serde(rename = "run.cancel")]
    RunCancel,
}

impl RetryOperationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RetryOperationKind::RequestSubmit => "request.submit",
            RetryOperationKind::RunAdmit => "run.admit",
            RetryOperationKind::RevisionSubmit => "revision.submit",
            RetryOperationKind::RevisionReplace => "revision.replace",
            RetryOperationKind::RunContinue => "run.continue",
            RetryOperationKind::RunRecover => "run.recover",
            RetryOperationKind::InputAnswer => "input.answer",
            RetryOperationKind::RunCancel => "run.cancel",
        }
    }
}

impl fmt::Display for RetryOperationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How to go on after `in-progress`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RetryRecovery {
    #[default]
    #[serde(rename = "inspect-or-retry")]
    InspectOrRetry,
}

/// A receipt as the retry journal hands it back: canonical JSON, so its keys are in order at every
/// depth. A type here has its own order, and what a client gets is the journal's.
pub fn in_journal_order(receipt: &impl Serialize) -> Json {
    fn sorted(value: Json) -> Json {
        match value {
            Json::Array(items) => items.into_iter().map(sorted).collect(),
            Json::Object(fields) => {
                let mut fields: Vec<_> = fields.into_iter().collect();
                fields.sort_by(|(a, _), (b, _)| string::compare(a, b));
                Json::Object(fields.into_iter().map(|(key, value)| (key, sorted(value))).collect())
            }
            plain => plain,
        }
    }
    sorted(to_value(receipt))
}

/// `in_journal_order` for `#[serde(serialize_with)]`.
pub fn serialize_in_journal_order<T: Serialize, S: Serializer>(receipt: &T, serializer: S) -> Result<S::Ok, S::Error> {
    in_journal_order(receipt).serialize(serializer)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum RetryResult<T> {
    #[serde(bound(serialize = "T: Serialize"))]
    Resolved {
        operation_id: String,
        replayed: bool,
        #[serde(serialize_with = "serialize_in_journal_order")]
        result: T,
    },
    InProgress {
        operation_id: String,
        recovery: RetryRecovery,
    },
}

impl<T> RetryResult<T> {
    pub fn in_progress(operation_id: impl Into<String>) -> Self {
        RetryResult::InProgress {
            operation_id: operation_id.into(),
            recovery: RetryRecovery::InspectOrRetry,
        }
    }

    pub fn operation_id(&self) -> &str {
        match self {
            RetryResult::Resolved { operation_id, .. } | RetryResult::InProgress { operation_id, .. } => operation_id,
        }
    }

    /// The receipt, once there is one.
    pub fn result(&self) -> Option<&T> {
        match self {
            RetryResult::Resolved { result, .. } => Some(result),
            RetryResult::InProgress { .. } => None,
        }
    }

    pub fn try_map<U>(self, map: impl FnOnce(T) -> Result<U>) -> Result<RetryResult<U>> {
        Ok(match self {
            RetryResult::Resolved {
                operation_id,
                replayed,
                result,
            } => RetryResult::Resolved {
                operation_id,
                replayed,
                result: map(result)?,
            },
            RetryResult::InProgress { operation_id, recovery } => RetryResult::InProgress { operation_id, recovery },
        })
    }
}

/// `{ state: "absent" } | RetryResult<T>`: what a lookup by key answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetryLookup<T> {
    Absent,
    Found(RetryResult<T>),
}

impl<T: Serialize> Serialize for RetryLookup<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(tag = "state", rename_all = "kebab-case")]
        enum Absent {
            Absent,
        }
        match self {
            RetryLookup::Absent => Absent::Absent.serialize(serializer),
            RetryLookup::Found(result) => result.serialize(serializer),
        }
    }
}

/// Who makes a claim, checked again at every step. A command arrives as the journal has it, and a
/// compacted claim's as the few fields its tombstone kept.
#[async_trait(?Send)]
pub trait RetryAuthority {
    fn principal_id(&self) -> &str;
    fn workspace_id(&self) -> &str;
    async fn authorize(&self, command: &Json) -> Result<()>;
}

/// A [`RetryAuthority`] made of a closure.
pub struct RetryAuthorityFn<F> {
    pub principal_id: String,
    pub workspace_id: String,
    pub authorize: F,
}

#[async_trait(?Send)]
impl<F: AsyncFn(&Json) -> Result<()>> RetryAuthority for RetryAuthorityFn<F> {
    fn principal_id(&self) -> &str {
        &self.principal_id
    }

    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    async fn authorize(&self, command: &Json) -> Result<()> {
        (self.authorize)(command).await
    }
}

#[async_trait(?Send)]
pub trait RetryContext {
    fn operation_id(&self) -> &str;
    async fn read_binding(&self) -> Result<Option<JsonObject>>;
    /// Queued behind the bindings asked for before it. It is written even if the returned future is
    /// dropped before it is done.
    async fn bind(&self, binding: JsonObject) -> Result<()>;
    async fn reauthorize(&self) -> Result<()>;
}

#[async_trait(?Send)]
pub trait RetryOperation {
    fn kind(&self) -> RetryOperationKind;
    fn canonicalize(&self, command: &Json) -> Result<Json>;
    /// Whether [`validate_fresh`](Self::validate_fresh) exists. Without it a fresh claim is not
    /// authorized again under the catalog mutex either.
    fn validates_fresh(&self) -> bool {
        false
    }
    /// Trusted, bounded, effect-free validation before a fresh claim is published.
    /// Runs under the claim catalog mutex; any operation fence must already be held.
    /// Existing claims (including conflicts) skip this check.
    async fn validate_fresh(&self, _command: Json) -> Result<()> {
        Ok(())
    }
    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json>;
    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json>;
}

#[async_trait(?Send)]
pub trait RetryClaims {
    async fn execute(
        &self,
        operation: Rc<dyn RetryOperation>,
        command: Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<Json>>;
}

/// Composition supplies reserved error codes; no alternate error hierarchy.
pub trait RetryFaults {
    fn conflict(&self) -> OrreryError;
    fn limit(&self) -> OrreryError;
}

/// `admissionRetryFaults`.
#[derive(Clone, Copy, Debug, Default)]
pub struct AdmissionRetryFaults;

impl RetryFaults for AdmissionRetryFaults {
    fn conflict(&self) -> OrreryError {
        orrery_base::error::admission_retry_faults::conflict()
    }

    fn limit(&self) -> OrreryError {
        orrery_base::error::admission_retry_faults::limit()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryLimits {
    pub max_claims_per_workspace: i64,
    pub max_claims_per_principal: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryScope {
    pub workspace_id: String,
    pub principal_id: String,
    pub kind: RetryOperationKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RetryPhase {
    Claimed,
    Bound,
    Accepted,
}

/// All fields, including comparison and result, are protected execution material. They are in the
/// order the store seals them in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryRecord {
    pub operation_id: String,
    #[serde(flatten)]
    pub scope: RetryScope,
    pub command: Json,
    pub canonical: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<JsonObject>,
    /// `null` is a result; only `None` is the lack of one.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub result: Option<Json>,
    pub phase: RetryPhase,
}

fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Json>, D::Error> {
    Json::deserialize(deserializer).map(Some)
}

/// The ids a compacted claim's receipt named.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryTombstoneReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// The command fields a compacted claim's authority checks: a reader is authorized against these.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryTombstoneGrants {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

/// What a compacted claim keeps (#399): its identity and scope, and the ids its receipt named.
/// The command, binding and full receipt are gone; the key stays taken.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryTombstone {
    pub operation_id: String,
    #[serde(flatten)]
    pub scope: RetryScope,
    pub receipt: RetryTombstoneReceipt,
    pub grants: RetryTombstoneGrants,
    /// The binding's ids (its string fields), so an operation's own authorizer can reestablish
    /// the scope the claim resolved to (a Request's admission and its resolved workflow).
    pub binding: JsonObject,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RetryClaim {
    pub record: RetryRecord,
    pub fresh: bool,
}

/// `validateFresh?: () => Promise<void>`, called at most once per claim.
pub type FreshValidation<'a> = Box<dyn FnOnce() -> LocalBoxFuture<'a, Result<()>> + 'a>;

/// Where claims are kept. An error a callback returns must come back to the caller unchanged: some
/// callers recognize their own.
#[async_trait(?Send)]
pub trait RetryClaimStore {
    /// `validate_fresh` is server-internal only; it is invoked after a lookup miss, before any
    /// claim mutation.
    async fn claim(
        &self,
        scope: &RetryScope,
        key: Option<&str>,
        command: Json,
        canonical: &str,
        validate_fresh: Option<FreshValidation<'_>>,
    ) -> Result<RetryClaim>;
    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>>;
    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()>;
    async fn write(&self, record: &RetryRecord) -> Result<()>;
    /// Fixed-size discovery; the cursor is persisted by the store, no whole-ledger scan.
    async fn batch(&self) -> Result<Vec<String>>;
    /// `find`, for a store that has it.
    fn finder(&self) -> Option<&dyn RetryClaimFinder> {
        None
    }
    /// `tombstone`, for a store that compacts.
    fn tombstones(&self) -> Option<&dyn RetryTombstones> {
        None
    }
}

#[async_trait(?Send)]
pub trait RetryClaimFinder {
    /// The claim an idempotency key already made in this scope, or `None`. Never claims,
    /// creates a lookup salt or charges a quota: a caller that must not create work (a cancel
    /// whose admission answer was lost, #883) asks this instead of repeating the admission.
    async fn find(&self, scope: &RetryScope, key: &str) -> Result<Option<RetryRecord>>;
}

#[async_trait(?Send)]
pub trait RetryTombstones {
    /// The tombstone a compacted claim left (#399), or `None` when the claim is not compacted.
    /// `read` answers `None` for a compacted claim; a caller that must tell "never existed" from
    /// "compacted" asks this, and checks scope before saying anything about it.
    async fn tombstone(&self, operation_id: &str) -> Result<Option<RetryTombstone>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_base::json;
    use orrery_js::json::{from_value, stringify};

    #[test]
    fn writes_results_as_the_wire_has_them() {
        let resolved = RetryResult::Resolved {
            operation_id: "retry_1".into(),
            replayed: true,
            result: json!({ "state": "accepted" }),
        };
        let text = r#"{"state":"resolved","operationId":"retry_1","replayed":true,"result":{"state":"accepted"}}"#;
        assert_eq!(stringify(&resolved), text);
        assert_eq!(from_value::<RetryResult<Json>>(to_value(&resolved)).unwrap(), resolved);
        let pending = RetryResult::<Json>::in_progress("retry_2");
        let text = r#"{"state":"in-progress","operationId":"retry_2","recovery":"inspect-or-retry"}"#;
        assert_eq!(stringify(&pending), text);
        assert_eq!(stringify(&RetryLookup::Found(pending)), text);
        assert_eq!(stringify(&RetryLookup::<Json>::Absent), r#"{"state":"absent"}"#);
    }

    #[test]
    fn hands_a_typed_receipt_back_in_the_order_of_the_journal() {
        use crate::submission::DirectAdmissionResult;
        let resolved = RetryResult::Resolved {
            operation_id: "retry_1".into(),
            replayed: false,
            result: DirectAdmissionResult::Accepted {
                admission_id: "direct_1".into(),
                run_id: "run_1".into(),
            },
        };
        let receipt = r#"{"admissionId":"direct_1","runId":"run_1","state":"accepted"}"#;
        let text = format!(r#"{{"state":"resolved","operationId":"retry_1","replayed":false,"result":{receipt}}}"#);
        assert_eq!(stringify(&resolved), text);
        let nested = json!({ "b": [{ "d": 1, "c": null }], "a": "z" });
        assert_eq!(
            stringify(&in_journal_order(&nested)),
            r#"{"a":"z","b":[{"c":null,"d":1}]}"#
        );
    }

    #[test]
    fn keeps_a_null_result_apart_from_no_result() {
        let record = json!({
            "operationId": "retry_1", "workspaceId": "w", "principalId": "p", "kind": "input.answer",
            "command": null, "canonical": "null", "result": null, "phase": "accepted",
        });
        let read: RetryRecord = from_value(record.clone()).unwrap();
        assert_eq!((read.result.clone(), read.binding.clone()), (Some(Json::Null), None));
        assert_eq!(read.scope.kind, RetryOperationKind::InputAnswer);
        assert_eq!(stringify(&read), stringify(&record));
    }

    #[test]
    fn names_every_kind_as_it_is_stored() {
        use RetryOperationKind::*;
        for kind in [
            RequestSubmit,
            RunAdmit,
            RevisionSubmit,
            RevisionReplace,
            RunContinue,
            RunRecover,
            InputAnswer,
            RunCancel,
        ] {
            assert_eq!(to_value(&kind), json!(kind.as_str()));
        }
    }
}
