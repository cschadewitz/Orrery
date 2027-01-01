//! The stable error codes, from packages/core/src/errors.ts and peers/errors.ts. What each code
//! means, and what its `details` carry, is written there.

use std::fmt;
use std::sync::Arc;

macro_rules! error_codes {
    ($($name:ident => $text:literal,)*) => {
        /// `OrreryErrorCode`: what callers branch on instead of the message.
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub enum ErrorCode {
            $($name,)*
            /// A code another process sent that this build does not list. It is passed on unchanged.
            Unknown(Arc<str>),
        }

        impl ErrorCode {
            /// Every code this build lists, in the order of the TypeScript union.
            pub const ALL: &'static [ErrorCode] = &[$(ErrorCode::$name,)*];

            pub fn as_str(&self) -> &str {
                match self {
                    $(ErrorCode::$name => $text,)*
                    ErrorCode::Unknown(text) => text,
                }
            }

            /// The listed code with this text, or `None`.
            pub fn known(text: &str) -> Option<ErrorCode> {
                match text {
                    $($text => Some(ErrorCode::$name),)*
                    _ => None,
                }
            }
        }
    };
}

error_codes! {
    RetryConflict => "RETRY_CONFLICT",
    RetryLimit => "RETRY_LIMIT",
    RetryExpired => "RETRY_EXPIRED",
    WorkflowInvalid => "WORKFLOW_INVALID",
    WorkflowInputInvalid => "WORKFLOW_INPUT_INVALID",
    WorkflowNotFound => "WORKFLOW_NOT_FOUND",
    TemplateNotFound => "TEMPLATE_NOT_FOUND",
    TemplateRender => "TEMPLATE_RENDER",
    ExpressionSyntax => "EXPRESSION_SYNTAX",
    ExpressionEval => "EXPRESSION_EVAL",
    ArtifactMissing => "ARTIFACT_MISSING",
    ArtifactInvalid => "ARTIFACT_INVALID",
    FileChanged => "FILE_CHANGED",
    FileNotFound => "FILE_NOT_FOUND",
    AgentHostNotFound => "AGENT_HOST_NOT_FOUND",
    AgentNotFound => "AGENT_NOT_FOUND",
    AgentTransport => "AGENT_TRANSPORT",
    AgentProtocol => "AGENT_PROTOCOL",
    AgentCapReached => "AGENT_CAP_REACHED",
    AgentModelNotFound => "AGENT_MODEL_NOT_FOUND",
    WorkflowVersionNotFound => "WORKFLOW_VERSION_NOT_FOUND",
    RunNotFound => "RUN_NOT_FOUND",
    RunState => "RUN_STATE",
    RevisionStale => "REVISION_STALE",
    ContinuationStale => "CONTINUATION_STALE",
    EffectReviewRequired => "EFFECT_REVIEW_REQUIRED",
    EffectAbandoned => "EFFECT_ABANDONED",
    DryRunFixtureInvalid => "DRY_RUN_FIXTURE_INVALID",
    RecoveryBlocked => "RECOVERY_BLOCKED",
    RunLeased => "RUN_LEASED",
    ClaimNotFound => "CLAIM_NOT_FOUND",
    LeaseNotFound => "LEASE_NOT_FOUND",
    StepTimeout => "STEP_TIMEOUT",
    Cancelled => "CANCELLED",
    HumanInputPending => "HUMAN_INPUT_PENDING",
    NotSupported => "NOT_SUPPORTED",
    ConfigInvalid => "CONFIG_INVALID",
    ConfigStale => "CONFIG_STALE",
    PlanNotFound => "PLAN_NOT_FOUND",
    PlanInvalid => "PLAN_INVALID",
    TriggerNotFound => "TRIGGER_NOT_FOUND",
    MemoryInvalid => "MEMORY_INVALID",
    DevicePairing => "DEVICE_PAIRING",
    DeviceNotFound => "DEVICE_NOT_FOUND",
    MobileUnavailable => "MOBILE_UNAVAILABLE",
    MobileRateLimited => "MOBILE_RATE_LIMITED",
    MobileCommandRefused => "MOBILE_COMMAND_REFUSED",
    InboxInvalid => "INBOX_INVALID",
    CoordinatorInvalid => "COORDINATOR_INVALID",
    UiViewInvalid => "UI_VIEW_INVALID",
    EvalInvalid => "EVAL_INVALID",
    ExperimentInvalid => "EXPERIMENT_INVALID",
    UsageInvalid => "USAGE_INVALID",
    UiRateLimited => "UI_RATE_LIMITED",
    DependencyCycle => "DEPENDENCY_CYCLE",
    StoreLockTimeout => "STORE_LOCK_TIMEOUT",
    StoreLockLost => "STORE_LOCK_LOST",
    StoreWrite => "STORE_WRITE",
    StoreFormat => "STORE_FORMAT",
    DelegationRefused => "DELEGATION_REFUSED",
    DelegatedRunFailed => "DELEGATED_RUN_FAILED",
    GitRefMoved => "GIT_REF_MOVED",
    HookUntrusted => "HOOK_UNTRUSTED",
    HookRefused => "HOOK_REFUSED",
    HookBlocked => "HOOK_BLOCKED",
    Internal => "INTERNAL",
    PeerUnavailable => "PEER_UNAVAILABLE",
    PeerForbidden => "PEER_FORBIDDEN",
    PeerNotFound => "PEER_NOT_FOUND",
    PeerStale => "PEER_STALE",
    PeerClosed => "PEER_CLOSED",
    PeerLimit => "PEER_LIMIT",
    PeerIdempotencyConflict => "PEER_IDEMPOTENCY_CONFLICT",
    PeerState => "PEER_STATE",
    PeerUnsupported => "PEER_UNSUPPORTED",
    PeerInvalid => "PEER_INVALID",
    PeerTokenInvalid => "PEER_TOKEN_INVALID",
}

impl ErrorCode {
    /// `isPeerErrorCode`.
    pub fn is_peer(&self) -> bool {
        !matches!(self, ErrorCode::Unknown(_)) && self.as_str().starts_with("PEER_")
    }
}

impl From<&str> for ErrorCode {
    fn from(text: &str) -> Self {
        ErrorCode::known(text).unwrap_or_else(|| ErrorCode::Unknown(text.into()))
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialEq<str> for ErrorCode {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for ErrorCode {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl serde::Serialize for ErrorCode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ErrorCode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = std::borrow::Cow::<'de, str>::deserialize(deserializer)?;
        Ok(ErrorCode::from(&*text))
    }
}
