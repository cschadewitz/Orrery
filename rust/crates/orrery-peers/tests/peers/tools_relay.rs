//! packages/engine/test/peer-tools-relay.test.ts: the `orrery-peers` server over the ACP relay
//! (#376). A scripted agent that offers MCP over ACP gets the peer tools and drives them against the
//! peer service; one without it gets none and is checkpoint-only; a session whose participant moved
//! on fails closed; `inbox_wait` times out as an answer and ends with the turn.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{AbortController, AbortSignal, Json, Result, json};
use orrery_contracts::agents::{
    AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
    OpenSessionOptions, PromptOptions, RelayLocalOnly,
};
use orrery_core::peers::{PeerCaller, PeerLimits, PeerMessageFilter, PeerSendInput, PeerService};
use orrery_guards::peer_tools::{PeerToolBinding, PeerToolRefusalCode, peer_refusal};
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, parse};
use orrery_model::{
    PeerAction, PeerDeliveredVia, PeerDeliveryMode, PeerDeliveryState, PeerErrorCode, PeerMessageKind, PeerPresence,
    PeerToolName,
};
use orrery_peers::{PeerSessionTools, PeerSessionToolsOptions, PeerStepSeat, peer_delivery_mode, peer_session_tools};
use orrery_testkit::{ScriptedAgent, ScriptedAgents, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use super::support::*;

const EVERY: [PeerAction; 3] = [PeerAction::Discover, PeerAction::Send, PeerAction::Receive];
const RECEIVE: [PeerAction; 1] = [PeerAction::Receive];
const STALE: PeerToolRefusalCode = PeerToolRefusalCode::Peer(PeerErrorCode::PeerStale);

/// What `agent`'s session in `dir` opens with, on this machine.
pub fn session_options(agent: &ScriptedAgent, dir: &TempWorkspace) -> OpenSessionOptions {
    let here = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
    OpenSessionOptions::new(ScriptedAgents::on(here), agent.spec(), dir.path().to_str().unwrap())
}

fn seat_of(caller: &PeerCaller) -> PeerStepSeat {
    PeerStepSeat {
        binding: PeerToolBinding {
            scope_id: caller.scope_id.clone(),
            participant_id: caller.participant_id.clone(),
            generation: caller.generation,
            run_id: ROOT.into(),
            step_run_id: "step_alice".into(),
            delegation_id: "step_alice".into(),
        },
        can: EVERY.to_vec(),
        steer: false,
    }
}

struct Setup {
    dir: TempWorkspace,
    peers: Peers,
    alice: PeerCaller,
    bob: PeerCaller,
}

impl Setup {
    async fn new() -> Self {
        Self::over(Peers::new()).await
    }

    async fn over(peers: Peers) -> Self {
        Setup {
            dir: TempWorkspace::new(),
            alice: peers.join("alice").await,
            bob: peers.join("bob").await,
            peers,
        }
    }

    /// What Alice's session is given, with this grant.
    fn options(&self, can: &[PeerAction]) -> PeerSessionToolsOptions {
        let seat = seat_of(&self.alice);
        PeerSessionToolsOptions {
            service: Rc::new(self.peers.service.clone()),
            seat: Rc::new(move || Some(seat.clone())),
            can: can.to_vec(),
            limits: PeerLimits::DEFAULTS,
            steer_available: None,
            on_call: None,
            enrolled: None,
        }
    }

    fn tools(&self, can: &[PeerAction]) -> Rc<PeerSessionTools> {
        Rc::new(peer_session_tools(self.options(can)))
    }

    async fn open(&self, playbook: Json, server: Rc<dyn LocalMcpServer>) -> Rc<dyn AgentSession> {
        self.open_with(playbook, server, |_| {}).await
    }

    async fn open_with(
        &self,
        mut playbook: Json,
        server: Rc<dyn LocalMcpServer>,
        change: impl FnOnce(&mut OpenSessionOptions),
    ) -> Rc<dyn AgentSession> {
        // Every value here is synthetic, so the trace keeps the calls' arguments and answers.
        playbook["mcpTrace"] = "full".into();
        let agent = ScriptedAgent {
            prompt_log: Some(self.dir.join("prompts.jsonl")),
            session_log: Some(self.dir.join("sessions.jsonl")),
            ..ScriptedAgent::new(playbook)
        };
        let mut options = session_options(&agent, &self.dir);
        options.local_mcp_servers = Some(vec![server]);
        options.relay_local_only = Some(accepted(true));
        change(&mut options);
        open_acp_session(options).await.unwrap()
    }

    /// Alice's participant moves on to another attempt of its step; its new generation.
    async fn advance_alice(&self) -> i64 {
        let advanced = self.peers.advance_generation(&self.alice, "step_alice_2").await;
        advanced.unwrap().generation
    }

    /// The tool calls the agent made, with what came of each.
    fn calls(&self) -> Vec<Json> {
        let log = self.dir.read("prompts.jsonl");
        let lines = log.lines().map(|line| parse(line).unwrap());
        lines
            .filter_map(|mut line| line.get_mut("mcpCall").map(Json::take))
            .collect()
    }

    /// The servers the first `session/new` named.
    fn declared(&self) -> Json {
        let log = self.dir.read("sessions.jsonl");
        parse(log.lines().next().unwrap()).unwrap()["mcpServers"].take()
    }
}

/// `relayLocalOnly` for `orrery-peers`, which takes the agent or does not.
fn accepted(accept: bool) -> RelayLocalOnly {
    RelayLocalOnly {
        servers: vec!["orrery-peers".to_owned()],
        agent: Rc::new(move |_| accept),
        stdio_fallback: false,
        stdio_fallback_confirm_ms: None,
    }
}

/// An agent that offers MCP over ACP and makes these calls in its first turn.
fn turn(calls: Json) -> Json {
    json!({ "mcpOverAcp": true, "turnCalls": [calls] })
}

async fn prompt(session: &Rc<dyn AgentSession>, text: &str) {
    session.prompt(text.into(), PromptOptions::default()).await.unwrap();
}

fn served(session: &Rc<dyn AgentSession>) -> Vec<String> {
    session.served_local_mcp_servers().unwrap()
}

fn mode(session: &Rc<dyn AgentSession>) -> PeerDeliveryMode {
    peer_delivery_mode(&**session, &RECEIVE, false)
}

/// Each call's tool, and whether its answer is an error.
fn outcomes(calls: &[Json]) -> Vec<(&str, bool)> {
    let calls = calls.iter();
    calls
        .map(|call| (call["tool"].as_str().unwrap(), call["isError"] == true))
        .collect()
}

/// The text of each call's answer; every one is an error.
fn refusals(calls: &[Json]) -> Vec<&str> {
    assert!(calls.iter().all(|call| call["isError"] == true), "{calls:?}");
    calls.iter().map(|call| call["text"].as_str().unwrap()).collect()
}

fn text_of(code: PeerToolRefusalCode) -> String {
    peer_refusal(code, None).text
}

#[test]
fn lists_sends_reads_and_acknowledges_as_the_bound_participant() {
    local(async {
        let t = Setup::new().await;
        let question = |input: &mut PeerSendInput| input.kind = Some(PeerMessageKind::Question);
        let to = [&t.alice];
        let asked = t.peers.try_send(&t.bob, &to, "what is the schema?", question);
        asked.await.unwrap();
        let recorded = Rc::new(RefCell::new(Vec::new()));
        let mut options = t.options(&EVERY);
        options.on_call = Some({
            let recorded = recorded.clone();
            Rc::new(move |record| recorded.borrow_mut().push(record.clone()))
        });
        let calls = json!([
            { "tool": "peers_list" },
            { "tool": "peer_send", "arguments": { "to": ["{peer:bob}"], "body": "hello" } },
            { "tool": "inbox_read" },
            { "tool": "inbox_ack", "arguments": { "message_ids": "{received}", "receipt": "{receipt}" } },
        ]);
        let session = t.open(turn(calls), Rc::new(peer_session_tools(options))).await;
        assert_eq!(served(&session), ["orrery-peers"]);
        assert_eq!(mode(&session), PeerDeliveryMode::Tools);
        prompt(&session, "work").await;
        let log = t.calls();
        assert_eq!(
            outcomes(&log),
            [
                ("peers_list", false),
                ("peer_send", false),
                ("inbox_read", false),
                ("inbox_ack", false),
            ]
        );
        let from_bob = json!([{ "from": { "id": t.bob.participant_id }, "body": "what is the schema?" }]);
        assert_includes(&log[2]["json"]["messages"], from_bob);
        // Bob got the message from Alice, as the engine bound her: nothing in the call named a sender.
        let to_bob = t.peers.claim(&t.bob, PeerDeliveredVia::Tools).await.messages;
        let to_bob: Vec<_> = (to_bob.iter())
            .map(|message| (&message.sender.participant_id, message.body.as_str()))
            .collect();
        assert_eq!(to_bob, [(&t.alice.participant_id, "hello")]);
        let acknowledged = PeerMessageFilter {
            participant_id: Some(t.alice.participant_id.clone()),
            state: Some(PeerDeliveryState::Acknowledged),
            ..PeerMessageFilter::default()
        };
        let page = t.peers.service.messages(&scope_id(), acknowledged).await.unwrap();
        assert_eq!(page.items.len(), 1);
        let recorded = recorded.take();
        assert!(
            recorded.iter().any(|record| record.tool == PeerToolName::PeerSend
                && record.refused.is_none()
                && record.participant_id.as_ref() == Some(&t.alice.participant_id)),
            "{recorded:?}"
        );
        session.close().await.unwrap();
    });
}

#[test]
fn does_not_hand_the_tools_to_an_agent_without_mcp_over_acp_it_is_checkpoint_only() {
    local(async {
        let t = Setup::new().await;
        let calls = json!({ "turnCalls": [[{ "tool": "inbox_read" }]] });
        let session = t.open(calls, t.tools(&RECEIVE)).await;
        assert_eq!(served(&session), [""; 0]);
        assert_eq!(mode(&session), PeerDeliveryMode::Checkpoint);
        prompt(&session, "work").await;
        assert_includes(&t.calls(), json!([{ "tool": "inbox_read", "error": "not-declared" }]));
        session.close().await.unwrap();
    });
}

#[test]
fn lists_only_what_the_node_grants_and_refuses_a_tool_outside_it() {
    local(async {
        let tools = Setup::new().await.tools(&RECEIVE);
        let names: Vec<_> = tools.tools().iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["inbox_read", "inbox_wait", "inbox_ack"]);
        let context = LocalMcpCallContext::default();
        let refused = tools.call("peer_send", json!({}), AbortSignal::never(), context).await;
        assert_eq!(refused.unwrap().is_error, Some(true));
    });
}

#[test]
fn fails_closed_for_a_session_whose_participant_moved_to_a_newer_generation() {
    local(async {
        let t = Setup::new().await;
        let tools = t.tools(&EVERY);
        t.advance_alice().await;
        let calls = json!([{ "tool": "inbox_read" }, { "tool": "peers_list" }]);
        let session = t.open(turn(calls), tools).await;
        prompt(&session, "work").await;
        assert_eq!(refusals(&t.calls()), [text_of(STALE), text_of(STALE)]);
        session.close().await.unwrap();
    });
}

#[test]
fn keeps_a_session_on_the_generation_it_was_enrolled_with_when_the_live_seat_has_moved_on() {
    local(async {
        let t = Setup::new().await;
        let current = Rc::new(RefCell::new(t.alice.clone()));
        let mut options = t.options(&EVERY);
        options.seat = {
            let current = current.clone();
            Rc::new(move || Some(seat_of(&current.borrow())))
        };
        let tools = Rc::new(peer_session_tools(options));
        // The seat now names the replacement generation; the old session must not take it.
        let next = t.advance_alice().await;
        current.borrow_mut().generation = next;
        let session = t.open(turn(json!([{ "tool": "peers_list" }])), tools).await;
        prompt(&session, "work").await;
        assert_eq!(refusals(&t.calls()), [text_of(STALE)]);
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_every_tool_for_a_session_that_is_not_a_participant() {
    local(async {
        let t = Setup::new().await;
        let mut options = t.options(&[PeerAction::Discover]);
        options.seat = Rc::new(|| None);
        let calls = turn(json!([{ "tool": "peers_list" }]));
        let session = t.open(calls, Rc::new(peer_session_tools(options))).await;
        prompt(&session, "work").await;
        assert_eq!(refusals(&t.calls()), [text_of(PeerToolRefusalCode::NotParticipant)]);
        session.close().await.unwrap();
    });
}

/// The session's tools, with what each call answered, whoever still listens.
struct Heard {
    tools: Rc<PeerSessionTools>,
    answers: RefCell<Vec<Json>>,
}

#[async_trait(?Send)]
impl LocalMcpServer for Heard {
    fn name(&self) -> &str {
        self.tools.name()
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        self.tools.server_info()
    }
    fn tools(&self) -> &[LocalMcpTool] {
        self.tools.tools()
    }
    fn timeout_ms(&self) -> Option<u64> {
        self.tools.timeout_ms()
    }
    async fn call(
        &self,
        tool: &str,
        args: Json,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        let answer = self.tools.call(tool, args, signal, context).await?;
        let said = parse(answer.content[0].text()).unwrap();
        self.answers.borrow_mut().push(said);
        Ok(answer)
    }
}

#[test]
fn answers_a_wait_that_times_out_with_timeout_and_one_that_ends_with_the_turn_with_cancelled() {
    local(async {
        // Whether a wait was waiting in the service when its participants were last listed.
        let waiting = Rc::new(Cell::new(false));
        let peers = Peers::with(|options| {
            let waiting = waiting.clone();
            options.presence = Some(Rc::new(move |_, facts| {
                waiting.set(waiting.get() || facts.waiting);
                Box::pin(async { Ok(PeerPresence::Busy) })
            }));
        });
        let t = Setup::over(peers).await;
        let heard = Rc::new(Heard {
            tools: t.tools(&RECEIVE),
            answers: RefCell::default(),
        });
        let playbook = json!({
            "mcpOverAcp": true,
            "turnCalls": [
                [{ "tool": "inbox_wait", "arguments": { "timeout_ms": 50 } }],
                [{ "tool": "inbox_wait", "arguments": { "timeout_ms": 60_000 } }],
            ],
        });
        let session = t.open(playbook, heard.clone()).await;
        prompt(&session, "one").await;
        let controller = AbortController::new();
        let options = PromptOptions {
            signal: Some(controller.signal()),
            ..PromptOptions::default()
        };
        // Abort once the second wait is really waiting in the service, not on a clock.
        let stop = async {
            while !waiting.get() {
                tokio::time::sleep(Duration::from_millis(5)).await;
                t.peers.service.participants(&scope_id()).await.unwrap();
            }
            controller.abort("stop");
        };
        let (_ended, ()) = tokio::join!(session.prompt("two".into(), options), stop);
        orrery_testkit::until(|| heard.answers.borrow().len() == 2).await;
        assert_eq!(
            *heard.answers.borrow(),
            [json!({ "outcome": "timeout" }), json!({ "outcome": "cancelled" })]
        );
        // The second wait did not hold the turn open: it ended with it.
        let timed_out = json!({ "tool": "inbox_wait", "json": { "outcome": "timeout" } });
        assert_includes(&t.calls(), json!([timed_out, { "tool": "inbox_wait" }]));
        session.close().await.unwrap();
    });
}

#[test]
fn serves_orrery_peers_beside_the_configured_servers_which_keep_their_commands() {
    local(async {
        let t = Setup::new().await;
        let calls = turn(json!([{ "tool": "peers_list" }]));
        let docs = json!([{ "name": "docs", "command": "/bin/docs-mcp", "args": ["--stdio"], "env": {} }]);
        let configured = |options: &mut OpenSessionOptions| options.agent.mcp_servers = from_value(docs).unwrap();
        let tools = t.tools(&[PeerAction::Discover]);
        let session = t.open_with(calls, tools, configured).await;
        assert_eq!(served(&session), ["orrery-peers"]);
        assert_eq!(
            t.declared(),
            json!([
                { "name": "docs", "command": "/bin/docs-mcp", "args": ["--stdio"], "env": [] },
                { "name": "orrery-peers", "type": "acp" },
            ])
        );
        prompt(&session, "work").await;
        assert_eq!(outcomes(&t.calls()), [("peers_list", false)]);
        session.close().await.unwrap();
    });
}

#[test]
fn serves_nothing_to_an_agent_the_gate_does_not_accept_checkpoint_only() {
    local(async {
        let t = Setup::new().await;
        let calls = turn(json!([{ "tool": "inbox_read" }]));
        let refuse = |options: &mut OpenSessionOptions| options.relay_local_only = Some(accepted(false));
        let session = t.open_with(calls, t.tools(&RECEIVE), refuse).await;
        assert_eq!(served(&session), [""; 0]);
        assert_eq!(mode(&session), PeerDeliveryMode::Checkpoint);
        session.close().await.unwrap();
    });
}

#[test]
fn never_serves_its_own_orrery_peers_under_a_configured_servers_name_nor_reports_it_served() {
    local(async {
        let t = Setup::new().await;
        let calls = turn(json!([{ "tool": "inbox_read" }]));
        let theirs = json!([{ "name": "orrery-peers", "command": "/bin/not-orrery", "args": [], "env": {} }]);
        let configured = |options: &mut OpenSessionOptions| options.agent.mcp_servers = from_value(theirs).unwrap();
        let session = t.open_with(calls, t.tools(&RECEIVE), configured).await;
        assert_eq!(served(&session), [""; 0]);
        assert_eq!(mode(&session), PeerDeliveryMode::Checkpoint);
        assert_eq!(
            t.declared(),
            json!([{ "name": "orrery-peers", "command": "/bin/not-orrery", "args": [], "env": [] }])
        );
        session.close().await.unwrap();
    });
}

#[test]
fn a_deny_rule_refuses_a_peer_tool_at_the_relay_the_grant_stands_in_only_for_the_default() {
    local(async {
        let t = Setup::new().await;
        let calls = turn(json!([
            { "tool": "peers_list" },
            { "tool": "peer_send", "arguments": { "to": ["x"] } },
        ]));
        let rules = json!({
            "default": "ask",
            "rules": [{ "match": { "titlePattern": "^orrery-peers: peers_list$" }, "decision": "deny" }],
        });
        let ruled = |options: &mut OpenSessionOptions| options.agent.permissions = from_value(rules).unwrap();
        let tools = t.tools(&[PeerAction::Discover, PeerAction::Send]);
        let session = t.open_with(calls, tools, ruled).await;
        prompt(&session, "work").await;
        let log = t.calls();
        assert_eq!(log[0]["tool"], "peers_list");
        assert!(log[0]["isError"] == true || log[0].get("error").is_some(), "{}", log[0]);
        // Not denied: the default (ask) does not decide Orrery's own tool, so it reached the handler.
        let bad_input = text_of(PeerToolRefusalCode::BadInput);
        assert_includes(
            &log[1],
            json!({ "tool": "peer_send", "isError": true, "text": bad_input }),
        );
        session.close().await.unwrap();
    });
}
