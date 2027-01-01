//! One file from another daemon, whole (#2543, incubating flag `remote-files`): `files.stat`, then
//! `files.read` a piece at a time. From packages/daemon/src/delegation/remote-file.ts.
//!
//! - **One version.** Every piece is asked for by the hash the file was described with. The bytes are hashed
//!   as they come, and the last piece is given out only when size and hash are the ones described: whoever
//!   publishes at the last piece never publishes anything else. A file that changes meanwhile ends in
//!   [`RemoteFileChanged`]; it is for the caller to describe it again.
//! - **Resumed, not started again.** A call that got no answer is repeated for the same bytes. The `call` it is
//!   given proves each new connection to be to the same daemon before it carries one
//!   (`RemoteDaemonClient::proven_connections`). Pieces that came are not asked for twice. After a lost piece the next ones
//!   are smaller, so a slow link still gets one through within a call's limit.
//! - **Bounded.** One piece is held in memory. It ends when `signal` aborts, at `deadline`, and when the
//!   other daemon has sent nothing new for `stall_ms`.

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, LocalBoxFuture, OrreryError, Result};
use orrery_contracts::agents::BytePieces;
use orrery_js::buffer::{from_base64, to_hex};
use orrery_js::json::to_value;
use orrery_protocol::{
    FILE_MAX_BYTES, FILE_PIECE_MAX_BYTES, FileRef, FileView, FilesReadParams, FilesReadResult, FilesStatParams,
    FilesStatResult,
};
use orrery_schema::Parse as _;
use sha2::{Digest as _, Sha256};
use tokio::time::{Instant, sleep};

use crate::remote_client::{CallOptions, RemoteFault, RemoteUnreachable};

/// One call on the other daemon: its result, a [`RemoteFault`] or a [`RemoteUnreachable`].
pub type ConnectionCall = Rc<dyn Fn(&str, Json, CallOptions) -> LocalBoxFuture<'static, Result<Json>>>;

macro_rules! failure {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $name(pub String);

        impl $name {
            pub(crate) fn error(message: impl Into<String>) -> OrreryError {
                OrreryError::foreign($name(message.into()))
            }

            /// This failure, when `error` is one.
            pub fn of(error: &OrreryError) -> Option<&$name> {
                error.downcast_ref()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl std::error::Error for $name {}
    };
}

failure! {
    /// The other daemon has not answered for as long as this file was given.
    RemoteFileStalled
}
failure! {
    /// The other daemon does not send the version it described any more.
    RemoteFileChanged
}
failure! {
    /// What came is not what was described, or not an answer to what was asked.
    RemoteFileInvalid
}

#[derive(Clone)]
pub struct RemoteFileLimits {
    pub signal: Option<AbortSignal>,
    /// When it must be over.
    pub deadline: Option<Instant>,
    /// The longest without anything new from the other daemon.
    pub stall_ms: u64,
    /// The longest for one call.
    pub call_ms: u64,
    /// The first wait after a call without an answer; each further one is twice as long, up to 5 s.
    pub retry_ms: u64,
    /// Whether a lost connection can never be made again.
    pub lost: Option<Rc<dyn Fn() -> bool>>,
}

impl RemoteFileLimits {
    fn check(&self) -> Result<()> {
        self.signal.as_ref().map_or(Ok(()), AbortSignal::check)
    }
}

const SMALLEST_PIECE: i64 = 64 * 1024;

/// Whole milliseconds from now until `when`.
fn left(when: Instant) -> u64 {
    let left = when.saturating_duration_since(Instant::now()).as_millis();
    u64::try_from(left).unwrap_or(u64::MAX)
}

/// Calls `call` until it is answered or the limits end it. `params` is asked before each try, with how many
/// went unanswered.
async fn answered(
    call: &ConnectionCall,
    method: &str,
    mut params: impl FnMut(u32) -> Json,
    limits: &RemoteFileLimits,
) -> Result<Json> {
    let stalled = Instant::now() + Duration::from_millis(limits.stall_ms);
    let until = limits.deadline.map_or(stalled, |deadline| deadline.min(stalled));
    for unanswered in 0.. {
        limits.check()?;
        let left_ms = left(until);
        if left_ms == 0 {
            return Err(RemoteFileStalled::error(format!("{method} was not answered in time")));
        }
        let within = CallOptions {
            timeout_ms: Some(limits.call_ms.min(left_ms)),
            signal: limits.signal.clone(),
        };
        match call(method, params(unanswered), within).await {
            Ok(answer) => return Ok(answer),
            Err(error) => {
                limits.check()?;
                let gone = || limits.lost.as_ref().is_some_and(|lost| lost());
                if RemoteUnreachable::of(&error).is_none() || gone() {
                    return Err(error);
                }
            }
        }
        let again = limits.retry_ms.saturating_mul(1 << unanswered.min(10));
        let wait = sleep(Duration::from_millis(again.min(5_000).min(left(until))));
        match &limits.signal {
            Some(signal) => signal.race(wait).await.map_err(|reason| reason.to_error())?,
            None => wait.await,
        }
    }
    unreachable!("an answer or a limit ends the loop")
}

/// What the other daemon says the file is, or why it does not send it.
pub async fn describe_remote_file(
    call: &ConnectionCall,
    r#ref: &FileRef,
    limits: &RemoteFileLimits,
) -> Result<FilesStatResult> {
    let asked = to_value(&FilesStatParams {
        r#ref: r#ref.clone(),
        known_hash: None,
    });
    let answer = answered(call, "files.stat", |_| asked.clone(), limits).await?;
    let described =
        FilesStatResult::parse(&answer).map_err(|_| RemoteFileInvalid::error("the file was not described"))?;
    // Every piece is asked for by this ref, so it is the one that was named here and no other.
    if described.file.as_ref().is_some_and(|file| file.r#ref != *r#ref) {
        let message = "another file was described than the one asked for";
        return Err(RemoteFileInvalid::error(message));
    }
    if described.file.as_ref().is_some_and(|file| file.size > FILE_MAX_BYTES) {
        return Err(RemoteFileInvalid::error("the file is larger than any daemon sends"));
    }
    Ok(described)
}

/// The bytes of the version a view describes, in order, the last piece only once all of them are right.
pub struct RemoteFilePieces {
    call: ConnectionCall,
    r#ref: FileRef,
    size: i64,
    content_hash: String,
    limits: RemoteFileLimits,
    hash: Sha256,
    largest: i64,
    offset: i64,
}

impl RemoteFilePieces {
    /// The pieces of `view`, asked for as `ref`.
    pub fn new(call: ConnectionCall, r#ref: FileRef, view: &FileView, limits: RemoteFileLimits) -> Self {
        RemoteFilePieces {
            call,
            r#ref,
            size: view.size,
            content_hash: view.content_hash.clone(),
            limits,
            hash: Sha256::new(),
            largest: FILE_PIECE_MAX_BYTES,
            offset: 0,
        }
    }

    fn check_hash(&self) -> Result<()> {
        if to_hex(&self.hash.clone().finalize()) == self.content_hash {
            return Ok(());
        }
        Err(RemoteFileInvalid::error("the file is not the one described"))
    }
}

#[async_trait(?Send)]
impl BytePieces for RemoteFilePieces {
    async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        if self.offset >= self.size {
            if self.size == 0 {
                self.check_hash()?;
            }
            return Ok(None);
        }
        let left = self.size - self.offset;
        let mut asked = 0;
        let params = |unanswered| {
            if unanswered > 0 {
                self.largest = SMALLEST_PIECE.max(self.largest / 2);
            }
            asked = self.largest.min(left);
            to_value(&FilesReadParams {
                r#ref: self.r#ref.clone(),
                content_hash: self.content_hash.clone(),
                offset: self.offset,
                length: asked,
            })
        };
        let answer = answered(&self.call, "files.read", params, &self.limits).await;
        let answer = answer.map_err(|error| match RemoteFault::of(&error) {
            Some(fault) if fault.code == "FILE_CHANGED" => {
                RemoteFileChanged::error("the file changed while it was read")
            }
            _ => error,
        })?;
        let answer =
            FilesReadResult::parse(&answer).map_err(|_| RemoteFileInvalid::error("a piece of the file was not one"))?;
        let piece = from_base64(&answer.data);
        if answer.content_hash != self.content_hash
            || answer.offset != self.offset
            || answer.size != self.size
            || i64::try_from(piece.len()) != Ok(asked)
        {
            return Err(RemoteFileInvalid::error(
                "a piece of the file was not the one asked for",
            ));
        }
        self.hash.update(&piece);
        self.offset += asked;
        if self.offset == self.size {
            self.check_hash()?;
        }
        Ok(Some(piece))
    }
}
