//! What the driver gives the SDK: its plain options as JSON, and the callbacks beside them.

use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, LocalBoxFuture};
use serde_json::{Map, Value};

use crate::process::OwnedClaudeProcess;

/// How the adapter is started: Node, the adapter's script, and what Node needs around it (Orrery
/// Desktop runs its own Electron as Node, which takes a variable). The rest of its environment is
/// the daemon's.
#[derive(Clone, Debug, Default)]
pub struct ClaudeAdapterProgram {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

/// An error the SDK gave: its class name, and for a refused claim the SDK's own fixed code. Its
/// text stays in the adapter, since it can hold what Claude Code printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SdkError {
    pub name: String,
    pub code: Option<String>,
}

impl SdkError {
    pub(super) fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            code: None,
        }
    }

    /// The adapter ended, or never started, with this still unanswered.
    pub(super) fn adapter_gone() -> Self {
        Self::named("ClaudeAdapterExited")
    }

    pub(super) fn from_json(error: &Value) -> Self {
        let text = |key: &str| error.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            name: text("name").unwrap_or_else(|| "Error".to_owned()),
            code: text("code"),
        }
    }
}

/// An error an MCP server answers a request with.
#[derive(Clone, Debug, PartialEq)]
pub struct McpError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

/// `(input, toolUseID, { signal })`, answering the hook's output.
pub type HookCallback = Rc<dyn Fn(Value, Option<String>, AbortSignal) -> LocalBoxFuture<'static, Value>>;
/// `(toolName, input, context)`, answering a permission result. `context` holds everything Claude
/// Code said about the ask.
pub type CanUseTool = Rc<dyn Fn(String, Value, Value, AbortSignal) -> LocalBoxFuture<'static, Value>>;
/// `(request, { signal })`, answering a dialog result.
pub type OnUserDialog = Rc<dyn Fn(Value, AbortSignal) -> LocalBoxFuture<'static, Value>>;

#[derive(Clone)]
pub struct HookMatcher {
    pub matcher: Option<String>,
    /// `onFailure: "block"`: a hook that fails blocks what it guards.
    pub blocks_on_failure: bool,
    pub hooks: Vec<HookCallback>,
}

impl HookMatcher {
    /// A matcher for every tool whose failure lets the action go ahead.
    pub fn observing(hook: HookCallback) -> Self {
        Self {
            matcher: None,
            blocks_on_failure: false,
            hooks: vec![hook],
        }
    }
}

/// The matchers for each hook event, in the order they are registered.
pub type Hooks = IndexMap<&'static str, Vec<HookMatcher>>;

/// The two requests Claude makes of an in-process MCP server.
#[async_trait(?Send)]
pub trait SdkMcpTools {
    async fn list(&self, params: Option<Value>, signal: AbortSignal) -> Result<Value, McpError>;
    async fn call(&self, params: Value, signal: AbortSignal) -> Result<Value, McpError>;
}

/// An in-process MCP server (`type: "sdk"`), and what it says about itself.
#[derive(Clone)]
pub struct SdkMcpServer {
    pub name: String,
    pub version: String,
    pub instructions: Option<String>,
    pub tools: Rc<dyn SdkMcpTools>,
}

/// The SDK's `Options`.
pub struct SdkOptions {
    /// Every option that is plain data, under the SDK's own names.
    pub plain: Map<String, Value>,
    pub hooks: Hooks,
    pub can_use_tool: CanUseTool,
    /// The dialog kinds that are declared, and who answers them.
    pub dialogs: Option<(Vec<String>, OnUserDialog)>,
    /// By the name Claude knows each server under.
    pub mcp_servers: IndexMap<String, SdkMcpServer>,
    /// `abortController`: aborting it ends the query at once.
    pub abort: AbortSignal,
    /// Where `spawnClaudeCodeProcess` starts Claude Code.
    pub process: Rc<OwnedClaudeProcess>,
}

/// The per-session half of the options, given to a parked spare.
#[derive(Clone, Debug)]
pub struct ClaimOptions(pub Map<String, Value>);

/// What a spare answered a claim with.
#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub session_id: String,
    pub cwd: String,
    pub parked_ms: Option<f64>,
}
