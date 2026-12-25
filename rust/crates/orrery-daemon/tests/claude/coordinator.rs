//! An MCP server that Orrery serves itself, as the coordinator's tool-only session has (#1881, #1904).

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result, json};
use orrery_contracts::agents::OpenSessionOptions;
use orrery_contracts::agents::local_mcp::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_js::json::Value;
use pretty_assertions::assert_eq;

use crate::place::Place;

/// Its one tool, as Claude Code names it.
pub const LIST_RUNS: &str = "mcp__orrery-coordinator__list_runs";

/// What that tool answers.
pub const RUNS: &str = "orrery-2428-run";

pub struct Coordinator {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
    pub calls: RefCell<Vec<String>>,
}

impl Coordinator {
    pub fn new() -> Rc<Coordinator> {
        let schema = json!({ "type": "object", "properties": {} });
        Rc::new(Coordinator {
            info: LocalMcpServerInfo {
                name: "orrery-coordinator".to_owned(),
                version: "0.1.0".to_owned(),
            },
            tools: vec![LocalMcpTool {
                name: "list_runs".to_owned(),
                description: "Lists runs.".to_owned(),
                input_schema: schema.as_object().unwrap().clone(),
            }],
            calls: RefCell::default(),
        })
    }

    /// The same session with this server's tool and none of the agent's own.
    pub fn alone(self: &Rc<Self>, mut options: OpenSessionOptions) -> OpenSessionOptions {
        options.own_tools_none = true;
        options.local_mcp_servers = Some(vec![self.clone()]);
        options
    }
}

/// No request offered the model any tool but the coordinator's. Claude Code also sends an inert entry of its
/// own ("never call this tool"), which it does not list among the session's tools and has nothing behind.
#[track_caller]
pub fn offered_nothing_else(p: &Place) {
    for request in p.model.requests.borrow().iter() {
        let tools = request["tools"].as_array().unwrap().iter();
        let mut names: Vec<_> = tools.map(|tool| tool["name"].as_str().unwrap()).collect();
        names.retain(|name| *name != "DeferredToolPlaceholder");
        assert_eq!(names, [LIST_RUNS]);
    }
}

#[async_trait(?Send)]
impl LocalMcpServer for Coordinator {
    fn name(&self) -> &str {
        &self.info.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    async fn call(
        &self,
        tool: &str,
        _args: Value,
        _signal: AbortSignal,
        _context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        self.calls.borrow_mut().push(tool.to_owned());
        Ok(LocalMcpToolResult::text(RUNS))
    }
}
