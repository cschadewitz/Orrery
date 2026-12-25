//! `packages/daemon/test/server.test.ts`.

use std::rc::Rc;

use http::Method;
use orrery_auth::MethodContext;
use orrery_base::{Json, json};
use orrery_js::json::{parse, to_value};
use orrery_protocol::{HelloResult, PROTOCOL_VERSION, StoreStatus};
use orrery_server::{DaemonOptions, MethodSources, dispatch, methods_for, start_daemon};
use pretty_assertions::assert_eq;
use tokio_tungstenite::tungstenite::Message;

use crate::support::{Client, Feed, bare, fetch, get, hello, loopback, request, rpc, run, sources};

#[test]
fn answers_health() {
    run(async {
        let daemon = bare().await;
        let answered = get(&daemon, "/health").await;
        assert_eq!(answered.status, 200);
        assert_eq!(answered.headers["content-type"], "application/json");
        assert_eq!(answered.json(), json!({ "ok": true }));
        daemon.close().await.unwrap();
    });
}

#[test]
fn completes_the_handshake_over_rpc() {
    run(async {
        let daemon = bare().await;
        let answered = rpc(&daemon, &hello("h1")).await;
        assert_eq!(answered["ok"], json!(true));
        assert_eq!(answered["id"], json!("h1"));
        orrery_js::json::from_value::<HelloResult>(answered["result"].clone()).unwrap();
        assert_eq!(
            answered["result"],
            json!({
                "protocol": PROTOCOL_VERSION,
                // Sent under its name from before the rename too, until 0.10.
                "orcaVersion": "0.1.0-test",
                "orreryVersion": "0.1.0-test",
                "processId": std::process::id(),
                "storeDir": "/tmp/store",
                "capabilities": ["runs.read"],
                // This daemon was started without a store, so the read methods are not on offer.
                "methods": ["hello", "maintenance"],
            })
        );
        daemon.close().await.unwrap();
    });
}

#[test]
fn refuses_a_client_on_another_major() {
    run(async {
        let daemon = bare().await;
        let client = json!({ "major": PROTOCOL_VERSION.major + 1, "minor": 0 });
        let params = json!({ "client": "test/1", "protocol": client });
        let answered = rpc(&daemon, &request(2, "hello", params)).await;
        assert_eq!(answered["ok"], json!(false));
        let (major, minor) = (PROTOCOL_VERSION.major, PROTOCOL_VERSION.minor);
        assert_eq!(
            answered["error"],
            json!({
                "code": "NOT_SUPPORTED",
                "message": format!("client speaks protocol {}.0, daemon speaks {major}.{minor}", major + 1),
                "details": { "client": client, "daemon": PROTOCOL_VERSION },
            })
        );
        daemon.close().await.unwrap();
    });
}

#[test]
fn answers_404_to_anything_else_as_a_response_envelope() {
    run(async {
        let daemon = bare().await;
        let answered = get(&daemon, "/nope").await;
        assert_eq!(answered.status, 404);
        assert_eq!(
            answered.json(),
            json!({
                "kind": "response",
                "id": 0,
                "ok": false,
                "error": { "code": "PROTOCOL_METHOD", "message": "not found" },
            })
        );
        daemon.close().await.unwrap();
    });
}

#[test]
fn refuses_connections_once_closed() {
    run(async {
        let daemon = bare().await;
        let (first, second) = tokio::join!(daemon.close(), daemon.close());
        first.unwrap();
        second.unwrap();
        let address = (daemon.host.clone(), daemon.port);
        assert!(tokio::net::TcpStream::connect(address).await.is_err());
    });
}

/// `Buffer.toString("utf8")` keeps the mark, which `JSON.parse` refuses.
#[test]
fn refuses_a_message_that_starts_with_a_byte_order_mark() {
    run(async {
        let mut sources = sources();
        sources.source = Some(Feed::new());
        let daemon = start_daemon(DaemonOptions::new(sources, loopback())).await.unwrap();
        let text = format!("\u{feff}{}", orrery_js::json::stringify(&hello(1)));
        let refused = json!({
            "kind": "response",
            "id": 0,
            "ok": false,
            "error": { "code": "PROTOCOL_MESSAGE", "message": "not a protocol message" },
        });
        assert_eq!(fetch(&daemon, Method::POST, "/rpc", &[], &text).await.json(), refused);
        let mut client = Client::open(&daemon).await;
        client.send(Message::text(text.clone())).await;
        assert_eq!(client.response().await, refused);
        client.send(Message::binary(text)).await;
        assert_eq!(client.response().await, refused);
        daemon.close().await.unwrap();
    });
}

async fn dispatched(sources: MethodSources, text: &str) -> Json {
    let table = methods_for(&Rc::new(sources));
    to_value(&dispatch(text, &table, MethodContext::default(), None).await)
}

#[test]
fn maps_each_failure_to_a_protocol_error_code() {
    run(async {
        for (text, id, code) in [
            ("nope", 0, "PROTOCOL_MESSAGE"),
            (r#"{"kind":"notification","method":"x"}"#, 0, "PROTOCOL_MESSAGE"),
            (
                r#"{"kind":"request","id":1,"method":"runs.nope"}"#,
                1,
                "PROTOCOL_METHOD",
            ),
            (
                r#"{"kind":"request","id":1,"method":"hello","params":{"client":""}}"#,
                1,
                "PROTOCOL_MESSAGE",
            ),
        ] {
            let answered = dispatched(sources(), text).await;
            assert_eq!(answered["ok"], json!(false), "{text}");
            assert_eq!(answered["id"], json!(id), "{text}");
            assert_eq!(answered["error"]["code"], json!(code), "{text}");
        }
    });
}

#[test]
fn omits_store_dir_when_the_daemon_has_none() {
    run(async {
        let answered = dispatched(sources(), &orrery_js::json::stringify(&hello(1))).await;
        assert_eq!(answered["ok"], json!(true));
        assert_eq!(answered["result"]["capabilities"], json!(["runs.read"]));
        assert_eq!(answered["result"].get("storeDir"), None);
        assert_eq!(answered["result"].get("store"), None);
    });
}

#[test]
fn reports_the_stores_backend_and_the_sqlite_switch_when_the_daemon_has_them() {
    run(async {
        let store = parse(
            r#"{"backend":"file","sqliteSwitch":"available","lastSwitch":{"status":"refused","reason":"BUSY","message":"A run is active."}}"#,
        )
        .unwrap();
        let mut sources = sources();
        sources.store = Some(orrery_js::json::from_value::<StoreStatus>(store.clone()).unwrap());
        let answered = dispatched(sources, &orrery_js::json::stringify(&hello(1))).await;
        assert_eq!(answered["result"]["store"], store);
    });
}
