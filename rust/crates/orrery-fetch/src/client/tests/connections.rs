//! When a connection is used again, as Node 24.21 was seen to do it.

use std::time::Duration;

use pretty_assertions::assert_eq;
use tokio::time::{Instant, advance, pause, resume, sleep};

use super::*;

/// The other side has had time to close, or to send more than it was asked for.
async fn settle() {
    sleep(Duration::from_millis(50)).await;
}

/// How many connections two requests take, with a wait between them.
async fn connections_for(first: impl Into<Vec<u8>>, method: &str, wait: Duration) -> usize {
    local(async {
        let server = serve(vec![first.into(), answer(200, "", "again")]).await;
        let fetch = HttpFetch::new();
        let _ = fetch
            .fetch(Request::new(method, server.url.clone()))
            .await
            .unwrap()
            .text()
            .await;
        settle().await;
        pause();
        advance(wait).await;
        resume();
        settle().await;
        let again = fetch
            .fetch(Request::new("POST", server.url.clone()).body("data"))
            .await
            .unwrap();
        assert_eq!(again.text().await.unwrap(), "again");
        assert_eq!(server.requests.borrow().len(), 2);
        server.connections.get()
    })
    .await
}

#[tokio::test]
async fn a_connection_is_used_again_for_four_seconds_or_as_long_as_the_server_says() {
    let hint = |said: &str| answer(200, &format!("keep-alive: {said}\r\n"), "ok");
    for (name, first, method, seconds, expected) in [
        ("at once", hint(""), "GET", 0.0, 1),
        ("within four seconds", hint(""), "GET", 3.0, 1),
        ("after them", hint(""), "GET", 4.5, 2),
        ("a server that keeps it for a second", hint("timeout=1"), "GET", 0.0, 2),
        ("for two", hint("timeout=2, max=100"), "GET", 0.0, 2),
        ("for three, at once", hint("timeout=3"), "GET", 0.0, 1),
        ("for three, later", hint("timeout=3"), "GET", 1.5, 2),
        ("for sixty", hint("max=5, timeout=60"), "GET", 3.0, 1),
        ("for who knows how long", hint("timeout=x"), "GET", 3.0, 1),
        ("no content", b"HTTP/1.1 204 X\r\n\r\n".to_vec(), "GET", 0.0, 1),
        (
            "not modified",
            b"HTTP/1.1 304 X\r\ncontent-length: 9\r\n\r\n".to_vec(),
            "GET",
            0.0,
            1,
        ),
        (
            "HEAD",
            b"HTTP/1.1 200 X\r\ncontent-length: 9\r\n\r\n".to_vec(),
            "HEAD",
            0.0,
            2,
        ),
        (
            "closed, as was said",
            answer(200, "connection: close\r\n", "ok"),
            "GET",
            0.0,
            2,
        ),
        (
            "closed without a word",
            answer(200, "x: connection: close\r\n", "ok"),
            "GET",
            0.0,
            2,
        ),
        (
            "more than was asked for",
            [answer(200, "", "ok"), b"junk".to_vec()].concat(),
            "GET",
            0.0,
            2,
        ),
    ] {
        let connections = connections_for(first, method, Duration::from_secs_f64(seconds)).await;
        assert_eq!(connections, expected, "{name}");
    }
}

#[tokio::test]
async fn a_request_that_was_sent_is_not_sent_again() {
    local(async {
        let server = serve(vec![answer(200, "", "ok"), Vec::new()]).await;
        let fetch = HttpFetch::new();
        let get = || fetch.fetch(Request::get(server.url.clone()));
        assert_eq!(get().await.unwrap().text().await.unwrap(), "ok");
        assert_eq!(fetch_error(&get().await.unwrap_err()).to_string(), "fetch failed");
        assert_eq!((server.requests.borrow().len(), server.connections.get()), (2, 1));
    })
    .await;
}

#[tokio::test]
async fn a_body_that_nobody_reads_to_the_end_takes_its_connection_with_it() {
    local(async {
        let long = "HTTP/1.1 200 X\r\ncontent-length: 1000000\r\n\r\nabc"
            .as_bytes()
            .to_vec();
        let server = serve(vec![long, answer(200, "", "ok")]).await;
        let fetch = HttpFetch::new();
        drop(fetch.fetch(Request::get(server.url.clone())).await.unwrap());
        let next = fetch.fetch(Request::get(server.url.clone())).await.unwrap();
        assert_eq!(next.text().await.unwrap(), "ok");
        assert_eq!(server.connections.get(), 2);
    })
    .await;
}

/// It takes connections and never says a word.
async fn silent() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    (listener, address)
}

#[tokio::test(start_paused = true)]
async fn gives_up_connecting_after_ten_seconds() {
    local(async {
        // The system takes the connection; the TLS handshake gets no answer.
        let (_listener, address) = silent().await;
        let url = Url::parse(&format!("https://{address}/")).unwrap();
        let started = Instant::now();
        let error = HttpFetch::new().fetch(Request::get(url)).await.unwrap_err();
        assert_eq!(fetch_error(&error).to_string(), "fetch failed");
        assert_eq!(started.elapsed().as_secs(), 10);
    })
    .await;
}
