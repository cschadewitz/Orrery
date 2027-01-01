//! A minimal MCP client over stdio for the scripted agent (#1855): what an ACP agent without MCP over
//! ACP does with a server `session/new` declares by `command`, `args` and `env`. It starts the
//! process with its own environment plus the declared variables, speaks newline-delimited JSON-RPC
//! (MCP's stdio transport), initializes, lists the tools and makes `tools/call` requests.
//!
//! It keeps nothing of the declared environment beyond handing it to the child, and logs nothing.

use std::process::Stdio;

use orrery_base::{AbortSignal, Json, json, spawn};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};

use super::rpc::{Peer, RpcError};

const PROTOCOL_VERSION: &str = "2025-06-18";

pub(super) struct StdioMcpClient {
    peer: Peer,
    /// Killed when this client goes, and with it when the agent does.
    _child: Child,
}

impl StdioMcpClient {
    pub(super) fn new(command: &str, args: Vec<String>, env: Vec<(String, String)>) -> Result<Self, String> {
        let mut child = Command::new(command)
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| error.to_string())?;
        let (Some(stdin), Some(stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("a pipe is missing".to_owned());
        };
        // Drained so the child never blocks on a full pipe; not kept, since it may name its
        // environment.
        spawn(async move {
            let mut passed = [0; 4096];
            while stderr.read(&mut passed).await.is_ok_and(|read| read > 0) {}
        });
        let peer = Peer::new(Box::new(stdin));
        let answers = peer.clone();
        spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(message) = orrery_js::json::parse(line.trim()) {
                    answers.answered(&message);
                }
            }
            answers.close("stdio MCP server exited");
        });
        Ok(StdioMcpClient { peer, _child: child })
    }

    /// Initialize and list the tools: what an agent does when its session starts.
    pub(super) async fn start(&self) -> Result<usize, RpcError> {
        let hello = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": super::AGENT_NAME, "version": super::VERSION },
        });
        self.peer.request("initialize", hello, None).await?;
        self.peer.notify("notifications/initialized", Json::Null).await;
        let listed = self.peer.request("tools/list", json!({}), None).await?;
        Ok(listed["tools"].as_array().map_or(0, Vec::len))
    }

    /// One `tools/call`: the raw result.
    pub(super) async fn call_tool(&self, name: &str, arguments: Json, signal: &AbortSignal) -> Result<Json, RpcError> {
        let call = self
            .peer
            .request("tools/call", json!({ "name": name, "arguments": arguments }), None);
        match signal.race(call).await {
            Ok(answer) => answer,
            Err(_) => Err(RpcError::plain("cancelled")),
        }
    }
}
