//! Tool-only sessions (#1904), the parts that need no session. From
//! packages/agents/test/claude-sdk-tool-only-1904.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result, json};
use orrery_claude::adapter::SdkMcpServer;
use orrery_claude::tool_only::*;
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_js::json::{parse, stringify, to_value};
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value};

use crate::support::run;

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
