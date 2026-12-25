//! Newline-delimited JSON over a pair of byte streams: `ndJsonStream` in the ACP SDK, which
//! `stdioAcpStream` in packages/agents/src/host.ts puts over a process's stdin and stdout.

use std::cell::RefCell;
use std::future::poll_fn;
use std::pin::pin;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::child_process::StdinDestroyed;
use orrery_base::node_error::stream_error;
use orrery_base::{OrreryError, Promise, Resolver};
use orrery_js::{json, string};
use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use super::error::RequestError;
use super::stream::{AnyMessage, MessageReader, MessageStream, MessageWriter};

/// The longest message that is read, in bytes.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

const READ_CHUNK: usize = 64 * 1024;

/// How much a Node stream takes over without waiting for the process (`getDefaultHighWaterMark`).
const HIGH_WATER_MARK: usize = 64 * 1024;

/// A message longer than the limit. It ends the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Incoming ACP data exceeds the configured {max_message_bytes} byte limit")]
pub struct MessageTooLargeError {
    pub max_message_bytes: usize,
}

/// An ACP stream that sends to `output` and receives from `input`, one JSON object a line.
///
/// Reading starts at once and does not wait for a reader, so an agent never blocks on a full pipe.
/// A line that is not a JSON object is answered here with a JSON-RPC error and never reaches the
/// reader. Closing the writer does not close `output`: a process keeps its stdin until both halves
/// are gone.
pub fn nd_json_stream(output: Box<dyn AsyncWrite + Unpin>, input: Box<dyn AsyncRead + Unpin>) -> MessageStream {
    nd_json_stream_with_limit(output, input, DEFAULT_MAX_MESSAGE_BYTES)
}

/// [`nd_json_stream`] with a limit of its own on the length of a message.
pub fn nd_json_stream_with_limit(
    output: Box<dyn AsyncWrite + Unpin>,
    input: Box<dyn AsyncRead + Unpin>,
    max_message_bytes: usize,
) -> MessageStream {
    let (lines, queue) = mpsc::unbounded_channel();
    let state = Rc::new(RefCell::new(WriterState::Open));
    orrery_base::spawn(write_lines(output, queue, state.clone()));

    let (messages, received) = mpsc::unbounded_channel();
    let answers = lines.clone();
    orrery_base::spawn(async move {
        let gone = messages.clone();
        let read = read_lines(input, max_message_bytes, &messages, &answers);
        tokio::select! {
            // Nobody reads any more. No write is lost by this: each is queued whole.
            () = gone.closed() => {}
            end = read => {
                if let Err(error) = end {
                    let _ = messages.send(Err(error));
                }
            }
        }
    });

    MessageStream {
        readable: Box::new(NdJsonReader { received, ended: false }),
        writable: Rc::new(NdJsonWriter { lines, state }),
    }
}

struct Line {
    text: String,
    /// Whether it is Orrery's own answer to a line it could not read, which is written whatever
    /// became of the writer.
    answer: bool,
    written: Resolver<Result<(), OrreryError>>,
}

enum WriterState {
    Open,
    Closed,
    /// A write failed, or the stream was aborted: every later write fails with this. The one that failed was told
    /// that all is well if Node would have taken it over at once: for a process that has gone, its closed output
    /// is what ends the connection, and not how far the first message came.
    Failed(OrreryError),
}

impl WriterState {
    fn check(&self) -> Result<(), OrreryError> {
        match self {
            WriterState::Open => Ok(()),
            WriterState::Closed => Err(OrreryError::plain("Invalid state: WritableStream is closed")),
            WriterState::Failed(error) => Err(error.clone()),
        }
    }
}

fn send(lines: &mpsc::UnboundedSender<Line>, message: &AnyMessage, answer: bool) -> Promise<Result<(), OrreryError>> {
    let (promise, written) = Promise::with_resolver();
    let mut text = json::stringify(message);
    text.push('\n');
    if let Err(unsent) = lines.send(Line { text, answer, written }) {
        // The runtime is ending and took the task that writes.
        unsent
            .0
            .written
            .resolve(Err(OrreryError::plain("the stream has ended")));
    }
    promise
}

async fn write_lines(
    mut output: Box<dyn AsyncWrite + Unpin>,
    mut lines: mpsc::UnboundedReceiver<Line>,
    state: Rc<RefCell<WriterState>>,
) {
    while let Some(line) = lines.recv().await {
        if !line.answer
            && let WriterState::Failed(error) = &*state.borrow()
        {
            line.written.resolve(Err(error.clone()));
            continue;
        }
        let mut writing = pin!(async {
            output.write_all(line.text.as_bytes()).await?;
            output.flush().await
        });
        let mut waited = false;
        let written = poll_fn(|cx| {
            let written = writing.as_mut().poll(cx);
            waited |= written.is_pending();
            written
        });
        let written = written.await;
        let taken = !waited || line.text.len() < HIGH_WATER_MARK;
        let gone = matches!(&written, Err(error) if StdinDestroyed::is(error));
        let written = written.map_err(|error| write_error(&error));
        if let Err(error) = &written
            && !line.answer
        {
            let mut state = state.borrow_mut();
            if !matches!(*state, WriterState::Failed(_)) {
                *state = WriterState::Failed(error.clone());
            }
        }
        line.written.resolve(if taken && !gone { Ok(()) } else { written });
    }
}

/// `Writable.toWeb` has a word of its own for a process that has exited.
fn write_error(error: &std::io::Error) -> OrreryError {
    if StdinDestroyed::is(error) {
        return OrreryError::plain("The operation was aborted");
    }
    stream_error("write", error)
}

struct NdJsonWriter {
    lines: mpsc::UnboundedSender<Line>,
    state: Rc<RefCell<WriterState>>,
}

#[async_trait(?Send)]
impl MessageWriter for NdJsonWriter {
    async fn write(&self, message: AnyMessage) -> Result<(), OrreryError> {
        self.state.borrow().check()?;
        send(&self.lines, &message, false).await
    }

    async fn close(&self) -> Result<(), OrreryError> {
        self.state.borrow().check()?;
        *self.state.borrow_mut() = WriterState::Closed;
        // Lines are written in order, so once an empty one is through all of them are.
        let (promise, written) = Promise::with_resolver();
        let last = Line {
            text: String::new(),
            answer: false,
            written,
        };
        if self.lines.send(last).is_err() {
            return Ok(());
        }
        promise.await
    }

    async fn abort(&self, reason: OrreryError) -> Result<(), OrreryError> {
        let mut state = self.state.borrow_mut();
        if matches!(*state, WriterState::Open) {
            *state = WriterState::Failed(reason);
        }
        Ok(())
    }
}

struct NdJsonReader {
    received: mpsc::UnboundedReceiver<Result<AnyMessage, OrreryError>>,
    ended: bool,
}

#[async_trait(?Send)]
impl MessageReader for NdJsonReader {
    async fn read(&mut self) -> Result<Option<AnyMessage>, OrreryError> {
        if self.ended {
            return Ok(None);
        }
        match self.received.recv().await {
            Some(Ok(message)) => Ok(Some(message)),
            Some(Err(error)) => {
                self.ended = true;
                Err(error)
            }
            None => {
                self.ended = true;
                Ok(None)
            }
        }
    }
}

type Messages = mpsc::UnboundedSender<Result<AnyMessage, OrreryError>>;

async fn read_lines(
    mut input: Box<dyn AsyncRead + Unpin>,
    max_message_bytes: usize,
    messages: &Messages,
    answers: &mpsc::UnboundedSender<Line>,
) -> Result<(), OrreryError> {
    let mut lines = LineBuffer::new(max_message_bytes);
    let mut chunk = vec![0; READ_CHUNK];
    loop {
        let length = input
            .read(&mut chunk)
            .await
            .map_err(|error| stream_error("read", &error))?;
        if length == 0 {
            break;
        }
        let mut rest = &chunk[..length];
        while let Some(line) = lines.next_line(&mut rest).map_err(OrreryError::foreign)? {
            receive_line(&line, messages, answers).await?;
        }
    }
    let last = lines.flush();
    if !last.is_empty() {
        receive_line(&last, messages, answers).await?;
    }
    Ok(())
}

async fn receive_line(
    line: &[u8],
    messages: &Messages,
    answers: &mpsc::UnboundedSender<Line>,
) -> Result<(), OrreryError> {
    let text = String::from_utf8_lossy(line);
    let text = string::trim(&text);
    if text.is_empty() {
        return Ok(());
    }
    let refused = match json::parse(text) {
        Ok(Value::Object(message)) => {
            // It fails only when the reader is gone, which ends this task.
            let _ = messages.send(Ok(message));
            return Ok(());
        }
        // ACP does not use JSON-RPC batches: a JSON array gets a single -32600 response with
        // `id: null`, and nothing in it is processed.
        Ok(Value::Array(_)) => RequestError::invalid_request(None, Some("JSON-RPC batches are not supported")),
        Ok(other) => RequestError::invalid_request(Some(other), None),
        Err(_) => RequestError::parse_error(),
    };
    send(answers, &protocol_error_response(&refused), true).await
}

/// `protocolErrorResponse`: the answer to a message whose id is not known.
pub fn protocol_error_response(error: &RequestError) -> AnyMessage {
    let mut message = Map::new();
    message.insert("jsonrpc".to_owned(), Value::from("2.0"));
    message.insert("id".to_owned(), Value::Null);
    message.insert("error".to_owned(), error.to_json());
    message
}

/// Splits bytes into lines that end in LF or CRLF. Only a new chunk is searched, however many
/// chunks a line spans.
struct LineBuffer {
    /// The line so far, carried from one chunk to the next.
    pending: Vec<u8>,
    max_message_bytes: usize,
}

impl LineBuffer {
    fn new(max_message_bytes: usize) -> Self {
        LineBuffer {
            pending: Vec::new(),
            max_message_bytes,
        }
    }

    /// The next whole line in `chunk`, without its ending, and `chunk` moved past it. `None` once
    /// the chunk has no more; what is left of it is kept for the next one.
    fn next_line(&mut self, chunk: &mut &[u8]) -> Result<Option<Vec<u8>>, MessageTooLargeError> {
        let end = chunk.iter().position(|&byte| byte == b'\n');
        let part = &chunk[..end.unwrap_or(chunk.len())];
        // A carriage return at the end may belong to the line's ending, so it is not counted.
        let last = part.last().or(self.pending.last());
        let length = self.pending.len() + part.len() - usize::from(last == Some(&b'\r'));
        if length > self.max_message_bytes {
            self.pending = Vec::new();
            return Err(MessageTooLargeError {
                max_message_bytes: self.max_message_bytes,
            });
        }
        self.pending.extend_from_slice(part);
        let Some(end) = end else {
            *chunk = &[];
            return Ok(None);
        };
        *chunk = &chunk[end + 1..];
        Ok(Some(self.flush()))
    }

    /// What is kept of a line that has not ended.
    fn flush(&mut self) -> Vec<u8> {
        let mut line = std::mem::take(&mut self.pending);
        line.pop_if(|last| *last == b'\r');
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::duplex;

    /// Runs `test` as every Orrery task runs: on one thread, in a local set.
    fn run(test: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, test);
    }

    fn object(value: Value) -> AnyMessage {
        value.as_object().unwrap().clone()
    }

    /// What `input` is read as, how reading ended, and what was written back.
    async fn read_all(chunks: &[&[u8]], limit: usize) -> (Vec<Value>, Option<String>, String) {
        let (mut agent, ours) = duplex(1 << 20);
        let (mut sent, output) = duplex(1 << 20);
        let mut stream = nd_json_stream_with_limit(Box::new(output), Box::new(ours), limit);
        for chunk in chunks {
            agent.write_all(chunk).await.unwrap();
            tokio::task::yield_now().await;
        }
        drop(agent);
        let mut messages = Vec::new();
        let error = loop {
            match stream.readable.read().await {
                Ok(Some(message)) => messages.push(Value::Object(message)),
                Ok(None) => break None,
                Err(error) => break Some(error.message().to_owned()),
            }
        };
        drop(stream);
        let mut answers = String::new();
        sent.read_to_string(&mut answers).await.unwrap();
        (messages, error, answers)
    }

    #[test]
    fn reads_a_message_a_line_however_the_bytes_come() {
        run(async {
            let text = "{\"a\":1}\r\n\n  \t\r\n{\"b\":\"é\"}\n{\"c\":3}".as_bytes();
            let expected = vec![json!({"a": 1}), json!({"b": "é"}), json!({"c": 3})];
            assert_eq!(read_all(&[text], 100).await, (expected.clone(), None, String::new()));
            let single: Vec<&[u8]> = text.chunks(1).collect();
            assert_eq!(read_all(&single, 100).await, (expected, None, String::new()));
        });
    }

    #[test]
    fn answers_a_line_that_is_not_a_message_and_reads_on() {
        run(async {
            let (messages, error, answers) = read_all(&[b"{oops\n[1,2]\n7\nnull\n{\"ok\":true}\n"], 100).await;
            assert_eq!(messages, [json!({"ok": true})]);
            assert_eq!(error, None);
            let answers: Vec<&str> = answers.lines().collect();
            assert_eq!(
                answers,
                [
                    r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}"#,
                    r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid request: JSON-RPC batches are not supported"}}"#,
                    r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid request","data":7}}"#,
                    r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid request","data":null}}"#,
                ]
            );
        });
    }

    #[test]
    fn a_line_over_the_limit_ends_the_stream() {
        run(async {
            // 7 bytes and the line's ending fit in 7, and 8 do not, finished or not.
            let (messages, error, _) = read_all(&[b"{\"a\":1}\r\n{\"a\":12}\n{\"a\":1}\n"], 7).await;
            assert_eq!(messages, [json!({"a": 1})]);
            assert_eq!(
                error.as_deref(),
                Some("Incoming ACP data exceeds the configured 7 byte limit")
            );
            let (messages, error, _) = read_all(&[b"{\"a\":", b"123"], 7).await;
            assert!(messages.is_empty());
            assert!(error.is_some());
        });
    }

    #[test]
    fn writes_whole_lines_in_order_even_when_nobody_waits() {
        run(async {
            let (mut agent, output) = duplex(8);
            let (_input, ours) = duplex(8);
            let stream = nd_json_stream(Box::new(output), Box::new(ours));
            for n in 0..3 {
                let mut write = stream.writable.write(object(json!({ "n": n })));
                // Polled once and dropped.
                std::future::poll_fn(|cx| {
                    let _ = write.as_mut().poll(cx);
                    std::task::Poll::Ready(())
                })
                .await;
            }
            let writable = stream.writable.clone();
            let closed = Promise::spawn(async move { writable.close().await });
            let mut text = vec![0; 24];
            agent.read_exact(&mut text).await.unwrap();
            assert_eq!(text, b"{\"n\":0}\n{\"n\":1}\n{\"n\":2}\n");
            closed.await.unwrap();
            assert!(stream.writable.write(object(json!({}))).await.is_err());
        });
    }

    #[test]
    fn a_failed_write_fails_the_ones_after_it() {
        run(async {
            for text in ["", &"x".repeat(HIGH_WATER_MARK)] {
                let (agent, output) = duplex(8);
                let (_input, ours) = duplex(8);
                drop(agent);
                let stream = nd_json_stream(Box::new(output), Box::new(ours));
                stream.writable.write(object(json!({ "text": text }))).await.unwrap();
                for _ in 0..2 {
                    let error = stream.writable.write(object(json!({}))).await.unwrap_err();
                    assert_eq!(error.message(), "write EPIPE");
                }
            }
        });
    }

    #[test]
    fn a_long_message_that_the_agent_stops_reading_fails_itself() {
        run(async {
            for (length, fails) in [(100, false), (HIGH_WATER_MARK, true)] {
                let (agent, output) = duplex(8);
                let (_input, ours) = duplex(8);
                let stream = nd_json_stream(Box::new(output), Box::new(ours));
                let message = object(json!({ "text": "x".repeat(length) }));
                let writable = stream.writable.clone();
                let written = Promise::spawn(async move { writable.write(message).await });
                orrery_base::next_turn().await;
                drop(agent);
                assert_eq!(written.await.is_err(), fails, "{length}");
                assert!(stream.writable.write(object(json!({}))).await.is_err());
            }
        });
    }

    #[test]
    fn an_aborted_stream_writes_nothing_more() {
        run(async {
            let (_agent, output) = duplex(8);
            let (_input, ours) = duplex(8);
            let stream = nd_json_stream(Box::new(output), Box::new(ours));
            stream.writable.abort(OrreryError::plain("stopped")).await.unwrap();
            let error = stream.writable.write(object(json!({}))).await.unwrap_err();
            assert_eq!(error.message(), "stopped");
        });
    }
}
