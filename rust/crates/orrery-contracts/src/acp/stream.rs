//! A stream of JSON-RPC messages (`Stream` in the SDK), whatever carries it.
//!
//! A guard puts its own reader and writer around an agent's to check or change what passes, so
//! both halves are traits.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::OrreryError;
use serde_json::{Map, Value};

pub use super::nd_json::{MessageTooLargeError, nd_json_stream, nd_json_stream_with_limit};

/// `AnyMessage`: one JSON-RPC message, not checked further than being an object.
pub type AnyMessage = Map<String, Value>;

/// `ReadableStream<AnyMessage>`.
#[async_trait(?Send)]
pub trait MessageReader {
    /// The next message, or `None` at the end. After an error or the end, no more is read.
    async fn read(&mut self) -> Result<Option<AnyMessage>, OrreryError>;
}

/// `WritableStream<AnyMessage>`. Messages are written whole and in the order `write` was called.
///
/// A dropped `write` still writes its message: the implementation queues it before it waits.
#[async_trait(?Send)]
pub trait MessageWriter {
    async fn write(&self, message: AnyMessage) -> Result<(), OrreryError>;

    /// Write what is queued, then take no more. What is under the stream stays open.
    async fn close(&self) -> Result<(), OrreryError>;

    /// End the stream now; what is queued is lost.
    async fn abort(&self, reason: OrreryError) -> Result<(), OrreryError>;
}

/// Both halves of a connection to an agent.
pub struct MessageStream {
    pub readable: Box<dyn MessageReader>,
    pub writable: Rc<dyn MessageWriter>,
}
