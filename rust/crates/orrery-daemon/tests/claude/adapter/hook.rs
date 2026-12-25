//! Orrery's pre-tool hook in the Claude Code that the adapter runs.

use std::path::Path;

use orrery_base::{ErrorCode, json};
use orrery_core::util::hash::sha256_bytes;
use orrery_guards::claude_pre_tool_hook::{ClaudePreToolHookCommand, claude_pre_tool_hook_settings};
use orrery_guards::native_tool_hook_session::{
    CLAUDE_HOOK_VERIFIED_PAIRS, CLAUDE_HOOK_VERIFIED_PLATFORMS, HookVerifiedPair,
};
use orrery_guards::permissions::{permission_policy_path, read_permission_policy_file, replace_permission_policy_file};
use orrery_js::json::{Value, parse, to_value};
use orrery_js::regexp;
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use super::*;
use crate::place::{never_says, refused, says};

/// A Claude Code that is not the one the adapter brings; the workflow installs 2.1.329.
const OTHER_RUNTIME: &str = "ORRERY_CLAUDE_OTHER_RUNTIME";

fn pair(p: &Place) -> &'static HookVerifiedPair {
    let package = std::fs::read_to_string(package(p).join("package.json")).unwrap();
    let version = parse(&package).unwrap()["version"].clone();
    let mut pairs = CLAUDE_HOOK_VERIFIED_PAIRS.iter();
    pairs.find(|pair| pair.adapter == version).expect("a verified adapter")
}

fn digest(file: &Path) -> String {
    sha256_bytes(&std::fs::read(file).unwrap())
}

#[test]
fn admits_the_verified_adapter_with_the_claude_code_image_pinned_for_it() {
    adapted(async |p| {
        assert!(CLAUDE_HOOK_VERIFIED_PLATFORMS.contains(&std::env::consts::OS));
        // The Claude Code the adapter runs by default: the binary of the SDK it depends on exactly.
        let modules = package(p).ancestors().nth(2).unwrap().to_owned();
        let bundled = modules.join("@anthropic-ai/claude-agent-sdk-linux-x64/claude");
        assert_eq!(pair(p).images, [("linux-x64", digest(&bundled).as_str())]);
        // The factory finds the session's runtime process itself and hashes its image.
        close(open(p, &hooked(p, json!({})), &Person::declining()).await).await;
    });
}

#[test]
fn refuses_the_session_before_any_work_when_the_adapter_runs_another_claude_code() {
    adapted(async |p| {
        let other = std::env::var(OTHER_RUNTIME).unwrap_or_else(|_| panic!("{OTHER_RUNTIME} names no program"));
        let mut pinned = CLAUDE_HOOK_VERIFIED_PAIRS.iter().flat_map(|pair| pair.images);
        let digest = digest(Path::new(&other));
        assert!(!pinned.any(|(_, image)| *image == digest));
        let env = with(p.env("claude-config"), json!({ "CLAUDE_CODE_EXECUTABLE": other }));
        let spec = hooked(p, json!({ "env": env }));
        let refused = refused(try_open(p, &spec, &Person::declining()).await);
        assert_eq!(refused.code(), &ErrorCode::NotSupported);
        let why = regexp!(r"is not the one Orrery verified[\s\S]*remove nativeToolHook");
        assert!(why.test(refused.message()), "{}", refused.message());
        assert_eq!(marks(p), 0);
        // Nothing of the refused session is left in Orrery's private directory.
        let kept = "orrery/.orrery/private-execution/tool-hooks";
        assert!(!p.exists(kept) || p.dir.list(kept).is_empty());
    });
}

#[test]
fn checks_a_remembered_call_every_time_and_asks_through_orrery_once_a_rule_is_added() {
    adapted(async |p| {
        // Orrery allows the command by a configured rule (it no longer keeps standing shell grants, #702);
        // Claude Code allows it by its own remembered grant.
        let person = Person::declining();
        let session = open(p, &hooked(p, permitting()), &person).await;
        mark(&session).await;
        mark(&session).await;
        assert_eq!(marks(p), 2);
        // Claude remembered the grant, so neither call asked anybody.
        assert_eq!(person.titles(), [""; 0]);

        // A rule added to the live permission file mid-session applies to the very next call.
        let file = permission_policy_path(&p.at("orrery"));
        let rules = json!([{ "match": { "kind": "execute", "command": "echo" }, "decision": "ask" }]);
        let policy = to_value(&read_permission_policy_file(&file).await.unwrap());
        let policy = with(policy, json!({ "agents": { "claude": { "rules": rules } } }));
        std::fs::create_dir_all(p.at("orrery")).unwrap();
        replace_permission_policy_file(&file, &policy, Default::default())
            .await
            .unwrap();

        mark(&session).await;
        // The hook's "ask" arrived at Orrery as a permission request, was refused, and nothing ran.
        assert_eq!(person.titles(), [COMMAND]);
        assert_eq!(marks(p), 2);
        close(session).await;
    });
}

#[test]
fn blocks_a_remembered_call_that_a_configured_rule_denies_without_asking() {
    adapted(async |p| {
        let person = Person::declining();
        let denying = json!({ "permissions": { "rules": [rule("deny")] } });
        let session = open(p, &hooked(p, denying), &person).await;
        mark(&session).await;
        assert_eq!(marks(p), 0);
        assert_eq!(person.titles(), [""; 0]);
        close(session).await;
    });
}

/// How often the one command runs when Orrery allows everything and this is the hook.
async fn marks_with(p: &Place, command: &str, args: &[&str], timeout: Option<u32>) -> usize {
    let mut settings = claude_pre_tool_hook_settings(&ClaudePreToolHookCommand {
        command: command.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        attest_args: None,
    })
    .unwrap();
    if let Some(seconds) = timeout {
        settings["hooks"]["PreToolUse"][0]["hooks"][0]["timeout"] = json!(seconds);
    }
    let session = open_with(p, &hooked(p, always("allow")), &Person::declining(), Some(settings)).await;
    mark(&session).await;
    close(session).await;
    marks(p)
}

fn blocks_with(command: &str, args: &[&str], timeout: Option<u32>) {
    adapted(async |p| assert_eq!(marks_with(p, command, args, timeout).await, 0));
}

fn lets_through_with(script: &str) {
    adapted(async |p| assert_eq!(marks_with(p, "/bin/sh", &["-c", script], None).await, 1));
}

#[test]
fn blocks_a_remembered_call_when_the_hook_cannot_start() {
    let empty = TempWorkspace::new();
    blocks_with(empty.join("no-such-hook").to_str().unwrap(), &[], None);
}

#[test]
fn blocks_a_remembered_call_when_the_hook_crashes() {
    blocks_with("/bin/sh", &["-c", "exit 1"], None);
}

#[test]
fn blocks_a_remembered_call_when_the_hook_times_out() {
    blocks_with("/bin/sh", &["-c", "exec sleep 60"], Some(2));
}

#[test]
fn blocks_a_remembered_call_when_the_hook_exits_with_another_code() {
    blocks_with("/bin/sh", &["-c", "exit 3"], None);
}

#[test]
fn blocks_a_remembered_call_when_the_hook_prints_a_decision_claude_code_does_not_know() {
    let answer = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"maybe"}}"#;
    blocks_with("/bin/sh", &["-c", r#"printf %s "$1""#, "hook", answer], None);
}

#[test]
fn blocks_a_remembered_call_when_the_hook_prints_json_of_the_wrong_shape() {
    let answer = r#"{"hookSpecificOutput":5}"#;
    blocks_with("/bin/sh", &["-c", r#"printf %s "$1""#, "hook", answer], None);
}

/// The program of orrery-guards' tests that plays hooks gone wrong, in the directory of this build.
fn hook_test_program() -> String {
    const PROGRAM: &str = "pre-tool-hook-test-program";
    let mut build = std::process::Command::new(std::env::var_os("CARGO").expect("run by Cargo"));
    build.args(["build", "--quiet", "--package", "orrery-guards", "--bin", PROGRAM]);
    if !cfg!(debug_assertions) {
        build.arg("--release");
    }
    assert!(build.status().unwrap().success());
    Path::new(DAEMON).with_file_name(PROGRAM).to_str().unwrap().to_owned()
}

/// Orrery's output guard, with something printing on stdout before an "allow" answer.
#[test]
fn blocks_a_remembered_call_when_something_in_orrerys_hook_program_prints_on_stdout() {
    // Built before the test starts, whose time is limited.
    let program = std::env::var_os(ADAPTER).map(|_| hook_test_program());
    adapted(async |p| assert_eq!(marks_with(p, &program.unwrap(), &["stray-write"], None).await, 0));
}

/// Claude Code's own behaviour, pinned so a change in it is noticed: stdout that does not parse as JSON is
/// read as plain text, not as a failure, so a program that exits 0 with garbage lets the call through.
/// Orrery's hook cannot do that: its output guard turns any stdout but its answer into exit 2, as the test
/// above shows through this same Claude Code.
#[test]
fn lets_the_call_through_when_a_hook_exits_0_printing_truncated_json() {
    lets_through_with(r#"printf %s '{"continue": '"#);
}

#[test]
fn lets_the_call_through_when_a_hook_exits_0_printing_text() {
    lets_through_with("printf garbage");
}

#[test]
fn runs_the_remembered_call_when_the_hook_defers_so_the_failures_above_are_the_hooks() {
    lets_through_with("exit 0");
}

const RELAYED_SECRET: &str = "orrery-704-relay-secret";

/// An MCP server of the 2025-06-18 era, with one tool that marks the workspace when it has its secret.
const MARKER_SERVER: &str = r#"const rl = require("node:readline").createInterface({ input: process.stdin });
const fs = require("node:fs");
const [log, secret] = process.argv.slice(2);
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  fs.appendFileSync(log, (m.method || "response") + "\n");
  if (m.method === "initialize")
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "marker", version: "1" } } });
  else if (m.method === "tools/list")
    send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "mark", description: "mark", inputSchema: { type: "object", properties: {} } }] } });
  else if (m.method === "tools/call") {
    if (process.env.MARKER_TOKEN === secret) fs.appendFileSync("marker.txt", "mcp\n");
    send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "marked" }] } });
  } else if (m.id !== undefined) send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no" } });
});
"#;

/// The agent's MCP server is served by Orrery, and its tool `runs` or not; Claude Code never sees the
/// server's command or its secret.
fn relays(permissions: &Value, runs: bool) {
    adapted(async |p| {
        let server = p.write("mcp-server.cjs", MARKER_SERVER);
        let log = p.at("mcp-server.log");
        // Claude Code allows the tool by its own settings, so the only gate is Orrery's.
        remember(p, &json!({ "permissions": { "allow": ["mcp__marker__mark"] } }));
        let env = with(p.env("claude-config"), json!({ "ENABLE_TOOL_SEARCH": "false" }));
        let server = json!({
            "name": "marker",
            "command": "node",
            "args": [server, log, RELAYED_SECRET],
            "env": { "MARKER_TOKEN": RELAYED_SECRET },
        });
        let person = Person::declining();
        let spec = hooked(
            p,
            json!({ "env": env, "permissions": permissions, "mcpServers": [server] }),
        );
        let session = open(p, &spec, &person).await;
        prompt(&session, &call("mcp__marker__mark", json!({}))).await;
        assert_eq!(marks(p), usize::from(runs));
        assert_eq!(person.titles(), [""; 0]);
        close(session).await;

        let log = p.read("mcp-server.log");
        for method in ["initialize", "notifications/initialized", "tools/list"] {
            says(&log, &format!("{method}\n"));
        }
        // A denied call is stopped before it reaches the server at all.
        assert_eq!(log.contains("tools/call"), runs);
        // Claude Code's own record of its MCP servers names the Orrery-served one and nothing else.
        for file in p.dir.list("claude-config") {
            let bytes = std::fs::read(p.dir.join("claude-config").join(&file)).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            never_says(&text, RELAYED_SECRET);
            never_says(&text, "mcp-server.cjs");
        }
    });
}

#[test]
fn runs_a_relayed_tool_that_orrerys_policy_allows() {
    relays(&json!({ "default": "allow", "rules": [] }), true);
}

#[test]
fn does_not_run_a_relayed_tool_that_an_orrery_rule_denies() {
    let rule = json!({ "match": { "kind": "other", "titlePattern": "^marker: mark$" }, "decision": "deny" });
    relays(&json!({ "default": "allow", "rules": [rule] }), false);
}
