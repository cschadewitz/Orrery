//! `packages/protocol/test/protocol-window.test.ts`, what of it goes through `hello`.
//!
//! The protocol compatibility window (#880), through the real `hello` handler and the real envelope
//! dispatcher. The N-1 client fixtures are the exact `hello` params today's clients send; the window
//! under test stands the daemon one major ahead of them (`MethodSources::protocol_window`), so the same
//! fixtures will be the N-1 clients of the first major that opens a window. The window itself and the
//! negotiation are tested in `crates/orrery-protocol/tests`.

use std::path::Path;
use std::rc::Rc;

use orrery_auth::MethodContext;
use orrery_base::{Json, json};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_protocol::version::ProtocolVersion;
use orrery_protocol::{
    CLIENT_PROTOCOL, DaemonCapability, HELLO_PARAMS_SCHEMA, HELLO_RESULT_SCHEMA, HelloResult, PROTOCOL_VERSION,
    ProtocolWindow, is_compatible, window_of,
};
use orrery_server::{MethodSources, dispatch, methods_for};
use pretty_assertions::assert_eq;

use crate::support::{request, run};

fn v(major: i64, minor: i64) -> ProtocolVersion {
    ProtocolVersion { major, minor }
}

/// The major after this one.
fn next() -> ProtocolVersion {
    v(PROTOCOL_VERSION.major + 1, 0)
}

fn next_window() -> ProtocolWindow {
    window_of(next(), Some(PROTOCOL_VERSION)).unwrap()
}

/// What a client of this build sends, and what one a major newer and older would send.
fn n1_client() -> Json {
    json!({ "client": "orrery-app/n-1", "protocol": PROTOCOL_VERSION })
}

fn n_client() -> Json {
    json!({ "client": "orrery-app/n", "protocol": next(), "fallback": CLIENT_PROTOCOL })
}

fn n2_client() -> Json {
    json!({ "client": "orrery-app/n-2", "protocol": v(PROTOCOL_VERSION.major - 1, 10) })
}

/// The response envelope to a client's `hello`, from a daemon with this window or this build's own.
async fn handshake(params: &Json, window: Option<ProtocolWindow>) -> Json {
    let mut sources = MethodSources::new("protocol-window-test", vec![DaemonCapability::RunsRead]);
    if let Some(window) = window {
        sources.protocol_window = window;
    }
    let text = stringify(&request("window", "hello", params.clone()));
    let table = methods_for(&Rc::new(sources));
    to_value(&dispatch(&text, &table, MethodContext::default(), None).await)
}

async fn accepted(params: &Json, window: Option<ProtocolWindow>) -> HelloResult {
    let response = handshake(params, window).await;
    assert_eq!(response["ok"], json!(true), "{response}");
    HELLO_RESULT_SCHEMA.read(&response["result"]).unwrap()
}

// ---------------------------------------------------------------- daemon N against client fixtures

#[test]
fn answers_an_n_client_in_n() {
    run(async {
        assert_eq!(accepted(&n_client(), Some(next_window())).await.protocol, next());
    });
}

#[test]
fn accepts_an_n_1_client_and_answers_in_n_1() {
    run(async {
        let result = accepted(&n1_client(), Some(next_window())).await;
        assert_eq!(result.protocol, PROTOCOL_VERSION);
        assert_eq!(result.capabilities, [DaemonCapability::RunsRead]);
    });
}

#[test]
fn refuses_an_n_2_client_with_a_protocol_message() {
    run(async {
        let response = handshake(&n2_client(), Some(next_window())).await;
        let (major, minor) = (PROTOCOL_VERSION.major, PROTOCOL_VERSION.minor);
        assert_eq!(response["ok"], json!(false));
        assert_eq!(
            response["error"],
            json!({
                "code": "NOT_SUPPORTED",
                "message": format!(
                    "client speaks protocol {}.10, daemon speaks {}.0 and accepts {major}.x clients up to {major}.{minor}",
                    major - 1,
                    major + 1,
                ),
                "details": { "client": v(major - 1, 10), "daemon": next(), "previous": PROTOCOL_VERSION },
            })
        );
    });
}

// ---------------------------------------------------------------- the N-1 daemon an N app falls back to

#[test]
fn answers_an_n_clients_fallback_in_its_own_protocol() {
    run(async {
        assert_eq!(accepted(&n_client(), None).await.protocol, PROTOCOL_VERSION);
    });
}

#[test]
fn still_refuses_an_n_client_that_offers_no_fallback() {
    run(async {
        let response = handshake(&json!({ "client": "orrery-app/n", "protocol": next() }), None).await;
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("NOT_SUPPORTED"));
    });
}

// ---------------------------------------------------------------- the offer is checked before any match

#[test]
fn refuses_a_fallback_that_is_not_the_major_before() {
    run(async {
        for (name, protocol, fallback) in [
            ("non-adjacent", v(3, 0), v(1, 10)),
            ("same-major", v(3, 0), v(3, 0)),
            ("same-major on this build", PROTOCOL_VERSION, CLIENT_PROTOCOL),
            ("forward", v(2, 1), v(3, 0)),
        ] {
            let params = json!({ "client": "x", "protocol": protocol, "fallback": fallback });
            assert!(!HELLO_PARAMS_SCHEMA.accepts(&params), "{name}");
            for window in [None, Some(next_window())] {
                let response = handshake(&params, window).await;
                assert_eq!(response["ok"], json!(false), "{name}");
                assert_ne!(response["error"]["code"], json!("NOT_SUPPORTED"), "{name}");
                assert!(stringify(&response["error"]).contains("fallback"), "{name}: {response}");
            }
        }
    });
}

#[test]
fn accepts_an_adjacent_fallback_and_no_fallback() {
    assert!(HELLO_PARAMS_SCHEMA.accepts(&n_client()));
    assert!(HELLO_PARAMS_SCHEMA.accepts(&n1_client()));
}

// ---------------------------------------------------------------- an old app on the shipped 2.0 wire

#[test]
fn accepts_the_exact_hello_a_v0_7_0_desktop_sends_in_a_protocol_that_desktop_accepts() {
    run(async {
        let file =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/app/test/fixtures/protocol-2.0-hello.json");
        let wire = parse(&std::fs::read_to_string(file).unwrap()).unwrap();
        let params = &wire["request"]["params"];
        let offered: ProtocolVersion = from_value(params["protocol"].clone()).unwrap();
        assert_eq!(offered, v(2, 0));
        let result = accepted(params, None).await;
        assert_eq!(result.protocol, PROTOCOL_VERSION);
        // v0.7.0's own check: same major, daemon at least as new as the client.
        assert!(is_compatible(&offered, &result.protocol));
    });
}
