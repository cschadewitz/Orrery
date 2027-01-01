//! Tool-only sessions (#1904): Claude Code with no tools of its own and Orrery's in-process servers as its only
//! ones. From packages/agents/test/claude-sdk-tool-only-1904.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::tool_only::{TOOL_ONLY_UNAVAILABLE, ToolOnlyConditions, tool_only_refusal};
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result, json, silent_logger};
use orrery_claude::adapter::SdkMcpServer;
use orrery_claude::permission_bridge::{
    ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions, denials,
};
use orrery_claude::tool_only::*;
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec};
use orrery_testkit::assert_includes;
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value};

use crate::support::{agent, run};

const LIST_RUNS: &str = "mcp__orrery-coordinator__list_runs";

/// A server Orrery answers, which records what it was asked.
struct Gateway {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
    calls: RefCell<Vec<(String, Value, Option<String>)>>,
}

impl Gateway {
    fn new(name: &str, tools: &[&str]) -> Rc<Self> {
        Rc::new(Gateway {
            info: LocalMcpServerInfo {
                name: name.to_owned(),
                version: "0.1.0".to_owned(),
            },
            tools: tools
                .iter()
                .map(|name| LocalMcpTool {
                    name: (*name).to_owned(),
                    description: "Lists runs.".to_owned(),
                    input_schema: Map::from_iter([("type".to_owned(), "object".into())]),
                })
                .collect(),
            calls: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl LocalMcpServer for Gateway {
    fn name(&self) -> &str {
        &self.info.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn instructions(&self) -> Option<&str> {
        Some("These are the only tools you have.")
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    async fn call(
        &self,
        tool: &str,
        args: Value,
        _signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        self.calls
            .borrow_mut()
            .push((tool.to_owned(), args.clone(), context.turn_id));
        if args.get("fail").is_some() {
            return Err(OrreryError::new(ErrorCode::ConfigInvalid, "no such run"));
        }
        Ok(LocalMcpToolResult::text("run-1"))
    }
}

fn answered(result: std::result::Result<Value, OrreryError>) -> Answer {
    match result {
        Ok(value) => Answer::Output(stringify(&value)),
        Err(e) => {
            let details = e.details().map(|details| stringify(&to_value(details)));
            Answer::error(Some(e.code().as_str()), e.message(), details.as_deref())
        }
    }
}

#[test]
fn starts_accepts_and_sends_what_the_typescript_does() {
    orrery_vectors::load("claude/tool-only.launch").check(|_| {
        let mut options =
            json!({ "tools": 1, "disallowedTools": 1, "settingSources": 1, "plugins": 1, "mcpServers": {} });
        claude_sdk_tool_only_options(options.as_object_mut().unwrap());
        answered(Ok(
            json!({ "options": options, "settings": claude_sdk_tool_only_settings() }),
        ))
    });
    orrery_vectors::load("claude/tool-only.problem").check(|case| {
        let input = parse(&case.input).unwrap();
        let on = |key: &str| input["asked"].get(key).is_some();
        let count = |key: &str| usize::from(on(key));
        let asked = ClaudeSdkToolOnlyAsked {
            orrery_read: on("orreryRead"),
            mcp_servers: count("mcpServers"),
            subagents: count("subagents"),
            output_schema: on("outputSchema"),
            file_checkpoints: on("fileCheckpoints"),
            fork: on("fork"),
            remote: on("remote"),
        };
        let servers = input["servers"].as_array().unwrap().iter().map(|server| {
            let tools = server["tools"].as_array().unwrap();
            let tools: Vec<&str> = tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
            Gateway::new(server["name"].as_str().unwrap(), &tools) as Rc<dyn LocalMcpServer>
        });
        let tool_only = ClaudeSdkToolOnly {
            servers: servers.collect(),
        };
        match claude_sdk_tool_only_problem("coord", &tool_only, asked) {
            Some(problem) => answered(Err(problem)),
            None => Answer::undefined(),
        }
    });
    orrery_vectors::load("claude/tool-only.breach").check(|case| {
        let input = parse(&case.input).unwrap();
        let allowed = HashSet::from(["mcp__orrery-coordinator__list_runs".to_owned()]);
        answered(Ok(json!(claude_sdk_tool_only_breach(
            &input["init"],
            &allowed,
            &["orrery-coordinator"]
        ))))
    });
    orrery_vectors::load("claude/tool-only.text").check(|case| {
        let input = parse(&case.input).unwrap();
        answered(Ok(claude_sdk_tool_only_text(input["text"].as_str().unwrap()).into()))
    });
}

async fn call(server: &SdkMcpServer, name: &str, arguments: Value) -> Value {
    let params = json!({ "name": name, "arguments": arguments });
    server.tools.call(params, AbortSignal::never()).await.unwrap()
}

#[test]
fn a_server_answers_nothing_before_the_inventory_is_verified_nor_outside_a_live_turn() {
    run(async {
        let gateway = Gateway::new("orrery-coordinator", &["list_runs"]);
        let verified = Rc::new(Cell::new(false));
        let turn = Rc::new(RefCell::new(Some("turn-1".to_owned())));
        let server = claude_sdk_local_server(
            gateway.clone(),
            Rc::new({
                let turn = turn.clone();
                move || turn.borrow().clone()
            }),
            Rc::new({
                let verified = verified.clone();
                move || verified.get()
            }),
        );
        assert_eq!(
            (
                server.name.as_str(),
                server.version.as_str(),
                server.instructions.as_deref()
            ),
            (
                "orrery-coordinator",
                "0.1.0",
                Some("These are the only tools you have.")
            )
        );
        assert_eq!(
            server.tools.list(None, AbortSignal::never()).await.unwrap(),
            json!({ "tools": [{
                "name": "list_runs", "description": "Lists runs.", "inputSchema": { "type": "object" },
            }] })
        );
        let failure = |text: &str| json!({ "isError": true, "content": [{ "type": "text", "text": text }] });
        // A call before any inventory was shown is refused, even in a live turn.
        assert_eq!(
            call(&server, "list_runs", json!({})).await,
            failure(
                "Orrery has not verified that this Claude Code session has only these tools; this call was refused."
            )
        );
        assert!(gateway.calls.borrow().is_empty());
        verified.set(true);
        assert_eq!(
            call(&server, "list_runs", json!({ "limit": 1 })).await,
            json!({ "content": [{ "type": "text", "text": "run-1" }] })
        );
        assert_eq!(
            gateway.calls.take(),
            [("list_runs".to_owned(), json!({ "limit": 1 }), Some("turn-1".to_owned()))]
        );
        assert_eq!(
            call(&server, "no\"pe", json!({})).await,
            failure("no tool \"no\\\"pe\"")
        );
        // A tool that fails is the server's error, in its own words.
        let failed = server
            .tools
            .call(
                json!({ "name": "list_runs", "arguments": { "fail": true } }),
                AbortSignal::never(),
            )
            .await
            .unwrap_err();
        assert_eq!((failed.code, failed.message.as_str()), (-32603, "no such run"));
        gateway.calls.take();
        // Verified, but no live turn: still refused.
        turn.take();
        assert_eq!(
            call(&server, "list_runs", json!({})).await,
            failure("Orrery answers these tools only during a live turn; this call was refused.")
        );
        assert!(gateway.calls.borrow().is_empty());
    });
}

#[test]
fn names_each_tool_as_claude_does() {
    let servers: Vec<Rc<dyn LocalMcpServer>> = vec![Gateway::new("a", &["x", "y"]), Gateway::new("b", &["x"])];
    assert_eq!(
        claude_sdk_tool_only_names(&servers),
        ["mcp__a__x", "mcp__a__y", "mcp__b__x"].map(str::to_owned).into()
    );
}

#[test]
fn the_permission_bridge_denies_every_tool_but_the_sessions_own_in_the_hook_and_at_claudes_ask() {
    run(async {
        let own = HashSet::from([LIST_RUNS.to_owned()]);
        let turn = || ClaudeSdkLiveTurn {
            id: "t".into(),
            signal: AbortSignal::never(),
            step: None,
        };
        let live = Rc::new(move || Some(turn()));
        let mut options = ClaudeSdkPermissionBridgeOptions::new("coord", "s", "/tmp", live, silent_logger());
        // Even with a policy that allows everything, no native tool runs.
        options.permissions = agent(json!({ "permissions": { "default": "allow", "rules": [] } })).permissions;
        options.orrery_tools = own.clone();
        options.tool_only = Some(own);
        let bridge = ClaudeSdkPermissionBridge::new(options);
        let hook = async |tool: &str| {
            let call = json!({
                "hook_event_name": "PreToolUse",
                "tool_name": tool,
                "tool_input": { "command": "echo hi", "file_path": "/tmp/x" },
                "tool_use_id": format!("u-{tool}"),
                "session_id": "s",
                "transcript_path": "",
                "cwd": "/tmp",
            });
            bridge.pre_tool_use(&call).await
        };
        let ask = async |tool: &str, input: Value| {
            let context = json!({ "toolUseID": format!("a-{tool}") });
            bridge.can_use_tool(tool, &input, &context, &AbortSignal::never()).await
        };
        for tool in [
            "Bash",
            "Edit",
            "Read",
            "Write",
            "TodoWrite",
            "AskUserQuestion",
            "WebFetch",
        ] {
            let denied = json!({ "permissionDecision": "deny", "permissionDecisionReason": denials::TOOL_ONLY });
            assert_includes(&hook(tool).await, json!({ "hookSpecificOutput": denied }));
        }
        assert_eq!(hook(LIST_RUNS).await, json!({}));
        for tool in ["Bash", "Edit", "Read"] {
            assert_includes(
                &ask(tool, json!({ "command": "x" })).await,
                json!({ "behavior": "deny", "message": denials::TOOL_ONLY }),
            );
        }
        assert_eq!(ask(LIST_RUNS, json!({})).await["behavior"], "allow");
    });
}

#[test]
fn the_claude_agent_sdk_route_qualifies_only_with_both_settings_on_and_on_this_machine() {
    let parsed = |raw: Value| -> AgentSpec { AGENT_SPEC_SCHEMA.read(&raw).unwrap() };
    let on = |coordinator, claude_sdk, local| ToolOnlyConditions {
        coordinator,
        claude_sdk,
        local,
    };
    let refusal = |agent: &AgentSpec, conditions| tool_only_refusal(agent, conditions).expect("a refusal");
    let sdk = parsed(json!({ "id": "sdk", "command": "claude", "driver": "claude-agent-sdk" }));
    assert!(tool_only_refusal(&sdk, on(true, true, true)).is_none());
    for conditions in [
        ToolOnlyConditions::default(),
        on(true, false, true),
        on(false, true, true),
        on(true, true, false),
    ] {
        let refused = refusal(&sdk, conditions);
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        assert_eq!(refused.detail("reason"), Some(&json!(TOOL_ONLY_UNAVAILABLE)));
        assert_eq!(refused.detail("route"), Some(&json!("claude-agent-sdk")));
    }
    // Every other route refuses whatever is on.
    for raw in [
        json!({ "id": "a", "command": "x" }),
        json!({ "id": "c", "command": "codex", "driver": "codex-app-server" }),
    ] {
        let refused = refusal(&parsed(raw), on(true, true, true));
        assert_eq!(refused.detail("reason"), Some(&json!(TOOL_ONLY_UNAVAILABLE)));
    }
}

/// Sessions over the stand-in.
#[cfg(unix)]
mod sessions {
    use orrery_claude::remote::CLAUDE_SDK_LAUNCH_VARIABLE;
    use orrery_claude::session::ClaudeSdkSessionOptions;
    use orrery_contracts::acp::StopReason;
    use orrery_contracts::agents::model::ConfiguredPermissionPolicy;
    use orrery_contracts::agents::{AgentSession, OpenSessionSubagent};
    use orrery_mcp::RelayedMcpServer;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::stand::{Heard, Stand, answer, failure, settings_of, stand, turn};

    const LOG: &str = "log.jsonl";
    const SERVER: &str = "orrery-coordinator";

    /// Tries a session whose only tool is the gateway's.
    async fn try_open(
        s: &Stand,
        env: &[(&str, &str)],
        change: impl FnOnce(&mut ClaudeSdkSessionOptions),
    ) -> (Result<Rc<dyn AgentSession>>, Rc<Gateway>) {
        let gateway = Gateway::new(SERVER, &["list_runs"]);
        let log = s.dir.join(LOG);
        let env: Vec<_> = [("STAND_IN_LOG", log.as_str())].iter().chain(env).copied().collect();
        let session = s.try_open(&env, |o| {
            o.agent = coordinator(json!({ "permissions": { "default": "deny", "rules": [] } }));
            o.tool_only = Some(ClaudeSdkToolOnly {
                servers: vec![gateway.clone()],
            });
            o.ask_permission = Some(Rc::new(|_, _, _| Box::pin(async { Ok(None) })));
            change(o);
        });
        (session.await, gateway)
    }

    async fn open(
        s: &Stand,
        env: &[(&str, &str)],
        change: impl FnOnce(&mut ClaudeSdkSessionOptions),
    ) -> (Rc<dyn AgentSession>, Rc<Gateway>) {
        let (session, gateway) = try_open(s, env, change).await;
        (session.expect("a session"), gateway)
    }

    fn coordinator(extra: Value) -> AgentSpec {
        let mut spec = json!({ "id": "coord", "cancelGraceMs": 2_000 });
        spec.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        agent(spec)
    }

    /// A policy that allows everything: only the session's tool-only gate stands between Claude and a native tool.
    fn allowing_everything(o: &mut ClaudeSdkSessionOptions) {
        o.agent = coordinator(json!({ "permissions": { "default": "allow", "rules": [] } }));
    }

    fn list_runs() -> String {
        format!("mcpcall {}", json!({ "server": SERVER, "name": "list_runs" }))
    }

    #[test]
    fn starts_claude_code_with_no_built_in_tools_settings_files_plugins_or_other_servers_and_says_so() {
        stand(async |s| {
            // Asked for settings files: a tool-only session reads none whatever the agent says.
            let asking = json!({ "claudeCode": { "settingSources": ["user", "project"] } });
            let (session, _) = open(s, &[], |o| o.agent = coordinator(asking)).await;
            assert!(session.own_tools_none());
            let argv = s.argv(LOG).remove(0);
            for word in ["--tools=", "--setting-sources=", "--strict-mcp-config"] {
                assert!(argv.iter().any(|arg| arg == word), "{word} in {argv:?}");
            }
            let disallowed = argv.iter().find_map(|arg| arg.strip_prefix("--disallowedTools="));
            let disallowed: Vec<&str> = disallowed.unwrap().split(',').collect();
            for tool in [
                "Bash", "Edit", "Read", "Write", "Glob", "Grep", "WebFetch", "Agent", "Skill",
            ] {
                assert!(disallowed.contains(&tool), "{tool} in {disallowed:?}");
            }
            for flag in ["--plugin-dir", "--mcp-config", "--agents"] {
                assert!(!argv.iter().any(|arg| arg.starts_with(flag)), "{flag} in {argv:?}");
            }
            // Claude Code's built-in plugins load with no settings file: each is off in the --settings layer.
            let settings = settings_of(&argv).unwrap();
            let plugins = settings["enabledPlugins"].as_object().unwrap();
            for name in [
                "agents-md",
                "telemetry",
                "privacy",
                "plugin-authoring",
                "verbs",
                "flag",
                "flag-gate",
            ] {
                let id = format!("cc-plugin-{name}@builtin");
                assert_eq!(plugins.get(&id), Some(&json!(false)), "{id}");
            }
            assert!(plugins.values().all(|on| *on == json!(false)), "{plugins:?}");
            assert_eq!(settings["switchModelsOnFlag"], false);
            // The gateway is an in-process server: Claude Code is told its name, and nothing to reach it with.
            assert_eq!(s.requests(LOG, "initialize")[0]["sdkMcpServers"], json!([SERVER]));
            let env = s.logged(LOG, "env").remove(0);
            let secret = |name: &String| {
                let name = name.to_uppercase();
                ["ORRERY", "TOKEN", "CREDENTIAL"].iter().any(|word| name.contains(word))
            };
            let secrets: Vec<&String> = env.as_object().unwrap().keys().filter(|name| secret(name)).collect();
            // Only the launch's marker (#1954), a random name on Linux that opens nothing.
            let marker: &[&str] = if cfg!(target_os = "linux") {
                &[CLAUDE_SDK_LAUNCH_VARIABLE]
            } else {
                &[]
            };
            assert_eq!(secrets, marker);
        });
    }

    #[test]
    fn serves_the_gateways_tools_in_a_live_turn_and_refuses_every_native_tool_request() {
        stand(async |s| {
            let (session, gateway) = open(s, &[("STAND_IN_INIT_SDK", "1")], allowing_everything).await;
            let heard = Heard::of(&session);
            let served = turn(&session, &list_runs()).await.unwrap();
            assert_eq!(served.stop_reason, StopReason::EndTurn);
            let calls = gateway.calls.borrow().clone();
            assert!(
                matches!(&calls[..], [(tool, _, Some(_))] if tool == "list_runs"),
                "{calls:?}"
            );
            assert!(heard.texts().concat().contains("run-1"));

            // Claude asks for Read, Bash, Grep and TodoWrite: Orrery denies each before it runs.
            let file = s.dir.join("x");
            assert_eq!(
                answer(&session, &format!("tools {file}")).await,
                json!({ "read": "denied", "bash": "denied", "grep": "denied", "todo": "denied" })
            );
            // An edit Claude Code asks about is denied the same way.
            let edit = json!({ "name": "Edit", "input": { "file_path": file }, "asks": true });
            assert_eq!(answer(&session, &format!("call {edit}")).await["ran"], "denied");
            assert_eq!(gateway.calls.borrow().len(), 1);
        });
    }

    /// The turn fails and Claude Code stops, with nothing of the gateway's called.
    async fn breached(s: &Stand, env: &[(&str, &str)], prompt: &str) {
        let (session, gateway) = open(s, env, allowing_everything).await;
        let failed = failure(turn(&session, prompt).await);
        assert!(failed.is(ErrorCode::NotSupported), "{env:?}: {failed:?}");
        assert_eq!(failed.detail("reason"), Some(&json!("tool-only-breached")), "{env:?}");
        session.closed().await;
        assert_eq!(gateway.calls.take(), [], "{env:?}");
    }

    fn list(items: &[Value]) -> String {
        stringify(&json!(items))
    }

    #[test]
    fn stops_the_session_when_a_turn_reports_a_tool_server_or_plugin_beyond_its_own() {
        stand(async |s| {
            let own = list(&[LIST_RUNS.into()]);
            let more = list(&[LIST_RUNS.into(), "Bash".into()]);
            let drive = list(&[json!({ "name": "claude.ai Drive" })]);
            let plugin = list(&[json!({ "name": "p", "path": "/p" })]);
            for env in [
                &[("STAND_IN_INIT_TOOLS", more.as_str())][..],
                &[("STAND_IN_INIT_TOOLS", &own), ("STAND_IN_INIT_MCP", &drive)],
                &[("STAND_IN_INIT_TOOLS", "[]"), ("STAND_IN_INIT_PLUGINS", &plugin)],
            ] {
                breached(s, env, "hello").await;
            }
        });
    }

    #[test]
    fn fails_closed_before_any_call_when_a_turns_inventory_is_missing_or_malformed() {
        stand(async |s| {
            let own = list(&[LIST_RUNS.into()]);
            let not_a_list = stringify(&json!({ "tools": LIST_RUNS }));
            let a_name = stringify(&json!(SERVER));
            let sdk = ("STAND_IN_INIT_SDK", "1");
            for env in [
                // No init at all: the turn runs, and the call is made, with nothing shown first.
                &[sdk, ("STAND_IN_INIT_OMIT", "1")][..],
                // Lists that are absent or not lists are not evidence of anything.
                &[("STAND_IN_INIT_TOOLS", &own)],
                &[sdk, ("STAND_IN_INIT_NO_PLUGINS", "1")],
                &[sdk, ("STAND_IN_INIT_TOOLS", &not_a_list)],
                &[sdk, ("STAND_IN_INIT_MCP", &a_name)],
                // Its own server not reported: the tools it lists are not shown to come from it.
                &[("STAND_IN_INIT_TOOLS", &own), ("STAND_IN_INIT_MCP", "[]")],
            ] {
                breached(s, env, &list_runs()).await;
            }
        });
    }

    #[test]
    fn never_sends_a_persons_message_as_a_slash_command() {
        stand(async |s| {
            let (session, _) = open(s, &[("STAND_IN_INIT_SDK", "1")], |_| {}).await;
            turn(&session, "/init now").await.unwrap();
            let heard = s.logged(LOG, "in");
            let sent = heard.iter().find(|heard| heard["type"] == "user").unwrap();
            assert_eq!(
                sent["message"]["content"][0]["text"],
                "The person's message:\n/init now"
            );
        });
    }

    #[test]
    fn refuses_before_claude_code_starts_anything_that_would_give_it_a_tool_of_its_own() {
        type Change = fn(&mut ClaudeSdkSessionOptions);
        let changes: [(&str, Change); 5] = [
            ("Orrery's read", |o| o.orrery_read = true),
            ("a subagent", |o| {
                o.subagents = vec![OpenSessionSubagent {
                    role: "r".into(),
                    agent_id: "a".into(),
                    permissions: ConfiguredPermissionPolicy::default(),
                    description: "d".into(),
                    prompt: "p".into(),
                    tools: None,
                    model: None,
                    background: None,
                }];
            }),
            ("a typed result", |o| {
                o.output_schema = Some(Map::from_iter([("type".to_owned(), "object".into())]));
            }),
            ("file checkpoints", |o| o.file_checkpoints = true),
            ("an MCP server", |o| {
                o.mcp_servers = vec![RelayedMcpServer {
                    name: "fs".into(),
                    command: "x".into(),
                    args: Vec::new(),
                    env: Default::default(),
                }];
            }),
        ];
        stand(async |s| {
            for (what, change) in changes {
                let refused = failure(try_open(s, &[], change).await.0);
                assert!(refused.is(ErrorCode::NotSupported), "{what}: {refused:?}");
                assert_eq!(
                    refused.detail("reason"),
                    Some(&json!("tool-only-unavailable")),
                    "{what}"
                );
                assert!(s.argv(LOG).is_empty(), "{what}");
            }
        });
    }
}
