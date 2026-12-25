use super::*;
use orrery_base::{AbortController, OrreryError};
use pretty_assertions::assert_eq;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

/// A server that answers each request, in order, with one of these, and keeps what it was sent.
struct Server {
    url: Url,
    requests: Rc<RefCell<Vec<String>>>,
}

async fn read_request(socket: &mut TcpStream) -> Option<String> {
    let mut bytes = Vec::new();
    loop {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text
                .to_ascii_lowercase()
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next()?.parse().ok())
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                return Some(text);
            }
        }
        if socket.read_buf(&mut bytes).await.ok()? == 0 {
            return None;
        }
    }
}

async fn serve(answers: Vec<String>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let requests = Rc::new(RefCell::new(Vec::new()));
    let seen = requests.clone();
    tokio::task::spawn_local(async move {
        let mut answers = answers.into_iter();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            while let Some(request) = read_request(&mut socket).await {
                seen.borrow_mut().push(request);
                let Some(answer) = answers.next() else { return };
                socket.write_all(answer.as_bytes()).await.unwrap();
                if answer.contains("connection: close") {
                    break;
                }
            }
        }
    });
    Server { url, requests }
}

async fn local<T>(work: impl Future<Output = T>) -> T {
    tokio::task::LocalSet::new().run_until(work).await
}

fn answer(status: u16, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} X\r\n{headers}content-length: {}\r\n\r\n{body}",
        body.len()
    )
}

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
        assert!(
            sent.contains("user-agent: node\r\n") && sent.contains("accept: */*\r\n"),
            "{sent}"
        );
        assert!(sent.ends_with("\r\n\r\n{\"b\":2}"), "{sent}");
    })
    .await;
}

#[tokio::test]
async fn adds_no_header_to_a_request_whose_headers_are_exact() {
    local(async {
        let server = serve(vec![answer(200, "connection: close\r\n", "")]).await;
        let request = Request::new("POST", server.url.clone())
            .header("accept", "application/json")
            .exact_headers()
            .body("{}");
        HttpFetch::new().fetch(request).await.unwrap();
        let sent = server.requests.borrow()[0].to_ascii_lowercase();
        let names = sent.lines().skip(1).filter_map(|line| Some(line.split_once(": ")?.0));
        let mut names: Vec<_> = names.collect();
        names.sort_unstable();
        assert_eq!(names, ["accept", "content-length", "host"]);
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
            "HTTP/1.1 200 OK\r\ncontent-length: 10\r\nconnection: close\r\n\r\nabc".to_owned(),
        ])
        .await;
        let answer = fetch.fetch(Request::get(cut.url)).await.unwrap();
        assert_eq!(fetch_error(&answer.text().await.unwrap_err()).to_string(), "terminated");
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
        let server = serve(vec!["HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nabc".to_owned()]).await;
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
            let (url, roots) = close_without_notice(format!("HTTP/1.1 200 OK\r\n{length}\r\nhalf")).await;
            let connections = OnceCell::new_with(Some(connections(roots).unwrap()));
            let answer = HttpFetch { connections }.fetch(Request::new("GET", url)).await;
            let text = answer.unwrap().text().await;
            assert_eq!(text.ok().as_deref(), whole.then_some("half"));
        }
    })
    .await;
}

/// An https server that sends `answer` and closes the connection under the TLS session, and the roots that
/// it is trusted by.
async fn close_without_notice(answer: String) -> (Url, Arc<RootCertStore>) {
    let made = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let cert = CertificateDer::from_pem_slice(made.cert.pem().as_bytes()).unwrap();
    let key = PrivateKeyDer::from_pem_slice(made.signing_key.serialize_pem().as_bytes()).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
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
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            socket.read_buf(&mut request).await.unwrap();
        }
        socket.write_all(answer.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
        socket.get_mut().0.shutdown().await.unwrap();
    });
    (url, Arc::new(roots))
}
