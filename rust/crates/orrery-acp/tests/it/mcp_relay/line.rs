//! Calls that wait in line for a server that is still being handed the one before.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use orrery_base::{Promise, Resolver};
use orrery_contracts::agents::OpenSessionOptions;
use orrery_testkit::{TempWorkspace, local};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::sync::mpsc::UnboundedReceiver;

use super::no_list;
use super::setup::{Between, HoldingFirstCall, Relay, Setup, call, deny, failed, refused, sidecar, touched, wait_for};
use crate::common::sleep;

/// A session whose server is held at its first tool call. Either call may be decided first (#1349): the
/// first is held at the server's input, the other waits in line behind it.
struct Held {
    relay: Relay,
    release: Resolver<()>,
    reached: Mutex<UnboundedReceiver<String>>,
    decided: Rc<RefCell<BTreeSet<String>>>,
}

impl Held {
    async fn open(
        server_env: Vec<(&'static str, &'static str)>,
        also: impl FnOnce(&mut OpenSessionOptions, &TempWorkspace) + 'static,
    ) -> Held {
        let (held, release) = Promise::with_resolver();
        let (host, reached) = HoldingFirstCall::new(held);
        let decided: Rc<RefCell<BTreeSet<String>>> = Rc::default();
        let made = decided.clone();
        let relay = Setup {
            agent_env: no_list(),
            server_env,
            host: Between::new(host),
            also: Box::new(move |options, dir| {
                options.permission_files = Some(vec![sidecar(dir).to_str().unwrap().to_owned()]);
                options.on_permission = Some(Rc::new(move |info| {
                    if info.decision == "mcp:allow" {
                        made.borrow_mut().insert(info.title.replace("tools: ", ""));
                    }
                }));
                also(options, dir);
            }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        Held {
            relay,
            release,
            reached: Mutex::new(reached),
            decided,
        }
    }

    /// The tool whose call reached the server, and the one waiting in line behind it.
    async fn sent_and_queued(&self) -> (String, String) {
        let sent = self.reached.lock().await.recv().await.expect("a call");
        let queued = if sent == "hold" { "touch" } else { "hold" };
        (sent, queued.to_owned())
    }

    /// Waits on state, not time (#1349, as #1216): both decisions are made.
    async fn both_decided(&self) {
        wait_for("both calls are decided", || self.decided.borrow().len() == 2).await;
        assert!(self.decided.borrow().iter().eq(["hold", "touch"]));
    }

    async fn both(&self) -> Value {
        let mut answers = self
            .relay
            .turn(json!(["PARALLEL", call("hold"), call("touch")]))
            .await
            .into_iter();
        json!({ "hold": answers.next(), "touch": answers.next() })
    }
}

#[test]
fn drops_a_queued_request_whose_authority_ran_out_before_the_transport_took_it() {
    local(async {
        let held = Held::open(Vec::new(), |options, _| options.mcp_request_timeout_ms = Some(400)).await;
        let meanwhile = async {
            let both = held.sent_and_queued().await;
            // Both deadlines pass while the first write is still with the transport; the turn is live.
            sleep(800).await;
            held.release.resolve(());
            both
        };
        let (answers, (sent, _)) = tokio::join!(held.both(), meanwhile);
        failed(&answers["hold"], "deadline");
        failed(&answers["touch"], "deadline");
        sleep(300).await;
        assert_eq!(held.relay.called(), [sent]);
        held.relay.close().await;
    });
}

#[test]
fn takes_no_answer_for_a_request_that_has_not_been_handed_to_the_server_yet() {
    local(async {
        // `initialize` is request 1, and the two calls 2 and 3 in the order they were decided, so 3 is the
        // one queued behind the held call. The server answers 3 while it is queued.
        let held = Held::open(vec![("FORGE_ID", "3")], |options, _| {
            options.mcp_request_timeout_ms = Some(60_000);
        });
        let held = held.await;
        let meanwhile = async {
            let both = held.sent_and_queued().await;
            sleep(700).await;
            held.release.resolve(());
            both
        };
        let (answers, (_, queued)) = tokio::join!(held.both(), meanwhile);
        assert!(!answers.to_string().contains("forged"), "{answers}");
        failed(&answers[&queued], "invalid-response");
        assert!(!held.relay.called().contains(&queued));
        held.relay.close().await;
    });
}

#[test]
fn decides_a_queued_call_on_the_policy_as_it_is_when_the_server_is_handed_it() {
    local(async {
        let held = Held::open(Vec::new(), |options, _| options.mcp_request_timeout_ms = Some(60_000)).await;
        let meanwhile = async {
            // The first is held at the server's input, after its own read at the handoff. The other was
            // allowed and waits in line behind it: it reads the policy again only when the line moves.
            let both = held.sent_and_queued().await;
            held.both_decided().await;
            std::fs::write(sidecar(&held.relay.dir), deny(&both.1)).unwrap();
            held.release.resolve(());
            both
        };
        let (answers, (sent, queued)) = tokio::join!(held.both(), meanwhile);
        assert_eq!(answers[&sent], touched());
        refused(&answers[&queued], "denies it now");
        assert_eq!(held.relay.called(), [sent]);
        held.relay.close().await;
    });
}

/// The test's end of a pipe, which opens only while the other end is open for reading.
#[cfg(unix)]
fn is_being_read(pipe: &std::path::Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    let nonblocking = rustix::fs::OFlags::NONBLOCK.bits().cast_signed();
    let opened = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(nonblocking)
        .open(pipe);
    match opened {
        Ok(_) => true,
        Err(error) if error.raw_os_error() == Some(rustix::io::Errno::NXIO.raw_os_error()) => false,
        Err(error) => panic!("{error}"),
    }
}

/// Ends the read of a pipe when the test does: a runtime waits for its reads before it is gone.
#[cfg(unix)]
struct Unblock(std::path::PathBuf);

#[cfg(unix)]
impl Drop for Unblock {
    fn drop(&mut self) {
        if self.0.exists() {
            is_being_read(&self.0);
        }
    }
}

#[cfg(unix)]
#[test]
fn lets_the_line_move_on_when_a_request_ends_while_its_policy_is_still_being_read_and_never_sends_it() {
    use super::setup::touch_listed;
    local(async {
        // Only the stuck request's own end is timed; nothing before it waits on a clock.
        let held = Held::open(Vec::new(), |options, _| options.mcp_request_timeout_ms = Some(2_000)).await;
        let relay = &held.relay;
        let (sidecar, pipe) = (sidecar(&relay.dir), relay.dir.join("fifo"));
        let _unblock = Unblock(pipe.clone());
        let meanwhile = async {
            let both = held.sent_and_queued().await;
            held.both_decided().await;
            // Now the policy file becomes one whose read never finishes.
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&pipe)
                    .status()
                    .unwrap()
                    .success()
            );
            // A second name for the same pipe, so the test can open its other end later.
            let new = relay.dir.join("permissions.json.new");
            std::fs::hard_link(&pipe, &new).unwrap();
            std::fs::rename(&new, &sidecar).unwrap();
            held.release.resolve(());
            both
        };
        let (answers, (sent, stuck)) = tokio::join!(held.both(), meanwhile);
        failed(&answers[&stuck], "deadline");
        // The read is still stuck; the policy file is readable again for whatever comes next.
        std::fs::rename(relay.dir.write("plain.json", ""), &sidecar).unwrap();
        assert_eq!(relay.call("touch").await, touched());
        // The stuck read is still open on the pipe, and now finishes late, with an allow.
        assert!(is_being_read(&pipe));
        // Nobody has the pipe open for reading any more once the late read has settled.
        wait_for("the late read settles", || !is_being_read(&pipe)).await;
        // One more trip through the same line and server, after anything the late read could start.
        assert_eq!(relay.turn(json!([["tools/list", {}]])).await, [touch_listed()]);
        // It dispatched nothing: the stuck call never reached the server, and only the sent one and the next
        // turn's touch did.
        assert_eq!(relay.called(), [sent, "touch".to_owned()]);
        held.relay.close().await;
    });
}
