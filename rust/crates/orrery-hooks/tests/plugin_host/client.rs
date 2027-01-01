//! `PluginHost` itself: calls both ways, cancellation, streams, and a host that goes away.

use std::cell::{Cell, RefCell};
use std::io;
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
        ..PluginHostProgram::default()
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

/// A plugin that says more than the daemon takes, whose log is written slowly for example: what waits stays
/// with the plugin.
#[test]
fn what_a_host_says_and_the_daemon_does_not_take_waits_with_the_host() {
    const MESSAGES: usize = 1_000;
    let own = r#"{ talk: async ({ messages, left }) => {
        const { writeFileSync } = process.getBuiltinModule("node:fs");
        for (let n = 1; n <= messages; n++) {
          notify("talk", { n, text: "x".repeat(65_536) });
          await new Promise(setImmediate);
          writeFileSync(left, String(n * 65_536 - process.stdout.writableLength));
        }
    } }"#;
    local(async {
        let mut program = program("plain");
        program.args.push(own.to_owned());
        let host = PluginHost::start(&program, silent_logger()).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        // How many bytes have left the host.
        let left = dir.path().join("left");
        let heard = Rc::new(RefCell::new(Vec::new()));
        let most = Rc::new(Cell::new(0));
        let (all, file, taken, daemon) = (heard.clone(), left.clone(), most.clone(), host.clone());
        host.on_notify(
            "talk",
            Rc::new(move |message| {
                all.borrow_mut().push(message["n"].as_u64().unwrap() as usize);
                if taken.get() > 0 {
                    return;
                }
                // The daemon's thread does something else, until no more comes.
                let written = || std::fs::read_to_string(&file).ok().and_then(|n| n.parse().ok());
                while taken.get() == 0 || written() != Some(taken.get()) {
                    taken.set(written().unwrap_or(0));
                    std::thread::sleep(Duration::from_millis(200));
                }
                // The answer comes after all that the host has said before.
                assert_eq!(daemon.call_sync("echo", json!(1)).unwrap(), Some(json!(1)));
            }),
        );
        let params = json!({ "messages": MESSAGES, "left": left.to_string_lossy() });
        host.call("talk", params, None).await.unwrap();
        let most = most.get();
        assert!(most < 6 * 1024 * 1024, "{most} bytes wait in the daemon");
        assert_eq!(*heard.borrow(), (1..=MESSAGES).collect::<Vec<_>>());
        host.close().await;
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

/// How much may be on the way on a stream that the other side has not taken: as in plugin_host/streams.rs.
const WINDOW: usize = 256 * 1024;

/// What the host says of `stream`, which it says after everything it did before.
async fn count(host: &PluginHost, method: &str, stream: u32) -> usize {
    let count = host.call(method, json!({ "stream": stream }), None).await.unwrap();
    usize::try_from(count.unwrap().as_u64().unwrap()).unwrap()
}

/// `count` bytes of a stream that the host floods.
async fn flood(host: &PluginHost, stream: u32, count: usize) -> Vec<u8> {
    let params = json!({ "stream": stream, "bytes": count });
    host.call("flood", params, None).await.unwrap();
    (b'a'..=b'z').cycle().take(count).collect()
}

#[test]
fn a_slow_reader_holds_up_its_own_stream_and_nothing_else() {
    local(async {
        let host = host().await;
        let expected = flood(&host, 11, 5 * WINDOW).await;
        let mut reader = host.read_stream(11);
        let mut read = vec![0; WINDOW / 2 - 1];
        reader.read_exact(&mut read).await.unwrap();
        // Calls are answered, and another stream runs to its end.
        assert_eq!(count(&host, "sent", 11).await, WINDOW);
        let other = flood(&host, 12, 2 * WINDOW).await;
        let mut second = Vec::new();
        host.read_stream(12).read_to_end(&mut second).await.unwrap();
        assert!(second == other);
        assert_eq!(count(&host, "sent", 11).await, WINDOW);

        // Half a window was read: as much more may come.
        read.push(reader.read_u8().await.unwrap());
        assert_eq!(count(&host, "sent", 11).await, WINDOW + WINDOW / 2);
        reader.read_to_end(&mut read).await.unwrap();
        assert!(read == expected, "{} bytes came", read.len());
    });
}

#[test]
fn a_reader_that_goes_away_holds_nothing_up() {
    local(async {
        let host = host().await;
        flood(&host, 11, 5 * WINDOW).await;
        let mut reader = host.read_stream(11);
        reader.read_exact(&mut [0; 10]).await.unwrap();
        assert_eq!(count(&host, "sent", 11).await, WINDOW);
        drop(reader);
        // Whoever comes second gets nothing.
        assert_eq!(host.read_stream(11).read(&mut [0; 1]).await.unwrap(), 0);
        while count(&host, "sent", 11).await < 5 * WINDOW {}
    });
}

/// Write three windows of bytes that the host does not take, until as many are on the way as may be.
async fn write_until_full(
    host: &PluginHost,
    stream: u32,
    writing: &mut (impl Future<Output = io::Result<()>> + Unpin),
) {
    let full = async {
        while count(host, "received", stream).await < WINDOW {}
        // It has had its turn, and sent no more.
        count(host, "received", stream).await
    };
    tokio::select! {
        written = writing => panic!("it did not wait: {written:?}"),
        received = full => assert_eq!(received, WINDOW),
    }
}

#[test]
fn a_writer_waits_until_the_host_has_taken_what_it_sent() {
    local(async {
        let host = host().await;
        let bytes = vec![b'x'; 3 * WINDOW];
        host.call("hold", json!({}), None).await.unwrap();
        let mut writer = host.write_stream(9);
        let mut writing = Box::pin(writer.write_all(&bytes));
        write_until_full(&host, 9, &mut writing).await;
        host.call("release", json!({}), None).await.unwrap();
        writing.await.unwrap();
        assert_eq!(count(&host, "received", 9).await, bytes.len());
    });
}

#[test]
fn a_writer_that_waits_hears_that_the_host_is_gone() {
    local(async {
        let host = host().await;
        let bytes = vec![b'x'; 3 * WINDOW];
        host.call("hold", json!({}), None).await.unwrap();
        let mut writer = host.write_stream(9);
        let mut writing = Box::pin(writer.write_all(&bytes));
        write_until_full(&host, 9, &mut writing).await;
        let (written, called) = tokio::join!(writing, host.call("exit", json!({}), None));
        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert!(called.is_err());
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
            ..PluginHostProgram::default()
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
fn a_host_is_told_of_the_addon_that_creates_files() {
    local(async {
        let owned_fs_addon = Some("/owned_fs.node".to_owned());
        let program = PluginHostProgram {
            owned_fs_addon,
            ..program("plain")
        };
        let told = PluginHost::start(&program, silent_logger()).await.unwrap();
        assert_eq!(
            told.call("addon", json!({}), None).await.unwrap(),
            Some(json!("/owned_fs.node"))
        );
        assert_eq!(host().await.call("addon", json!({}), None).await.unwrap(), None);
    });
}

/// Ends the child that the peer's `leave` started.
struct Left(i32);

impl Left {
    async fn by(host: &PluginHost) -> Left {
        let pid = host.call("leave", json!({}), None).await.unwrap().unwrap();
        Left(pid.as_i64().unwrap().try_into().unwrap())
    }
}

impl Drop for Left {
    fn drop(&mut self) {
        orrery_sys::process::kill(self.0, 9).unwrap();
    }
}

/// Cal's review of #2589: the output stays open for as long as anybody has it.
#[test]
fn a_child_of_a_plugin_that_has_the_hosts_output_does_not_hold_up_its_close() {
    local(async {
        for (mode, longest) in [("plain", 4), ("stubborn", 8)] {
            let host = PluginHost::start(&program(mode), silent_logger()).await.unwrap();
            let left = Left::by(&host).await;
            let started = Instant::now();
            host.close().await;
            assert!(host.ended());
            assert!(
                started.elapsed() < Duration::from_secs(longest),
                "{mode}: {:?}",
                started.elapsed()
            );
            drop(left);
        }
    });
}

/// Nor does it keep the end of a host that dies from who waits for an answer.
#[test]
fn a_child_of_a_plugin_that_has_the_hosts_output_does_not_hide_its_end() {
    local(async {
        for sync in [false, true] {
            let host = host().await;
            let _left = Left::by(&host).await;
            let waiting = host.call("whenCancelled", json!({}), None);
            let started = Instant::now();
            let error = if sync {
                host.call_sync("exit", json!({})).unwrap_err()
            } else {
                host.call("exit", json!({}), None).await.unwrap_err()
            };
            assert_eq!(error.message(), "the plugin host has ended");
            assert_eq!(waiting.await.unwrap_err().message(), error.message());
            assert!(
                host.ended() && started.elapsed() < Duration::from_secs(4),
                "{:?}",
                started.elapsed()
            );
        }
    });
}

/// What the host said last is still there for a daemon that is slow to take it.
#[test]
fn what_a_host_said_before_it_ended_is_all_heard() {
    local(async {
        let host = host().await;
        let _left = Left::by(&host).await;
        let told = Rc::new(Cell::new(0));
        host.on_notify("told", {
            let told = told.clone();
            Rc::new(move |_| told.set(told.get() + 1))
        });
        // Each comes back as a notification of the host's, more of them than wait for the daemon at once.
        let long = "x".repeat(64 * 1024);
        for _ in 0..100 {
            host.notify("say", json!({ "text": long }));
        }
        let exit = host.call("exit", json!({}), None);
        std::thread::sleep(Duration::from_millis(2_500));
        assert!(exit.await.is_err());
        assert_eq!(told.get(), 100);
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
