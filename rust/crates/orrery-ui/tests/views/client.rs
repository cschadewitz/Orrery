//! A client of the daemon's two transports: one HTTP request on a connection of its own, and a
//! WebSocket.

use orrery_base::{Json, json};
use orrery_js::json::{parse, parse_slice, stringify};
use orrery_server::DaemonHandle;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// `POST /rpc` with `body`, as the credential `token` when there is one: the status, or nothing when
/// the daemon dropped the connection, and what it answered.
pub async fn post(daemon: &DaemonHandle, token: Option<&str>, body: &str) -> (Option<u16>, Vec<u8>) {
    let mut stream = TcpStream::connect((daemon.host.as_str(), daemon.port)).await.unwrap();
    let authorization = token.map(|token| format!("authorization: Bearer {token}\r\n"));
    let head = format!(
        "POST /rpc HTTP/1.1\r\nhost: {}:{}\r\nconnection: close\r\ncontent-type: application/json\r\n{}content-length: {}\r\n\r\n",
        daemon.host,
        daemon.port,
        authorization.unwrap_or_default(),
        body.len()
    );
    // A daemon that will not read the whole body answers, or closes, while it is still being written.
    let _ = stream.write_all(&[head.as_bytes(), body.as_bytes()].concat()).await;
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    let Some(end) = answer.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
        return (None, Vec::new());
    };
    let head = String::from_utf8(answer[..end].to_vec()).unwrap().to_lowercase();
    assert!(!head.contains("transfer-encoding"), "{head}");
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (Some(status), answer.split_off(end + 4))
}

/// `POST /rpc` with one request, and the envelope it answers.
pub async fn rpc(daemon: &DaemonHandle, token: Option<&str>, method: &str, params: &Json) -> Json {
    let request = json!({ "kind": "request", "id": 1, "method": method, "params": params });
    let (_, body) = post(daemon, token, &stringify(&request)).await;
    parse_slice(&body).unwrap()
}

/// A connection of one credential's.
pub struct Socket {
    stream: TcpStream,
    next: i64,
}

impl Socket {
    pub async fn connect(daemon: &DaemonHandle, token: &str) -> Socket {
        let mut stream = TcpStream::connect((daemon.host.as_str(), daemon.port)).await.unwrap();
        let head = format!(
            "GET /socket HTTP/1.1\r\nhost: {}:{}\r\nconnection: Upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\nsec-websocket-protocol: orrery.v1\r\nauthorization: Bearer {token}\r\n\r\n",
            daemon.host, daemon.port
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") {
            answer.push(stream.read_u8().await.unwrap());
        }
        let answer = String::from_utf8(answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 101 "), "{answer}");
        Socket { stream, next: 0 }
    }

    /// One request over the connection, and the envelope it answers.
    pub async fn request(&mut self, method: &str, params: Json) -> Json {
        self.next += 1;
        let request = json!({ "kind": "request", "id": self.next, "method": method, "params": params });
        self.send(stringify(&request).as_bytes()).await;
        loop {
            let message = self.next().await.expect("the daemon closed the connection");
            if message["kind"] == "response" && message["id"] == self.next {
                return message;
            }
        }
    }

    /// One text frame, masked with zeros, which leave it as it is.
    async fn send(&mut self, text: &[u8]) {
        let mut frame = vec![0x81];
        match text.len() {
            length @ 0..=125 => frame.push(0x80 | length as u8),
            length @ 126..=0xffff => {
                frame.push(0x80 | 126);
                frame.extend((length as u16).to_be_bytes());
            }
            length => {
                frame.push(0x80 | 127);
                frame.extend((length as u64).to_be_bytes());
            }
        }
        frame.extend([0; 4]);
        frame.extend(text);
        self.stream.write_all(&frame).await.unwrap();
    }

    /// The next text frame, or nothing once the daemon has closed the connection. The daemon sends whole
    /// messages, and its pings are not answered: no test lasts that long.
    pub async fn next(&mut self) -> Option<Json> {
        loop {
            let first = self.stream.read_u8().await.ok()?;
            let length = match self.stream.read_u8().await.ok()? {
                126 => self.stream.read_u16().await.ok()? as usize,
                127 => self.stream.read_u64().await.ok()? as usize,
                length => length as usize,
            };
            let mut text = vec![0; length];
            self.stream.read_exact(&mut text).await.ok()?;
            match first {
                0x81 => return Some(parse(std::str::from_utf8(&text).unwrap()).unwrap()),
                0x88 => return None,
                0x89 => {}
                other => panic!("an unexpected frame {other:#x}"),
            }
        }
    }
}
