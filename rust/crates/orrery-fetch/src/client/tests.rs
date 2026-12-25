mod connections;
mod proxies;

use super::*;
use crate::testing::{answer, local, read_request, serve};
use orrery_base::{AbortController, OrreryError};
use pretty_assertions::assert_eq;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

fn fetch_error(error: &OrreryError) -> &FetchError {
    error.downcast_ref().expect("a FetchError")
}

#[tokio::test]
async fn sends_a_request_and_reads_the_answer() {
    local(async {
        let server = serve(vec![answer(201, "x-one: 1\r\nX-One: 2\r\n", r#"{"a":1}"#)]).await;
        let request = Request::new("POST", server.url.join("/path?q=1#frag").unwrap())
            .header("content-type", "application/json")
            .body(r#"{"b":2}"#);
        let answer = HttpFetch::new().fetch(request).await.unwrap();
        assert_eq!((answer.status, answer.ok()), (201, true));
        assert_eq!(answer.headers.get("X-ONE").as_deref(), Some("1, 2"));
        assert_eq!(answer.json().await.unwrap(), json!({"a": 1}));
        let sent = server.requests.borrow()[0].clone();
        assert!(sent.starts_with("POST /path?q=1 HTTP/1.1\r\n"), "{sent}");
        assert!(sent.ends_with("\r\n\r\n{\"b\":2}"), "{sent}");
    })
    .await;
}

/// The header lines of a request, sorted, without `host`.
fn lines(request: &str) -> Vec<String> {
    let head = request.split("\r\n\r\n").next().unwrap();
    let mut lines: Vec<_> = head.lines().skip(1).map(str::to_ascii_lowercase).collect();
    lines.retain(|line| !line.starts_with("host: "));
    lines.sort_unstable();
    lines
}

#[tokio::test]
async fn sends_the_headers_that_node_sends() {
    local(async {
        let server = serve(vec![answer(200, "", ""); 5]).await;
        let fetch = HttpFetch::new();
        let request = |method: &str| Request::new(method, server.url.clone());
        let post = request("POST").header("Content-Type", "application/json").body("é");
        for request in [
            post,
            request("POST"),
            request("DELETE"),
            request("HEAD"),
            request("GET").header("range", "bytes=0-1").header("User-Agent", "me"),
        ] {
            fetch.fetch(request).await.unwrap();
        }
        let expected = |own: &[&str], agent: &str, encoding: &str, connection: &str| {
            let encoding = format!("accept-encoding: {encoding}");
            let (agent, connection) = (format!("user-agent: {agent}"), format!("connection: {connection}"));
            let always = [
                "accept: */*",
                "accept-language: *",
                "sec-fetch-mode: cors",
                &encoding,
                &agent,
                &connection,
            ];
            let mut lines: Vec<_> = always.iter().chain(own).map(|line| (*line).to_owned()).collect();
            lines.sort_unstable();
            lines
        };
        let requests = server.requests.borrow();
        let sent: Vec<_> = requests.iter().map(|request| lines(request)).collect();
        assert_eq!(
            sent,
            [
                expected(
                    &["content-type: application/json", "content-length: 2"],
                    "node",
                    ACCEPTED,
                    "keep-alive"
                ),
                expected(&["content-length: 0"], "node", ACCEPTED, "keep-alive"),
                expected(&[], "node", ACCEPTED, "keep-alive"),
                expected(&[], "node", ACCEPTED, "close"),
                expected(&["range: bytes=0-1"], "me", "identity", "keep-alive"),
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn sends_exact_headers_on_a_connection_of_its_own_and_leaves_the_answer_as_it_is() {
    local(async {
        let coded = "content-encoding: gzip\r\nlocation: /next\r\n";
        let server = serve(vec![answer(302, coded, "coded"), answer(407, "", "")]).await;
        let request = || {
            Request::new("POST", server.url.clone())
                .header("accept", "application/json")
                .exact_headers()
                .body("{}")
        };
        let fetch = HttpFetch::new();
        let first = fetch.fetch(request()).await.unwrap();
        assert_eq!((first.status, first.text().await.unwrap().as_str()), (302, "coded"));
        assert_eq!(fetch.fetch(request()).await.unwrap().status, 407);
        let sent = server
            .requests
            .borrow()
            .iter()
            .map(|request| lines(request))
            .collect::<Vec<_>>();
        assert_eq!(sent, [["accept: application/json", "content-length: 2"]; 2]);
        assert_eq!(server.connections.get(), 2);
    })
    .await;
}

#[tokio::test]
async fn follows_redirects_as_the_standard_says_or_hands_them_over() {
    local(async {
        let other = serve(vec![answer(200, "", "there")]).await;
        let away = format!("location: {}\r\nconnection: close\r\n", other.url.join("/end").unwrap());
        let first = serve(vec![
            answer(302, "location: /next\r\n", ""),
            answer(307, &away, ""),
            answer(301, "location: /not-followed\r\n", ""),
            answer(302, "", "nowhere"),
            answer(302, "", "nowhere"),
        ])
        .await;
        let fetch = HttpFetch::new();
        let post = || {
            Request::new("POST", first.url.clone())
                .header("authorization", "Bearer t")
                .body("data")
        };
        let answer = fetch.fetch(post()).await.unwrap();
        assert_eq!(answer.url.as_ref().unwrap().path(), "/end");
        assert_eq!(answer.text().await.unwrap(), "there");
        let sent = first.requests.borrow().clone();
        assert!(sent[0].starts_with("POST / ") && sent[0].contains("authorization: Bearer t"));
        assert!(sent[1].starts_with("GET /next ") && sent[1].contains("authorization: Bearer t"));
        assert!(!sent[1].contains("data"));
        assert!(!other.requests.borrow()[0].contains("authorization"));
        let answer = fetch.fetch(post().redirect(Redirect::Manual)).await.unwrap();
        assert_eq!(
            (answer.status, answer.headers.get("location").as_deref()),
            (301, Some("/not-followed"))
        );
        // One that does not say where to is an answer, unless no redirect is wanted at all.
        let answer = fetch.fetch(post()).await.unwrap();
        assert_eq!((answer.status, answer.text().await.unwrap().as_str()), (302, "nowhere"));
        let error = fetch.fetch(post().redirect(Redirect::Error)).await.unwrap_err();
        assert_eq!(fetch_error(&error).to_string(), "fetch failed");
    })
    .await;
}

/// The status alone makes it a redirect. Without a place to go to, there is nothing to follow.
#[tokio::test]
async fn a_redirect_to_nowhere_is_an_answer_unless_redirects_are_errors() {
    local(async {
        let server = serve(vec![answer(302, "", "nowhere"), answer(302, "", "nowhere")]).await;
        let fetch = HttpFetch::new();
        let ask = |redirect| fetch.fetch(Request::get(server.url.clone()).redirect(redirect));
        let followed = ask(Redirect::Follow).await.unwrap();
        assert_eq!(
            (followed.status, followed.text().await.unwrap().as_str()),
            (302, "nowhere")
        );
        let refused = ask(Redirect::Error).await.unwrap_err();
        assert_eq!(fetch_error(&refused).to_string(), "fetch failed");
    })
    .await;
}

#[tokio::test]
async fn fails_when_no_answer_comes_or_the_body_is_cut_off() {
    local(async {
        let gone = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap()
        };
        let fetch = HttpFetch::new();
        let error = fetch.fetch(Request::get(gone)).await.unwrap_err();
        assert_eq!(fetch_error(&error).to_string(), "fetch failed");
        let cut = serve(vec![
            "HTTP/1.1 200 OK\r\ncontent-length: 10\r\nconnection: close\r\n\r\nabc",
        ])
        .await;
        let answer = fetch.fetch(Request::get(cut.url)).await.unwrap();
        assert_eq!(fetch_error(&answer.text().await.unwrap_err()).to_string(), "terminated");
    })
    .await;
}

/// What Node 24.21 made of each answer: the status and the text, or why there is none.
#[tokio::test]
async fn takes_and_refuses_the_answers_that_node_does() {
    let headers = |count: usize| (0..count).map(|index| format!("h{index}: v\r\n")).collect::<String>();
    // Names and values, with those of `content-length: 2`, come to this many bytes.
    let bytes = |total: usize| format!("h: {}\r\n", "v".repeat(total - 16));
    let after = |first: &str| [first.as_bytes(), &answer(200, "", "ok")].concat();
    for (name, bytes, expected) in [
        ("a thousand headers", answer(200, &headers(1000), "ok"), "200 ok"),
        ("16 KiB less one", answer(200, &bytes(16 * 1024 - 1), "ok"), "200 ok"),
        ("16 KiB", answer(200, &bytes(16 * 1024), "ok"), "Headers Overflow Error"),
        ("no content", answer(204, "", "ok"), "204 "),
        ("reset content", answer(205, "", "ok"), "205 "),
        ("not modified", answer(304, "", ""), "304 "),
        ("early hints", after("HTTP/1.1 103 X\r\nlink: x\r\n\r\n"), "200 ok"),
        (
            "another protocol",
            b"HTTP/1.1 101 X\r\nconnection: upgrade\r\nupgrade: x\r\n\r\n".to_vec(),
            "bad upgrade",
        ),
        ("a proxy's", answer(407, "", "ok"), "proxy authentication required"),
        ("not signed in", answer(401, "", "ok"), "401 ok"),
        (
            "six codings",
            answer(200, "content-encoding: a,a,a,a,a,a\r\n", "ok"),
            "too many content-encodings in response",
        ),
    ] {
        let answered = local(async {
            let server = serve(vec![bytes]).await;
            match HttpFetch::new().fetch(Request::get(server.url)).await {
                Ok(answer) => {
                    let status = answer.status;
                    format!("{status} {}", answer.text().await.unwrap())
                }
                Err(error) => {
                    let error = fetch_error(&error);
                    assert_eq!(error.to_string(), "fetch failed");
                    std::error::Error::source(error).unwrap().to_string()
                }
            }
        });
        assert_eq!(answered.await, expected, "{name}");
    }
}

#[tokio::test]
async fn asks_once_more_over_a_new_connection_when_this_one_is_the_wrong_one() {
    local(async {
        let wrong = || answer(421, "", "");
        let server = serve(vec![wrong(), answer(200, "", "ok"), wrong(), wrong()]).await;
        let fetch = HttpFetch::new();
        let post = || Request::new("POST", server.url.clone()).body("data");
        assert_eq!(fetch.fetch(post()).await.unwrap().status, 200);
        assert_eq!(server.connections.get(), 2);
        assert_eq!(fetch.fetch(post()).await.unwrap().status, 421);
        assert!(server.requests.borrow().iter().all(|request| request.ends_with("data")));
        assert_eq!(server.requests.borrow().len(), 4);
    })
    .await;
}

/// Where Node 24.21 went from each `location`, or why it did not.
#[tokio::test]
async fn follows_a_location_as_node_reads_it() {
    for (location, expected) in [
        (&b"/\xc3\xa9?\xc3\xbc#\xc3\xb6"[..], "GET /%C3%A9?%C3%BC"),
        (b"/\xe9", "GET /%EF%BF%BD"),
        (b"/a b", "GET /a%20b"),
        (b"", "GET /start"),
        (b"?x", "GET /start?x"),
        (b"/a\r\nlocation: /b", "GET /a,%20/b"),
        (
            b"http://u:p@HOST/x",
            "cross origin not allowed for request mode \"cors\"",
        ),
        (b"http://u@HOST/x", "cross origin not allowed for request mode \"cors\""),
        (b"http://127.0.0.1:6000/", "bad port"),
        (b"ftp://x/", "unknown scheme"),
    ] {
        let went = local(async {
            // The port is known once the server is.
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let host = listener.local_addr().unwrap().to_string();
            let url = Url::parse(&format!("http://{host}/start#frag")).unwrap();
            let location = match std::str::from_utf8(location) {
                Ok(text) => text.replace("HOST", &host).into_bytes(),
                Err(_) => location.to_vec(),
            };
            let first = [
                b"HTTP/1.1 302 X\r\nconnection: close\r\ncontent-length: 0\r\nlocation: ",
                location.as_slice(),
                b"\r\n\r\n",
            ]
            .concat();
            let asked = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                read_request(&mut socket).await.unwrap();
                socket.write_all(&first).await.unwrap();
                drop(socket);
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await.unwrap();
                socket.write_all(&answer(200, "", "")).await.unwrap();
                request.split(" HTTP/").next().unwrap().to_owned()
            });
            match HttpFetch::new().fetch(Request::get(url)).await {
                Ok(_) => asked.await.unwrap(),
                Err(error) => std::error::Error::source(fetch_error(&error)).unwrap().to_string(),
            }
        });
        assert_eq!(went.await, expected, "{}", String::from_utf8_lossy(location));
    }
}

#[tokio::test]
async fn stops_after_twenty_redirects() {
    local(async {
        let server = serve(vec![answer(302, "location: /\r\n", ""); 30]).await;
        let (_, cause, _) = failure(HttpFetch::new().fetch(Request::get(server.url))).await;
        assert_eq!(
            (cause.as_str(), server.requests.borrow().len()),
            ("redirect count exceeded", 21)
        );
    })
    .await;
}

#[tokio::test]
async fn asks_nothing_of_the_ports_of_other_protocols() {
    local(async {
        for port in [1, 22, 6000, 10080] {
            let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
            let (message, cause, _) = failure(HttpFetch::new().fetch(Request::get(url))).await;
            assert_eq!((message.as_str(), cause.as_str()), ("fetch failed", "bad port"));
        }
    })
    .await;
}

/// A server that sends `answer` to the first request and then nothing more, on a clock that from there
/// on runs ahead whenever nothing else happens.
async fn serve_and_fall_silent(answer: &'static str) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    tokio::task::spawn_local(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await.unwrap();
        if answer.is_empty() {
            tokio::time::pause();
        } else {
            socket.write_all(answer.as_bytes()).await.unwrap();
        }
        std::future::pending::<()>().await;
    });
    url
}

/// What the error says and why, and how many seconds went by.
async fn failure<T>(work: impl Future<Output = Result<T>>) -> (String, String, u64) {
    let started = tokio::time::Instant::now();
    let Err(error) = work.await else {
        panic!("it did not fail")
    };
    let error = fetch_error(&error);
    let cause = std::error::Error::source(error).expect("a cause").to_string();
    (error.to_string(), cause, started.elapsed().as_secs())
}

#[tokio::test]
async fn gives_up_on_a_server_that_falls_silent_for_five_minutes() {
    local(async {
        let url = serve_and_fall_silent("").await;
        let (message, cause, seconds) = failure(HttpFetch::new().fetch(Request::get(url))).await;
        assert_eq!(
            (message.as_str(), cause.as_str()),
            ("fetch failed", "Headers Timeout Error")
        );
        assert!((300..310).contains(&seconds), "{seconds}");
    })
    .await;
}

#[tokio::test]
async fn gives_up_on_a_body_that_falls_silent_for_five_minutes() {
    local(async {
        let url = serve_and_fall_silent("HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nabc").await;
        let mut answer = HttpFetch::new().fetch(Request::get(url)).await.unwrap();
        assert_eq!(answer.body.read().await.unwrap().unwrap(), "abc");
        tokio::time::pause();
        let (message, cause, seconds) = failure(answer.body.read()).await;
        assert_eq!((message.as_str(), cause.as_str()), ("terminated", "Body Timeout Error"));
        assert_eq!(seconds, 300);
    })
    .await;
}

#[tokio::test]
async fn an_abort_ends_the_wait_and_the_reading() {
    local(async {
        let server = serve(vec!["HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nabc"]).await;
        let controller = AbortController::new();
        let fetch = HttpFetch::new();
        let mut answer = fetch
            .fetch(Request::get(server.url.clone()).signal(controller.signal()))
            .await
            .unwrap();
        assert_eq!(answer.body.read().await.unwrap().unwrap(), "abc");
        let stop = async { controller.abort(OrreryError::plain("stop")) };
        let (read, ()) = tokio::join!(answer.body.read(), stop);
        assert_eq!(read.unwrap_err().message(), "stop");
        let error = fetch
            .fetch(Request::get(server.url).signal(controller.signal()))
            .await
            .unwrap_err();
        assert_eq!(error.message(), "stop");
        assert_eq!(server.requests.borrow().len(), 1);
    })
    .await;
}

#[test]
fn headers_join_replace_and_trim() {
    let mut headers = Headers::from([("Link", " <a> "), ("link", "<b>"), ("ETag", "\"1\"")]);
    assert_eq!(headers.get("LINK").as_deref(), Some("<a>, <b>"));
    headers.set("link", "<c>");
    assert_eq!(headers.get("link").as_deref(), Some("<c>"));
    headers.delete("etag");
    assert!(!headers.has("etag"));
    assert_eq!(headers.get("etag"), None);
}

/// As Node answers it: a server that gives no length and closes without TLS's closing notice has said all it
/// had to say, and one that gave a length has not.
#[tokio::test]
async fn an_answer_over_tls_may_end_with_its_connection() {
    local(async {
        for (length, whole) in [("", true), ("content-length: 9\r\n", false)] {
            let (url, trusted) = close_without_notice(format!("HTTP/1.1 200 OK\r\n{length}\r\nhalf")).await;
            let connections = connections(Arc::default(), &trusted, CONNECT_TIMEOUT).unwrap();
            let fetch = HttpFetch {
                connections: OnceCell::new_with(Some(connections)),
                ..HttpFetch::new()
            };
            let answer = fetch.fetch(Request::new("GET", url)).await;
            let text = answer.unwrap().text().await;
            assert_eq!(text.ok().as_deref(), whole.then_some("half"));
        }
    })
    .await;
}

/// Without any authority to trust, as when the machine's list is out of this user's reach, Node still speaks
/// to those that need none.
#[tokio::test]
async fn who_trusts_nobody_still_asks_without_tls() {
    local(async {
        let trusting_nobody = || HttpFetch::with(Proxies::default(), || Box::leak(Box::new(Trusted::only(vec![]))));
        let server = serve(vec![answer(200, "", "plain")]).await;
        let told = trusting_nobody().fetch(Request::new("GET", server.url.clone())).await;
        assert_eq!(told.unwrap().text().await.unwrap(), "plain");
        let (url, _) = close_without_notice("HTTP/1.1 200 OK\r\n\r\nsecret".to_owned()).await;
        let refused = trusting_nobody().fetch(Request::new("GET", url)).await;
        assert_eq!(refused.unwrap_err().message(), "fetch failed");
    })
    .await;
}

/// An https server that sends `answer` and closes the connection under the TLS session, and who trusts
/// it.
async fn close_without_notice(answer: String) -> (Url, Trusted) {
    let made = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let cert = CertificateDer::from_pem_slice(made.cert.pem().as_bytes()).unwrap();
    let key = PrivateKeyDer::from_pem_slice(made.signing_key.serialize_pem().as_bytes()).unwrap();
    let trusted = Trusted::only(vec![cert.clone()]);
    #[allow(deprecated, reason = "the workspace is on ring; its successor needs a C toolchain")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("https://{}/", listener.local_addr().unwrap())).unwrap();
    tokio::task::spawn_local(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TlsAcceptor::from(Arc::new(server)).accept(socket).await.unwrap();
        read_request(&mut socket).await.unwrap();
        socket.write_all(answer.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
        socket.get_mut().0.shutdown().await.unwrap();
    });
    (url, trusted)
}
