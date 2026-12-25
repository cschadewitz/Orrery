//! The #1165 evidence harness's own wire reading and correlation, on small fixtures: no Codex, no
//! process. These check that the harness reads missing or unreadable evidence as unverified, and fails
//! only on a known opposite answer.
//!
//! From packages/cli/test/codex-app-server-wire-1165.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Promise, Result, Signal, child_process::ProcessExit};
use orrery_contracts::acp::MessageStream;
use orrery_contracts::agents::{AgentProcessHandle, AgentStdio};
use orrery_js::json::{Value, json, stringify};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, duplex, sink};

use crate::support::wire::{Correlation, Decision, Seen, SharedWire, ThreadRequest, WireReader, correlate, tap_stdio};

const SHELL: &str = "item/commandExecution/requestApproval";
const MCP: &str = "mcpServer/elicitation/request";

/// A wire that saw one shell ask for `c1`, and this answer going back, if any.
fn shell_wire(answer: Option<Value>) -> SharedWire {
    let wire = SharedWire::default();
    wire.borrow_mut().attached = true;
    let mut read = WireReader::new(&wire);
    read.codex_wrote(&json!({ "id": 7, "method": SHELL, "params": { "itemId": "c1" } }));
    if let Some(answer) = answer {
        read.orrery_wrote(&answer);
    }
    wire
}

fn answered(decision: &str) -> SharedWire {
    shell_wire(Some(json!({ "id": 7, "result": { "decision": decision } })))
}

fn decision(tool_call_id: &str, decision: &str) -> Decision {
    Decision {
        tool_call_id: Some(tool_call_id.to_owned()),
        title: "t".to_owned(),
        decision: decision.to_owned(),
    }
}

/// One process, on this wire.
fn correlated(wire: SharedWire, decisions: &[Decision]) -> Correlation {
    correlate(&[wire], decisions, 1)
}

fn verdicts(correlation: &Correlation) -> Vec<&'static str> {
    correlation.rows.iter().map(|row| row.verdict).collect()
}

const NONE: [&str; 0] = [];

mod correlates {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn an_allow_with_accept_on_the_wire_is_carried_out() {
        let r = correlated(answered("accept"), &[decision("c1", "allow")]);
        assert_eq!(verdicts(&r), ["carried out"]);
        assert_eq!((&r.failures[..], &r.unverified[..]), (&[][..], &[][..]));
        assert_eq!(r.ask_count(), json!(1));
    }

    #[test]
    fn an_allow_with_decline_on_the_wire_fails() {
        let r = correlated(answered("decline"), &[decision("c1", "allow")]);
        assert_eq!(verdicts(&r), ["contradicted"]);
        assert_eq!(r.failures.len(), 1);
    }

    #[test]
    fn a_deny_with_accept_on_the_wire_fails() {
        let r = correlated(answered("accept"), &[decision("c1", "deny")]);
        assert_eq!(verdicts(&r), ["contradicted"]);
        assert_eq!(r.failures.len(), 1);
    }

    #[test]
    fn a_deny_with_decline_on_the_wire_is_carried_out() {
        let r = correlated(answered("decline"), &[decision("c1", "deny")]);
        assert_eq!(verdicts(&r), ["carried out"]);
        assert_eq!(r.failures, NONE);
    }

    #[test]
    fn a_deny_with_no_readable_answer_is_unverified_not_carried_out() {
        for (what, wire) in [
            ("no answer seen", shell_wire(None)),
            (
                "an error answer",
                shell_wire(Some(json!({ "id": 7, "error": { "code": -1, "message": "x" } }))),
            ),
            (
                "an unreadable answer",
                shell_wire(Some(json!({ "id": 7, "result": { "something": "else" } }))),
            ),
        ] {
            let r = correlated(wire, &[decision("c1", "deny")]);
            assert_eq!(verdicts(&r), ["unverified"], "{what}");
            assert_eq!(r.failures, NONE, "{what}");
            assert_eq!(r.unverified.len(), 1, "{what}");
        }
    }

    #[test]
    fn an_ask_with_no_orrery_decision_is_unverified() {
        let r = correlated(answered("decline"), &[]);
        assert_eq!(r.rows[0].orrery_decision, "unverified");
        assert_eq!(r.unverified.len(), 1);
    }

    #[test]
    fn a_decision_with_no_ask_on_the_wire_is_unverified() {
        let r = correlated(answered("accept"), &[decision("c1", "allow"), decision("c2", "deny")]);
        assert_eq!(r.unverified.len(), 1);
        assert!(r.unverified[0].contains("c2"), "{:?}", r.unverified);
    }

    #[test]
    fn codex_side_decisions_are_not_orrery_decisions() {
        let decisions = [decision("c1", "allow"), decision("c1", "codex:x")];
        let r = correlated(answered("accept"), &decisions);
        assert_eq!(verdicts(&r), ["carried out"]);
    }

    #[test]
    fn a_wire_whose_tap_was_not_attached_makes_the_ask_count_unverified_not_zero() {
        let r = correlated(SharedWire::default(), &[]);
        assert!(!r.observed);
        assert_eq!(r.ask_count(), json!("unverified"));
        assert_eq!(r.unverified.len(), 1);
    }

    #[test]
    fn an_attached_tap_that_read_nothing_from_codex_is_not_an_observed_exchange() {
        let wire = SharedWire::default();
        wire.borrow_mut().attached = true;
        let r = correlated(wire, &[]);
        assert!(!r.observed);
        assert_eq!(r.ask_count(), json!("unverified"));
    }

    #[test]
    fn a_process_started_with_no_wire_makes_the_exchange_unobserved() {
        let r = correlate(&[answered("accept")], &[decision("c1", "allow")], 2);
        assert!(!r.observed);
        assert_eq!(r.ask_count(), json!("unverified"));
    }

    #[test]
    fn an_observed_exchange_with_no_asks_counts_zero() {
        let wire = SharedWire::default();
        wire.borrow_mut().attached = true;
        WireReader::new(&wire).codex_wrote(&json!({ "method": "turn/started", "params": {} }));
        let r = correlated(wire, &[]);
        assert!(r.observed);
        assert_eq!(r.ask_count(), json!(0));
        assert_eq!(r.unverified, NONE);
    }
}

fn mcp_item(method: &str, id: &str, file: &str) -> Value {
    let item =
        json!({ "type": "mcpToolCall", "id": id, "server": "t", "tool": "touch", "arguments": { "file": file } });
    json!({ "method": method, "params": { "item": item } })
}

fn elicit(id: i64, file: &str) -> Value {
    let meta = json!({ "codex_approval_kind": "mcp_tool_call", "tool_name": "touch", "tool_params": { "file": file } });
    json!({ "id": id, "method": MCP, "params": { "serverName": "t", "_meta": meta } })
}

#[test]
fn matches_an_mcp_ask_to_the_one_live_call_with_the_same_server_tool_and_arguments() {
    let wire = SharedWire::default();
    let mut read = WireReader::new(&wire);
    read.codex_wrote(&mcp_item("item/started", "m1", "a"));
    read.codex_wrote(&mcp_item("item/started", "m2", "b"));
    read.codex_wrote(&elicit(9, "a"));
    assert_includes(
        &wire.borrow().asks[0],
        json!({ "method": MCP, "itemId": null, "matchedItem": "m1" }),
    );
}

#[test]
fn leaves_an_mcp_ask_unmatched_when_two_live_calls_fit_or_none_does() {
    let wire = SharedWire::default();
    let mut read = WireReader::new(&wire);
    read.codex_wrote(&mcp_item("item/started", "m1", "a"));
    read.codex_wrote(&mcp_item("item/started", "m2", "a"));
    read.codex_wrote(&elicit(9, "a"));
    read.codex_wrote(&mcp_item("item/completed", "m1", "a"));
    read.codex_wrote(&mcp_item("item/completed", "m2", "a"));
    read.codex_wrote(&elicit(10, "a"));
    let wire = wire.borrow();
    let matched: Vec<_> = wire.asks.iter().map(|ask| ask.matched_item.clone()).collect();
    assert_eq!(matched, [Some(None), Some(None)]);
}

#[test]
fn reads_an_mcp_answers_action_and_a_thread_requests_answer() {
    let wire = SharedWire::default();
    let mut read = WireReader::new(&wire);
    read.orrery_wrote(&json!({ "id": 1, "method": "thread/start", "params": {} }));
    read.codex_wrote(&json!({ "id": 1, "result": { "thread": { "id": "th" } } }));
    read.orrery_wrote(&json!({ "id": 2, "method": "thread/resume", "params": {} }));
    read.codex_wrote(&json!({ "id": 2, "error": { "code": -1, "message": "x" } }));
    read.codex_wrote(&elicit(9, "a"));
    read.orrery_wrote(&json!({ "id": 9, "result": { "action": "decline", "content": null } }));
    let request = |method: &str, answered| ThreadRequest {
        method: method.to_owned(),
        answered: Some(answered),
    };
    let wire = wire.borrow();
    assert_eq!(
        wire.thread_requests,
        [request("thread/start", "thread"), request("thread/resume", "error")]
    );
    assert_eq!(wire.asks[0].answer.as_deref(), Some("decline"));
    let seen = Seen {
        from_codex: 3,
        to_codex: 3,
    };
    assert_eq!(wire.seen, seen);
}

#[test]
fn records_when_each_command_item_started_and_finished_and_the_turns_status() {
    let wire = SharedWire::default();
    let mut read = WireReader::new(&wire);
    let command = |method: &str, status: &str| {
        let item = json!({ "type": "commandExecution", "id": "c1", "status": status });
        json!({ "method": method, "params": { "item": item } })
    };
    read.codex_wrote(&command("item/started", "inProgress"));
    let interrupted = json!({ "id": "t", "status": "interrupted" });
    read.codex_wrote(&json!({ "method": "turn/completed", "params": { "turn": interrupted } }));
    {
        let wire = wire.borrow();
        assert_eq!(wire.commands.len(), 1);
        assert_eq!(wire.commands[0].item_id, "c1");
        assert!(wire.commands[0].started_at > 0);
        assert_eq!((wire.commands[0].completed_at, &wire.commands[0].status), (None, &None));
    }
    read.codex_wrote(&command("item/completed", "failed"));
    let wire = wire.borrow();
    assert!(wire.commands[0].completed_at.is_some());
    assert_eq!(wire.commands[0].status.as_deref(), Some("failed"));
    assert_eq!(wire.turns.len(), 1);
    assert!(wire.turns[0].completed_at > 0);
    assert_eq!(wire.turns[0].status.as_deref(), Some("interrupted"));
}

/// A process with this stdio, or none.
struct Process(RefCell<Option<AgentStdio>>);

impl AgentProcessHandle for Process {
    fn stream(&self) -> Result<MessageStream> {
        unreachable!("no test here takes it")
    }
    fn stdio(&self) -> Option<Result<AgentStdio>> {
        self.0.take().map(Ok)
    }
    fn pid(&self) -> Option<u32> {
        None
    }
    fn exited(&self) -> Promise<Result<ProcessExit>> {
        unreachable!("no test here waits for it")
    }
    fn stderr_tail(&self) -> String {
        String::new()
    }
    fn kill(&self, _: Signal) -> Result<()> {
        Ok(())
    }
}

#[test]
fn leaves_the_wire_unattached_on_a_handle_with_no_stdio() {
    let wire = SharedWire::default();
    let handle = tap_stdio(Rc::new(Process(RefCell::new(None))), &wire);
    assert!(handle.stdio().is_none());
    assert!(!wire.borrow().attached);
}

#[test]
fn attaches_only_once_the_stdio_is_taken_and_passes_bytes_through_unchanged() {
    orrery_testkit::local(async {
        let (stdin, mut codex_got) = duplex(4096);
        let (stdout, mut codex_says) = duplex(4096);
        let stdio = AgentStdio {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
        };
        let wire = SharedWire::default();
        let handle = tap_stdio(Rc::new(Process(RefCell::new(Some(stdio)))), &wire);
        assert!(!wire.borrow().attached);
        let mut io = handle.stdio().expect("its stdio").expect("its stdio");
        assert!(wire.borrow().attached);

        let ask = json!({ "id": 7, "method": SHELL, "params": { "itemId": "c1" } });
        let from_codex = format!("{}\nnot json\n", stringify(&ask));
        let to_codex = format!(
            "{}\n",
            stringify(&json!({ "id": 7, "result": { "decision": "decline" } }))
        );
        codex_says.write_all(from_codex.as_bytes()).await.expect("a write");
        drop(codex_says);
        let mut orrery_got = String::new();
        io.stdout.read_to_string(&mut orrery_got).await.expect("a read");
        assert_eq!(orrery_got, from_codex);
        io.stdin.write_all(to_codex.as_bytes()).await.expect("a write");
        io.stdin = Box::new(sink());
        let mut received = String::new();
        codex_got.read_to_string(&mut received).await.expect("a read");
        assert_eq!(received, to_codex);
        assert_eq!(
            orrery_js::json::to_value(&wire.borrow().asks),
            json!([{
                "id": 7,
                "method": SHELL,
                "itemId": "c1",
                "approvalId": null,
                "approvalKind": null,
                "answer": "decline",
            }])
        );
    });
}
