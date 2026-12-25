//! packages/agents/test/peer-tools-routes.test.ts: the peer tools on the two in-process routes
//! (#376), the Claude Agent SDK's `orrery` server (`mcp__orrery__peer_send`, …) and Codex
//! app-server's `orrery` dynamic tools. The same cases run on both, over the same handlers and the
//! peer service: the bound sender, no live turn, a bad argument, a stale generation. A Codex subagent
//! thread's call is refused.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, json, silent_logger};
use orrery_claude::adapter::SdkMcpServer;
use orrery_claude::orrery_tools::{OrreryPeerToolsOptions, OrreryTools, claude_sdk_orrery_server};
use orrery_claude::permission_bridge::{
    ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions,
};
use orrery_codex::codex_app_server_orrery_tools::{
    CODEX_ORRERY_NAMESPACE, CodexOrreryToolsOptions, CodexOrreryTurn, answer_codex_orrery_tool,
    codex_orrery_tool_specs, tool_refusals,
};
use orrery_contracts::agents::LocalMcpServer;
use orrery_core::peers::PeerCaller;
use orrery_guards::judged_lane::ReloadPolicy;
use orrery_guards::peer_tool_policy::PeerToolPolicyRefusal;
use orrery_guards::peer_tools::{PeerToolBinding, PeerToolRefusalCode, claude_sdk_peer_tool_name, peer_refusal};
use orrery_guards::permissions::PermissionEvalContext;
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, parse, to_value};
use orrery_mcp::{PeerToolsMcpServer, PeerToolsMcpServerOptions};
use orrery_model::permission::PermissionPolicy;
use orrery_model::{PeerAction, PeerDeliveredVia, PeerErrorCode, PeerToolName, PermissionDecision};
use orrery_peers::{PeerToolHandlerOptions, peer_tool_handlers};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use super::support::*;

struct Setup {
    peers: Peers,
    me: PeerCaller,
    other: PeerCaller,
    server: Rc<dyn LocalMcpServer>,
}

impl Setup {
    async fn new() -> Self {
        let peers = Peers::new();
        let (me, other) = (peers.join("me").await, peers.join("other").await);
        let binding = PeerToolBinding {
            scope_id: me.scope_id.clone(),
            participant_id: me.participant_id.clone(),
            generation: me.generation,
            run_id: ROOT.into(),
            step_run_id: "s".into(),
            delegation_id: "s".into(),
        };
        let server = PeerToolsMcpServer::new(PeerToolsMcpServerOptions {
            handlers: peer_tool_handlers(Rc::new(peers.service.clone()), PeerToolHandlerOptions::default()),
            binding: Rc::new(move || Some(binding.clone())),
            can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
            inbox_wait_max_ms: None,
        });
        Setup {
            peers,
            me,
            other,
            server: Rc::new(server),
        }
    }

    /// The names of the tools the server offers.
    fn offered(&self) -> Vec<Json> {
        self.server
            .tools()
            .iter()
            .map(|tool| tool.name.clone().into())
            .collect()
    }

    /// Who sent each message that waits for `other`.
    async fn senders(&self) -> Vec<String> {
        let batch = self.peers.claim(&self.other, PeerDeliveredVia::Tools).await;
        let senders = batch.messages.into_iter().map(|message| message.sender.participant_id);
        senders.collect()
    }
}

/// An answer's text, and whether it is an error.
type Answer = (String, bool);

fn refusal(text: &str) -> Answer {
    (text.to_owned(), true)
}

fn refused(code: PeerToolRefusalCode) -> Answer {
    refusal(&peer_refusal(code, None).text)
}

/// How a model's call reaches the peer tools.
#[async_trait(?Send)]
trait Route {
    /// A call made in the live turn, or after it.
    async fn call_in(&self, live: bool, tool: &str, args: Json) -> Answer;

    async fn call(&self, tool: &str, args: Json) -> Answer {
        self.call_in(true, tool, args).await
    }
}

type Open = fn(&Rc<dyn LocalMcpServer>, PermissionPolicy) -> Box<dyn Route>;

/// Runs one case on both routes.
fn on_each_route(case: impl AsyncFn(Open)) {
    let routes: [(&str, Open); 2] = [
        ("Claude Agent SDK", |server, policy| {
            Box::new(ClaudeRoute::new(server, policy))
        }),
        ("Codex app-server", |server, policy| {
            Box::new(CodexRoute::new(server, policy, "call_1"))
        }),
    ];
    for (name, open) in routes {
        println!("on the {name} route");
        local(case(open));
    }
}

fn policy(default: PermissionDecision, rules: Json) -> PermissionPolicy {
    PermissionPolicy {
        default,
        rules: from_value(rules).unwrap(),
        ..PermissionPolicy::default()
    }
}

fn open_policy() -> PermissionPolicy {
    policy(PermissionDecision::Allow, json!([]))
}

fn always(policy: PermissionPolicy) -> ReloadPolicy {
    Rc::new(move || {
        let policy = policy.clone();
        Box::pin(async { Ok(policy) })
    })
}

/// The Claude Agent SDK route: the test stands in for Claude, and asks as its MCP client does.
struct ClaudeRoute {
    live: Rc<Cell<bool>>,
    server: SdkMcpServer,
}

impl ClaudeRoute {
    fn new(server: &Rc<dyn LocalMcpServer>, policy: PermissionPolicy) -> Self {
        let live = Rc::new(Cell::new(true));
        let turn = ClaudeSdkLiveTurn {
            id: "turn-1".into(),
            signal: AbortSignal::never(),
            step: None,
        };
        let now = live.clone();
        let live_turn = Rc::new(move || now.get().then(|| turn.clone()));
        let mut bridge = ClaudeSdkPermissionBridgeOptions::new("claude", "sess", "/w", live_turn, silent_logger());
        bridge.load_policy = Some(always(policy));
        let peers = OrreryPeerToolsOptions {
            server: server.clone(),
            bridge: ClaudeSdkPermissionBridge::new(bridge),
        };
        let server = claude_sdk_orrery_server(OrreryTools {
            peers: Some(peers),
            ..OrreryTools::default()
        });
        ClaudeRoute { live, server }
    }
}

#[async_trait(?Send)]
impl Route for ClaudeRoute {
    async fn call_in(&self, live: bool, tool: &str, args: Json) -> Answer {
        self.live.set(live);
        let call = json!({ "name": tool, "arguments": args });
        let answer = self.server.tools.call(call, AbortSignal::never()).await.unwrap();
        let text = answer["content"][0]["text"].as_str().unwrap();
        (text.to_owned(), answer.get("isError") == Some(&json!(true)))
    }
}

/// The Codex app-server route: `item/tool/call` answered as the session would.
struct CodexRoute {
    server: Rc<dyn LocalMcpServer>,
    policy: PermissionPolicy,
    call_id: &'static str,
}

impl CodexRoute {
    fn new(server: &Rc<dyn LocalMcpServer>, policy: PermissionPolicy, call_id: &'static str) -> Self {
        CodexRoute {
            server: server.clone(),
            policy,
            call_id,
        }
    }

    fn options(&self, live: bool) -> CodexOrreryToolsOptions {
        CodexOrreryToolsOptions {
            session_id: "sess".into(),
            thread_id: Rc::new(|| "thr".into()),
            live_turn: Rc::new(move |id| {
                let turn = (id == "turn-1" && live).then(|| CodexOrreryTurn {
                    id: id.to_owned(),
                    signal: AbortSignal::never(),
                    live: Rc::new(move || live),
                    deliverables: Vec::new(),
                });
                Box::pin(async { turn })
            }),
            roots: vec!["/w".into()],
            protected_paths: None,
            host: Rc::new(LocalHost::new(orrery_model::LocalHost::new("local".to_owned()))),
            policy: always(self.policy.clone()),
            scope: PermissionEvalContext {
                workspace_cwd: Some("/w".into()),
                protected_paths: None,
            },
            ask_permission: None,
            judge_read: None,
            on_ask_failed: None,
            read: None,
            on_permission: None,
            emit: Rc::new(|_| {}),
            peers: Some(self.server.clone()),
            memory: None,
            logger: silent_logger(),
        }
    }
}

#[async_trait(?Send)]
impl Route for CodexRoute {
    async fn call_in(&self, live: bool, tool: &str, args: Json) -> Answer {
        let params = json!({
            "threadId": "thr",
            "turnId": "turn-1",
            "callId": self.call_id,
            "namespace": CODEX_ORRERY_NAMESPACE,
            "tool": tool,
            "arguments": args,
        });
        let answer = answer_codex_orrery_tool(Some(&self.options(live)), &params).await;
        let answer = to_value(&answer.unwrap());
        let items = answer["contentItems"].as_array().unwrap();
        let text = items.iter().map(|item| item["text"].as_str().unwrap_or_default());
        (text.collect(), answer["success"] == false)
    }
}

#[test]
fn sends_as_the_bound_participant_and_reads_framed_messages() {
    on_each_route(async |open| {
        let t = Setup::new().await;
        let route = open(&t.server, open_policy());
        let to = [&t.other.participant_id];
        let sent = route.call("peer_send", json!({ "to": to, "body": "hi" })).await;
        assert!(!sent.1, "{sent:?}");
        assert_eq!(t.senders().await, [t.me.participant_id.as_str()]);
        t.peers.send(&t.other, &[&t.me], "answer").await;
        let (read, _) = route.call("inbox_read", json!({})).await;
        let message = json!({ "body": "answer", "from": { "id": t.other.participant_id } });
        assert_includes(&parse(&read).unwrap(), json!({ "messages": [message] }));
    });
}

#[test]
fn refuses_outside_a_live_turn_and_a_malformed_or_forged_argument() {
    on_each_route(async |open| {
        let t = Setup::new().await;
        let route = open(&t.server, open_policy());
        let outside = route.call_in(false, "peers_list", json!({})).await;
        assert_eq!(outside, refused(PeerToolRefusalCode::NoTurn));
        let other = &t.other.participant_id;
        let forged = json!({ "to": [other], "body": "x", "from": other });
        let forged = route.call("peer_send", forged).await;
        assert_eq!(forged, refused(PeerToolRefusalCode::BadInput));
    });
}

#[test]
fn is_decided_by_orrerys_policy_as_orrery_peers_tool_the_grant_stands_in_for_the_default_only() {
    on_each_route(async |open| {
        let t = Setup::new().await;
        // A default that denies or asks does not decide Orrery's own tool.
        for fallback in [PermissionDecision::Deny, PermissionDecision::Ask] {
            let route = open(&t.server, policy(fallback, json!([])));
            let listed = route.call("peers_list", json!({})).await;
            assert!(!listed.1, "{fallback:?}: {listed:?}");
        }
        let ruled = async |decision: &str| {
            let named = json!({ "kind": "other", "titlePattern": "^orrery-peers: peers_list$" });
            let rules = json!([{ "match": named, "decision": decision }]);
            let route = open(&t.server, policy(PermissionDecision::Allow, rules));
            route.call("peers_list", json!({})).await
        };
        assert_eq!(ruled("deny").await, refusal(PeerToolPolicyRefusal::Denied.text()));
        // A rule that asks puts it to a person; here nobody can answer.
        assert_eq!(ruled("ask").await, refusal(PeerToolPolicyRefusal::NoAnswerer.text()));
    });
}

#[test]
fn refuses_a_session_whose_participant_moved_on() {
    on_each_route(async |open| {
        let t = Setup::new().await;
        t.peers.advance_generation(&t.me, "s2").await.unwrap();
        let route = open(&t.server, open_policy());
        let stale = PeerToolRefusalCode::Peer(PeerErrorCode::PeerStale);
        assert_eq!(route.call("inbox_read", json!({})).await, refused(stale));
    });
}

// ------------------------------------------------------------ route specifics

#[test]
fn derives_the_send_key_from_codexs_own_call_id_so_a_repeated_delivery_of_one_call_sends_once() {
    local(async {
        let t = Setup::new().await;
        let again = CodexRoute::new(&t.server, open_policy(), "call_same");
        let send = async || {
            let args = json!({ "to": [t.other.participant_id], "body": "once" });
            parse(&again.call("peer_send", args).await.0).unwrap()
        };
        let (first, second) = (send().await, send().await);
        let replayed = json!({ "message_id": first["message_id"], "replayed": true });
        assert_includes(&second, replayed);
        assert!(first["message_id"].is_string(), "{first}");
        assert_eq!(t.senders().await.len(), 1);
    });
}

#[test]
fn names_the_tools_mcp_orrery_tool_on_the_claude_agent_sdk_route() {
    local(async {
        let t = Setup::new().await;
        let claude = ClaudeRoute::new(&t.server, open_policy());
        let listed = claude.server.tools.list(None, AbortSignal::never()).await.unwrap();
        let names = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].clone());
        assert_eq!(names.collect::<Vec<_>>(), t.offered());
        assert_eq!(
            claude_sdk_peer_tool_name(PeerToolName::PeerSend),
            "mcp__orrery__peer_send"
        );
    });
}

#[test]
fn declares_the_peer_tools_in_codexs_orrery_namespace_and_refuses_a_subagent_threads_call() {
    local(async {
        let t = Setup::new().await;
        let specs = to_value(&codex_orrery_tool_specs(false, Some(&*t.server), None));
        let names = specs[0]["tools"].as_array().unwrap().iter();
        let names: Vec<Json> = names.map(|tool| tool["name"].clone()).collect();
        let own = ["update_plan", "report_deliverable"].map(Json::from);
        assert_eq!(names, [&own[..], &t.offered()].concat());
        let route = CodexRoute::new(&t.server, open_policy(), "call_1");
        let params = json!({
            "threadId": "subagent-thread",
            "turnId": "turn-1",
            "namespace": CODEX_ORRERY_NAMESPACE,
            "tool": "peers_list",
            "arguments": {},
        });
        let answer = answer_codex_orrery_tool(Some(&route.options(true)), &params).await;
        assert_includes(
            &answer.unwrap(),
            json!({ "success": false, "contentItems": [{ "text": tool_refusals::OTHER_THREAD }] }),
        );
    });
}
