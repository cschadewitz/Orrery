//! What a connection does with bytes that a well-behaved client does not send, or not in time. What is
//! refused, and with which status, is what Node 24 answers to the same bytes.

use std::cell::RefCell;
use std::net::{Ipv6Addr, SocketAddrV6};

use orrery_testkit::{local, local_paused, settle, until};
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

use super::*;

/// The targets that reached the handler, and the text of each body it read.
type Seen = Rc<RefCell<Vec<(String, std::result::Result<String, BodyError>)>>>;

/// A handler that reads every body and answers 200 with it.
fn echo(seen: &Seen) -> HttpHandler {
    let seen = seen.clone();
    Rc::new(move |request| {
        let seen = seen.clone();
        Box::pin(async move {
            let read = read_body(request.body, 100_000).await;
            let read = read.map(|bytes| String::from_utf8(bytes).unwrap());
            seen.borrow_mut().push((request.head.url.clone(), read.clone()));
            Reply::Answer(Response::new(full_body(read.unwrap_or_default())))
        })
    })
}

/// A connection to `handler` from this machine, in memory.
pub(crate) fn connect(handler: HttpHandler) -> DuplexStream {
    let (client, server) = duplex(4096);
    let peer = Some("127.0.0.1".to_owned());
    orrery_base::spawn(serve_connection(Box::new(server), None, peer, handler));
    client
}

/// The status, the headers and the body of each answer in `bytes`.
fn answers(bytes: &[u8]) -> Vec<(u16, String, String)> {
    let mut rest = std::str::from_utf8(bytes).unwrap();
    let mut found = Vec::new();
    while let Some((head, after)) = rest.split_once("\r\n\r\n") {
        let (status, headers) = head.split_once("\r\n").unwrap_or((head, ""));
        let headers = headers.to_ascii_lowercase();
        let length = headers.lines().find_map(|line| line.strip_prefix("content-length: "));
        let (body, after) = after.split_at(length.map_or(0, |length| length.parse().unwrap()));
        let status = status.split(' ').nth(1).unwrap().parse().unwrap();
        found.push((status, headers, body.to_owned()));
        rest = after;
    }
    assert_eq!(rest, "");
    found
}

fn closes((_, headers, _): &(u16, String, String)) -> bool {
    headers.lines().any(|line| line == "connection: close")
}

/// Send `parts`, each on its own, and give the statuses that come back before the connection ends or
/// falls silent, and whether it ended.
async fn exchange(client: &mut DuplexStream, parts: impl IntoIterator<Item = &[u8]>) -> (Vec<u8>, bool) {
    for part in parts {
        // A connection that has ended already takes no more.
        let _ = client.write_all(part).await;
        settle().await;
    }
    let mut got = Vec::new();
    let ended = timeout(Duration::from_secs(1), client.read_to_end(&mut got)).await;
    (got, ended.is_ok())
}

fn statuses(got: &[u8]) -> Vec<u16> {
    answers(got).iter().map(|answer| answer.0).collect()
}

const GET: &str = "GET /a HTTP/1.1\r\nHost: h\r\n\r\n";

#[test]
fn refuses_a_request_that_can_be_read_in_two_ways() {
    local_paused(async {
        let post = |rest: &str| format!("POST /x HTTP/1.1\r\nHost: h\r\n{rest}");
        for refused in [
            post("Transfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n0\r\n\r\n"),
            post("Content-Length: 5\r\ntransfer-encoding: chunked\r\n\r\n0\r\n\r\n"),
            post("Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}"),
            post("Content-Length: 2\r\ncontent-length: 3\r\n\r\n{}"),
            post("Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
            post("Transfer-Encoding: gzip\r\n\r\n0\r\n\r\n"),
            // Lines without a carriage return, each in turn.
            "GET /x HTTP/1.1\nHost: h\n\n".to_owned(),
            "GET /x HTTP/1.1\nHost: h\r\n\r\n".to_owned(),
            "GET /x HTTP/1.1\r\nHost: h\nX: y\r\n\r\n".to_owned(),
            "GET /x HTTP/1.1\r\nHost: h\n\r\n".to_owned(),
            "GET /x HTTP/1.1\r\nHost: h\r\n\n".to_owned(),
            // Not HTTP at all, and no line yet either.
            "\u{16}\u{3}\u{1}".to_owned(),
            "get /x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
        ] {
            let seen = Seen::default();
            let mut client = connect(echo(&seen));
            let (got, ended) = exchange(&mut client, [refused.as_bytes()]).await;
            let got = answers(&got);
            assert_eq!(got.len(), 1, "{refused:?}");
            assert_eq!((got[0].0, closes(&got[0])), (400, true), "{refused:?}");
            assert!(ended, "{refused:?}");
            assert_eq!(*seen.borrow(), [], "{refused:?}");
        }
    });
}

#[test]
fn refuses_a_chunked_body_whose_lines_node_does_not_take() {
    local_paused(async {
        for body in [
            "2\n{}\r\n0\r\n\r\n",
            "2\r\n{}\n0\r\n\r\n",
            "2 \r\n{}\r\n0\r\n\r\n",
            "2\r\n{}\r\n0\n\r\n",
            "2\r\n{}\r\n0\r\n\n",
            "2\r\n{}\r\n0\r\nA: b\n\r\n",
            "x\r\n{}\r\n0\r\n\r\n",
            "\r\n0\r\n\r\n",
            "11111111111111111\r\n",
        ] {
            let seen = Seen::default();
            let mut client = connect(echo(&seen));
            let request = format!("POST /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n{body}{GET}");
            let (_, ended) = exchange(&mut client, [request.as_bytes()]).await;
            assert!(ended, "{body:?}");
            let seen = seen.borrow();
            assert_eq!(*seen, [("/x".to_owned(), Err(BodyError::Aborted))], "{body:?}");
        }
    });
}

/// Requests one after another, whose bodies hold what would be refused in a head.
#[test]
fn finds_every_head_of_a_connection_however_its_bytes_arrive() {
    let length = "a: b\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n";
    let requests = [
        "\r\n\r\nGET /first?q HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
        format!(
            "POST /length HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n{length}",
            length.len()
        ),
        "POST /none HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\n\r\n".to_owned(),
        "POST /chunks HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n\
         4;x=\"y\"\r\n\r\n\n\n\r\n0A\r\n0\r\n\r\nGET /\r\n0\r\nTrailer: t\r\n\r\n"
            .to_owned(),
        "POST /gzip HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n".to_owned(),
        "GET /last#x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
    ];
    let read = [
        ("/first?q", ""),
        ("/length", length),
        ("/none", ""),
        ("/chunks", "\r\n\n\n0\r\n\r\nGET /"),
        ("/gzip", ""),
        ("/last#x", ""),
    ];
    let bad = "GET /bad HTTP/1.1\nHost: h\r\n\r\n";
    let all = requests.concat() + bad;
    local_paused(async {
        for size in [1, 2, 3, 7, 50, all.len()] {
            let seen = Seen::default();
            let mut client = connect(echo(&seen));
            let (got, ended) = exchange(&mut client, all.as_bytes().chunks(size)).await;
            assert_eq!(statuses(&got), [200, 200, 200, 200, 200, 200, 400], "{size}");
            assert!(ended);
            let expected = read.map(|(target, body)| (target.to_owned(), Ok(body.to_owned())));
            assert_eq!(*seen.borrow(), expected, "{size}");
        }
    });
}

#[test]
fn refuses_a_head_over_the_limit() {
    local_paused(async {
        let mut client = connect(echo(&Seen::default()));
        let long = format!("GET / HTTP/1.1\r\nHost: h\r\nX: {}", "x".repeat(MAX_HEADER_BYTES));
        let (got, ended) = exchange(&mut client, [long.as_bytes()]).await;
        assert_eq!((statuses(&got), ended), (vec![431], true));
        // One just below it is taken.
        let mut client = connect(echo(&Seen::default()));
        let long = format!(
            "GET / HTTP/1.1\r\nHost: h\r\nX: {}\r\n\r\n",
            "x".repeat(MAX_HEADER_BYTES - 100)
        );
        assert_eq!(statuses(&exchange(&mut client, [long.as_bytes()]).await.0), [200]);
    });
}

#[test]
fn answers_417_to_an_expectation_other_than_100_continue() {
    local_paused(async {
        let with = |version: &str, expect: &str| {
            format!("POST /x HTTP/{version}\r\nHost: h\r\nExpect: {expect}\r\nContent-Length: 2\r\n\r\n{{}}")
        };
        for (request, expected) in [
            (with("1.1", "banana"), vec![417]),
            (with("1.1", ""), vec![417]),
            (with("1.1", "200-ok, 100-continued"), vec![417]),
            (with("1.1", "100-Continue"), vec![100, 200]),
            (with("1.1", "x, 100-continue"), vec![200]),
            (with("1.0", "banana"), vec![200]),
        ] {
            let mut client = connect(echo(&Seen::default()));
            let (got, _) = exchange(&mut client, [request.as_bytes()]).await;
            assert_eq!(statuses(&got), expected, "{request:?}");
        }
        // The connection serves on.
        let seen = Seen::default();
        let mut client = connect(echo(&seen));
        let refused = "GET /x HTTP/1.1\r\nHost: h\r\nExpect: banana\r\n\r\n";
        let (got, ended) = exchange(&mut client, [refused.as_bytes(), GET.as_bytes()]).await;
        assert_eq!((statuses(&got), ended), (vec![417, 200], false));
        assert_eq!(*seen.borrow(), [("/a".to_owned(), Ok(String::new()))]);
    });
}

// ---------------------------------------------------------------- time

/// The statuses that come back until the connection ends, and after how many seconds that is.
async fn until_ended(client: &mut DuplexStream) -> (Vec<u16>, u64) {
    let started = Instant::now();
    let mut got = Vec::new();
    client.read_to_end(&mut got).await.unwrap();
    (statuses(&got), started.elapsed().as_secs())
}

#[test]
fn answers_408_when_a_head_does_not_arrive_in_time() {
    local_paused(async {
        let mut silent = connect(echo(&Seen::default()));
        assert_eq!(until_ended(&mut silent).await, (vec![408], 60));

        // The time counts from the first byte, and more bytes do not prolong it.
        let mut slow = connect(echo(&Seen::default()));
        tokio::time::sleep(Duration::from_secs(50)).await;
        let started = Instant::now();
        for part in ["GET /", "a HTTP/1.1\r\n", "Host: h\r\n"] {
            slow.write_all(part.as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
        assert_eq!(until_ended(&mut slow).await.0, [408]);
        assert_eq!(started.elapsed().as_secs(), 60);

        // Nor does an earlier request.
        let mut second = connect(echo(&Seen::default()));
        assert_eq!(statuses(&exchange(&mut second, [GET.as_bytes()]).await.0), [200]);
        second.write_all(b"GET /").await.unwrap();
        assert_eq!(until_ended(&mut second).await, (vec![408], 60));
    });
}

#[test]
fn ends_an_idle_connection_without_an_answer() {
    local_paused(async {
        let mut client = connect(echo(&Seen::default()));
        client.write_all(GET.as_bytes()).await.unwrap();
        // It counts from the last answer, not from the last request.
        let mut answered = connect(Rc::new(|_| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(500)).await;
                Response::new(full_body("")).into()
            })
        }));
        answered.write_all(GET.as_bytes()).await.unwrap();
        assert_eq!(until_ended(&mut client).await, (vec![200], 60));
        assert_eq!(until_ended(&mut answered).await, (vec![200], 500));
    });
}

#[test]
fn gives_up_on_a_body_that_does_not_arrive_in_time() {
    local_paused(async {
        let seen = Seen::default();
        let mut client = connect(echo(&seen));
        let started = Instant::now();
        client.write_all(b"POST /x HTTP/1.1\r\n").await.unwrap();
        // It counts from the first byte of the request, not of its body.
        tokio::time::sleep(Duration::from_secs(50)).await;
        client
            .write_all(b"Host: h\r\nContent-Length: 100\r\n\r\n")
            .await
            .unwrap();
        while seen.borrow().is_empty() {
            let _ = client.write_all(b"x").await;
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
        assert_eq!(*seen.borrow(), [("/x".to_owned(), Err(BodyError::TimedOut))]);
        assert_eq!(started.elapsed().as_secs(), 310);
    });
}

// ---------------------------------------------------------------- a caller that goes away

/// A handler that answers `/slow` when `release` settles, and the signal it was given.
fn slow(release: &orrery_base::Promise<()>) -> (HttpHandler, Rc<RefCell<Option<AbortSignal>>>) {
    let (release, signal) = (release.clone(), Rc::<RefCell<Option<AbortSignal>>>::default());
    let given = signal.clone();
    let handler: HttpHandler = Rc::new(move |request| {
        *given.borrow_mut() = Some(request.closed.clone());
        let release = release.clone();
        Box::pin(async move {
            release.await;
            Response::new(full_body("done")).into()
        })
    });
    (handler, signal)
}

#[test]
fn answers_a_caller_that_has_ended_its_side_and_tells_the_handler() {
    local_paused(async {
        let (release, released) = orrery_base::Promise::with_resolver();
        let (handler, signal) = slow(&release);
        let mut client = connect(handler);
        client.write_all(GET.as_bytes()).await.unwrap();
        settle().await;
        let aborted = || signal.borrow().as_ref().unwrap().aborted();
        assert!(!aborted());
        client.shutdown().await.unwrap();
        settle().await;
        assert!(aborted());
        released.resolve(());
        let mut got = Vec::new();
        client.read_to_end(&mut got).await.unwrap();
        assert_eq!(answers(&got)[0].2, "done");
    });
}

/// Also when it had sent more requests before.
#[test]
fn answers_every_request_that_came_before_the_end() {
    local_paused(async {
        let seen = Seen::default();
        let mut client = connect(echo(&seen));
        client.write_all([GET, GET].concat().as_bytes()).await.unwrap();
        client.shutdown().await.unwrap();
        assert_eq!(until_ended(&mut client).await.0, [200, 200]);

        let mut client = connect(echo(&seen));
        client.write_all([GET, "GET /cut"].concat().as_bytes()).await.unwrap();
        client.shutdown().await.unwrap();
        assert_eq!(until_ended(&mut client).await.0, [200, 400]);

        let mut client = connect(echo(&seen));
        client.shutdown().await.unwrap();
        assert_eq!(until_ended(&mut client).await.0, [0; 0]);
    });
}

/// A server on a port, with its own handler.
async fn listening(handler: HttpHandler) -> (HttpServer, TcpStream) {
    let acceptor = Acceptor::Tcp(listen_tcp("127.0.0.1", 0).await.unwrap());
    let port = acceptor.port().unwrap();
    let server = HttpServer::serve(acceptor, handler);
    (server, TcpStream::connect(("127.0.0.1", port)).await.unwrap())
}

#[test]
fn drops_a_connection_that_was_reset_while_its_request_is_still_at_work() {
    local(async {
        let (release, _released) = orrery_base::Promise::with_resolver();
        let (handler, signal) = slow(&release);
        let (server, mut client) = listening(handler).await;
        client.write_all(GET.as_bytes()).await.unwrap();
        until(|| signal.borrow().is_some()).await;
        client.set_zero_linger().unwrap();
        drop(client);
        until(|| signal.borrow().as_ref().unwrap().aborted()).await;
        until(|| server.connections.open.borrow().is_empty()).await;
    });
}

#[test]
fn forgets_a_connection_whose_handler_panicked() {
    local(async {
        let (server, mut client) = listening(Rc::new(|_| Box::pin(async { panic!("a handler's fault") }))).await;
        client.write_all(GET.as_bytes()).await.unwrap();
        assert_eq!(client.read(&mut [0; 16]).await.unwrap_or(0), 0);
        until(|| server.connections.open.borrow().is_empty()).await;
    });
}

// ---------------------------------------------------------------- what nobody reads

/// A handler that answers 403 without a look at the body.
fn refusing() -> HttpHandler {
    Rc::new(|_| Box::pin(async { closing_with(StatusCode::FORBIDDEN).into() }))
}

#[test]
fn listens_to_a_caller_that_is_still_sending_after_its_answer() {
    local_paused(async {
        let mut client = connect(refusing());
        let head = "POST /x HTTP/1.1\r\nHost: h\r\nContent-Length: 3000000\r\n\r\n";
        client.write_all(head.as_bytes()).await.unwrap();
        // It writes everything before it reads anything.
        client.write_all(&vec![b'x'; 3_000_000]).await.unwrap();
        client.shutdown().await.unwrap();
        assert_eq!(until_ended(&mut client).await.0, [403]);
    });
}

#[test]
fn listens_to_it_only_so_long_and_only_to_so_much() {
    local_paused(async {
        let head = "POST /x HTTP/1.1\r\nHost: h\r\nContent-Length: 99999999999\r\n\r\n";
        let mut stalled = connect(refusing());
        stalled.write_all(head.as_bytes()).await.unwrap();
        let started = Instant::now();
        while started.elapsed().as_secs() < 60 && stalled.write_all(b"x").await.is_ok() {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        assert_eq!(started.elapsed().as_secs(), 10);

        let mut endless = connect(refusing());
        endless.write_all(head.as_bytes()).await.unwrap();
        let mut sent = 0;
        while sent < 64 * 1024 && endless.write_all(&[b'x'; 64 * 1024]).await.is_ok() {
            sent += 64;
        }
        assert_eq!(sent / 1024, 16);
    });
}

/// A body that is written for as long as somebody reads it, and says when it is dropped.
struct Endless(Rc<Cell<bool>>);

impl Body for Endless {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, Infallible>>> {
        Poll::Pending
    }
}

impl Drop for Endless {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

/// The dashboard's event stream, which its session counts until it ends.
#[test]
fn drops_a_body_that_is_still_being_written_when_its_caller_goes() {
    local(async {
        let dropped = Rc::<Cell<bool>>::default();
        let handler: HttpHandler = {
            let dropped = dropped.clone();
            Rc::new(move |_| {
                let body: HttpBody = Box::pin(Endless(dropped.clone()));
                Box::pin(async { Reply::Answer(Response::new(body)) })
            })
        };
        let mut client = connect(handler);
        let request = b"GET /events HTTP/1.1\r\nHost: h\r\n\r\n";
        client.write_all(request).await.unwrap();
        let mut head = [0; 15];
        client.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 200 OK");
        settle().await;
        assert!(!dropped.get());
        drop(client);
        until(|| dropped.get()).await;
    });
}

#[tokio::test]
async fn callers_who_wait_are_hung_up_on_when_there_is_no_descriptor_for_them() {
    let acceptor = Acceptor::Tcp(listen_tcp("127.0.0.1", 0).await.unwrap());
    let address = ("127.0.0.1", acceptor.port().unwrap());
    let mut waiting = Vec::new();
    for _ in 0..3 {
        let mut client = TcpStream::connect(address).await.unwrap();
        client.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
        waiting.push(client);
    }
    turn_away(&acceptor);
    for mut client in waiting {
        let error = client.read_u8().await.unwrap_err();
        assert!(matches!(code_of(&error), "ECONNRESET" | "EOF"), "{error}");
    }
    // One who comes later finds the listener as it was.
    let _client = TcpStream::connect(address).await.unwrap();
    assert!(acceptor.accept().await.is_ok());
}

#[tokio::test]
async fn a_listener_that_fails_is_named_as_node_names_it() {
    let first = listen_tcp("localhost", 0).await.unwrap();
    let taken = first.local_addr().unwrap();
    // With the address that the name stands for.
    let error = listen_tcp("localhost", taken.port()).await.unwrap_err();
    let expected = format!(
        "listen EADDRINUSE: address already in use {}:{}",
        taken.ip(),
        taken.port()
    );
    assert_eq!(error.message(), expected);
    // Without a port that nobody asked for.
    let error = std::net::TcpListener::bind(taken).unwrap_err();
    let expected = "listen EADDRINUSE: address already in use ::1";
    assert_eq!(listen_error_at(&error, "::1", 0).message(), expected);
}

#[test]
fn a_link_local_peer_names_the_interface_it_was_reached_on() {
    let from = |address: &str, scope_id| {
        let address: Ipv6Addr = address.parse().unwrap();
        remote_address(SocketAddrV6::new(address, 50_000, 0, scope_id).into())
    };
    assert_eq!(from("fe80::1c2b", 1), format!("fe80::1c2b%{}", interface_id(1)));
    assert_eq!(from("fe80::1c2b", 0), "fe80::1c2b");
    assert_eq!(from("fd00:1::20", 1), "fd00:1::20");
    assert_eq!(remote_address(([192, 168, 1, 33], 50_000).into()), "192.168.1.33");
}
