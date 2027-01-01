//! `hook-runner-mcp-1943.test.ts`: one tool call to a real stdio MCP server process
//! (`call_hook_mcp_tool`). It starts in a fresh scratch directory with the short hook environment, is
//! asked for nothing before `confirm` allows it, is ended after every call, and a failure says truly
//! whether the tool was called.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, AbortSignal, Json, Promise, json};
use orrery_hooks::hook_runner::{
    HookMcpAnswer, HookMcpClient, HookMcpFailure, HookMcpToolOptions, HookMcpToolRequest, HookProcessSlots,
    call_hook_mcp_tool,
};
use orrery_js::json::parse;
use orrery_model::HookEventName;
use orrery_testkit::{TempWorkspace, local, repository, until};

fn node() -> String {
    let path = std::env::var_os("PATH").unwrap();
    let mut programs = std::env::split_paths(&path)
        .map(|directory| directory.join("node").with_extension(std::env::consts::EXE_EXTENSION));
    let node = programs.find(|node| node.is_file());
    let node = node.expect("the fixture is a program for Node: put `node` on the PATH");
    node.to_str().unwrap().to_owned()
}

/// One call to the fixture server, in a directory of the test's own.
struct Call {
    dir: TempWorkspace,
    slots: HookProcessSlots,
    /// How often the call asked whether it may still be made.
    asked: Rc<Cell<usize>>,
    ended: Rc<RefCell<Option<Promise<()>>>>,
}

type Answered = Result<HookMcpAnswer, HookMcpFailure>;

impl Call {
    fn new() -> Self {
        Call {
            dir: TempWorkspace::new(),
            slots: HookProcessSlots::new(1).unwrap(),
            asked: Rc::default(),
            ended: Rc::default(),
        }
    }

    fn request(&self, mode: &str) -> HookMcpToolRequest {
        let server = repository().join("packages/agents/test/fixtures/hook-runner/mcp-server.mjs");
        // Whole, with its drive: the server starts in a directory that may be on another.
        let server = std::path::absolute(server).unwrap();
        let log = self.dir.join("log.jsonl");
        HookMcpToolRequest {
            command: node(),
            args: [server.to_str().unwrap(), log.to_str().unwrap(), mode]
                .map(str::to_owned)
                .to_vec(),
            env: [("TOKEN".to_owned(), "given".to_owned())].into_iter().collect(),
            tool: "page".to_owned(),
            arguments: json!({ "run": "r1" }).as_object().unwrap().clone(),
            event: HookEventName::RunFinished,
            hook_id: "page".to_owned(),
            delivery_id: "hd_0123456789ABCDEFGHJKMNPQRS".to_owned(),
            run_id: Some("run_1".to_owned()),
        }
    }

    /// The call, which may be made the first `allowed` times it asks.
    fn options(&self, allowed: usize, signal: AbortSignal) -> HookMcpToolOptions {
        let (asked, ended) = (self.asked.clone(), self.ended.clone());
        HookMcpToolOptions {
            slots: self.slots.clone(),
            confirm: Rc::new(move || {
                asked.set(asked.get() + 1);
                asked.get() <= allowed
            }),
            signal,
            client_info: HookMcpClient {
                name: "orrery".to_owned(),
                version: "0".to_owned(),
            },
            on_started: Some(Box::new(move |end| _ = ended.replace(Some(end)))),
            scratch_root: Some(self.dir.path().to_str().unwrap().to_owned()),
            exit_grace: Some(Duration::from_millis(300)),
        }
    }

    async fn run(&self, mode: &str) -> Answered {
        let within = AbortSignal::timeout(Duration::from_secs(20));
        call_hook_mcp_tool(self.request(mode), self.options(usize::MAX, within)).await
    }

    /// Each thing the server saw.
    fn seen(&self) -> Vec<Json> {
        let log = std::fs::read_to_string(self.dir.join("log.jsonl")).unwrap_or_default();
        log.lines().map(|line| parse(line).unwrap()).collect()
    }

    fn called(&self) -> Vec<Json> {
        self.seen()
            .iter()
            .filter_map(|entry| entry.get("call").cloned())
            .collect()
    }

    /// After the call: the server's process, its scratch directory and its slot are all gone.
    async fn is_over(&self) {
        let ended = self.ended.take().expect("a server was started");
        ended.await;
        let start = &self.seen()[0];
        assert!(!orrery_sys::process::alive(start["started"].as_i64().unwrap()));
        assert!(!Path::new(start["cwd"].as_str().unwrap()).exists());
        assert_eq!(self.slots.running(), 0);
    }
}

fn not_sent(answer: &Answered) -> bool {
    matches!(answer, Err(HookMcpFailure::NotSent(_)))
}

#[test]
fn calls_the_tool_once_in_a_scratch_directory_and_the_hooks_environment_and_ends_the_server() {
    local(async {
        let call = Call::new();
        let answer = call.run("ok").await.unwrap();
        assert!(!answer.is_error && !answer.over_bound);
        assert_eq!(answer.content["content"][0]["type"], "text");
        call.is_over().await;
        assert_eq!(call.called(), [json!({ "name": "page", "arguments": { "run": "r1" } })]);
        let seen = call.seen();
        let env = &seen[0]["env"];
        let given = ["TOKEN", "ORRERY_HOOK_ID", "ORRERY_RUN_ID"].map(|name| env[name].as_str().unwrap());
        assert_eq!(given, ["given", "page", "run_1"]);
        // Cargo gives it to this process.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some() && env.get("CARGO_MANIFEST_DIR").is_none());
        // The server's own request is refused, not left hanging.
        assert!(seen.contains(&json!({ "refused": -32601 })));
    });
}

#[test]
fn a_tool_that_answers_with_an_error_or_refuses_is_an_error_without_a_protocol_errors_text() {
    local(async {
        for (mode, text) in [("error", true), ("refuse", false)] {
            let call = Call::new();
            let answer = call.run(mode).await.unwrap();
            assert!(answer.is_error, "{mode}");
            assert_eq!(!answer.content.is_null(), text, "{mode}");
            call.is_over().await;
        }
    });
}

#[test]
fn starts_nothing_when_confirm_refuses_and_calls_nothing_when_it_refuses_once_the_server_is_up() {
    local(async {
        let within = || AbortSignal::timeout(Duration::from_secs(20));
        let never = Call::new();
        let refused = call_hook_mcp_tool(never.request("ok"), never.options(0, within())).await;
        assert!(not_sent(&refused), "{refused:?}");
        assert!(never.seen().is_empty() && never.ended.borrow().is_none());
        assert_eq!(never.slots.running(), 0);

        let late = Call::new();
        let refused = call_hook_mcp_tool(late.request("ok"), late.options(1, within())).await;
        assert!(not_sent(&refused), "{refused:?}");
        late.is_over().await;
        assert_eq!((late.asked.get(), late.called().len()), (2, 0));
    });
}

#[test]
fn a_server_that_fails_before_the_call_was_not_called() {
    local(async {
        for mode in ["exit", "flood-first"] {
            let call = Call::new();
            let answer = call.run(mode).await;
            assert!(not_sent(&answer), "{mode}: {answer:?}");
            call.is_over().await;
            assert!(call.called().is_empty(), "{mode}");
        }
    });
}

#[test]
fn a_server_that_never_initializes_is_stopped_by_the_signal_not_called() {
    local(async {
        let call = Call::new();
        let within = AbortSignal::timeout(Duration::from_secs(1));
        let answer = call_hook_mcp_tool(call.request("silent"), call.options(usize::MAX, within)).await;
        assert!(not_sent(&answer), "{answer:?}");
        call.is_over().await;
    });
}

#[test]
fn a_server_that_dies_during_the_call_or_is_stopped_during_it_may_have_done_the_work() {
    local(async {
        let died = Call::new();
        let answer = died.run("die").await;
        assert_eq!(answer, Err(HookMcpFailure::Lost("the server ended")));
        died.is_over().await;

        let hung = Call::new();
        let stop = AbortController::new();
        let options = hung.options(usize::MAX, stop.signal());
        let answer = Promise::spawn(call_hook_mcp_tool(hung.request("hang"), options));
        until(|| hung.called().len() == 1).await;
        stop.abort_default();
        assert_eq!(answer.await, Err(HookMcpFailure::Lost("the call was stopped")));
        hung.is_over().await;
    });
}

#[test]
fn stops_reading_an_answer_over_the_bound() {
    local(async {
        let call = Call::new();
        let over = HookMcpAnswer {
            is_error: false,
            content: Json::Null,
            over_bound: true,
        };
        assert_eq!(call.run("flood").await, Ok(over));
        call.is_over().await;
    });
}

#[test]
fn ends_a_server_that_ignores_its_closed_input_and_a_sigterm() {
    local(async {
        let call = Call::new();
        call.run("stubborn").await.unwrap();
        call.is_over().await;
        assert!(cfg!(windows) || call.seen().contains(&json!({ "sigterm": true })));
    });
}

#[test]
fn a_program_that_cannot_start_was_not_called_and_gives_its_slot_back() {
    local(async {
        let call = Call::new();
        let request = HookMcpToolRequest {
            command: call.dir.join("missing").to_str().unwrap().to_owned(),
            ..call.request("ok")
        };
        let within = AbortSignal::timeout(Duration::from_secs(5));
        let answer = call_hook_mcp_tool(request, call.options(usize::MAX, within)).await;
        assert!(not_sent(&answer), "{answer:?}");
        assert_eq!(call.slots.running(), 0);
        assert_eq!(std::fs::read_dir(call.dir.path()).unwrap().count(), 0);
    });
}
