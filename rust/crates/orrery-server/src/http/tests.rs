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

fn header<'a>((_, headers, _): &'a (u16, String, String), name: &str) -> Option<&'a str> {
    let mut lines = headers.lines().filter_map(|line| line.split_once(": "));
    lines.find_map(|(known, value)| (known == name).then_some(value))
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
            post("Transfer-Encoding: chunked, chunked\r\n\r\n0\r\n\r\n"),
            post("Transfer-Encoding: Chunked ,gzip, chunked\r\n\r\n0\r\n\r\n"),
            post("Transfer-Encoding: chunked, gzip\r\n\r\n0\r\n\r\n"),
            post("Transfer-Encoding: chunked,\r\n\r\n0\r\n\r\n"),
            post("Transfer-Encoding: chunked\t, chunked\r\n\r\n0\r\n\r\n"),
            post("Transfer-Encoding: xchunked\r\n\r\n0\r\n\r\n"),
            post("Transfer-Encoding:\r\n\r\n0\r\n\r\n"),
            // Lines without a carriage return, each in turn.
            "GET /x HTTP/1.1\nHost: h\n\n".to_owned(),
            "GET /x HTTP/1.1\nHost: h\r\n\r\n".to_owned(),
            "GET /x HTTP/1.1\r\nHost: h\nX: y\r\n\r\n".to_owned(),
            "GET /x HTTP/1.1\r\nHost: h\n\r\n".to_owned(),
            "GET /x HTTP/1.1\r\nHost: h\r\n\n".to_owned(),
            // Not HTTP at all, and no line yet either.
            "\u{16}\u{3}\u{1}".to_owned(),
            "get /x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            // Methods, targets and versions that Node does not take. Of the versions it takes more.
            "FROB /x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GETS /x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "FRO".to_owned(),
            "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_owned(),
            "GET x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET ?x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET h:/x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET ://h/x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET http://a<b/x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET /x\u{1} HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET /\u{e9} HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET /x y HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET  /x HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "CONNECT a#b HTTP/1.1\r\nHost: h\r\n\r\n".to_owned(),
            "GET /x HTTP/1.2\r\nHost: h\r\n\r\n".to_owned(),
            "GET /x HTTP/2.0\r\nHost: h\r\n\r\n".to_owned(),
            "GET /x\r\nHost: h\r\n\r\n".to_owned(),
        ] {
            let seen = Seen::default();
            let mut client = connect(echo(&seen));
            let (got, ended) = exchange(&mut client, [refused.as_bytes()]).await;
            let got = answers(&got);
            assert_eq!(got.len(), 1, "{refused:?}");
            assert_eq!((got[0].0, closes(&got[0])), (400, true), "{refused:?}");
            assert_eq!(header(&got[0], "date"), None, "{refused:?}");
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
            // Extensions, of any chunk.
            "2;\r\n{}\r\n0\r\n\r\n",
            "2; a\r\n{}\r\n0\r\n\r\n",
            "2;a b\r\n{}\r\n0\r\n\r\n",
            "2;a\n\r\n{}\r\n0\r\n\r\n",
            "2;a=b=c\r\n{}\r\n0\r\n\r\n",
            "2;a=b;\r\n{}\r\n0\r\n\r\n",
            "2;a=\"b\r\n{}\r\n0\r\n\r\n",
            "2;a=\"b\"c\r\n{}\r\n0\r\n\r\n",
            "2;a=\"b\\\"\r\n{}\r\n0\r\n\r\n",
            "2;a=\"\u{7f}\"\r\n{}\r\n0\r\n\r\n",
            "2\r\n{}\r\n0;\r\n\r\n",
            // A length for a body that has ended.
            "2\r\n{}\r\n0\r\nContent-Length: 2\r\n\r\n",
            "2\r\n{}\r\n0\r\nA: b\r\ntransfer-encoding: chunked\r\n\r\n",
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

#[test]
fn takes_what_node_takes_around_a_chunk() {
    local_paused(async {
        for body in [
            "2;a\r\n{}\r\n0\r\n\r\n",
            "02;a=\r\n{}\r\n00;a=b;c\r\n\r\n",
            "2;a=\"b;\\\"\u{e9}\t\";c=!\"d\"\r\n{}\r\n0\r\n\r\n",
            "2\r\n{}\r\n0\r\nContent-Lengths: 2\r\nTransfer: chunked\r\n\r\n",
        ] {
            for encoding in [
                "chunked",
                "CHUNKED  ",
                "chunked\t",
                "gzip,\tchunked \t",
                "\t gzip , chunked",
                "chunked x, chunked",
                ",chunked",
            ] {
                let seen = Seen::default();
                let mut client = connect(echo(&seen));
                let request = format!("POST /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding:{encoding}\r\n\r\n{body}{GET}");
                let (got, _) = exchange(&mut client, [request.as_bytes()]).await;
                assert_eq!(statuses(&got), [200, 200], "{encoding:?} {body:?}");
                assert_eq!(seen.borrow()[0], ("/x".to_owned(), Ok("{}".to_owned())), "{body:?}");
            }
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

/// hyper would refuse some of them.
#[test]
fn takes_every_target_that_node_takes() {
    local_paused(async {
        let visible: String = ('!'..='~').collect();
        for target in [
            &format!("/{visible}"),
            &format!("/a?{visible}#{visible}"),
            "/",
            "//a",
            "*",
            "*a",
            "http://h/a<b>",
            "h://[::1]:1?{}",
            "http://a@b:c",
        ] {
            let seen = Seen::default();
            let mut client = connect(echo(&seen));
            let body = "GET / HTTP/1.1";
            let request = format!(
                "POST {target} HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n{body}{GET}",
                body.len()
            );
            let (got, ended) = exchange(&mut client, [request.as_bytes()]).await;
            assert_eq!((statuses(&got), ended), (vec![200, 200], false), "{target}");
            let first = (target.to_owned(), Ok(body.to_owned()));
            assert_eq!(*seen.borrow(), [first, ("/a".to_owned(), Ok(String::new()))]);
        }
    });
}

#[test]
fn hangs_up_on_a_request_to_connect() {
    local_paused(async {
        for target in ["127.0.0.1:1", "a", "/x"] {
            let seen = Seen::default();
            let mut client = connect(echo(&seen));
            let request = format!("CONNECT {target} HTTP/1.1\r\nHost: h\r\n\r\n{GET}");
            assert_eq!(
                exchange(&mut client, [request.as_bytes()]).await,
                (Vec::new(), true),
                "{target}"
            );
            assert_eq!(*seen.borrow(), []);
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

/// It counts the target, the names and the values, and nothing between them.
#[test]
fn counts_a_head_as_node_does() {
    local_paused(async {
        let get =
            |target: usize, headers: &str| format!("GET /{} HTTP/1.1\r\nHost: h\r\n{headers}\r\n", "a".repeat(target));
        let lines = |count: usize, line: &str| line.repeat(count);
        let limit = MAX_HEADER_BYTES;
        for (request, status) in [
            // `/`, `Host` and `h` are 6 bytes, and `X` is one.
            (get(limit - 7, ""), 200),
            (get(limit - 6, ""), 431),
            (get(0, &format!("X: \t {}\r\n", "x".repeat(limit - 8))), 200),
            (get(0, &format!("X: \t {}\r\n", "x".repeat(limit - 7))), 431),
            (get(0, &format!("X:{} \r\n", "x".repeat(limit - 8))), 431),
            // Many short ones are more bytes than the limit, and not more of those that count.
            (get(0, &lines(999, "abcdefgh: 12345678\r\n")), 200),
            (get(0, &lines(999, "a:1\r\n")), 200),
            (get(0, &lines(1000, "a:1\r\n")), 431),
            // Node counts none of these, but does not hold them either.
            (get(0, &format!("X:{}x\r\n", " ".repeat(MAX_HEAD_BYTES))), 431),
        ] {
            for size in [1000, request.len()] {
                let mut client = connect(echo(&Seen::default()));
                let (got, ended) = exchange(&mut client, request.as_bytes().chunks(size)).await;
                assert_eq!(
                    (statuses(&got), ended),
                    (vec![status], status != 200),
                    "{} {request:.60}",
                    request.len()
                );
            }
        }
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
        // The connection serves on, behind the body.
        for rest in [
            "\r\n",
            "Content-Length: 2\r\n\r\n{}",
            "Transfer-Encoding: chunked\r\n\r\n1\r\n{\r\n1\r\n}\r\n0\r\n\r\n",
        ] {
            let seen = Seen::default();
            let mut client = connect(echo(&seen));
            let refused = format!("POST /x HTTP/1.1\r\nHost: h\r\nExpect: banana\r\n{rest}");
            let (got, ended) = exchange(&mut client, [refused.as_bytes(), GET.as_bytes()]).await;
            assert_eq!((statuses(&got), ended), (vec![417, 200], false), "{rest:?}");
            assert_eq!(*seen.borrow(), [("/a".to_owned(), Ok(String::new()))]);
        }
    });
}

/// What Node adds to an answer. A client goes by it when it has another request.
#[test]
fn says_when_it_answers_and_whether_the_connection_stays() {
    local_paused(async {
        let with = |version: &str, headers: &str| format!("GET /x HTTP/{version}\r\n{headers}\r\n");
        for (request, connection) in [
            (with("1.1", "Host: h\r\n"), "keep-alive"),
            (with("1.1", "Host: h\r\nConnection: keep-alive\r\n"), "keep-alive"),
            (with("1.1", "Host: h\r\nConnection: Close\r\n"), "close"),
            (
                with("1.1", "Host: h\r\nConnection: x, close\r\nConnection: keep-alive\r\n"),
                "close",
            ),
            (with("1.1", ""), "close"),
            (with("1.0", ""), "close"),
            (with("1.0", "Connection: keep-alive\r\n"), "close"),
        ] {
            let mut client = connect(echo(&Seen::default()));
            let (got, ended) = exchange(&mut client, [request.as_bytes()]).await;
            let got = &answers(&got)[0];
            let kept = connection == "keep-alive";
            assert_eq!(header(got, "connection"), Some(connection), "{request:?}");
            assert_eq!(header(got, "keep-alive"), kept.then_some("timeout=5"), "{request:?}");
            assert_eq!(ended, !kept, "{request:?}");
            let date = orrery_js::date::parse(header(got, "date").unwrap()).unwrap();
            assert!((orrery_js::date::now() - date).abs() < 60_000);
        }
    });
}

#[test]
fn writes_a_date_as_http_does() {
    assert_eq!(utc_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    assert_eq!(utc_date(951_868_799_999), "Tue, 29 Feb 2000 23:59:59 GMT");
    assert_eq!(utc_date(1_798_200_000_000), "Fri, 25 Dec 2026 12:00:00 GMT");
}

/// A client of HTTP/1.0 gets no chunks: only the end of the connection ends a body whose length is not
/// known.
#[test]
fn sends_no_chunks_to_a_client_of_http_10() {
    local_paused(async {
        let handler: HttpHandler = Rc::new(|_| {
            let frames = [Ok(Frame::data(Bytes::from_static(b"one ")))].into_iter();
            let frames = frames.chain([Ok(Frame::data(Bytes::from_static(b"two")))]);
            let body = http_body_util::StreamBody::new(futures_util::stream::iter(frames));
            let body: HttpBody = Box::pin(body);
            Box::pin(async { Response::new(body).into() })
        });
        let mut client = connect(handler);
        let (got, ended) = exchange(&mut client, [b"GET /x HTTP/1.0\r\n\r\n".as_slice()]).await;
        let got = String::from_utf8(got).unwrap();
        assert!(got.ends_with("\r\n\r\none two"), "{got}");
        assert!(!got.contains("transfer-encoding"), "{got}");
        assert!(ended);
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
        assert_eq!(until_ended(&mut client).await, (vec![200], 6));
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
fn drops_a_connection_that_was_reset_within_a_body() {
    local(async {
        let (release, _released) = orrery_base::Promise::<()>::with_resolver();
        let read = Rc::<RefCell<Option<BodyError>>>::default();
        let handler: HttpHandler = Rc::new({
            let read = read.clone();
            move |request| {
                let (release, read) = (release.clone(), read.clone());
                Box::pin(async move {
                    *read.borrow_mut() = read_body(request.body, 100).await.err();
                    // Nothing else tells it that nobody waits for its answer.
                    tokio::select! {
                        () = release => Reply::Destroy,
                        _ = request.closed.wait() => closing_with(StatusCode::OK).into(),
                    }
                })
            }
        });
        let (server, mut client) = listening(handler).await;
        client
            .write_all(b"POST /a HTTP/1.1\r\nHost: h\r\nContent-Length: 9\r\n\r\n{")
            .await
            .unwrap();
        until(|| !server.connections.open.borrow().is_empty()).await;
        client.set_zero_linger().unwrap();
        drop(client);
        until(|| read.borrow().is_some()).await;
        assert_eq!(*read.borrow(), Some(BodyError::Aborted));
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

/// Node's `req._dump()`.
#[test]
fn serves_on_behind_a_body_that_nobody_read() {
    local_paused(async {
        let heard = Rc::<RefCell<Vec<String>>>::default();
        let handler: HttpHandler = {
            let heard = heard.clone();
            Rc::new(move |request| {
                heard.borrow_mut().push(request.head.url.clone());
                Box::pin(async move {
                    // One byte over the limit, or not a byte.
                    if request.head.url == "/large" {
                        assert_eq!(read_body(request.body, 10).await, Err(BodyError::TooLarge));
                    }
                    Response::new(full_body("")).into()
                })
            })
        };
        let mut client = connect(handler);
        let (mut reader, mut writer) = tokio::io::split(&mut client);
        let sending = async {
            for (target, length) in [("/none", 0), ("/some", 3), ("/large", 300_000), ("/unread", 3_000_000)] {
                let head = format!("POST {target} HTTP/1.1\r\nHost: h\r\nContent-Length: {length}\r\n\r\n");
                writer.write_all(head.as_bytes()).await.unwrap();
                writer.write_all(&vec![b'x'; length]).await.unwrap();
            }
            let chunked = "POST /chunks HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nxx\r\n0\r\n\r\n";
            writer.write_all(chunked.as_bytes()).await.unwrap();
            writer
                .write_all(b"GET /last HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        };
        let mut got = Vec::new();
        let (_, read) = tokio::join!(sending, reader.read_to_end(&mut got));
        read.unwrap();
        assert_eq!(statuses(&got), [200; 6]);
        assert_eq!(
            *heard.borrow(),
            ["/none", "/some", "/large", "/unread", "/chunks", "/last"]
        );
    });
}

/// It is read for as long as the request may take, and no longer.
#[test]
fn ends_a_connection_whose_unread_body_does_not_come() {
    local_paused(async {
        let mut client = connect(Rc::new(|_| Box::pin(async { Response::new(full_body("")).into() })));
        let head = "POST /x HTTP/1.1\r\nHost: h\r\nContent-Length: 100\r\n\r\n";
        client.write_all(head.as_bytes()).await.unwrap();
        // And for a while once this side has ended.
        let (statuses, seconds) = until_ended(&mut client).await;
        assert_eq!((statuses, seconds), (vec![200], 300));
    });
}

/// `req.resume()` and an answer that closes: the rest of the body is not waited for.
#[test]
fn ends_a_connection_whose_handler_still_reads_a_body_that_does_not_come() {
    local_paused(async {
        let read = Rc::<Cell<bool>>::default();
        let handler: HttpHandler = {
            let read = read.clone();
            Rc::new(move |request| {
                let read = read.clone();
                orrery_base::spawn(async move {
                    let mut body = request.body;
                    while let Some(Ok(_)) = body.frame().await {}
                    read.set(true);
                });
                Box::pin(async {
                    let mut refused = Response::new(full_body(""));
                    close(&mut refused);
                    refused.into()
                })
            })
        };
        let mut client = connect(handler);
        let head = "POST /x HTTP/1.1\r\nHost: h\r\nContent-Length: 100\r\n\r\n";
        client.write_all(head.as_bytes()).await.unwrap();
        assert_eq!(until_ended(&mut client).await, (vec![200], 0));
        settle().await;
        assert!(read.get());
    });
}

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

#[test]
fn says_why_it_cannot_listen_as_node_does() {
    local(async {
        let taken = listen_tcp("127.0.0.1", 0).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        for (host, port, message) in [
            (
                "127.0.0.1",
                port,
                format!("listen EADDRINUSE: address already in use 127.0.0.1:{port}"),
            ),
            (
                "203.0.113.9",
                0,
                "listen EADDRNOTAVAIL: address not available 203.0.113.9".to_owned(),
            ),
            // Windows itself takes the brackets off, for Node too.
            #[cfg(not(windows))]
            ("[::1]", 0, "getaddrinfo ENOTFOUND [::1]".to_owned()),
        ] {
            assert_eq!(listen_tcp(host, port).await.unwrap_err().message(), message);
        }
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

/// Linux and macOS do so by themselves, and many a container has no IPv6 to try it with.
#[cfg(windows)]
#[tokio::test]
async fn every_address_is_that_of_ipv4_too() {
    let listener = listen_tcp("::", 0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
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
