//! What the `ws` package does for the daemon: the server's half of the handshake, and one open
//! connection.

use std::cell::Cell;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use orrery_auth::IncomingRequest;
use orrery_js::regexp;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error, Message, error::ProtocolError};

/// The package's `maxPayload`.
const MAX_MESSAGE_BYTES: usize = 100 * 1024 * 1024;
/// The package's `closeTimeout`: how long a connection may last once either side has said goodbye.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
/// How many turns the end of a peer's side waits. A request right before it that needs nothing but this
/// process is answered by then, as in Node, which hears of the end in a turn of its own.
const TURNS_BEFORE_THE_END: usize = 32;
/// The package's `maxPendingAutoPongs`.
const MAX_PENDING_PONGS: usize = 60;
/// The package's `maxFragments`: how many frames one message may be cut into.
const MAX_FRAGMENTS: usize = 16 * 1024;

// ---------------------------------------------------------------- the handshake

/// What a client that asks for a WebSocket says, once it is well formed.
#[derive(Debug, PartialEq, Eq)]
pub struct Handshake {
    /// `Sec-WebSocket-Accept`.
    pub accept: String,
    /// The subprotocols it offers.
    pub protocols: Vec<String>,
}

/// A handshake that is not one, as the package answers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadHandshake {
    pub status: u16,
    pub message: &'static str,
    pub header: Option<(&'static str, &'static str)>,
}

impl BadHandshake {
    const fn new(message: &'static str) -> Self {
        BadHandshake {
            status: 400,
            message,
            header: None,
        }
    }
}

pub fn read_handshake(request: &IncomingRequest) -> Result<Handshake, BadHandshake> {
    if request.method != "GET" {
        return Err(BadHandshake {
            status: 405,
            message: "Invalid HTTP method",
            header: Some(("allow", "GET")),
        });
    }
    if !request
        .header("upgrade")
        .is_some_and(|upgrade| upgrade.eq_ignore_ascii_case("websocket"))
    {
        return Err(BadHandshake::new("Invalid Upgrade header"));
    }
    let key = request
        .header("sec-websocket-key")
        .filter(|key| regexp!("^[+/0-9A-Za-z]{22}==$").test(key))
        .ok_or(BadHandshake::new("Missing or invalid Sec-WebSocket-Key header"))?;
    if !matches!(request.header("sec-websocket-version"), Some("13" | "8")) {
        return Err(BadHandshake {
            header: Some(("sec-websocket-version", "13, 8")),
            ..BadHandshake::new("Missing or invalid Sec-WebSocket-Version header")
        });
    }
    let protocols = match request.header("sec-websocket-protocol") {
        None => Vec::new(),
        Some(header) => subprotocols(header).ok_or(BadHandshake::new("Invalid Sec-WebSocket-Protocol header"))?,
    };
    Ok(Handshake {
        accept: derive_accept_key(key.as_bytes()),
        protocols,
    })
}

/// `subprotocol.parse`: tokens with commas between them, none of them twice.
fn subprotocols(header: &str) -> Option<Vec<String>> {
    let mut found = Vec::new();
    // It allows space before the first name's comma and after a comma, but not at either end.
    if header.starts_with([' ', '\t']) || header.ends_with([' ', '\t']) {
        return None;
    }
    for name in header.split(',') {
        let name = name.trim_matches([' ', '\t']);
        let token = !name.is_empty() && name.bytes().all(is_token_character);
        if !token || found.iter().any(|known| known == name) {
            return None;
        }
        found.push(name.to_owned());
    }
    Some(found)
}

fn is_token_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

// ---------------------------------------------------------------- a connection

enum Outgoing {
    Text(String),
    Close(u16, &'static str),
}

/// A connection to send on. What it sends before the connection is made waits for it.
#[derive(Clone)]
pub struct WebSocket(Rc<Shared>);

struct Shared {
    /// `readyState === OPEN`.
    open: Cell<bool>,
    /// Told once either side says goodbye.
    closing: Notify,
    outgoing: UnboundedSender<Outgoing>,
    buffered: Cell<usize>,
}

/// The other end of a [`WebSocket`], for [`serve`].
pub struct Outbox(UnboundedReceiver<Outgoing>);

impl WebSocket {
    pub fn new() -> (WebSocket, Outbox) {
        let (outgoing, receiver) = unbounded_channel();
        let socket = WebSocket(Rc::new(Shared {
            open: Cell::new(true),
            closing: Notify::new(),
            outgoing,
            buffered: Cell::new(0),
        }));
        (socket, Outbox(receiver))
    }

    pub fn is_open(&self) -> bool {
        self.0.open.get()
    }

    /// Send one text message, unless the connection is closing.
    pub fn send(&self, text: String) {
        if !self.is_open() {
            return;
        }
        self.0.buffered.set(self.0.buffered.get() + text.len());
        // The receiver goes when the connection has ended, and then nobody can read it.
        let _ = self.0.outgoing.send(Outgoing::Text(text));
    }

    /// Say goodbye with `code`. Nothing is sent after it.
    pub fn close(&self, code: u16, reason: &'static str) {
        if self.shut() {
            let _ = self.0.outgoing.send(Outgoing::Close(code, reason));
        }
    }

    /// Whether this is the first goodbye. The time that the other one may take counts from here.
    fn shut(&self) -> bool {
        let first = self.0.open.replace(false);
        if first {
            self.0.closing.notify_one();
        }
        first
    }

    /// `terminate()`: the connection is cut without a goodbye, and reads as closed from here on. Whoever
    /// runs its [`serve`] stops that.
    pub fn terminate(&self) {
        self.0.open.set(false);
    }

    /// `bufferedAmount`: the bytes of messages the peer has not taken yet.
    pub fn buffered_bytes(&self) -> usize {
        self.0.buffered.get()
    }

    fn sent(&self, bytes: usize) {
        self.0.buffered.set(self.0.buffered.get().saturating_sub(bytes));
    }
}

/// Carry a connection's messages both ways until it has ended.
pub async fn serve(upgraded: Upgraded, socket: &WebSocket, outbox: Outbox, on_message: impl Fn(String)) {
    serve_over(TokioIo::new(upgraded), socket, outbox, on_message).await;
}

async fn serve_over(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    socket: &WebSocket,
    outbox: Outbox,
    on_message: impl Fn(String),
) {
    // It counts for all that is left to do: a peer that has stopped reading takes no goodbye either.
    let overdue = async {
        socket.0.closing.notified().await;
        tokio::time::sleep(CLOSE_TIMEOUT).await;
    };
    tokio::select! {
        () = converse(stream, socket, outbox, on_message) => {}
        () = overdue => {}
    }
    socket.terminate();
}

async fn converse(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    socket: &WebSocket,
    outbox: Outbox,
    on_message: impl Fn(String),
) {
    let pongs = Rc::<Cell<usize>>::default();
    let stream = Carrier {
        stream,
        pending: pongs.clone(),
        turns: TURNS_BEFORE_THE_END,
        fragments: Some(Fragments::default()),
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let stream = WebSocketStream::from_raw_socket(stream, Role::Server, Some(config)).await;
    let (mut sink, mut source) = stream.split();
    let Outbox(mut outgoing) = outbox;
    let said_goodbye = Cell::new(false);
    let broken = async {
        let mut reading = std::pin::pin!(read(&mut source, socket, &pongs, &said_goodbye, on_message));
        let mut writing = std::pin::pin!(write(&mut sink, socket, &mut outgoing, &said_goodbye));
        let (fault, written) = tokio::select! {
            fault = &mut reading => (fault, false),
            written = &mut writing => match written {
                // The goodbye is out: the peer has a while to say its own.
                Ok(()) => (reading.await, true),
                // The peer said goodbye first. Reading sends the answer to that.
                Err(Error::Protocol(ProtocolError::SendAfterClosing)) => (reading.await, true),
                Err(_) => (None, true),
            },
        };
        // The peer broke the protocol. It is told so after what was already on its way to it.
        socket.close(fault?, "");
        if !written {
            writing.await.ok()?;
        }
        Some(())
    };
    if broken.await.is_none() {
        return;
    }
    // The peer's own bytes are read to the end: closing with unread bytes would reset the connection,
    // and the peer could lose the frame that says why.
    if let Ok(stream) = source.reunite(sink) {
        let mut raw = stream.into_inner();
        // However it goes, the connection is over.
        let _ = async {
            raw.shutdown().await?;
            let mut rest = [0; 8192];
            while raw.read(&mut rest).await? > 0 {}
            Ok::<(), io::Error>(())
        }
        .await;
    }
}

/// Read messages until the connection ends. The close code, when it ends because of what the peer sent.
async fn read<S: AsyncRead + AsyncWrite + Unpin>(
    source: &mut SplitStream<WebSocketStream<S>>,
    socket: &WebSocket,
    pongs: &Cell<usize>,
    said_goodbye: &Cell<bool>,
    on_message: impl Fn(String),
) -> Option<u16> {
    let mut heard_goodbye = false;
    while let Some(message) = source.next().await {
        match message {
            Ok(Message::Text(text)) => on_message(text.as_str().to_owned()),
            // `String(data)`: a binary message is read as text too.
            Ok(Message::Binary(bytes)) => on_message(orrery_js::buffer::to_utf8(&bytes)),
            // The library answers it. Nothing may be sent after that answer.
            Ok(Message::Close(_)) => {
                socket.shut();
                heard_goodbye = true;
            }
            // The library answers it until our goodbye is out, from a buffer without a limit: a peer
            // that does not take the answers is cut off.
            Ok(Message::Ping(_)) if !said_goodbye.get() => {
                if pongs.get() >= MAX_PENDING_PONGS {
                    return None;
                }
                pongs.set(pongs.get() + 1);
            }
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {}
            // What comes after the peer's goodbye does not count.
            Err(_) if heard_goodbye => return None,
            Err(Error::Capacity(_)) => return Some(1009),
            Err(Error::Utf8(_)) => return Some(1007),
            Err(Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => return None,
            Err(Error::Io(error)) if error.get_ref().is_some_and(|error| error.is::<TooManyFragments>()) => {
                return Some(1008);
            }
            Err(Error::Protocol(_)) => return Some(1002),
            Err(_) => return None,
        }
    }
    None
}

/// Write what is sent until the goodbye is out.
async fn write<S: AsyncRead + AsyncWrite + Unpin>(
    sink: &mut SplitSink<WebSocketStream<S>, Message>,
    socket: &WebSocket,
    outgoing: &mut UnboundedReceiver<Outgoing>,
    said_goodbye: &Cell<bool>,
) -> Result<(), Error> {
    while let Some(first) = outgoing.recv().await {
        let mut next = Some(first);
        let mut written = 0;
        while let Some(message) = next {
            match message {
                Outgoing::Text(text) => {
                    written += text.len();
                    sink.feed(Message::text(text)).await?;
                }
                Outgoing::Close(code, reason) => {
                    let goodbye = CloseFrame {
                        code: CloseCode::from(code),
                        reason: reason.into(),
                    };
                    sink.feed(Message::Close(Some(goodbye))).await?;
                    said_goodbye.set(true);
                    sink.flush().await?;
                    socket.sent(written);
                    return Ok(());
                }
            }
            next = outgoing.try_recv().ok();
        }
        sink.flush().await?;
        socket.sent(written);
    }
    Ok(())
}

/// The stream under the library.
struct Carrier<S> {
    stream: S,
    /// The pongs that wait. A flush clears the count: the library flushes only once all that it has
    /// buffered is written.
    pending: Rc<Cell<usize>>,
    /// How many turns the end still waits. Once the library has read it, it writes nothing more.
    turns: usize,
    /// Counted until they are too many. Nobody reads messages after that.
    fragments: Option<Fragments>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Carrier<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.fragments.take_if(|fragments| fragments.are_too_many()).is_some() {
            return Poll::Ready(Err(io::Error::other(TooManyFragments)));
        }
        let before = out.filled().len();
        ready!(Pin::new(&mut this.stream).poll_read(cx, out))?;
        if out.filled().len() == before && this.turns > 0 {
            this.turns -= 1;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        if let Some(fragments) = &mut this.fragments {
            let read = fragments.count(&out.filled()[before..]);
            out.set_filled(before + read);
        }
        Poll::Ready(Ok(()))
    }
}

/// How many frames the message that is coming has. The library neither limits nor tells that.
#[derive(Default)]
struct Fragments {
    /// The part of a frame's header that has come, without its mask.
    header: Vec<u8>,
    /// How much of a frame is still to come after that.
    left: u64,
    data_frames: usize,
}

impl Fragments {
    fn are_too_many(&self) -> bool {
        self.data_frames > MAX_FRAGMENTS
    }

    /// Go on with `bytes`. Gives how many of them come before the payload of the first frame too many.
    fn count(&mut self, bytes: &[u8]) -> usize {
        let mut at = 0;
        while at < bytes.len() && !self.are_too_many() {
            if self.left > 0 {
                let here = usize::try_from(self.left).unwrap_or(usize::MAX).min(bytes.len() - at);
                self.left -= here as u64;
                at += here;
                continue;
            }
            self.header.push(bytes[at]);
            at += 1;
            let [first, second, length @ ..] = &self.header[..] else {
                continue;
            };
            let payload = match (second & 0x7f, length.len()) {
                (126, 0..2) | (127, 0..8) => continue,
                (126 | 127, _) => length.iter().fold(0, |length, &byte| length << 8 | u64::from(byte)),
                (short, _) => short.into(),
            };
            let mask = if second & 0x80 == 0 { 0 } else { 4 };
            self.left = payload.saturating_add(mask);
            let (is_last, is_data) = (first & 0x80 != 0, first & 0x0f < 8);
            self.header.clear();
            if is_data {
                self.data_frames += 1;
                if is_last && !self.are_too_many() {
                    self.data_frames = 0;
                }
            }
        }
        at
    }
}

#[derive(Debug)]
struct TooManyFragments;

impl fmt::Display for TooManyFragments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("too many message fragments")
    }
}

impl std::error::Error for TooManyFragments {}

impl<S: AsyncWrite + Unpin> AsyncWrite for Carrier<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.pending.set(0);
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(headers: &[(&str, &str)]) -> Result<Handshake, BadHandshake> {
        read_handshake(&IncomingRequest::new("GET", "/socket", headers.iter().copied(), None))
    }

    const KEY: (&str, &str) = ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
    const UPGRADE: (&str, &str) = ("upgrade", "WebSocket");
    const VERSION: (&str, &str) = ("sec-websocket-version", "13");

    #[test]
    fn reads_a_handshake() {
        let read = asked(&[KEY, UPGRADE, VERSION, ("sec-websocket-protocol", "orrery.v1, a ,b")]).unwrap();
        assert_eq!(read.accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!(read.protocols, ["orrery.v1", "a", "b"]);
        assert_eq!(asked(&[KEY, UPGRADE, VERSION]).unwrap().protocols, [""; 0]);
    }

    #[test]
    fn refuses_what_is_not_one() {
        let message = |headers: &[(&str, &str)]| asked(headers).unwrap_err().message;
        assert_eq!(message(&[KEY, VERSION]), "Invalid Upgrade header");
        assert_eq!(
            message(&[UPGRADE, VERSION, ("sec-websocket-key", "short")]),
            "Missing or invalid Sec-WebSocket-Key header"
        );
        assert_eq!(
            message(&[UPGRADE, KEY, ("sec-websocket-version", "7")]),
            "Missing or invalid Sec-WebSocket-Version header"
        );
        for protocols in ["", "a,", ",a", "a,,b", "a b", "a,a", " a", "a ", "a;b", "é"] {
            assert_eq!(
                message(&[UPGRADE, KEY, VERSION, ("sec-websocket-protocol", protocols)]),
                "Invalid Sec-WebSocket-Protocol header",
                "{protocols:?}"
            );
        }
        let posted = IncomingRequest::new("POST", "/socket", [UPGRADE, KEY, VERSION], None);
        assert_eq!(read_handshake(&posted).unwrap_err().status, 405);
    }

    // ------------------------------------------------ a connection, on stopped time

    use orrery_testkit::{local_paused, settle};
    use tokio::io::{DuplexStream, duplex};
    use tokio::task::JoinHandle;
    use tokio::time::{Instant, timeout};

    /// Serve a connection whose peer is the returned stream. The task gives how many messages came.
    fn connect() -> (WebSocket, DuplexStream, JoinHandle<usize>) {
        let (peer, stream) = duplex(4096);
        let (socket, outbox) = WebSocket::new();
        let served = tokio::task::spawn_local({
            let socket = socket.clone();
            async move {
                let messages = Cell::new(0);
                serve_over(stream, &socket, outbox, |_| messages.set(messages.get() + 1)).await;
                messages.get()
            }
        });
        (socket, peer, served)
    }

    /// When a connection should have ended long ago.
    const LATE: Duration = Duration::from_secs(300);

    async fn client(peer: DuplexStream) -> WebSocketStream<DuplexStream> {
        WebSocketStream::from_raw_socket(peer, Role::Client, None).await
    }

    /// A frame from a client, masked with zeros.
    fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let length = u8::try_from(payload.len()).unwrap();
        [&[0x80 | opcode, 0x80 | length, 0, 0, 0, 0], payload].concat()
    }

    const TEXT: u8 = 1;
    const CLOSE: u8 = 8;
    const PING: u8 = 9;
    const PONG: u8 = 10;

    #[test]
    fn cuts_off_a_peer_that_does_not_take_the_answers_to_its_pings() {
        local_paused(async {
            let (socket, mut peer, served) = connect();
            let ping = frame(PING, &[b'x'; 125]);
            let mut sent = 0;
            while sent < 10_000 && peer.write_all(&ping).await.is_ok() {
                sent += 1;
            }
            // What the two buffers of the stream hold, and as many as may wait.
            assert!((60..200).contains(&sent), "{sent}");
            timeout(LATE, served).await.unwrap().unwrap();
            assert!(!socket.is_open());
        });
    }

    #[test]
    fn answers_every_ping_of_a_peer_that_reads() {
        local_paused(async {
            let (socket, peer, served) = connect();
            let mut peer = client(peer).await;
            for round in 0..1000 {
                peer.send(Message::Ping(format!("{round}").into())).await.unwrap();
                assert_eq!(
                    peer.next().await.unwrap().unwrap(),
                    Message::Pong(format!("{round}").into())
                );
            }
            // Pings that wait behind a message much larger than any buffer are not too many either.
            socket.send("m".repeat(1_000_000));
            settle().await;
            for _ in 0..MAX_PENDING_PONGS {
                peer.feed(Message::Ping("late".into())).await.unwrap();
            }
            peer.flush().await.unwrap();
            settle().await;
            assert_eq!(peer.next().await.unwrap().unwrap().len(), 1_000_000);
            peer.close(None).await.unwrap();
            while let Some(Ok(_)) = peer.next().await {}
            timeout(LATE, served).await.unwrap().unwrap();
        });
    }

    #[test]
    fn ends_30_seconds_after_it_is_closed_though_the_peer_does_not_read() {
        local_paused(async {
            let (socket, mut peer, served) = connect();
            socket.send("queued".repeat(10_000));
            settle().await;
            socket.close(4401, "AUTH_INVALID");
            let started = Instant::now();
            timeout(LATE, served).await.unwrap().unwrap();
            assert_eq!(started.elapsed().as_secs(), 30);
            // Of what was queued it gets no more than was on its way already.
            let mut got = Vec::new();
            peer.read_to_end(&mut got).await.unwrap();
            assert!(got.len() <= 4096, "{}", got.len());
        });
    }

    #[test]
    fn ends_30_seconds_after_the_peers_goodbye_though_it_does_not_read_the_answer() {
        local_paused(async {
            let (socket, mut peer, served) = connect();
            socket.send("queued".repeat(10_000));
            settle().await;
            peer.write_all(&frame(CLOSE, &1000u16.to_be_bytes())).await.unwrap();
            let started = Instant::now();
            timeout(LATE, served).await.unwrap().unwrap();
            assert_eq!(started.elapsed().as_secs(), 30);
            assert!(!socket.is_open());
        });
    }

    #[test]
    fn gives_a_peer_that_reads_all_that_was_queued_and_the_goodbye() {
        local_paused(async {
            let (socket, peer, served) = connect();
            let mut peer = client(peer).await;
            socket.send("first".repeat(10_000));
            socket.send("second".to_owned());
            socket.close(4409, "MOBILE_SUPERSEDED");
            socket.send("too late".to_owned());
            tokio::time::sleep(Duration::from_secs(20)).await;
            assert_eq!(peer.next().await.unwrap().unwrap().len(), 50_000);
            assert_eq!(peer.next().await.unwrap().unwrap(), Message::text("second"));
            let Some(Ok(Message::Close(Some(goodbye)))) = peer.next().await else {
                panic!("no goodbye");
            };
            assert_eq!(
                (u16::from(goodbye.code), goodbye.reason.as_str()),
                (4409, "MOBILE_SUPERSEDED")
            );
            // The library answers it here, and that is the end.
            assert!(peer.next().await.is_none());
            timeout(Duration::from_secs(1), served).await.unwrap().unwrap();
        });
    }

    #[test]
    fn answers_the_peers_goodbye_behind_what_the_peer_has_still_to_read() {
        local_paused(async {
            let (socket, peer, served) = connect();
            let mut peer = client(peer).await;
            socket.send("m".repeat(50_000));
            settle().await;
            peer.close(None).await.unwrap();
            settle().await;
            assert!(!socket.is_open());
            assert_eq!(peer.next().await.unwrap().unwrap().len(), 50_000);
            assert_eq!(peer.next().await.unwrap().unwrap(), Message::Close(None));
            assert!(peer.next().await.is_none());
            timeout(Duration::from_secs(1), served).await.unwrap().unwrap();
        });
    }

    #[test]
    fn answers_a_request_whose_peer_ends_its_side_right_behind_it() {
        local_paused(async {
            let (mut peer, stream) = duplex(4096);
            peer.write_all(&frame(TEXT, b"hello")).await.unwrap();
            peer.shutdown().await.unwrap();
            let (socket, outbox) = WebSocket::new();
            let answering = socket.clone();
            let answer = move |text: String| {
                let socket = answering.clone();
                tokio::task::spawn_local(async move {
                    for _ in 0..5 {
                        tokio::task::yield_now().await;
                    }
                    socket.send(format!("{text} yourself"));
                });
            };
            serve_over(stream, &socket, outbox, answer).await;
            assert!(!socket.is_open());
            let mut peer = client(peer).await;
            assert_eq!(peer.next().await.unwrap().unwrap(), Message::text("hello yourself"));
        });
    }

    #[test]
    fn takes_a_message_in_as_many_frames_as_the_package_does() {
        local_paused(async {
            let continues = frame(0, b"");
            let continues = [&[continues[0] & 0x7f], &continues[1..]].concat();
            let message = |frames: usize| {
                let mut sent = vec![TEXT, 0x80, 0, 0, 0, 0];
                // What comes between the frames of a message is not one of them.
                sent.extend(frame(PONG, b"x"));
                sent.extend(continues.repeat(frames - 2));
                sent.extend(frame(0, b"x"));
                sent
            };
            let (_socket, mut peer, served) = connect();
            let sent = [
                message(MAX_FRAGMENTS),
                message(MAX_FRAGMENTS),
                message(MAX_FRAGMENTS + 1),
            ]
            .concat();
            peer.write_all(&sent).await.unwrap();
            let mut peer = client(peer).await;
            let Some(Ok(Message::Close(Some(goodbye)))) = peer.next().await else {
                panic!("no goodbye");
            };
            assert_eq!((u16::from(goodbye.code), goodbye.reason.as_str()), (1008, ""));
            drop(peer);
            assert_eq!(timeout(Duration::from_secs(1), served).await.unwrap().unwrap(), 2);
        });
    }

    #[test]
    fn counts_frames_of_every_length_however_they_arrive() {
        let first = 0x80 | 2;
        let headers = [
            (vec![2, 0x80], 0),
            (vec![2, 0x80 | 125], 125),
            (vec![2, 0x80 | 126, 1, 0], 256),
            (vec![2, 0x80 | 127, 0, 0, 0, 0, 0, 1, 0, 0], 65536),
            (vec![0x80 | PING, 0x80 | 5], 5),
        ];
        let frames: Vec<u8> = headers
            .into_iter()
            .flat_map(|(header, payload)| [header, vec![first; 4 + payload]].concat())
            .collect();
        for step in [1, 7, 4096, frames.len()] {
            let mut fragments = Fragments::default();
            for bytes in frames.chunks(step) {
                assert_eq!(fragments.count(bytes), bytes.len());
            }
            assert_eq!((fragments.data_frames, fragments.left), (4, 0), "{step} at a time");
            assert_eq!(fragments.header, [0; 0]);
            fragments.count(&[first, 0x80]);
            assert_eq!(fragments.data_frames, 0);
        }
    }

    #[test]
    fn tells_a_peer_what_it_did_wrong() {
        local_paused(async {
            let too_long = (101_u64 << 20).to_be_bytes();
            for (sent, code) in [
                (frame(3, b""), 1002),
                (frame(TEXT | 0x40, b"x"), 1002),
                // Not masked.
                (vec![0x80 | TEXT, 1, b'x'], 1002),
                // The end of a message that has not begun, and a second one within the first.
                (frame(0, b"x"), 1002),
                ([vec![TEXT, 0x80, 0, 0, 0, 0], frame(TEXT, b"x")].concat(), 1002),
                (
                    [&[0x80 | PING, 0x80 | 126, 0, 126, 0, 0, 0, 0], &[b'x'; 126][..]].concat(),
                    1002,
                ),
                (frame(CLOSE, b"x"), 1002),
                (frame(TEXT, &[0xff, 0xfe]), 1007),
                ([&[0x80 | TEXT, 0x80 | 127], &too_long[..], &[0; 4]].concat(), 1009),
            ] {
                let (_socket, mut peer, served) = connect();
                peer.write_all(&sent).await.unwrap();
                settle().await;
                let mut peer = client(peer).await;
                let Some(Ok(Message::Close(Some(goodbye)))) = peer.next().await else {
                    panic!("no goodbye to {sent:x?}");
                };
                assert_eq!(
                    (u16::from(goodbye.code), goodbye.reason.as_str()),
                    (code, ""),
                    "{sent:x?}"
                );
                drop(peer);
                let served = timeout(Duration::from_secs(1), served).await;
                assert_eq!(served.unwrap().unwrap(), 0, "{sent:x?}");
            }
        });
    }

    #[test]
    fn tells_a_peer_that_breaks_the_protocol_behind_what_was_queued() {
        local_paused(async {
            for closed_before in [false, true] {
                let (socket, mut peer, served) = connect();
                peer.write_all(&frame(TEXT, b"hello")).await.unwrap();
                socket.send("queued".repeat(5000));
                if closed_before {
                    socket.close(4401, "");
                }
                settle().await;
                peer.write_all(&frame(3, b"")).await.unwrap();
                settle().await;
                let mut peer = client(peer).await;
                assert_eq!(peer.next().await.unwrap().unwrap().len(), 30_000);
                let Some(Ok(Message::Close(Some(goodbye)))) = peer.next().await else {
                    panic!("no goodbye");
                };
                let expected = if closed_before { 4401 } else { 1002 };
                assert_eq!(u16::from(goodbye.code), expected);
                drop(peer);
                let served = timeout(Duration::from_secs(1), served).await;
                assert_eq!(served.unwrap().unwrap(), 1);
            }
        });
    }
}
