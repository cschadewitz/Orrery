//! `PluginHost` itself: calls both ways, cancellation, streams, and a host that goes away.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{AbortController, ErrorCode, Json, LogLevel, console_logger_to, json, silent_logger};
use orrery_hooks::plugin_host::{HostCall, PluginHost, PluginHostProgram};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn program(mode: &str) -> PluginHostProgram {
    let peer = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugin_host/peer.mjs");
    PluginHostProgram {
        node: std::env::var("ORRERY_ORACLE_NODE").unwrap_or_else(|_| "node".to_owned()),
        args: vec![peer.to_owned(), mode.to_owned()],
    }
}

async fn host() -> PluginHost {
    PluginHost::start(&program("plain"), silent_logger()).await.unwrap()
}

#[test]
fn a_call_is_answered_with_a_value_nothing_or_an_error() {
    local(async {
        let host = host().await;
        let params = json!({ "text": "ü\u{1F600}", "list": [1.5, null] });
        assert_eq!(host.call("echo", params.clone(), None).await.unwrap(), Some(params));
        assert_eq!(host.call("nothing", json!({}), None).await.unwrap(), None);
        let error = host.call("refuse", json!({}), None).await.unwrap_err();
        assert!(error.is(ErrorCode::NotSupported));
        assert_eq!(
            (error.message(), error.detail("why")),
            ("not here", Some(&json!("test")))
        );
    });
}

#[test]
fn a_synchronous_call_is_answered_while_the_daemons_thread_is_blocked() {
    local(async {
        let host = host().await;
        let pending = host.call("busy", json!({ "ms": 50 }), None);
        assert_eq!(
            host.call_sync("echo", json!({ "a": 1 })).unwrap(),
            Some(json!({ "a": 1 }))
        );
        assert_eq!(host.call_sync("nothing", json!({})).unwrap(), None);
        assert!(
            host.call_sync("refuse", json!({}))
                .unwrap_err()
                .is(ErrorCode::NotSupported)
        );
        assert_eq!(pending.await.unwrap(), Some(json!("done")));
    });
}

#[test]
fn a_cancelled_call_is_told_the_reason_and_still_answered() {
    local(async {
        let host = host().await;
        let stop = AbortController::new();
        let waiting = host.call("whenCancelled", json!({}), Some(&stop.signal()));
        host.call("nothing", json!({}), None).await.unwrap();
        assert!(!waiting.is_settled());
        stop.abort("enough");
        assert_eq!(waiting.await.unwrap(), Some(json!("enough")));
    });
}

#[test]
fn the_host_calls_the_daemon_and_may_cancel_it() {
    local(async {
        let host = host().await;
        let seen = Rc::new(RefCell::new(Vec::new()));
        host.on_call("daemon.add", {
            let seen = seen.clone();
            Rc::new(move |call: HostCall| {
                seen.borrow_mut().push(call.id);
                let sum = call.params["a"].as_i64().unwrap() + call.params["b"].as_i64().unwrap();
                Box::pin(async move { Ok(Some(json!(sum))) })
            })
        });
        host.on_call(
            "daemon.wait",
            Rc::new(|call: HostCall| {
                Box::pin(async move {
                    let reason = call.signal.wait().await;
                    Ok(Some(json!(reason.to_js_string())))
                })
            }),
        );
        let answers = host.call("askTwice", json!({}), None).await.unwrap().unwrap();
        assert_eq!((&answers[0]["value"], &answers[1]["value"]), (&json!(3), &json!(7)));
        assert_eq!(*seen.borrow(), [1, 2]);
        let answer = host.call("askAndCancel", json!({}), None).await.unwrap().unwrap();
        assert_eq!(answer["value"], json!("not any more"));
        let answer = host.call("askUnknown", json!({}), None).await.unwrap().unwrap();
        assert_eq!(
            answer["error"],
            json!({ "kind": "orrery", "code": "NOT_SUPPORTED", "message": "the daemon has no 'daemon.none' for plugins" })
        );
    });
}

#[test]
fn notifications_go_both_ways() {
    local(async {
        let host = host().await;
        let told = Rc::new(RefCell::new(Json::Null));
        let heard = told.clone();
        host.on_notify("told", Rc::new(move |params| *heard.borrow_mut() = params));
        host.notify("news", json!({ "n": 1 }));
        host.call("nothing", json!({}), None).await.unwrap();
        assert_eq!(
            *told.borrow(),
            json!({ "op": "notify", "method": "news", "params": { "n": 1 } })
        );
    });
}

#[test]
fn a_streams_bytes_wait_for_whoever_reads_it() {
    local(async {
        let host = host().await;
        let stream = host.call("streamBeforeAnswer", json!({}), None).await.unwrap().unwrap();
        let mut text = String::new();
        let stream = u32::try_from(stream.as_u64().unwrap()).unwrap();
        host.read_stream(stream).read_to_string(&mut text).await.unwrap();
        assert_eq!(text, "one two");

        let mut writer = host.write_stream(9);
        let mut reader = host.read_stream(9);
        writer.write_all(b"hello").await.unwrap();
        let mut echoed = [0; 5];
        reader.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, b"HELLO");
        drop(writer);
        assert_eq!(reader.read(&mut echoed).await.unwrap(), 0);
    });
}

#[test]
fn a_host_that_ends_fails_every_waiting_and_later_call_and_is_logged_once() {
    local(async {
        let lines = Rc::new(RefCell::new(Vec::new()));
        let logger = console_logger_to(LogLevel::Debug, {
            let lines = lines.clone();
            move |line| lines.borrow_mut().push(line.to_owned())
        });
        let host = PluginHost::start(&program("plain"), logger).await.unwrap();
        let waiting = host.call("whenCancelled", json!({}), None);
        let mut reader = host.read_stream(3);
        assert!(host.call("exit", json!({}), None).await.is_err());
        let error = waiting.await.unwrap_err();
        assert_eq!(
            (error.code().as_str(), error.message()),
            ("INTERNAL", "the plugin host has ended")
        );
        assert!(host.ended());
        assert!(host.call("echo", json!({}), None).await.is_err());
        assert!(host.call_sync("echo", json!({})).is_err());
        assert_eq!(reader.read(&mut [0; 1]).await.unwrap(), 0);
        assert_eq!(host.read_stream(4).read(&mut [0; 1]).await.unwrap(), 0);
        assert!(host.write_stream(3).write_all(b"x").await.is_err());
        let lines = lines.borrow();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("the plugin host has ended"), "{}", lines[0]);
    });
}

#[test]
fn a_synchronous_call_fails_when_the_host_ends_under_it() {
    local(async {
        let host = host().await;
        let error = host.call_sync("exit", json!({})).unwrap_err();
        assert_eq!(error.message(), "the plugin host has ended");
    });
}

#[test]
fn what_is_no_frame_ends_the_host() {
    local(async {
        let host = host().await;
        assert!(host.call("garble", json!({}), None).await.is_err());
        assert!(host.ended());
    });
}

#[test]
fn a_host_that_does_not_come_up_is_refused() {
    local(async {
        let error = PluginHost::start(&program("silent"), silent_logger())
            .await
            .unwrap_err();
        let status = if cfg!(windows) { "exit code" } else { "exit status" };
        let message = format!("the plugin host ended before it could load plugins: {status}: 3");
        assert_eq!(error.message(), message);
        let error = PluginHost::start(&program("newer"), silent_logger()).await.unwrap_err();
        assert!(error.message().contains("another version"), "{error}");
        let nowhere = PluginHostProgram {
            node: "/no/such/node".to_owned(),
            args: Vec::new(),
        };
        let error = PluginHost::start(&nowhere, silent_logger()).await.unwrap_err();
        assert!(
            error
                .message()
                .starts_with("the plugin host does not start: /no/such/node"),
            "{error}"
        );
    });
}

#[test]
fn closing_ends_the_host_even_one_that_stays() {
    local(async {
        let host = host().await;
        host.close().await;
        assert!(host.ended());
        let stubborn = PluginHost::start(&program("stubborn"), silent_logger()).await.unwrap();
        let started = Instant::now();
        stubborn.close().await;
        assert!(stubborn.ended() && started.elapsed() < Duration::from_secs(10));
    });
}
