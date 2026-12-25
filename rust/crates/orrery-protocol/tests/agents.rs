//! From packages/protocol/test/agent-kind.test.ts: an agent's kind from its type, its command's file
//! name and, for Node, the adapter it starts (#1369). What a person sees for a kind
//! (`agentKindLabel`) is the app's.

use orrery_protocol::agent_kind_of;

fn kind(command: &str, args: &[&str]) -> &'static str {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    agent_kind_of("acp", command, &args)
}

#[test]
fn reads_the_documented_launch_commands_with_or_without_a_directory_or_a_windows_extension() {
    for (command, expected) in [
        ("claude-agent-acp", "claude"),
        ("/usr/local/bin/codex-acp", "codex"),
        ("C:\\Tools\\gemini.cmd", "gemini"),
        ("/opt/copilot/copilot", "copilot"),
        ("/opt/cline/cline", "cline"),
        ("/opt/opencode/OpenCode.exe", "opencode"),
        ("pi-acp", "pi"),
    ] {
        assert_eq!(kind(command, &[]), expected, "{command}");
    }
}

#[test]
fn recognises_an_adapter_that_node_starts() {
    // As a managed server's agents run: `hostAgentEntry` in packages/protocol/src/server-agents.ts.
    let root = "/home/me/.local/share/orrery-server";
    let node = format!("{root}/current/runtime/bin/node");
    let codex = "files/node_modules/@agentclientprotocol/codex-acp/dist/index.js";
    let codex = format!("{root}/agents/codex/0.180.0/{codex}");
    let claude = "files/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js";
    let claude = format!("{root}/agents/claude/0.109.1/{claude}");
    let copilot = format!("{root}/agents/copilot/1.0.114/files/node_modules/@github/copilot-linux-x64/copilot");
    assert_eq!(kind(&node, &[&codex]), "codex");
    assert_eq!(kind(&node, &[&claude]), "claude");
    assert_eq!(kind(&copilot, &["--acp", "--stdio", "--no-auto-update"]), "copilot");
    let on_windows = "C:\\npm\\node_modules\\@agentclientprotocol\\codex-acp\\dist\\index.js";
    assert_eq!(kind("C:\\Program Files\\nodejs\\node.exe", &[on_windows]), "codex");
    let earlier = "/x/node_modules/@zed-industries/claude-code-acp/dist/index.js";
    assert_eq!(kind("node", &[earlier]), "claude");
    // Only Node's first argument, only an adapter package's entry point, and only a known adapter.
    let others: [&[&str]; 7] = [
        &[],
        &["./agent.js"],
        &["/x/node_modules/@agentclientprotocol/sdk/dist/index.js"],
        &["/x/node_modules/@agentclientprotocol/constructor/dist/index.js"],
        &["/x/node_modules/@someone/codex-acp/dist/index.js"],
        &["/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js.bak"],
        &[
            "--inspect",
            "/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js",
        ],
    ];
    for args in others {
        assert_eq!(kind("/usr/bin/node", args), "custom", "{args:?}");
    }
    // A command that names a product is read as before, whatever its arguments.
    let codex = "/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js";
    assert_eq!(kind("gemini", &[codex]), "gemini");
}

#[test]
fn calls_anything_else_a_custom_command_and_a_delegating_agent_another_daemon() {
    // The last ones are what every JavaScript object has: no name reaches those.
    for command in [
        "./bin/agent",
        "",
        "claude-agent-acp-wrapper",
        "constructor",
        "toString",
        "__proto__",
        "/usr/bin/hasOwnProperty.exe",
        "/usr/bin/valueOf.exe",
    ] {
        assert_eq!(kind(command, &[]), "custom", "{command}");
    }
    assert_eq!(agent_kind_of("orrery-daemon", "", &[]), "orrery-daemon");
}
