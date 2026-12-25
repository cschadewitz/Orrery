//! Orrery's project memory tools on the two routes that answer them in process (#1815): the Claude
//! Agent SDK's `orrery` server and Codex app-server's `orrery` dynamic tools. The same cases run on
//! both, each through the route's own policy path (the Claude one through its permission bridge): the
//! opt-in stands in for the policy's default only, every call is recorded as `orrery-memory: <tool>`, a
//! refusal never reads like an empty search, and a call is bounded as on the relay.
//!
//! From packages/agents/test/memory-tools-in-process-1815.test.ts. Which tools a session is given is
//! tested in orrery-mcp (`tests/offered_memory_tools.rs`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, OrreryError, Promise, Result, silent_logger};
use orrery_claude::adapter::SdkMcpServer;
use orrery_claude::orrery_tools::{OrreryMemoryToolsOptions, OrreryTools, claude_sdk_orrery_server};
use orrery_claude::permission_bridge::{
    ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions,
};
use orrery_codex::codex_app_server_orrery_tools::{
    CODEX_ORRERY_NAMESPACE, CodexOrreryToolsOptions, CodexOrreryTurn, answer_codex_orrery_tool,
    codex_orrery_tool_specs, tool_refusals,
};
use orrery_contracts::agents::{
    AskPermission, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
    PermissionInfo,
};
use orrery_guards::judged_lane::ReloadPolicy;
use orrery_guards::peer_tool_policy::PeerToolPolicyRefusal;
use orrery_guards::permissions::PermissionEvalContext;
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, to_value};
use orrery_mcp::memory_tool_policy_refusal;
use orrery_model::PermissionDecision;
use orrery_model::permission::PermissionPolicy;
use orrery_testkit::{local, until};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const TITLE: &str = "orrery-memory: memory_search";
const NOTHING: &str = "no notes match";

fn policy(default: PermissionDecision, rules: Value) -> PermissionPolicy {
    PermissionPolicy {
        default,
        rules: from_value(rules).unwrap(),
        ..PermissionPolicy::default()
    }
}

fn rule(decision: &str) -> PermissionPolicy {
    let named = json!({ "kind": "other", "titlePattern": format!("^{TITLE}$") });
    policy(
        PermissionDecision::Allow,
        json!([{ "match": named, "decision": decision }]),
    )
}

type Answering = Box<dyn Fn(LocalMcpCallContext) -> LocalBoxFuture<'static, Result<LocalMcpToolResult>>>;

/// The engine's `orrery-memory` server, as a stand-in.
struct Memory {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
    timeout_ms: Option<u64>,
    answering: Answering,
    /// Each call: the tool, what it was given and the turn it was made in.
    calls: RefCell<Vec<(String, Value, Option<String>)>>,
}

#[async_trait(?Send)]
impl LocalMcpServer for Memory {
    fn name(&self) -> &str {
        &self.info.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    fn timeout_ms(&self) -> Option<u64> {
        self.timeout_ms
    }
    async fn call(
        &self,
        tool: &str,
        args: Value,
        _: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        let call = (tool.to_owned(), args, context.turn_id.clone());
        self.calls.borrow_mut().push(call);
        (self.answering)(context).await
    }
}

fn answering<F>(timeout_ms: Option<u64>, answer: impl Fn(LocalMcpCallContext) -> F + 'static) -> Rc<Memory>
where
    F: Future<Output = Result<LocalMcpToolResult>> + 'static,
{
    let tool = |name: &str| LocalMcpTool {
        name: name.to_owned(),
        description: name.to_owned(),
        input_schema: json!({ "type": "object" }).as_object().unwrap().clone(),
    };
    Rc::new(Memory {
        info: LocalMcpServerInfo {
            name: "orrery-memory".into(),
            version: "1".into(),
        },
        tools: ["memory_search", "memory_mark"].map(tool).into(),
        timeout_ms,
        answering: Box::new(move |context| Box::pin(answer(context))),
        calls: RefCell::default(),
    })
}

fn memory() -> Rc<Memory> {
    answering(None, |_| async { Ok(LocalMcpToolResult::text(NOTHING)) })
}

/// An answer's text, and whether it is an error.
type Answer = (String, bool);

fn nothing() -> Answer {
    (NOTHING.to_owned(), false)
}

fn error(text: &str) -> Answer {
    (text.to_owned(), true)
}

fn refused(why: PeerToolPolicyRefusal) -> Answer {
    error(memory_tool_policy_refusal(why))
}

/// What a route decided, and what it put to a person.
#[derive(Default)]
struct Seen {
    decisions: RefCell<Vec<(String, String)>>,
    asked: RefCell<Vec<Value>>,
}

impl Seen {
    fn decided(self: &Rc<Self>) -> Rc<dyn Fn(PermissionInfo)> {
        let seen = self.clone();
        Rc::new(move |info| seen.decisions.borrow_mut().push((info.title, info.decision)))
    }

    /// A person who gives this answer to everything.
    fn person(self: &Rc<Self>, answer: Option<&'static str>) -> Option<AskPermission> {
        let (seen, answer) = (self.clone(), answer?);
        Some(Rc::new(move |request, _, _| {
            let shown = to_value(&request)["toolCall"]["rawInput"].clone();
            seen.asked.borrow_mut().push(shown);
            Box::pin(async move { Ok(Some(answer.to_owned())) })
        }))
    }
}

struct Setup {
    server: Rc<Memory>,
    policy: Rc<RefCell<PermissionPolicy>>,
    seen: Rc<Seen>,
    turn: Rc<AbortController>,
    answer: Option<&'static str>,
}

impl Setup {
    fn load(&self) -> ReloadPolicy {
        let policy = self.policy.clone();
        Rc::new(move || {
            let policy = policy.borrow().clone();
            Box::pin(async { Ok(policy) })
        })
    }
}

/// How a model's call reaches the memory tools.
#[async_trait(?Send)]
trait Route {
    async fn call(&self, args: Value) -> Answer;
}

type Open = fn(&Setup) -> Rc<dyn Route>;

/// A route in a live turn, with what was seen of it.
struct Opened {
    route: Rc<dyn Route>,
    policy: Rc<RefCell<PermissionPolicy>>,
    seen: Rc<Seen>,
    turn: Rc<AbortController>,
}

fn opened(open: Open, server: &Rc<Memory>, policy: PermissionPolicy, answer: Option<&'static str>) -> Opened {
    let setup = Setup {
        server: server.clone(),
        policy: Rc::new(RefCell::new(policy)),
        seen: Rc::default(),
        turn: Rc::new(AbortController::new()),
        answer,
    };
    let route = open(&setup);
    let Setup { policy, seen, turn, .. } = setup;
    Opened {
        route,
        policy,
        seen,
        turn,
    }
}

impl Opened {
    async fn call(&self) -> Answer {
        self.route.call(json!({ "query": "x" })).await
    }

    #[track_caller]
    fn last_decided(&self, decision: &str) {
        let last = self.seen.decisions.borrow().last().cloned();
        assert_eq!(last, Some((TITLE.to_owned(), decision.to_owned())));
    }
}

/// Runs one case on both routes.
fn on_each_route(case: impl AsyncFn(Open)) {
    let routes: [(&str, Open); 2] = [
        ("Claude Agent SDK", |setup| Rc::new(ClaudeRoute(claude(setup)))),
        ("Codex app-server", |setup| Rc::new(codex(setup))),
    ];
    for (name, open) in routes {
        println!("on the {name} route");
        local(case(open));
    }
}

/// The Claude Agent SDK route: the test stands in for Claude, and asks as its MCP client does.
struct ClaudeRoute(SdkMcpServer);

fn claude(setup: &Setup) -> SdkMcpServer {
    let turn = setup.turn.signal();
    let live_turn = Rc::new(move || {
        (!turn.aborted()).then(|| ClaudeSdkLiveTurn {
            id: "turn-1".into(),
            signal: turn.clone(),
            step: None,
        })
    });
    let mut bridge = ClaudeSdkPermissionBridgeOptions::new("claude", "sess", "/w", live_turn, silent_logger());
    bridge.load_policy = Some(setup.load());
    bridge.on_permission = Some(setup.seen.decided());
    bridge.ask_permission = setup.seen.person(setup.answer);
    claude_sdk_orrery_server(OrreryTools {
        memory: Some(OrreryMemoryToolsOptions {
            server: setup.server.clone(),
            bridge: ClaudeSdkPermissionBridge::new(bridge),
            logger: silent_logger(),
        }),
        ..OrreryTools::default()
    })
}

#[async_trait(?Send)]
impl Route for ClaudeRoute {
    async fn call(&self, args: Value) -> Answer {
        let call = json!({ "name": "memory_search", "arguments": args });
        let answer = self.0.tools.call(call, AbortSignal::never()).await.unwrap();
        let text = answer["content"][0]["text"].as_str().unwrap();
        (text.to_owned(), answer.get("isError") == Some(&json!(true)))
    }
}

/// The Codex app-server route: `item/tool/call` answered as the session would.
struct CodexRoute(CodexOrreryToolsOptions);

fn codex(setup: &Setup) -> CodexRoute {
    let turn = setup.turn.signal();
    CodexRoute(CodexOrreryToolsOptions {
        session_id: "sess".into(),
        thread_id: Rc::new(|| "thr".into()),
        live_turn: Rc::new(move |id| {
            let signal = turn.clone();
            let live = (!turn.aborted()).then(|| CodexOrreryTurn {
                id: id.to_owned(),
                signal: signal.clone(),
                live: Rc::new(move || !signal.aborted()),
                deliverables: Vec::new(),
            });
            Box::pin(async { live })
        }),
        roots: vec!["/w".into()],
        protected_paths: None,
        host: Rc::new(LocalHost::new(orrery_model::LocalHost::new("local".to_owned()))),
        policy: setup.load(),
        scope: PermissionEvalContext {
            workspace_cwd: Some("/w".into()),
            protected_paths: None,
        },
        ask_permission: setup.seen.person(setup.answer),
        judge_read: None,
        on_ask_failed: None,
        read: None,
        on_permission: Some(setup.seen.decided()),
        emit: Rc::new(|_| {}),
        peers: None,
        memory: Some(setup.server.clone()),
        logger: silent_logger(),
    })
}

impl CodexRoute {
    async fn call_on(&self, thread: &str, args: Value) -> Answer {
        let params = json!({
            "threadId": thread,
            "turnId": "turn-1",
            "callId": "call_1",
            "namespace": CODEX_ORRERY_NAMESPACE,
            "tool": "memory_search",
            "arguments": args,
        });
        let answer = answer_codex_orrery_tool(Some(&self.0), &params).await;
        let answer = to_value(&answer.unwrap());
        let items = answer["contentItems"].as_array().unwrap();
        let text = items.iter().map(|item| item["text"].as_str().unwrap_or_default());
        (text.collect(), answer["success"] == false)
    }
}

#[async_trait(?Send)]
impl Route for CodexRoute {
    async fn call(&self, args: Value) -> Answer {
        self.call_on("thr", args).await
    }
}

#[test]
fn runs_under_a_default_that_asks_or_denies_asking_nobody_and_is_recorded_on_the_step() {
    on_each_route(async |open| {
        for fallback in [PermissionDecision::Ask, PermissionDecision::Deny] {
            let server = memory();
            let r = opened(open, &server, policy(fallback, json!([])), Some("allow"));
            let args = json!({ "query": "codename", "limit": 2 });
            assert_eq!(r.route.call(args.clone()).await, nothing());
            let call = ("memory_search".to_owned(), args, Some("turn-1".to_owned()));
            assert_eq!(*server.calls.borrow(), [call]);
            assert!(r.seen.asked.borrow().is_empty());
            assert_eq!(*r.seen.decisions.borrow(), [(TITLE.to_owned(), "orrery".to_owned())]);
        }
    });
}

#[test]
fn refuses_by_a_rule_that_denies_in_words_no_empty_search_uses_and_reads_the_rule_at_every_call() {
    on_each_route(async |open| {
        let server = memory();
        let r = opened(open, &server, rule("allow"), None);
        assert_eq!(r.call().await, nothing());
        r.policy.replace(rule("deny"));
        assert_eq!(r.call().await, refused(PeerToolPolicyRefusal::Denied));
        assert_eq!(server.calls.borrow().len(), 1);
        r.last_decided("orrery:denied");
    });
}

#[test]
fn puts_a_call_to_a_person_by_a_rule_that_asks_showing_what_is_asked() {
    on_each_route(async |open| {
        let allowed = opened(open, &memory(), rule("ask"), Some("allow"));
        let args = json!({ "query": "codename" });
        assert_eq!(allowed.route.call(args.clone()).await, nothing());
        assert_eq!(*allowed.seen.asked.borrow(), [args]);
        let no = memory();
        let declined = opened(open, &no, rule("ask"), Some("reject"));
        assert_eq!(declined.call().await, refused(PeerToolPolicyRefusal::Declined));
        let nobody = opened(open, &no, rule("ask"), None);
        assert_eq!(nobody.call().await, refused(PeerToolPolicyRefusal::NoAnswerer));
        assert!(no.calls.borrow().is_empty());
    });
}

#[test]
fn refuses_outside_a_live_turn_and_ends_a_call_with_its_turn() {
    on_each_route(async |open| {
        let server = answering(None, |_| std::future::pending());
        let r = opened(open, &server, rule("allow"), None);
        let route = r.route.clone();
        let pending = Promise::spawn(async move { route.call(json!({ "query": "x" })).await });
        until(|| !server.calls.borrow().is_empty()).await;
        r.turn.abort_default();
        let cancelled = "memory_search did not answer: the request was cancelled";
        assert_eq!(pending.await, error(cancelled));
        assert_eq!(r.call().await, refused(PeerToolPolicyRefusal::NoTurn));
        assert_eq!(server.calls.borrow().len(), 1);
        r.last_decided("orrery:no-turn");
    });
}

#[test]
fn answers_a_tool_error_for_a_search_that_fails_or_runs_past_the_servers_deadline() {
    on_each_route(async |open| {
        let failing = answering(None, |_| async {
            Err(OrreryError::plain("/home/me/.orrery/memory is broken"))
        });
        let broken = opened(open, &failing, rule("allow"), None);
        let failed = "memory_search did not answer: the request failed";
        assert_eq!(broken.call().await, error(failed));
        let slow = answering(Some(20), |_| std::future::pending());
        let late = opened(open, &slow, rule("allow"), None);
        let passed = "memory_search did not answer: the request's deadline passed";
        assert_eq!(late.call().await, error(passed));
    });
}

#[test]
fn waits_past_the_deadline_for_a_write_already_landing_and_tells_what_it_did() {
    on_each_route(async |open| {
        let writing = answering(Some(20), |context| async move {
            context.committing.unwrap()()?;
            tokio::time::sleep(Duration::from_millis(80)).await;
            Ok(LocalMcpToolResult::text("marked"))
        });
        let r = opened(open, &writing, rule("allow"), None);
        assert_eq!(r.call().await, ("marked".to_owned(), false));
    });
}

// ------------------------------------------------------------ route specifics

fn setup(server: &Rc<Memory>) -> Setup {
    Setup {
        server: server.clone(),
        policy: Rc::new(RefCell::new(rule("allow"))),
        seen: Rc::default(),
        turn: Rc::new(AbortController::new()),
        answer: None,
    }
}

#[test]
fn lists_the_tools_to_claude_so_they_are_never_deferred_behind_its_tool_search() {
    local(async {
        let server = claude(&setup(&memory()));
        let listed = server.tools.list(None, AbortSignal::never()).await.unwrap();
        let tools = listed["tools"].as_array().unwrap().iter();
        let tools: Vec<_> = tools
            .map(|tool| (tool["name"].as_str().unwrap(), &tool["_meta"]["anthropic/alwaysLoad"]))
            .collect();
        assert_eq!(tools, [("memory_search", &json!(true)), ("memory_mark", &json!(true))]);
    });
}

#[test]
fn declares_them_to_codex_and_refuses_a_subagent_threads_call_and_one_this_session_is_not_offered() {
    local(async {
        let server = memory();
        let specs = to_value(&codex_orrery_tool_specs(false, None, Some(&*server)));
        let names = specs[0]["tools"].as_array().unwrap().iter();
        let names: Vec<&str> = names.map(|tool| tool["name"].as_str().unwrap()).collect();
        let declared = ["update_plan", "report_deliverable", "memory_search", "memory_mark"];
        assert_eq!(names, declared);
        let mut route = codex(&setup(&server));
        let subagent = route.call_on("subagent", json!({})).await;
        assert_eq!(subagent, error(tool_refusals::OTHER_THREAD));
        route.0.memory = None;
        assert_eq!(route.call(json!({})).await, error(tool_refusals::MEMORY_OFF));
        assert!(server.calls.borrow().is_empty());
    });
}
