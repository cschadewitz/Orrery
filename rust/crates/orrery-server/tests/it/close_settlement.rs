//! `packages/daemon/test/close-settlement.test.ts`: transport closure cannot stand in for settlement of an already
//! dispatched application write.

use std::cell::Cell;
use std::fs;
use std::rc::Rc;

use orrery_auth::{Method, MethodTable};
use orrery_base::{OrreryError, Promise, json};
use orrery_js::json::stringify;
use orrery_schema::{Kind, Node, Object, Rest, Schema};
use orrery_server::{DaemonOptions, start_daemon};
use orrery_testkit::{TempWorkspace, settle};
use pretty_assertions::assert_eq;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

use crate::support::{Client, Feed, loopback, request, run, sources};

#[derive(Clone, Copy)]
enum Transport {
    Http,
    Socket,
}

/// The daemon is closed while a handler still works for a caller that is gone.
fn close_drains(transport: Transport, rejects: bool) {
    run(async {
        let dir = TempWorkspace::new();
        let effect = dir.join("settled");
        let (entered, enter) = Promise::with_resolver();
        let (finished, finish) = Promise::with_resolver();
        let written = effect.clone();
        let hello = Method::json(
            &Schema::build(Node::new(Kind::Object(Object::new(Vec::new(), Rest::Dropped)))),
            move |_, _| {
                let (enter, finished, written) = (enter.clone(), finished.clone(), written.clone());
                async move {
                    enter.resolve(());
                    finished.await;
                    fs::write(written, "one effect").unwrap();
                    if rejects {
                        return Err(OrreryError::plain("Original application failure"));
                    }
                    Ok(json!({}))
                }
            },
        );
        let mut sources = sources();
        sources.source = Some(Feed::new());
        let options = DaemonOptions {
            methods: Some(MethodTable::from_iter([("hello".to_owned(), hello)])),
            ..DaemonOptions::new(sources, loopback())
        };
        let daemon = Rc::new(start_daemon(options).await.unwrap());
        let address = (daemon.host.clone(), daemon.port);
        let body = stringify(&request("pending", "hello", json!({})));
        match transport {
            Transport::Http => {
                let mut caller = TcpStream::connect(&address).await.unwrap();
                let (host, length) = (&address.0, body.len());
                let head = format!("POST /rpc HTTP/1.1\r\nHost: {host}\r\nContent-Length: {length}\r\n\r\n");
                caller.write_all((head + &body).as_bytes()).await.unwrap();
                entered.await;
                drop(caller);
            }
            Transport::Socket => {
                let mut socket = Client::open(&daemon).await;
                socket.send(Message::text(body)).await;
                entered.await;
                socket.send(Message::Close(None)).await;
                socket.closed().await;
            }
        }
        let closed = Rc::new(Cell::new(false));
        let closing = {
            let (daemon, closed) = (daemon.clone(), closed.clone());
            Promise::spawn(async move {
                daemon.close().await.unwrap();
                closed.set(true);
            })
        };
        settle().await;
        assert!(!closed.get());
        assert!(!effect.exists());
        finish.resolve(());
        closing.await;
        assert_eq!(fs::read_to_string(&effect).unwrap(), "one effect");
        // Close is idempotent and cannot admit another write.
        daemon.close().await.unwrap();
        TcpStream::connect(&address).await.unwrap_err();
    });
}

#[test]
fn close_drains_a_pending_http_handler_after_caller_disconnect() {
    close_drains(Transport::Http, false);
}

#[test]
fn close_drains_a_pending_socket_handler_after_caller_disconnect() {
    close_drains(Transport::Socket, false);
}

#[test]
fn close_drains_a_pending_http_handler_that_rejects_after_caller_disconnect() {
    close_drains(Transport::Http, true);
}

#[test]
fn close_drains_a_pending_socket_handler_that_rejects_after_caller_disconnect() {
    close_drains(Transport::Socket, true);
}
