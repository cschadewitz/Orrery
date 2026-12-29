//! What every other crate needs first: errors, abort signals, promises, async locals, listeners,
//! clock and logger.
//!
//! Piece: LEAD. See rust/PORTING.md.

pub mod abort;
pub mod async_local;
pub mod child_process;
pub mod child_program;
pub mod clock;
pub mod error;
pub mod error_code;
pub mod exec_file;
pub mod in_flight;
mod in_order;
pub mod listeners;
pub mod logger;
pub mod node_error;
pub mod node_path;
pub mod promise;
pub mod string_decoder;
pub mod timeout;
pub mod turn;
pub mod work;

pub use abort::{AbortController, AbortListener, AbortReason, AbortSignal};
pub use async_local::{AsyncLocal, spawn};
pub use child_process::{
    ChildParts, ChildProcess, ProcessExit, Signal, SpawnError, SpawnOptions, StdinQueue, Stdio, process_env,
};
pub use clock::{Clock, FakeClock, SystemClock, iso_from_ms, system_clock};
pub use error::{
    CompactedRetryClaim, ErrorDescription, JsonObject, OrreryError, Result, RetryExpiredDetails, ThrownKind,
    describe_error, describe_error_for_client, retry_expired,
};
pub use error_code::ErrorCode;
pub use exec_file::{ExecFailure, ExecFile, ExecFileError, ExecOutput};
pub use in_flight::InFlight;
pub use listeners::{Listeners, Subscription};
pub use logger::{LogLevel, Logger, console_logger, console_logger_to, silent_logger};
pub use node_error::{NodeError, NodeResult, ThrownCode};
pub use promise::{Promise, Resolver, caught, finish};
pub use string_decoder::StringDecoder;
pub use timeout::{Timeout, timer_delay};
pub use turn::next_turn;
pub use work::{LocalBoxFuture, Work, carry};

/// The JSON value everything passes around. Read and write its text with `orrery_js::json`.
pub use serde_json::{Value as Json, json};
