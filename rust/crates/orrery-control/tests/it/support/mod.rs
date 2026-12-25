//! What the suites of this crate share. Each suite uses a part of it.
#![allow(dead_code)]

pub mod agent;
pub mod agents;
pub mod asks;
pub mod continuations;
pub mod launches;
pub mod live;
pub mod operator;
pub mod parked;
pub mod people;
pub mod recovery;
pub mod runs;
pub mod runtime;
pub mod seam;
pub mod stores;
pub mod submissions;

use std::fmt::Debug;

use orrery_base::Result;
use orrery_protocol::ProtocolError;
use orrery_protocol::errors::wire_error;

/// A refusal as a client is told it, whichever kind of error it is.
#[track_caller]
pub fn refusal<T: Debug>(result: Result<T>) -> ProtocolError {
    wire_error(&result.unwrap_err())
}

#[track_caller]
pub fn code<T: Debug>(result: Result<T>) -> String {
    refusal(result).code
}
