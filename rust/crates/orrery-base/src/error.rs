//! `OrreryError`, from packages/core/src/errors.ts.
//!
//! TypeScript throws anything: an `OrreryError`, another class of `Error`, now and then a string.
//! Rust returns one type for all of them, so `OrreryError` says which it is. `is_orrery()` is
//! `error instanceof OrreryError`; `downcast_ref::<T>()` is `error instanceof T` for the others.

use std::any::Any;
use std::error::Error as StdError;
use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::error_code::ErrorCode;

pub type Result<T, E = OrreryError> = std::result::Result<T, E>;

/// The object in an error's `details`, a log line's fields and the like.
pub type JsonObject = Map<String, Value>;

type Source = Arc<dyn StdError + Send + Sync + 'static>;

/// What a thrown value that is not an `Error` was: `typeof value`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThrownKind {
    String,
    Object,
    Undefined,
    Number,
    Boolean,
}

impl ThrownKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ThrownKind::String => "string",
            ThrownKind::Object => "object",
            ThrownKind::Undefined => "undefined",
            ThrownKind::Number => "number",
            ThrownKind::Boolean => "boolean",
        }
    }
}

#[derive(Clone)]
enum Kind {
    /// `new OrreryError(code, message, details, { cause })`.
    Orrery {
        code: ErrorCode,
        details: Option<JsonObject>,
    },
    /// Any other class of `Error`, kept so callers can still tell it by its type.
    Foreign(Option<Source>),
    /// A thrown value that is no `Error` at all.
    Thrown(ThrownKind),
}

#[derive(Clone)]
struct Inner {
    kind: Kind,
    message: Arc<str>,
    cause: Option<Source>,
    attached: Vec<Arc<dyn Any + Send + Sync>>,
}

/// Any failure in the daemon. Cheap to clone, and `Send` so it can leave `spawn_blocking`.
#[derive(Clone)]
pub struct OrreryError(Arc<Inner>);

impl OrreryError {
    pub fn new(code: impl Into<ErrorCode>, message: impl AsRef<str>) -> Self {
        Self::of(
            Kind::Orrery {
                code: code.into(),
                details: None,
            },
            message.as_ref(),
        )
    }

    /// An error of another class. It is reported as `INTERNAL` with its own message.
    pub fn foreign(error: impl StdError + Send + Sync + 'static) -> Self {
        let message = error.to_string();
        Self::of(Kind::Foreign(Some(Arc::new(error))), &message)
    }

    /// `new Error(message)`: a plain error with no class of its own.
    pub fn plain(message: impl AsRef<str>) -> Self {
        Self::of(Kind::Foreign(None), message.as_ref())
    }

    /// A thrown value that is not an `Error`. `text` is `String(value)`.
    pub fn thrown(kind: ThrownKind, text: impl AsRef<str>) -> Self {
        Self::of(Kind::Thrown(kind), text.as_ref())
    }

    fn of(kind: Kind, message: &str) -> Self {
        OrreryError(Arc::new(Inner {
            kind,
            message: message.into(),
            cause: None,
            attached: Vec::new(),
        }))
    }

    /// Set `details`. `{}` stays an empty object; the TypeScript writes it too. A value that is
    /// not an object, or an error that is not an Orrery one, takes no details.
    #[must_use]
    pub fn with_details(mut self, details: impl Into<Value>) -> Self {
        if let (Value::Object(fields), Kind::Orrery { details, .. }) =
            (details.into(), &mut Arc::make_mut(&mut self.0).kind)
        {
            *details = Some(fields);
        }
        self
    }

    /// `{ cause }`.
    #[must_use]
    pub fn with_cause(mut self, cause: impl StdError + Send + Sync + 'static) -> Self {
        Arc::make_mut(&mut self.0).cause = Some(Arc::new(cause));
        self
    }

    /// Carry a value along with the error without showing it: what the TypeScript does with a
    /// symbol property, a `WeakSet` of errors, or a subclass of `OrreryError` with extra fields.
    #[must_use]
    pub fn attach<T: Any + Send + Sync>(mut self, value: T) -> Self {
        Arc::make_mut(&mut self.0).attached.push(Arc::new(value));
        self
    }

    /// The last value of this type attached to the error.
    pub fn attached<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.0.attached.iter().rev().find_map(|value| value.downcast_ref())
    }

    /// `error instanceof OrreryError`.
    pub fn is_orrery(&self) -> bool {
        matches!(self.0.kind, Kind::Orrery { .. })
    }

    /// `isOrreryError(error, code)`. False for an error that only reports as `INTERNAL`.
    pub fn is(&self, code: ErrorCode) -> bool {
        matches!(&self.0.kind, Kind::Orrery { code: own, .. } if *own == code)
    }

    /// `error instanceof T`, for an error class that is not an Orrery one.
    pub fn downcast_ref<T: StdError + 'static>(&self) -> Option<&T> {
        match &self.0.kind {
            Kind::Foreign(Some(source)) => source.downcast_ref(),
            _ => None,
        }
    }

    /// The code this error is reported under: its own, or `INTERNAL`.
    pub fn code(&self) -> &ErrorCode {
        match &self.0.kind {
            Kind::Orrery { code, .. } => code,
            _ => &ErrorCode::Internal,
        }
    }

    pub fn message(&self) -> &str {
        &self.0.message
    }

    /// This error with what it says rewritten: its message, its details and its chain of causes
    /// (`redactError`, #336). It stays the same kind of error, with what is attached to it. An
    /// error of another class can only be rewritten by giving up its class, so one whose own words
    /// change becomes a plain `Error`. A thrown value that is no `Error` is returned as it is.
    #[must_use]
    pub fn rewritten(&self, text: &dyn Fn(&str) -> String, details: &dyn Fn(&JsonObject) -> JsonObject) -> Self {
        let kind = match &self.0.kind {
            Kind::Thrown(_) => return self.clone(),
            Kind::Orrery { code, details: own } => Kind::Orrery {
                code: code.clone(),
                details: own.as_ref().map(details),
            },
            Kind::Foreign(source) => Kind::Foreign(source.clone().filter(|source| says_the_same(&**source, text))),
        };
        let cause = self.0.cause.as_ref().map(|cause| -> Source {
            match cause.downcast_ref::<OrreryError>() {
                Some(cause) => Arc::new(cause.rewritten(text, details)),
                None if says_the_same(&**cause, text) => cause.clone(),
                None => Arc::new(rewritten_plain(&**cause, text)),
            }
        });
        OrreryError(Arc::new(Inner {
            kind,
            message: text(&self.0.message).into(),
            cause,
            attached: self.0.attached.clone(),
        }))
    }

    pub fn details(&self) -> Option<&JsonObject> {
        match &self.0.kind {
            Kind::Orrery { details, .. } => details.as_ref(),
            _ => None,
        }
    }

    /// One field of `details`.
    pub fn detail(&self, name: &str) -> Option<&Value> {
        self.details()?.get(name)
    }

    pub fn cause(&self) -> Option<&(dyn StdError + Send + Sync + 'static)> {
        self.0.cause.as_deref()
    }

    /// `error.cause instanceof T`.
    pub fn cause_ref<T: StdError + 'static>(&self) -> Option<&T> {
        self.cause()?.downcast_ref()
    }

    /// `error.name`. A thrown value that is no error has none.
    pub fn name(&self) -> Option<&'static str> {
        match &self.0.kind {
            Kind::Orrery { .. } => Some("OrreryError"),
            Kind::Foreign(_) => Some("Error"),
            Kind::Thrown(_) => None,
        }
    }

    /// `String(error)`: `OrreryError: message`, `Error: message`, or the thrown value itself.
    pub fn to_js_string(&self) -> String {
        let Some(name) = self.name() else {
            return self.message().to_owned();
        };
        if self.message().is_empty() {
            name.to_owned()
        } else {
            format!("{name}: {}", self.message())
        }
    }
}

/// Whether `text` changes nothing `error` and its causes print.
fn says_the_same(error: &(dyn StdError + 'static), text: &dyn Fn(&str) -> String) -> bool {
    std::iter::successors(Some(error), |&error| error.source())
        .flat_map(|error| [error.to_string(), format!("{error:?}")])
        .all(|said| text(&said) == said)
}

/// `error` and its causes as plain errors with rewritten messages.
fn rewritten_plain(error: &(dyn StdError + 'static), text: &dyn Fn(&str) -> String) -> OrreryError {
    let plain = OrreryError::plain(text(&error.to_string()));
    match error.source() {
        Some(source) => plain.with_cause(rewritten_plain(source, text)),
        None => plain,
    }
}

impl fmt::Display for OrreryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl fmt::Debug for OrreryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("OrreryError");
        match &self.0.kind {
            Kind::Orrery { code, .. } => out.field("code", &code.as_str()),
            Kind::Foreign(_) => out.field("code", &"(foreign)"),
            Kind::Thrown(kind) => out.field("thrown", &kind.as_str()),
        };
        out.field("message", &self.message());
        if let Some(details) = self.details() {
            out.field("details", details);
        }
        if let Some(cause) = self.cause() {
            out.field("cause", &cause);
        }
        out.finish()
    }
}

impl StdError for OrreryError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        if let Some(cause) = &self.0.cause {
            return Some(&**cause);
        }
        match &self.0.kind {
            Kind::Foreign(Some(source)) => Some(&**source),
            _ => None,
        }
    }
}

/// What an error looks like in events, logs and replies: `{ code, message, details? }`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ErrorDescription {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<JsonObject>,
}

/// Convert anything thrown into a serialisable shape for events and logs.
pub fn describe_error(error: &OrreryError) -> ErrorDescription {
    ErrorDescription {
        code: error.code().clone(),
        message: error.message().to_owned(),
        details: error.details().cloned(),
    }
}

/// `describe_error` for a reply sent to a client (HTTP and socket refusals). Only an error's own
/// code and message go out; a thrown value's text is never echoed, only its kind. Steps and events
/// keep using `describe_error`, which keeps a provider's text for the person.
pub fn describe_error_for_client(error: &OrreryError) -> ErrorDescription {
    match &error.0.kind {
        Kind::Thrown(kind) => ErrorDescription {
            code: ErrorCode::Internal,
            message: format!("Unexpected {} thrown", kind.as_str()),
            details: None,
        },
        _ => describe_error(error),
    }
}

/// Shared retry refusals contain no key or command material.
pub mod admission_retry_faults {
    use super::{ErrorCode, OrreryError};

    pub fn conflict() -> OrreryError {
        OrreryError::new(
            ErrorCode::RetryConflict,
            "Retry key is already bound to a different command",
        )
    }

    pub fn limit() -> OrreryError {
        OrreryError::new(
            ErrorCode::RetryLimit,
            "Admission retry quota reached; existing receipts remain recoverable",
        )
    }
}

/// The receipt identity a compacted claim keeps (#399). Every field but `operation_id` is optional.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetryExpiredDetails {
    pub operation_id: String,
    pub admission_id: Option<String>,
    pub run_id: Option<String>,
    pub request_id: Option<String>,
}

/// What the retry store returns when a key's lookup reaches a compacted claim (#399). It is not an
/// answer: the engine first authorizes the caller for the tombstone as for a retained claim, and
/// only then answers `RETRY_EXPIRED`, or the conflict fault when `matches` is false (a different
/// command under the key). Nothing outside the engine sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactedRetryClaim {
    pub operation_id: String,
    /// Whether the replayed command matches the compacted one; `None` for a lookup without one.
    pub matches: Option<bool>,
}

impl fmt::Display for CompactedRetryClaim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Retry claim is compacted")
    }
}

impl StdError for CompactedRetryClaim {}

/// `RETRY_EXPIRED` for a replay or inspection of a compacted claim (#399).
pub fn retry_expired(details: RetryExpiredDetails) -> OrreryError {
    let mut fields = JsonObject::new();
    fields.insert("operationId".into(), details.operation_id.into());
    for (name, value) in [
        ("admissionId", details.admission_id),
        ("runId", details.run_id),
        ("requestId", details.request_id),
    ] {
        if let Some(value) = value {
            fields.insert(name.into(), value.into());
        }
    }
    OrreryError::new(
        ErrorCode::RetryExpired,
        "This retry key was already used, and its receipt has been compacted; nothing new was admitted",
    )
    .with_details(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[derive(Debug)]
    struct HookPathError(&'static str);
    impl fmt::Display for HookPathError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }
    impl StdError for HookPathError {}

    #[test]
    fn keeps_an_orrery_errors_code_message_and_details() {
        let error = OrreryError::new(ErrorCode::RunState, "changed").with_details(json!({ "runId": "r1" }));
        for describe in [describe_error, describe_error_for_client] {
            let shape = serde_json::to_value(describe(&error)).unwrap();
            assert_eq!(
                shape,
                json!({ "code": "RUN_STATE", "message": "changed", "details": { "runId": "r1" } })
            );
        }
    }

    #[test]
    fn keeps_only_another_errors_message() {
        for error in [
            OrreryError::plain("body too large"),
            OrreryError::foreign(HookPathError("body too large")),
        ] {
            for describe in [describe_error, describe_error_for_client] {
                let shape = serde_json::to_value(describe(&error)).unwrap();
                assert_eq!(shape, json!({ "code": "INTERNAL", "message": "body too large" }));
            }
        }
    }

    #[test]
    fn a_thrown_value_keeps_its_text_for_events_and_only_its_kind_for_a_client() {
        let error = OrreryError::thrown(ThrownKind::String, "secret text");
        assert_eq!(describe_error(&error).message, "secret text");
        assert_eq!(describe_error_for_client(&error).message, "Unexpected string thrown");
        let error = OrreryError::thrown(ThrownKind::Undefined, "undefined");
        assert_eq!(describe_error_for_client(&error).message, "Unexpected undefined thrown");
    }

    #[test]
    fn tells_an_orrery_error_from_one_that_only_reports_as_internal() {
        let own = OrreryError::new(ErrorCode::Internal, "x");
        let foreign = OrreryError::foreign(HookPathError("x"));
        assert!(own.is(ErrorCode::Internal) && own.is_orrery());
        assert!(!foreign.is(ErrorCode::Internal) && !foreign.is_orrery());
        assert_eq!(foreign.code(), &ErrorCode::Internal);
        assert_eq!(foreign.downcast_ref::<HookPathError>().unwrap().0, "x");
    }

    #[test]
    fn carries_attachments_and_a_cause() {
        #[derive(Debug, PartialEq)]
        struct Missing;
        let cause = OrreryError::new(ErrorCode::StoreWrite, "disk full");
        let error = OrreryError::plain("no such file").attach(Missing).with_cause(cause);
        assert_eq!(error.clone().attached::<Missing>(), Some(&Missing));
        assert!(error.cause_ref::<OrreryError>().unwrap().is(ErrorCode::StoreWrite));
        assert!(error.attached::<u8>().is_none());
    }

    #[test]
    fn passes_on_a_code_it_does_not_know() {
        let code = ErrorCode::from("SOMETHING_NEW");
        assert_eq!(code.as_str(), "SOMETHING_NEW");
        assert_eq!(ErrorCode::from("RUN_STATE"), ErrorCode::RunState);
        assert!(ErrorCode::PeerStale.is_peer() && !ErrorCode::from("PEER_LATER").is_peer());
    }

    #[test]
    fn retry_expired_leaves_out_what_the_receipt_did_not_keep() {
        let details = RetryExpiredDetails {
            operation_id: "op".into(),
            run_id: Some("r".into()),
            ..Default::default()
        };
        let error = retry_expired(details);
        assert_eq!(
            error.details().cloned().map(Value::Object),
            Some(json!({ "operationId": "op", "runId": "r" }))
        );
    }

    #[test]
    fn rewriting_changes_every_word_an_error_says_and_keeps_what_it_is() {
        struct Marker;

        let text = |said: &str| said.replace("pw-123", "***");
        let details = |fields: &JsonObject| {
            let mut fields = fields.clone();
            fields.insert("seen".into(), json!(true));
            fields
        };
        let rewritten = OrreryError::new(ErrorCode::AgentProtocol, "outer pw-123")
            .with_details(json!({}))
            .with_cause(OrreryError::foreign(HookPathError("inner pw-123")))
            .attach(Marker)
            .rewritten(&text, &details);
        assert_eq!(rewritten.message(), "outer ***");
        assert!(rewritten.is(ErrorCode::AgentProtocol) && rewritten.attached::<Marker>().is_some());
        assert_eq!(rewritten.detail("seen"), Some(&json!(true)));
        assert!(!format!("{rewritten:?}").contains("pw-123"), "{rewritten:?}");
        let inner = rewritten.cause_ref::<OrreryError>().unwrap();
        assert_eq!(inner.message(), "inner ***");
        assert!(inner.downcast_ref::<HookPathError>().is_none());

        let kept = OrreryError::foreign(HookPathError("nothing to hide")).rewritten(&text, &details);
        assert!(kept.downcast_ref::<HookPathError>().is_some());
        let bare = OrreryError::plain("x")
            .with_cause(HookPathError("pw-123"))
            .rewritten(&text, &details);
        assert_eq!(bare.cause().unwrap().to_string(), "***");
        let thrown = OrreryError::thrown(ThrownKind::String, "plain pw-123").rewritten(&text, &details);
        assert_eq!(thrown.message(), "plain pw-123");
    }
}
