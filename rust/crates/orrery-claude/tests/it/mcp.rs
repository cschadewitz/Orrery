//! Orrery-run MCP servers on the Claude Agent SDK route (#1125): Claude is given an in-process SDK server by
//! name only, and every request it makes goes through Orrery's MCP relay with the ACP route's checks, decided
//! by the permission bridge. From packages/agents/test/claude-sdk-mcp-1125.test.ts.
//!
//! A real stdio MCP server stands behind the relay. The test plays Claude: it makes the requests the adapter
//! passes on, after the hook and the ask Claude makes before it calls a tool.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, AbortSignal, ErrorCode, Promise, json, silent_logger};
use orrery_claude::adapter::{McpError, SdkMcpServer};
use orrery_claude::mcp_servers::{check_claude_sdk_mcp_servers, claude_sdk_mcp_servers};
use orrery_claude::permission_bridge::{ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions};
use orrery_contracts::acp::Implementation;
use orrery_contracts::agents::AgentHost;
use orrery_contracts::agents::model::{LocalHost as LocalSpec, PermissionPolicy};
use orrery_hosts::LocalHost;
use orrery_js::json::stringify;
use orrery_mcp::{McpRelay, McpRelayOptions, RelayedMcpServer};
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::{Seen, Turn, allow_but, loading};
use crate::stand::{Stand, fails_as, stand};

const SECRET: &str = "mcp-1125-secret-value";

/// Logs each request it gets, with the tool's name and its `_meta`, and says whether it has its secret.
pub const TOUCH_SERVER: &str = r#"
const rl = require("node:readline").createInterface({ input: process.stdin });
const fs = require("node:fs");
const log = (line) => fs.appendFileSync(process.env.SERVER_LOG, line + "\n");
log("started");
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  const { name, _meta: meta } = m.params ?? {};
  log((m.method || "response") + (name ? " " + name : "") + (meta ? " meta=" + JSON.stringify(meta) : ""));
  if (m.method === "initialize")
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "real", version: "1" } } });
  else if (m.method === "tools/list")
    send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", inputSchema: { type: "object" } }] } });
  else if (m.method === "tools/call")
    send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "secret is " + (process.env.API_TOKEN === "mcp-1125-secret-value" ? "here" : "missing") }] } });
  else if (m.id !== undefined) send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no" } });
});
"#;

pub fn local_host() -> Rc<dyn AgentHost> {
    Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())))
}

/// A server that runs `script`, which logs to `server.log` in the stand's directory.
pub fn server(s: &Stand, name: &str, script: &str, env: &[(&str, &str)]) -> RelayedMcpServer {
    let log = s.dir.join("server.log");
    let own = [("SERVER_LOG", log.as_str())];
    RelayedMcpServer {
        name: name.to_owned(),
        command: "node".into(),
        args: vec![s.dir.write("server.cjs", script)],
        env: own
            .iter()
            .chain(env)
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
    }
}

pub fn server_log(s: &Stand) -> String {
    std::fs::read_to_string(s.dir.join("server.log")).unwrap_or_default()
}

/// Claude's side of one MCP server that Orrery runs.
pub struct Relayed {
    pub bridge: Rc<ClaudeSdkPermissionBridge>,
    pub relay: McpRelay,
    pub servers: indexmap::IndexMap<String, SdkMcpServer>,
    server: String,
    cwd: String,
}

impl Relayed {
    /// The server behind a relay that asks this bridge, on `host`; `forms`: with somebody to put a form to.
    pub fn new(
        s: &Stand,
        bridge: ClaudeSdkPermissionBridgeOptions,
        server: RelayedMcpServer,
        host: Rc<dyn AgentHost>,
    ) -> Self {
        // As the session wires it: a server is offered forms only with somebody to put one to.
        let forms = bridge.ask_elicitation.is_some();
        let bridge = ClaudeSdkPermissionBridge::new(bridge);
        let name = server.name.clone();
        let relay = McpRelay::new(McpRelayOptions {
            host,
            cwd: s.dir.path().to_owned(),
            env: None,
            withheld_env: Vec::new(),
            redact: Rc::new(|text| text.replace(SECRET, "[redacted]")),
            servers: vec![server],
            local: Vec::new(),
            admitted: Promise::resolved(true),
            logger: silent_logger(),
            client_info: Implementation::new("orrery", "0"),
            authorize: bridge.authorize_mcp_callback(),
            elicit: forms.then(|| bridge.elicit_mcp_callback()),
            start_timeout_ms: Some(10_000),
            request_timeout_ms: None,
            exit_grace_ms: None,
        });
        let as_it_is: orrery_claude::mcp_servers::Redact = Rc::new(|value| value);
        Relayed {
            servers: claude_sdk_mcp_servers(&relay, [&*name], &as_it_is),
            bridge,
            relay,
            server: name,
            cwd: s.dir.path().to_owned(),
        }
    }

    pub async fn list(&self) -> Result<Value, McpError> {
        let tools = &self.servers[&self.server].tools;
        tools.list(None, AbortSignal::never()).await
    }

    /// Claude's call of `touch`, for this tool use of its if it names one.
    pub async fn call(&self, tool_use: Option<&str>, arguments: Value) -> Result<Value, McpError> {
        let mut params = json!({ "name": "touch", "arguments": arguments });
        if let Some(id) = tool_use {
            params["_meta"] = json!({ "claudecode/toolUseId": id });
        }
        let tools = &self.servers[&self.server].tools;
        tools.call(params, AbortSignal::never()).await
    }

    /// What Claude does before an MCP tool call, for this tool use: the hook, which settles where the call runs
    /// (#1123), then the ask.
    pub async fn asks(&self, tool_use: &str, input: Value) -> Value {
        self.asks_of(tool_use, input, "sdk").await
    }

    /// The same, of a server Claude says comes from `source`.
    pub async fn asks_of(&self, tool_use: &str, input: Value, source: &str) -> Value {
        let tool = format!("mcp__{}__touch", self.server);
        let hooked = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": tool,
            "tool_input": input,
            "tool_use_id": tool_use,
            "cwd": self.cwd,
        });
        self.bridge.pre_tool_use(&hooked).await;
        let context = json!({ "toolUseID": tool_use, "mcpServer": { "name": self.server, "source": source } });
        let signal = AbortSignal::never();
        self.bridge.can_use_tool(&tool, &input, &context, &signal).await
    }
}

/// The request failed, and Claude is told `why`.
#[track_caller]
pub fn refused(answer: Result<Value, McpError>, why: &str) {
    let error = answer.expect_err("a refusal");
    assert!(error.message.contains(why), "{error:?}");
}

/// The policy as it is now, which a test may change.
type Policy = Rc<RefCell<PermissionPolicy>>;

fn allow_all() -> PermissionPolicy {
    allow_but(json!([]))
}

/// Allows everything but `touch`.
fn but_touch(decision: &str) -> PermissionPolicy {
    allow_but(json!([{ "match": { "titlePattern": "^tools: touch$" }, "decision": decision }]))
}

struct Setup {
    claude: Relayed,
    policy: Policy,
    seen: Rc<Seen>,
    turn: Rc<Turn>,
    session: AbortController,
}

impl Setup {
    /// A live turn under `policy`, with a person who allows whatever is asked if `answered`.
    fn new(s: &Stand, policy: PermissionPolicy, answered: bool) -> Self {
        let turn = Rc::new(Turn::default());
        let seen = Rc::new(Seen::default());
        let session = AbortController::new();
        let policy = Rc::new(RefCell::new(policy));
        let mut bridge = turn.bridge(s);
        bridge.load_policy = Some(loading(&policy));
        bridge.session_signal = session.signal();
        bridge.ask_permission = seen.people(Some("allow")).filter(|_| answered);
        let tools = server(s, "tools", TOUCH_SERVER, &[("API_TOKEN", SECRET)]);
        Setup {
            claude: Relayed::new(s, bridge, tools, local_host()),
            policy,
            seen,
            turn,
            session,
        }
    }
}

#[track_caller]
fn touched(answer: Result<Value, McpError>) {
    let answer = stringify(&answer.expect("an answer"));
    assert!(answer.contains("secret is here"), "{answer}");
}

#[test]
fn gives_claude_an_in_process_server_by_name_with_no_command_or_environment() {
    stand(async |s| {
        let t = Setup::new(s, allow_all(), false);
        assert_eq!(t.claude.servers.keys().collect::<Vec<_>>(), ["tools"]);
        // All there is of a server: no command, no arguments, no environment.
        let SdkMcpServer {
            name,
            version,
            instructions,
            tools: _,
        } = &t.claude.servers["tools"];
        assert_eq!((&**name, &**version, instructions), ("tools", "0", &None));
        // Nothing started for being declared.
        assert_eq!(server_log(s), "");
        t.claude.relay.close().await;
    });
}

#[test]
fn lists_the_servers_tools_in_a_live_session_and_runs_a_call_the_policy_allows_with_its_secret() {
    stand(async |s| {
        let t = Setup::new(s, allow_all(), false);
        let listed = t.claude.list().await.unwrap();
        let tools = json!([{ "name": "touch", "inputSchema": { "type": "object" } }]);
        assert_eq!(listed, json!({ "tools": tools }));
        touched(t.claude.call(Some("toolu_1"), json!({})).await);
        // Claude's own key stays on Orrery's side.
        assert!(!server_log(s).contains("claudecode/toolUseId"));
        t.claude.relay.close().await;
    });
}

#[test]
fn refuses_a_tool_call_outside_a_live_turn_and_it_never_reaches_the_server() {
    stand(async |s| {
        let t = Setup::new(s, allow_all(), false);
        t.turn.end();
        refused(t.claude.call(Some("toolu_1"), json!({})).await, "no live turn");
        assert!(!server_log(s).contains("tools/call"));
        t.claude.relay.close().await;
    });
}

#[test]
fn serves_a_call_the_policy_asks_about_once_after_the_person_allowed_that_tool_use() {
    stand(async |s| {
        let t = Setup::new(s, but_touch("ask"), true);
        assert_eq!(t.claude.asks("toolu_1", json!({})).await["behavior"], "allow");
        assert_eq!(t.seen.asked(), ["tools: touch"]);
        touched(t.claude.call(Some("toolu_1"), json!({})).await);
        // The answer was for that one tool use: the same id again is not allowed, and nobody is asked twice.
        refused(t.claude.call(Some("toolu_1"), json!({})).await, "nobody was asked");
        assert_eq!(t.seen.asked().len(), 1);
        assert_eq!(server_log(s).matches("tools/call").count(), 1);
        t.claude.relay.close().await;
    });
}

#[test]
fn never_asks_from_the_relay_a_call_the_policy_asks_about_with_no_answer_for_it_is_refused() {
    stand(async |s| {
        let t = Setup::new(s, but_touch("ask"), true);
        refused(t.claude.call(Some("toolu_9"), json!({})).await, "nobody was asked");
        refused(t.claude.call(None, json!({})).await, "nobody was asked");
        assert!(t.seen.asked().is_empty());
        assert!(!server_log(s).contains("tools/call"));
        t.claude.relay.close().await;
    });
}

#[test]
fn ties_an_answer_to_its_tool_uses_arguments() {
    stand(async |s| {
        let t = Setup::new(s, but_touch("ask"), true);
        t.claude.asks("toolu_1", json!({ "path": "a" })).await;
        let other = t.claude.call(Some("toolu_1"), json!({ "path": "b" })).await;
        refused(other, "nobody was asked");
        assert!(!server_log(s).contains("tools/call"));
        t.claude.relay.close().await;
    });
}

#[test]
fn lets_a_deny_since_win_over_any_answer_and_an_automatic_allow_only_while_the_policy_still_allows() {
    stand(async |s| {
        let t = Setup::new(s, but_touch("ask"), true);
        t.claude.asks("toolu_1", json!({})).await;
        t.policy.replace(but_touch("deny"));
        refused(t.claude.call(Some("toolu_1"), json!({})).await, "denies");

        t.policy.replace(allow_all());
        assert_eq!(t.claude.asks("toolu_2", json!({})).await["behavior"], "allow");
        t.policy.replace(but_touch("ask"));
        refused(t.claude.call(Some("toolu_2"), json!({})).await, "nobody was asked");
        assert_eq!(t.seen.asked().len(), 1, "the second allow was the policy's");
        assert!(!server_log(s).contains("tools/call"));
        t.claude.relay.close().await;
    });
}

#[test]
fn serves_nothing_once_the_session_has_ended() {
    stand(async |s| {
        let t = Setup::new(s, allow_all(), false);
        t.session.abort_default();
        refused(t.claude.list().await, "session has ended");
        t.claude.relay.close().await;
    });
}

#[test]
fn refuses_server_names_claudes_tool_names_cannot_carry_unambiguously() {
    let check = |names: &[&str]| check_claude_sdk_mcp_servers("claude-sdk", names.iter().copied());
    let long = "x".repeat(65);
    for name in ["a__b", "_a", "a_", "a b", &long, ""] {
        fails_as(check(&[name]), ErrorCode::NotSupported, "unambiguous");
    }
    fails_as(check(&["a", "a"]), ErrorCode::ConfigInvalid, "two MCP servers");
    check(&["git-hub_tools2"]).unwrap();
}

// ---- a whole session, with the stand-in as Claude, which can list a server's tools on its own ----

/// What the stand-in needs to list the tools of `tools`, and the options that give it that server.
fn with_tools(s: &Stand, o: &mut orrery_claude::session::ClaudeSdkSessionOptions) {
    o.host = Some(local_host());
    o.mcp_servers = vec![server(s, "tools", TOUCH_SERVER, &[])];
    o.exit_grace_ms = 1_000;
}

/// The answers to the stand-in's listings, once there is one.
async fn listings(s: &Stand) -> Vec<String> {
    for _ in 0..200 {
        let answers = s.logged("claude.log", "mcp");
        if !answers.is_empty() {
            return answers.iter().map(stringify).collect();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the listing was never answered");
}

#[test]
fn serves_a_listing_claude_sends_while_starting_once_the_session_is_ready() {
    stand(async |s| {
        let log = s.dir.join("claude.log");
        let env = [("STAND_IN_LOG", &*log), ("STAND_IN_MCP_EARLY", "tools")];
        let session = s.open_with(&env, |o| with_tools(s, o)).await;
        let answers = listings(s).await;
        assert!(answers[0].contains(r#""name":"touch""#), "{answers:?}");
        assert!(server_log(s).contains("started"));
        session.close().await.unwrap();
    });
}

#[test]
fn starts_no_server_for_a_session_that_never_became_ready() {
    stand(async |s| {
        let log = s.dir.join("claude.log");
        let env = [
            ("STAND_IN_LOG", &*log),
            ("STAND_IN_MCP_EARLY", "tools"),
            ("STAND_IN_STARTUP", "silent"),
        ];
        s.refused(&env, |o| {
            with_tools(s, o);
            // Claude Code has to start and ask within it, and here the adapter starts first. It never gets ready,
            // however long it has.
            o.startup_timeout_ms = 3_000;
        })
        .await;
        let answers = listings(s).await;
        let told = answers[0].contains("not admitted") || answers[0].contains("session closed");
        assert!(told, "{answers:?}");
        assert_eq!(server_log(s), "");
    });
}

#[test]
fn starts_no_server_once_teardown_has_begun() {
    stand(async |s| {
        let log = s.dir.join("claude.log");
        let env = [
            ("STAND_IN_LOG", &*log),
            ("STAND_IN_MCP_ON_END", "tools"),
            ("STAND_IN_STUBBORN", "1"),
        ];
        let session = s.open_with(&env, |o| with_tools(s, o)).await;
        session.close().await.unwrap();
        assert_eq!(server_log(s), "");
    });
}
