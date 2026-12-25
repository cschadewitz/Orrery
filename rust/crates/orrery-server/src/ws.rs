//! What the `ws` package does for the daemon: the server's half of the handshake, and one open
//! connection.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use orrery_auth::IncomingRequest;
use orrery_js::regexp;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error, Message, error::ProtocolError};

/// The package's `maxPayload`.
const MAX_MESSAGE_BYTES: usize = 100 * 1024 * 1024;
/// How long the peer has to answer a close frame.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);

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
        if self.0.open.replace(false) {
            let _ = self.0.outgoing.send(Outgoing::Close(code, reason));
        }
    }

    /// `terminate()`: the connection is cut without a goodbye, and reads as closed from here on. Whoever
    /// runs its [`serve`] stops that.
    pub fn terminate(&self) {
        self.0.open.set(false);
    }

    #[expect(dead_code, reason = "dashboard.watch asks it")]
    /// `bufferedAmount`: the bytes of messages the peer has not taken yet.
    pub fn buffered_bytes(&self) -> usize {
        self.0.buffered.get()
    }

    fn sent(&self, bytes: usize) {
        self.0.buffered.set(self.0.buffered.get().saturating_sub(bytes));
    }
}

type Stream = WebSocketStream<TokioIo<Upgraded>>;

/// Carry a connection's messages both ways until it has ended.
pub async fn serve(upgraded: Upgraded, socket: &WebSocket, outbox: Outbox, on_message: impl Fn(String)) {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let stream = Stream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config)).await;
    let (mut sink, mut source) = stream.split();
    let Outbox(mut outgoing) = outbox;
    let fault = {
        let mut reading = std::pin::pin!(read(&mut source, socket, on_message));
        let mut writing = std::pin::pin!(write(&mut sink, socket, &mut outgoing));
        tokio::select! {
            fault = &mut reading => fault,
            closed = &mut writing => match closed {
                // The goodbye is out: the peer has a while to say its own.
                Ok(()) => tokio::time::timeout(CLOSE_TIMEOUT, reading).await.ok().flatten(),
                Err(_) => None,
            },
        }
    };
    let Some(code) = fault else {
        socket.0.open.set(false);
        return;
    };
    // The peer broke the protocol. It is told so after what was already on its way to it, and its own
    // bytes are read to the end: closing with unread bytes would reset the connection, and the peer
    // could lose the frame that says why.
    socket.close(code, "");
    let farewell = async {
        write(&mut sink, socket, &mut outgoing).await?;
        if let Ok(stream) = source.reunite(sink) {
            let mut raw = stream.into_inner();
            raw.shutdown().await?;
            let mut rest = [0; 8192];
            while raw.read(&mut rest).await? > 0 {}
        }
        Ok::<(), Error>(())
    };
    // However it goes, the connection is over.
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, farewell).await;
}

/// Read messages until the connection ends. The close code, when it ends because of what the peer sent.
async fn read(source: &mut SplitStream<Stream>, socket: &WebSocket, on_message: impl Fn(String)) -> Option<u16> {
    while let Some(message) = source.next().await {
        match message {
            Ok(Message::Text(text)) => on_message(text.as_str().to_owned()),
            // `String(data)`: a binary message is read as text too.
            Ok(Message::Binary(bytes)) => on_message(orrery_js::buffer::to_utf8(&bytes)),
            // The library answers it. Nothing may be sent after that answer.
            Ok(Message::Close(_)) => socket.0.open.set(false),
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {}
            Err(Error::Capacity(_)) => return Some(1009),
            Err(Error::Utf8(_)) => return Some(1007),
            Err(Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => return None,
            Err(Error::Protocol(_)) => return Some(1002),
            Err(_) => return None,
        }
    }
    None
}

/// Write what is sent until the goodbye is out.
async fn write(
    sink: &mut SplitSink<Stream, Message>,
    socket: &WebSocket,
    outgoing: &mut UnboundedReceiver<Outgoing>,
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
                    sink.send(Message::Close(Some(goodbye))).await?;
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
}
