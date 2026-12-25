//! What every other crate needs first: errors, abort signals, promises, listeners, clock and logger.
//!
//! Piece: LEAD. See rust/PORTING.md.

pub mod abort;
pub mod clock;
pub mod error;
pub mod error_code;
pub mod listeners;
pub mod logger;
pub mod node_path;
pub mod promise;

pub use abort::{AbortController, AbortListener, AbortReason, AbortSignal};
pub use clock::{Clock, FakeClock, SystemClock, iso_from_ms, system_clock};
pub use error::{
    CompactedRetryClaim, ErrorDescription, JsonObject, OrreryError, Result, RetryExpiredDetails, ThrownKind,
    describe_error, describe_error_for_client, retry_expired,
};
pub use error_code::ErrorCode;
pub use listeners::{Listeners, Subscription};
pub use logger::{LogLevel, Logger, console_logger, console_logger_to, silent_logger};
pub use promise::{Promise, Resolver, finish};

/// The JSON value everything passes around. Read and write its text with `orrery_js::json`.
pub use serde_json::{Value as Json, json};
