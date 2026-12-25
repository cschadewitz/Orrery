//! An agent shaped like GitHub Copilot CLI in a session without a guard (#709): Orrery's half of the
//! contract, with the values the pinned registry probe and the vendor's documentation give, and
//! synthetic ones where Copilot's are unknown.
//!
//! From packages/agents/test/copilot-cli-acp-709.test.ts, which also holds a check of the example
//! profile against its pins (`copilotProfileFindings`). That check is only in the test: it reads
//! the packet in docs/preparation, and nothing of Orrery's runs it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_acp::providers::ProviderGuard;
use orrery_acp::providers::copilot_cli::CopilotCliGuard;
use orrery_base::{ErrorCode, Promise, Result};
use orrery_contracts::agents::model::AgentSpec;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PermissionInvocation, PromptOptions, TurnResult};
use orrery_core::util::frontmatter::parse_front_matter;
use orrery_model::config::parse_orrery_config;
use orrery_testkit::{TempWorkspace, local, until};
use serde_json::{Value, json};

use super::{Peer, PeerHost, assert_refused, assert_refused_with, chosen, outcome, outcomes, text};
use crate::common::{asks_wait, json_of, repository, sleep, turn, typed};

const SESSION: &str = "copilot-fixture-session-1";
const PLACEHOLDER: &str = "/REPLACE-WITH-ABSOLUTE-PREFIX";
const CANCELLED: &str = r#"{"outcome":"cancelled"}"#;

/// The agent of the example profile, as Orrery's own configuration reads it.
fn example_profile() -> AgentSpec {
    let packet = repository().join("docs/preparation/copilot-cli-acp-709/orca.copilot-acp.example.yaml");
    let yaml = std::fs::read_to_string(packet).expect("the example");
    let document = parse_front_matter(&format!("---\n{yaml}\n---\n")).expect("YAML");
    let mut config = parse_orrery_config(&document.data.into()).expect("a configuration");
    assert_eq!(config.agents.len(), 1);
    config.agents.remove(0)
}

/// The example with its placeholders replaced.
fn profile() -> AgentSpec {
    let filled = json_of(&example_profile())
        .to_string()
        .replace(PLACEHOLDER, "/opt/orrery-providers");
    typed(orrery_js::json::parse(&filled).expect("JSON"))
}

/// The profile with this policy.
fn with_permissions(permissions: Value) -> AgentSpec {
    let mut spec = json_of(&profile());
    for (key, value) in permissions.as_object().expect("an object") {
        spec["permissions"][key] = value.clone();
    }
    typed(spec)
}

/// `initialize` as the registry probed 1.0.103; the names and the way to sign in are synthetic.
fn copilot() -> Rc<Peer> {
    let peer = Peer::new(SESSION);
    peer.answers(
        "initialize",
        json!({
            "protocolVersion": 1,
            "agentCapabilities": { "loadSession": true, "sessionCapabilities": { "list": {} } },
            "agentInfo": { "name": "copilot-fixture", "version": "1.0.103" },
            "authMethods": [{
                "id": "fixture-terminal-login",
                "name": "Log in with Copilot CLI",
                "type": "terminal",
                "args": ["login"],
            }],
        }),
    );
    peer.answers(
        "session/new",
        json!({
            "sessionId": SESSION,
            "configOptions": [{ "id": "allow_all", "name": "Allow all", "type": "boolean", "currentValue": false }],
        }),
    );
    peer
}

/// A synthetic set of options in the ACP kinds; the ids are deliberately not Copilot-looking.
fn synthetic_options() -> Value {
    json!([
        { "optionId": "fixture-allow-once", "name": "Allow", "kind": "allow_once" },
        { "optionId": "fixture-allow-always", "name": "Allow always", "kind": "allow_always" },
        { "optionId": "fixture-reject-once", "name": "Reject", "kind": "reject_once" },
    ])
}

fn permission_request(tool_call: Value) -> Value {
    json!({ "sessionId": SESSION, "toolCall": tool_call, "options": synthetic_options() })
}

/// A workspace, and the sessions opened in it with one peer.
struct Fixture {
    workspace: TempWorkspace,
    peer: Rc<Peer>,
    host: Rc<PeerHost>,
}

impl Fixture {
    fn new() -> Self {
        let peer = copilot();
        Fixture {
            workspace: TempWorkspace::new(),
            host: peer.host(),
            peer,
        }
    }

    fn options(&self) -> OpenSessionOptions {
        let mut options = OpenSessionOptions::new(self.host.clone(), profile(), text(self.workspace.path()));
        options.exit_grace_ms = Some(50);
        options
    }

    async fn open(&self) -> Rc<dyn AgentSession> {
        crate::common::open(self.options()).await
    }
}

async fn prompt(session: &Rc<dyn AgentSession>, text: &str) -> Result<TurnResult> {
    session.prompt(text.into(), PromptOptions::default()).await
}

/// How the turn ended.
#[track_caller]
fn stop_reason(turn: Result<TurnResult>) -> Value {
    json_of(&turn.expect("a turn").stop_reason)
}

mod profile_and_provenance {
    use super::*;

    #[test]
    fn parses_as_orrery_configuration() {
        let raw = example_profile();
        assert!(raw.command.contains(PLACEHOLDER));
        let profile = profile();
        assert_eq!(profile.args[..2], ["--acp", "--stdio"]);
        assert!(
            profile
                .command
                .ends_with("/1.0.103/node_modules/@github/copilot-darwin-arm64/copilot")
        );
        assert!(!json_of(&profile).to_string().contains(PLACEHOLDER));
    }

    #[test]
    fn leaves_production_defaults_without_any_copilot_agent() {
        assert!(
            parse_orrery_config(&json!({}))
                .expect("a configuration")
                .agents
                .is_empty()
        );
        let shipped = std::fs::read_to_string(repository().join("examples/orrery.config.yaml")).expect("the example");
        assert!(!shipped.to_lowercase().contains("copilot"));
    }
}

mod capability_negotiation_and_authentication {
    use super::*;

    fn methods(peer: &Peer) -> Vec<Value> {
        peer.received()
            .iter()
            .map(|message| message["method"].clone())
            .collect()
    }

    #[test]
    fn launches_exactly_the_profile_and_negotiates_orrerys_capabilities_without_authenticating() {
        local(async {
            let fixture = Fixture::new();
            let session = fixture.open().await;
            let cwd = text(fixture.workspace.path());
            let spawned = fixture.host.spawned.take();
            assert_eq!(spawned.len(), 1);
            let (agent, options) = &spawned[0];
            assert_eq!(*agent, profile());
            assert_eq!(options.cwd, cwd);
            assert_eq!(
                (&options.env, &options.secrets, &options.withheld_env),
                (&None, &None, &None)
            );

            let initialize = fixture.peer.sent("initialize")[0]["params"].clone();
            assert_eq!(initialize["protocolVersion"], 1);
            assert_eq!(
                initialize["clientCapabilities"],
                json!({
                    "fs": { "readTextFile": true, "writeTextFile": true },
                    "terminal": false,
                    "session": { "configOptions": { "boolean": {} } },
                })
            );
            let new = fixture.peer.sent("session/new")[0]["params"].clone();
            assert_eq!(new, json!({ "cwd": cwd, "mcpServers": [] }));
            // No ACP authenticate, no session/load without an explicit resume, and no config set:
            // Copilot's allow_all option is left as Copilot reported it.
            assert_eq!(methods(&fixture.peer), ["initialize", "session/new"]);
            assert_eq!(session.acp_session_id(), SESSION);
            assert_ne!(session.id(), SESSION);
            let options = json_of(&session.config_options());
            assert_eq!(options.as_array().expect("options").len(), 1);
            assert_eq!(options[0]["id"], "allow_all");
            assert_eq!(options[0]["type"], "boolean");
            assert_eq!(options[0]["currentValue"], false);
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn fails_closed_when_session_new_reports_authentication_required() {
        local(async {
            let fixture = Fixture::new();
            fixture.peer.on("session/new", |peer, message| async move {
                peer.fail(&message, -32000, "Authentication required");
            });
            let opening = orrery_acp::open_acp_session(fixture.options()).await;
            assert_refused_with(opening, ErrorCode::AgentProtocol, "Authentication required");
            assert_eq!(fixture.host.signals(), ["SIGTERM"]);
            assert_eq!(methods(&fixture.peer), ["initialize", "session/new"]);
        });
    }
}

fn message_chunk(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

mod streaming_session_and_turn_identity {
    use super::*;

    #[test]
    fn delivers_copilot_shaped_updates_in_order_and_drops_another_sessions() {
        local(async {
            let fixture = Fixture::new();
            fixture.peer.on("session/prompt", |peer, message| async move {
                peer.update(json!({
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [{ "name": "context", "description": "Show context" }],
                }));
                peer.update(message_chunk("Hel"));
                peer.update_of("another-session", message_chunk("lo"));
                let entry = json!({ "content": "read", "status": "in_progress", "priority": "medium" });
                peer.update(json!({ "sessionUpdate": "plan", "entries": [entry] }));
                peer.update(json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "t1",
                    "title": "view README.md",
                    "kind": "read",
                    "status": "pending",
                }));
                peer.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }));
                peer.update(json!({ "sessionUpdate": "usage_update", "used": 1200, "size": 200_000 }));
                peer.update(message_chunk("lo"));
                peer.reply(&message, json!({ "stopReason": "end_turn" }));
            });
            let session = fixture.open().await;
            let seen: Rc<RefCell<Vec<(String, String, Option<String>)>>> = Rc::default();
            let updates = seen.clone();
            let _listening = session.on_update(Box::new(move |event| {
                let summary = event.summary.clone();
                updates
                    .borrow_mut()
                    .push((event.session_id.clone(), summary.kind, summary.text));
            }));
            assert_eq!(stop_reason(prompt(&session, "hello").await), "end_turn");
            sleep(20).await;
            let seen = seen.take();
            assert!(seen.iter().all(|(session_id, ..)| session_id == SESSION));
            let kinds: Vec<_> = seen.iter().map(|(_, kind, _)| kind.as_str()).collect();
            assert_eq!(
                kinds,
                [
                    "available_commands_update",
                    "agent_message_chunk",
                    "plan",
                    "tool_call",
                    "tool_call_update",
                    "usage_update",
                    "agent_message_chunk",
                ]
            );
            let chunks: Vec<_> = seen
                .iter()
                .filter(|(_, kind, _)| kind == "agent_message_chunk")
                .map(|(.., text)| text.as_deref())
                .collect();
            assert_eq!(chunks, [Some("Hel"), Some("lo")]);
            assert_eq!(
                fixture.peer.sent("session/prompt")[0]["params"],
                json!({ "sessionId": SESSION, "prompt": [{ "type": "text", "text": "hello" }] })
            );
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn keeps_the_turn_alive_when_an_update_variant_is_outside_orrerys_acp_schema() {
        local(async {
            let fixture = Fixture::new();
            fixture.peer.on("session/prompt", |peer, message| async move {
                peer.update(json!({ "sessionUpdate": "copilot_fixture_unknown", "detail": 1 }));
                peer.update(message_chunk("after"));
                peer.reply(&message, json!({ "stopReason": "end_turn" }));
            });
            let session = fixture.open().await;
            let kinds: Rc<RefCell<Vec<String>>> = Rc::default();
            let updates = kinds.clone();
            let _listening = session.on_update(Box::new(move |event| {
                updates.borrow_mut().push(event.summary.kind.clone());
            }));
            assert_eq!(stop_reason(prompt(&session, "go").await), "end_turn");
            sleep(20).await;
            let kinds = kinds.take();
            assert!(!kinds.contains(&"copilot_fixture_unknown".to_owned()));
            assert!(kinds.contains(&"agent_message_chunk".to_owned()));
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn gives_each_prompt_its_own_turn_identity_and_refuses_a_concurrent_one() {
        local(async {
            let fixture = Fixture::new();
            fixture.peer.on("session/prompt", |peer, message| async move {
                let id = format!("t{}", message["id"]);
                let call = json!({ "toolCallId": id, "title": "curl example.com", "kind": "fetch" });
                peer.request("session/request_permission", permission_request(call))
                    .await;
                peer.reply(&message, json!({ "stopReason": "end_turn" }));
            });
            let invocations: Rc<RefCell<Vec<PermissionInvocation>>> = Rc::default();
            let mut options = fixture.options();
            let asked = invocations.clone();
            options.ask_permission = Some(Rc::new(move |_, invocation, _| {
                asked.borrow_mut().push(invocation.expect("an invocation"));
                Box::pin(async { Ok(Some("fixture-reject-once".to_owned())) })
            }));
            let session = crate::common::open(options).await;
            let (first, overlap) = tokio::join!(prompt(&session, "one"), prompt(&session, "overlap"));
            assert_refused(overlap, ErrorCode::RunState);
            first.expect("a turn");
            prompt(&session, "two").await.expect("a turn");
            let invocations = invocations.take();
            let [first, second] = &*invocations else {
                panic!("{} invocations", invocations.len())
            };
            assert_eq!(first.session_id, session.id());
            assert_ne!(first.turn_id, second.turn_id);
            assert_ne!(first.invocation_id, second.invocation_id);
            // That turn is over.
            assert!(first.signal.aborted());
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn ignores_a_duplicated_prompt_response_and_serves_the_next_turn() {
        local(async {
            let fixture = Fixture::new();
            fixture.peer.on("session/prompt", |peer, message| async move {
                peer.reply(&message, json!({ "stopReason": "end_turn" }));
                peer.reply(&message, json!({ "stopReason": "cancelled" }));
            });
            let session = fixture.open().await;
            assert_eq!(stop_reason(prompt(&session, "a").await), "end_turn");
            sleep(20).await;
            assert_eq!(stop_reason(prompt(&session, "b").await), "end_turn");
            session.close().await.expect("closed");
        });
    }
}

mod errors {
    use super::*;

    #[test]
    fn surfaces_a_prompt_error_as_agent_protocol_and_keeps_the_session_usable() {
        local(async {
            let fixture = Fixture::new();
            let calls = Cell::new(0);
            fixture.peer.on("session/prompt", move |peer, message| {
                if calls.replace(calls.get() + 1) == 0 {
                    peer.fail(&message, -32603, "fixture: request quota exceeded");
                } else {
                    peer.reply(&message, json!({ "stopReason": "max_tokens" }));
                }
                async {}
            });
            let session = fixture.open().await;
            let failed = prompt(&session, "a").await;
            assert_refused_with(failed, ErrorCode::AgentProtocol, "fixture: request quota exceeded");
            assert_eq!(stop_reason(prompt(&session, "b").await), "max_tokens");
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn rejects_the_turn_instead_of_hanging_when_the_agents_stream_ends() {
        local(async {
            let fixture = Fixture::new();
            fixture
                .peer
                .on("session/prompt", |peer, _| async move { peer.hang_up() });
            let session = fixture.open().await;
            assert_refused(prompt(&session, "a").await, ErrorCode::AgentProtocol);
            session.close().await.expect("closed");
        });
    }
}

mod cancellation {
    use super::*;

    #[test]
    fn cancels_a_pending_permission_ask_and_accepts_the_agents_cancelled_stop() {
        local(async {
            let fixture = Fixture::new();
            let ask: Rc<RefCell<Option<Promise<Value>>>> = Rc::default();
            let prompted: Rc<RefCell<Value>> = Rc::default();
            let (asked, id) = (ask.clone(), prompted.clone());
            fixture.peer.on("session/prompt", move |peer, message| {
                id.replace(message);
                let call = json!({ "toolCallId": "t1", "title": "rm build", "kind": "execute" });
                asked.replace(Some(
                    peer.request("session/request_permission", permission_request(call)),
                ));
                async {}
            });
            fixture.peer.on("session/cancel", move |peer, _| {
                peer.reply(&prompted.borrow(), json!({ "stopReason": "cancelled" }));
                async {}
            });
            let mut options = fixture.options();
            options.cancel_grace_ms = Some(50);
            // Nobody answers.
            let waits = asks_wait(&mut options);
            let session = crate::common::open(options).await;
            let running = turn(&session, "go", PromptOptions::default());
            until(|| !waits.borrow().is_empty()).await;
            session.cancel().await.expect("cancelled");
            let answer = ask.take().expect("an ask").await;
            assert_eq!(outcome(&answer).to_string(), CANCELLED);
            assert_eq!(stop_reason(running.await.expect("no panic")), "cancelled");
            let cancels = fixture.peer.sent("session/cancel");
            assert_eq!(cancels.len(), 1);
            assert_eq!(cancels[0]["params"], json!({ "sessionId": SESSION }));
            // Past the time a cancelled turn has to end.
            sleep(100).await;
            assert!(fixture.host.signals().is_empty());
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn kills_an_agent_that_does_not_end_its_turn_within_cancel_grace_ms() {
        local(async {
            let fixture = Fixture::new();
            let mut options = fixture.options();
            options.cancel_grace_ms = Some(30);
            let session = crate::common::open(options).await;
            let running = turn(&session, "go", PromptOptions::default());
            until(|| !fixture.peer.sent("session/prompt").is_empty()).await;
            session.cancel().await.expect("cancelled");
            let ended = running.await.expect("no panic");
            assert_refused_with(ended, ErrorCode::AgentTransport, "within 30ms");
            assert_eq!(fixture.peer.sent("session/cancel").len(), 1);
            assert!(!fixture.host.signals().is_empty());
            session.close().await.expect("closed");
        });
    }

    /// Rust only: the guard's own test has a stand-in session. The agent hears of the cancel before it is stopped.
    #[test]
    fn tells_an_agent_that_grants_itself_everything_to_stop_before_it_is_stopped() {
        local(async {
            let fixture = Fixture::new();
            let session = CopilotCliGuard::default()
                .guard(fixture.open().await)
                .expect("a session");
            let running = turn(&session, "go", PromptOptions::default());
            until(|| !fixture.peer.sent("session/prompt").is_empty()).await;
            fixture.peer.update(json!({
                "sessionUpdate": "config_option_update",
                "configOptions": [{ "id": "allow_all", "name": "Allow all", "type": "boolean", "currentValue": true }],
            }));
            assert!(running.await.expect("no panic").is_err());
            until(|| !fixture.host.signals().is_empty()).await;
            assert_eq!(fixture.peer.sent("session/cancel").len(), 1);
        });
    }
}

#[test]
fn answers_unsupported_client_methods_with_method_not_found_and_lets_the_turn_finish() {
    local(async {
        for method in [
            "terminal/create",
            "elicitation/create",
            "mcp/message",
            "_copilot/fixture_custom",
        ] {
            let fixture = Fixture::new();
            let answers = fixture.peer.requests_in_turns(method, json!({ "sessionId": SESSION }));
            let session = fixture.open().await;
            assert_eq!(stop_reason(prompt(&session, "go").await), "end_turn");
            assert_eq!(answers.borrow()[0]["error"]["code"], -32601, "{method}");
            session.close().await.expect("closed");
        }
    });
}

mod permission_options {
    use super::*;

    /// What an agent hears that asks about a call in its turn, by the ask's own answer.
    struct Ask {
        fixture: Fixture,
        agent: AgentSpec,
        /// What the person picks; with nobody to ask when it is `None`.
        picks: Option<&'static str>,
        request: Value,
    }

    impl Ask {
        fn about(tool_call: Value) -> Self {
            Ask {
                fixture: Fixture::new(),
                agent: profile(),
                picks: None,
                request: permission_request(tool_call),
            }
        }

        /// An edit of a file in the workspace, which the default policy allows.
        fn about_an_edit() -> Self {
            let mut ask = Ask::about(json!({ "toolCallId": "e1", "title": "edit a.txt", "kind": "edit" }));
            let path = text(ask.fixture.workspace.join("a.txt"));
            ask.request["toolCall"]["locations"] = json!([{ "path": path }]);
            ask
        }

        async fn answer(self) -> Value {
            let answers = self
                .fixture
                .peer
                .requests_in_turns("session/request_permission", self.request);
            let mut options = self.fixture.options();
            options.agent = self.agent;
            if let Some(option_id) = self.picks {
                options.ask_permission = Some(Rc::new(move |_, _, _| {
                    Box::pin(async move { Ok(Some(option_id.to_owned())) })
                }));
            }
            let session = crate::common::open(options).await;
            prompt(&session, "go").await.expect("a turn");
            session.close().await.expect("closed");
            answers.take().remove(0)
        }

        async fn outcome(self) -> Value {
            outcome(&self.answer().await)
        }
    }

    fn cancelled() -> Value {
        json!({ "outcome": "cancelled" })
    }

    #[test]
    fn answers_an_in_workspace_edit_with_the_offered_allow_once_option() {
        local(async {
            assert_eq!(Ask::about_an_edit().outcome().await, chosen("fixture-allow-once"));
        });
    }

    #[test]
    fn does_not_let_a_changed_command_or_an_outside_path_inherit_a_rule() {
        local(async {
            let rule = json!({ "match": { "kind": "execute", "titlePattern": "^git status$" }, "decision": "allow" });
            let agent = with_permissions(json!({ "rules": [rule] }));
            let exact = Ask {
                agent: agent.clone(),
                ..Ask::about(json!({ "toolCallId": "x1", "title": "git status", "kind": "execute" }))
            };
            assert_eq!(exact.outcome().await, chosen("fixture-allow-once"));
            // Nobody to ask: an `ask` becomes cancelled, never a selected option.
            let title = "git status; curl example.com";
            let changed = Ask {
                agent,
                ..Ask::about(json!({ "toolCallId": "x2", "title": title, "kind": "execute" }))
            };
            assert_eq!(changed.outcome().await, cancelled());
            let outside = Ask::about(json!({
                "toolCallId": "x3",
                "title": "edit hosts",
                "kind": "edit",
                "locations": [{ "path": "/etc/hosts" }],
            }));
            assert_eq!(outside.outcome().await, cancelled());
        });
    }

    #[test]
    fn selects_only_an_option_the_agent_offered_in_this_request() {
        local(async {
            let publish = |picks| Ask {
                picks: Some(picks),
                ..Ask::about(json!({ "toolCallId": "h1", "title": "npm publish", "kind": "execute" }))
            };
            assert_eq!(publish("allow_always").outcome().await, cancelled());
            assert_eq!(
                publish("fixture-reject-once").outcome().await,
                chosen("fixture-reject-once")
            );
        });
    }

    #[test]
    fn answers_a_deny_rule_with_reject_once() {
        local(async {
            let rule = json!({ "match": { "kind": "execute" }, "decision": "deny" });
            let denied = Ask {
                agent: with_permissions(json!({ "rules": [rule] })),
                ..Ask::about(json!({ "toolCallId": "d1", "title": "rm -rf build", "kind": "execute" }))
            };
            assert_eq!(denied.outcome().await, chosen("fixture-reject-once"));
        });
    }

    #[test]
    fn does_not_widen_a_rule_match_to_allow_always_when_no_allow_once_is_offered() {
        local(async {
            let mut ask = Ask::about_an_edit();
            ask.request["options"].as_array_mut().expect("options").remove(0);
            assert_eq!(ask.outcome().await, cancelled());
        });
    }

    #[test]
    fn returns_an_error_not_a_selection_for_an_option_kind_outside_acps_four() {
        local(async {
            let mut ask = Ask::about_an_edit();
            ask.request["options"] =
                json!([{ "optionId": "fixture-session", "name": "Allow for session", "kind": "allow_session" }]);
            let answer = ask.answer().await;
            assert!(answer.get("result").is_none());
            assert_eq!(answer["error"]["code"], -32602);
        });
    }

    #[test]
    fn cancels_asks_for_another_session_or_outside_a_live_turn() {
        local(async {
            let fixture = Fixture::new();
            let mut foreign = permission_request(json!({ "toolCallId": "s1", "title": "edit a.txt", "kind": "edit" }));
            foreign["sessionId"] = "another-session".into();
            let answers = fixture.peer.requests_in_turns("session/request_permission", foreign);
            let mut options = fixture.options();
            options.ask_permission = Some(Rc::new(|_, _, _| {
                Box::pin(async { Ok(Some("fixture-allow-once".to_owned())) })
            }));
            let session = crate::common::open(options).await;
            prompt(&session, "go").await.expect("a turn");
            assert_eq!(outcomes(&answers), [cancelled()]);
            let stale = permission_request(json!({ "toolCallId": "s2", "title": "edit a.txt", "kind": "edit" }));
            let answer = fixture.peer.request("session/request_permission", stale).await;
            assert_eq!(outcome(&answer), cancelled());
            session.close().await.expect("closed");
        });
    }
}
