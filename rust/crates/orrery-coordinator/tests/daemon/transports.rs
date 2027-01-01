//! coordinator-transports-1904.test.ts: the same gateway checks run on each in-process transport the
//! daemon has, over the real daemon, guard and gateway (#1904, C5.1; incubating flag `coordinator`).
//! Stand-in models and synthetic credentials only.
//!
//! Each transport must show, for the same gateway:
//! - the tools its agent is offered are the gateway's, with the same names, texts and schemas as the wire
//!   `coordinator.tools.list` answers (the list the stdio host serves, #1855);
//! - no credential reaches the agent: nothing in its open, its environment or its arguments, and no session
//!   token exists that the wire `coordinator.tools.call` would answer;
//! - a changing tool answers `waiting`, and only the owner's approval makes the call, once, as the owner,
//!   with `via`;
//! - a call that arrives once its turn has ended, or once its session has closed, is refused before the
//!   gateway and leaves nothing behind.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, Result, json};
use orrery_contracts::agents::{AgentSession, LocalMcpCallContext, LocalMcpServer, OpenSessionOptions};
use orrery_coordinator::transport::COORDINATOR_MCP_SERVER;
use orrery_js::json::{stringify, to_value};
use orrery_protocol::generated::coordinator::{CoordinatorActionDetailView, CoordinatorActionsListResult};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_schema::Parse;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::refused;
use crate::scripted::{Factory, ScriptedCoordinator, call, say, text_of};
use crate::support::{ask_everything, assert_includes, coordinator_on};

fn cancel() -> Json {
    json!({ "runId": "run-gate", "reason": "stale" })
}

/// The one call the agent makes in each turn, and what it does once a turn has ended.
struct Play {
    tool: &'static str,
    arguments: Json,
    /// Call this once each turn has ended, outside any turn (Claude Code's side of the SDK route only).
    #[cfg_attr(not(unix), allow(dead_code, reason = "Claude Code's stand-in runs on Unix only"))]
    late: Option<(&'static str, Json)>,
}

fn list_runs() -> Play {
    Play {
        tool: "list_runs",
        arguments: json!({ "limit": 5 }),
        late: None,
    }
}

fn cancel_run() -> Play {
    Play {
        tool: "cancel_run",
        arguments: cancel(),
        late: None,
    }
}

/// What reached the agent's process.
struct Launched {
    env: Json,
    argv: Json,
}

/// A route that carries the tools to its agent, and what its agent saw of them.
#[async_trait(?Send)]
trait Transport {
    async fn open(&self, play: &Play, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>>;
    /// The tools the agent was shown (name, description, schema), as it saw them.
    fn shown(&self, options: &OpenSessionOptions) -> Vec<Json>;
    /// `None` for an agent in this process.
    fn launched(&self) -> Option<Launched>;
    /// Waits for what the agent was answered for its late call. Whether it makes one at all.
    async fn late(&self) -> Option<Json>;
}

/// The in-process `LocalMcpServer`, with the scripted agent.
struct InProcess;

#[async_trait(?Send)]
impl Transport for InProcess {
    async fn open(&self, play: &Play, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
        let steps = vec![call(play.tool, play.arguments.clone()), say("Done.")];
        Factory(ScriptedCoordinator::playing(vec![steps]))
            .open(options, None)
            .await
    }

    fn shown(&self, options: &OpenSessionOptions) -> Vec<Json> {
        let server = server_of(options);
        server.tools().iter().map(|tool| carried(&to_value(tool))).collect()
    }

    fn launched(&self) -> Option<Launched> {
        None
    }

    async fn late(&self) -> Option<Json> {
        None
    }
}

fn server_of(options: &OpenSessionOptions) -> Rc<dyn LocalMcpServer> {
    let mut servers = options.local_mcp_servers.iter().flatten();
    let server = servers.find(|server| server.name() == COORDINATOR_MCP_SERVER);
    server.expect("the coordinator's server").clone()
}

/// The part of a tool a transport carries: what the model is told.
fn carried(tool: &Json) -> Json {
    json!({
        "name": tool["name"],
        "description": tool["description"],
        "inputSchema": tool["inputSchema"],
    })
}

/// Opens every session over the transport, and keeps what the last one was opened with.
struct Opens {
    transport: Rc<dyn Transport>,
    play: Play,
    last: Rc<RefCell<Option<OpenSessionOptions>>>,
}

#[async_trait(?Send)]
impl SessionFactory for Opens {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.last.replace(Some(options.clone()));
        self.transport.open(&self.play, options).await
    }
}

struct Stand {
    on: Coordinated,
    thread: String,
    last: Rc<RefCell<Option<OpenSessionOptions>>>,
}

impl Stand {
    async fn over(transport: &Rc<dyn Transport>, play: Play) -> Self {
        let last = Rc::new(RefCell::new(None));
        let factory = Opens {
            transport: transport.clone(),
            play,
            last: last.clone(),
        };
        let mut service = Service::playing(Vec::new());
        service.section.approvals = Some(ask_everything());
        service.with = Some(Box::new(move |source| {
            source.host.as_mut().expect("a host").session_factory = Rc::new(factory);
        }));
        let on = Coordinated::start(service).await;
        Stand {
            thread: on.open().await,
            on,
            last,
        }
    }

    /// Say `text`, and wait for the turn it starts to end: its first opens the session.
    async fn turn(&self, text: &str) -> String {
        let turn = self.on.send(&self.thread, text).await;
        let ended = async {
            while self.on.thread(&self.thread).await.running_turn.is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(10), ended).await;
        waited.expect("the turn is still running after ten seconds");
        turn
    }

    /// What the session was opened with.
    fn opened(&self) -> OpenSessionOptions {
        self.last.borrow().clone().expect("a session")
    }

    async fn actions(&self) -> Vec<CoordinatorActionDetailView> {
        let listed = self
            .on
            .call("coordinator.actions.list", json!({ "threadId": self.thread }));
        CoordinatorActionsListResult::parse(&listed.await.unwrap())
            .unwrap()
            .actions
    }

    async fn tool_calls(&self) -> Json {
        to_value(&self.on.thread(&self.thread).await.tool_calls)
    }

    /// The payload of each time the run was cancelled.
    async fn cancelled(&self) -> Vec<Json> {
        let events = &self.on.daemon.fixture.stores.events;
        let events = events.read("run-gate").await.unwrap();
        let events = events.iter().map(to_value);
        let cancelled = events.filter(|event| event["type"] == "run.cancelled");
        cancelled.map(|mut event| event["payload"].take()).collect()
    }

    /// The transport's server, called outside any turn.
    async fn called_outside_a_turn(&self) {
        let server = server_of(&self.opened());
        let context = LocalMcpCallContext::default();
        let answer = server
            .call("cancel_run", cancel(), AbortSignal::never(), context)
            .await
            .unwrap();
        assert_eq!(answer.is_error, Some(true), "{}", text_of(&answer));
    }
}

/// Answers what the transport showed its agent, for the parity check across them.
async fn offers_the_gateways_tools(transport: Rc<dyn Transport>) -> Vec<Json> {
    let s = Stand::over(&transport, list_runs()).await;
    s.turn("Go on.").await;
    let wire =
        s.on.call("coordinator.tools.list", json!({ "threadId": s.thread }))
            .await
            .unwrap();
    let wire: Vec<Json> = wire["tools"].as_array().unwrap().iter().map(carried).collect();
    assert!(!wire.is_empty());
    let shown = transport.shown(&s.opened());
    assert_eq!(shown, wire);
    // Its read ran through the gateway, as the owner.
    let expected = json!([{ "tool": "list_runs", "result": { "outcome": "ok" } }]);
    assert_includes(&s.tool_calls().await, expected);
    s.on.daemon.close().await;
    shown
}

/// What an open says to an agent that is not code of this process.
fn said(options: &OpenSessionOptions) -> String {
    let servers = options.local_mcp_servers.iter().flatten();
    let servers = servers.map(|server| {
        json!({ "info": server.server_info(), "instructions": server.instructions(), "tools": server.tools() })
    });
    stringify(&json!({
        "agent": options.agent,
        "host": options.host.id(),
        "cwd": options.cwd,
        "additionalDirectories": options.additional_directories,
        "resumeSessionId": options.resume_session_id,
        "servers": servers.collect::<Vec<Json>>(),
    }))
}

async fn puts_no_credential(transport: Rc<dyn Transport>) {
    let s = Stand::over(&transport, list_runs()).await;
    s.turn("Go on.").await;
    let opened = s.opened();
    // The open carries the tools in process and nothing to start or authenticate.
    assert_eq!(opened.agent.mcp_servers, []);
    let servers = opened.local_mcp_servers.iter().flatten();
    let servers: Vec<&str> = servers.map(|server| server.name()).collect();
    assert_eq!(servers, [COORDINATOR_MCP_SERVER]);
    assert_eq!(opened.env, None);
    assert!(opened.secrets.is_none() && opened.secret_delivery.is_none() && opened.session_meta.is_none());
    let secret = s.on.owner.rsplit('.').next().unwrap();
    assert!(!said(&opened).contains(secret), "{}", said(&opened));
    if let Some(Launched { env, argv }) = transport.launched() {
        let names = env.as_object().unwrap().keys();
        let named = names.filter(|name| {
            let name = name.to_uppercase();
            let words = ["ORRERY", "TOKEN", "CREDENTIAL", "SECRET"];
            words.iter().any(|word| name.contains(word))
        });
        // Only the launch's marker (#1954), a random name on Linux that opens nothing.
        let marker: &[&str] = if cfg!(target_os = "linux") {
            &["ORRERY_CLAUDE_SDK_LAUNCH"]
        } else {
            &[]
        };
        assert_eq!(named.collect::<Vec<_>>(), marker);
        assert!(!stringify(&env).contains(secret), "{env}");
        assert!(!stringify(&argv).contains(secret), "{argv}");
    }
    // No session credential exists: the wire door a stdio host would use answers nobody.
    let call = json!({
        "threadId": s.thread, "turnId": "turn_1", "callId": "call_wire", "tool": "list_runs", "arguments": {},
    });
    let via_wire = s.on.call("coordinator.tools.call", call).await;
    assert_eq!(refused(&via_wire).1, Some("session-credential-required"));
    s.on.daemon.close().await;
}

async fn answers_a_changing_tool_waiting(transport: Rc<dyn Transport>) {
    let s = Stand::over(&transport, cancel_run()).await;
    s.turn("Cancel run-gate.").await;
    let action = s.actions().await.remove(0);
    let expected = json!({ "status": "proposed", "tool": "cancel_run", "args": cancel() });
    assert_includes(&action, expected);
    let expected = json!([{ "tool": "cancel_run", "result": { "outcome": "waiting" } }]);
    assert_includes(&s.tool_calls().await, expected);
    assert_eq!(s.cancelled().await, [Json::Null; 0]);
    let decided = json!({
        "threadId": s.thread, "actionId": action.id, "decision": "approve", "argsDigest": action.args_digest,
    });
    let approved = s.on.call("coordinator.actions.decide", decided).await.unwrap();
    let expected = json!({ "status": "executed", "outcome": "ok", "decidedBy": "laptop" });
    assert_includes(&approved["action"], expected);
    let expected = json!([{
        "actor": { "principalId": "laptop", "via": { "coordinator": s.thread, "action": action.id } },
    }]);
    assert_includes(&s.cancelled().await, expected);
    s.on.daemon.close().await;
}

async fn refuses_a_call_with_no_turn(transport: Rc<dyn Transport>) {
    let late = Play {
        late: Some(("cancel_run", cancel())),
        ..list_runs()
    };
    let s = Stand::over(&transport, late).await;
    s.turn("Go on.").await;
    // Claude Code's side: a call it sends with no turn running is refused in process.
    if let Some(answer) = transport.late().await {
        assert_eq!(answer["isError"], true, "{answer}");
        let told = answer["content"].as_array().unwrap();
        assert_eq!(told.len(), 1);
        let told = told[0]["text"].as_str().unwrap();
        assert!(told.contains("only during a live turn"), "{told}");
    }
    // The gateway's side: the transport's server called outside any turn.
    s.called_outside_a_turn().await;
    assert_eq!(s.actions().await, []);
    // The session closes; its binding is revoked for good.
    s.on.call("coordinator.stop", json!({})).await.unwrap();
    s.on.turn_ended(&s.thread).await;
    s.called_outside_a_turn().await;
    assert_eq!(s.actions().await, []);
    assert_eq!(s.cancelled().await, [Json::Null; 0]);
    assert_includes(&s.tool_calls().await, json!([{ "tool": "list_runs" }]));
    s.on.daemon.close().await;
}

// describe("coordinator tools over the in-process LocalMcpServer (scripted agent) (#1904)")

#[test]
fn offers_exactly_the_gateways_tools_as_the_wire_list_names_describes_and_types_them() {
    let _coordinator = coordinator_on();
    local(async { drop(offers_the_gateways_tools(Rc::new(InProcess)).await) });
}

#[test]
fn puts_no_credential_in_the_agents_open_environment_or_arguments_and_issues_none() {
    let _coordinator = coordinator_on();
    local(puts_no_credential(Rc::new(InProcess)));
}

#[test]
fn answers_a_changing_tool_waiting_only_the_owners_approval_makes_it_once_with_via() {
    let _coordinator = coordinator_on();
    local(answers_a_changing_tool_waiting(Rc::new(InProcess)));
}

#[test]
fn refuses_a_call_once_its_turn_has_ended_and_once_its_session_has_closed_leaving_nothing() {
    let _coordinator = coordinator_on();
    local(refuses_a_call_with_no_turn(Rc::new(InProcess)));
}

/// The Claude Agent SDK route, with its stand-in for Claude Code behind the in-process SDK server.
#[cfg(unix)]
mod claude_sdk {
    use std::path::Path;

    use orrery_claude::adapter::ClaudeAdapterProgram;
    use orrery_claude::launch::{ClaudeProbe, ClaudeSdkPreflight};
    use orrery_claude::session::{ClaudeSdkSessionOptions, open_claude_sdk_session};
    use orrery_claude::tool_only::ClaudeSdkToolOnly;
    use orrery_js::json::parse;
    use orrery_testkit::{TempWorkspace, until};
    use pretty_assertions::assert_eq;

    use super::*;

    struct ClaudeSdk {
        /// Where Claude Code's stand-in writes its log.
        dir: TempWorkspace,
    }

    fn stand_in() -> Rc<ClaudeSdk> {
        Rc::new(ClaudeSdk {
            dir: TempWorkspace::new(),
        })
    }

    fn claude_sdk() -> Rc<dyn Transport> {
        stand_in()
    }

    impl ClaudeSdk {
        /// Every value of `key` in the stand-in's log.
        fn all_logged(&self, key: &str) -> Vec<Json> {
            let log = std::fs::read_to_string(self.dir.path().join("log.jsonl")).unwrap_or_default();
            let lines = log.lines().filter_map(|line| parse(line).ok());
            lines.filter_map(|line| line.get(key).cloned()).collect()
        }

        /// The first of them.
        fn logged(&self, key: &str) -> Option<Json> {
            self.all_logged(key).into_iter().next()
        }
    }

    #[async_trait(?Send)]
    impl Transport for ClaudeSdk {
        async fn open(&self, play: &Play, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
            let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
            let adapter = crates.join("../../packages/agents/src/claude-sdk-adapter.ts");
            let adapter = ClaudeAdapterProgram {
                program: "node".to_owned(),
                args: vec!["--no-warnings".to_owned(), adapter.display().to_string()],
                env: Vec::new(),
            };
            let calls = |tool: &str, arguments: &Json| {
                stringify(&json!({ "server": COORDINATOR_MCP_SERVER, "name": tool, "arguments": arguments }))
            };
            let mut env = vec![
                ("PATH", std::env::var("PATH").unwrap()),
                ("STAND_IN_LOG", self.dir.path().join("log.jsonl").display().to_string()),
                ("STAND_IN_INIT_SDK", "1".to_owned()),
                (
                    "STAND_IN_SCRIPT",
                    format!("mcpcall {}", calls(play.tool, &play.arguments)),
                ),
            ];
            if let Some((tool, arguments)) = &play.late {
                env.push(("STAND_IN_LATE_CALL", calls(tool, arguments)));
            }
            let preflight = ClaudeSdkPreflight {
                executable: crates.join("orrery-claude/tests/it/claude").display().to_string(),
                probe: ClaudeProbe {
                    version: "2.1.358".to_owned(),
                    auth_method: "claude.ai".to_owned(),
                    api_provider: "firstParty".to_owned(),
                },
                env: env.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
            };
            let mut opens =
                ClaudeSdkSessionOptions::new(adapter, options.agent, options.host.id(), options.cwd, preflight);
            if options.own_tools_none {
                opens.tool_only = Some(ClaudeSdkToolOnly {
                    servers: options.local_mcp_servers.unwrap_or_default(),
                });
            }
            opens.ask_permission = options.ask_permission;
            opens.on_session_continuity = options.on_session_continuity;
            opens.startup_timeout_ms = 10_000;
            opens.exit_grace_ms = 1_000;
            open_claude_sdk_session(opens).await
        }

        fn shown(&self, _: &OpenSessionOptions) -> Vec<Json> {
            let listed = self.logged("sdkTools").expect("Claude Code lists the tools");
            assert_eq!(listed["server"], COORDINATOR_MCP_SERVER);
            listed["tools"].as_array().unwrap().iter().map(carried).collect()
        }

        fn launched(&self) -> Option<Launched> {
            Some(Launched {
                env: self.logged("env").expect("Claude Code's environment"),
                argv: self.logged("argv").expect("Claude Code's arguments"),
            })
        }

        async fn late(&self) -> Option<Json> {
            until(|| self.logged("late").is_some()).await;
            Some(self.logged("late").unwrap()["result"].clone())
        }
    }

    // describe("coordinator tools over the in-process SDK server (Claude Agent SDK route, stand-in Claude
    // Code) (#1904)")

    #[test]
    fn offers_exactly_the_gateways_tools_as_the_wire_list_names_describes_and_types_them() {
        let _coordinator = coordinator_on();
        local(async { drop(offers_the_gateways_tools(claude_sdk()).await) });
    }

    #[test]
    fn puts_no_credential_in_the_agents_open_environment_or_arguments_and_issues_none() {
        let _coordinator = coordinator_on();
        local(puts_no_credential(claude_sdk()));
    }

    #[test]
    fn answers_a_changing_tool_waiting_only_the_owners_approval_makes_it_once_with_via() {
        let _coordinator = coordinator_on();
        local(answers_a_changing_tool_waiting(claude_sdk()));
    }

    #[test]
    fn refuses_a_call_once_its_turn_has_ended_and_once_its_session_has_closed_leaving_nothing() {
        let _coordinator = coordinator_on();
        local(refuses_a_call_with_no_turn(claude_sdk()));
    }

    // describe("coordinator tools across transports (#1904)")

    #[test]
    fn every_transport_showed_its_agent_the_same_tools() {
        let _coordinator = coordinator_on();
        local(async {
            let scripted = offers_the_gateways_tools(Rc::new(InProcess)).await;
            assert_eq!(offers_the_gateways_tools(claude_sdk()).await, scripted);
        });
    }

    /// Of coordinator-service-1881.test.ts. Claude Code uses the coordinator's `list_runs`.
    #[test]
    fn hosts_a_turn_with_no_tools_of_its_own_reaching_the_gateway_in_process() {
        let _coordinator = coordinator_on();
        local(async {
            let claude = stand_in();
            let transport: Rc<dyn Transport> = claude.clone();
            let s = Stand::over(&transport, list_runs()).await;
            let turn = s.turn("hello").await;
            let thread = to_value(&s.on.thread(&s.thread).await);
            assert_includes(&thread["turns"][0], json!({ "id": turn, "status": "completed" }));
            let calls = thread["toolCalls"].as_array().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["tool"], json!("list_runs"));
            assert_eq!(calls[0]["result"]["outcome"], json!("ok"));
            let refs = calls[0]["result"]["refs"].as_array().unwrap();
            assert!(refs.contains(&json!("run-parent")), "{refs:?}");
            let last = thread["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(last["role"], json!("agent"));
            assert!(last["text"].as_str().unwrap().contains("run-parent"), "{last}");

            // Opened tool-only: Claude Code with no built-in tools, told only the gateway's server name.
            let argv = claude.logged("argv").expect("Claude Code's arguments");
            for option in ["--tools=", "--setting-sources=", "--strict-mcp-config"] {
                assert!(argv.as_array().unwrap().contains(&json!(option)), "{option}: {argv}");
            }
            let sent = claude.all_logged("in");
            let mut requests = sent.iter().map(|sent| &sent["request"]);
            let opened = requests.find(|request| request["subtype"] == "initialize").unwrap();
            assert_eq!(opened["sdkMcpServers"], json!([COORDINATOR_MCP_SERVER]));
            // No credential reaches Claude Code: neither person's token is in its environment or arguments.
            let raw = stringify(&json!({ "argv": argv, "env": claude.logged("env").unwrap() }));
            for token in [&s.on.owner, &s.on.other] {
                assert!(!raw.contains(token.rsplit('.').next().unwrap()));
            }
            s.on.daemon.close().await;
        });
    }
}
