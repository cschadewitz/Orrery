//! What kind of agent a command starts, from packages/protocol/src/agents.ts.

use std::sync::LazyLock;

use orrery_js::string::trim;
use regex::Regex;

/// The documented ACP launch command of each product, by file name without an extension.
fn kind_by_command(name: &str) -> Option<&'static str> {
    Some(match name {
        "claude-agent-acp" | "claude-code-acp" | "claude" => "claude",
        "codex-acp" | "codex" => "codex",
        "gemini" => "gemini",
        "copilot" => "copilot",
        "cline" => "cline",
        "opencode" => "opencode",
        "pi-acp" | "pi" => "pi",
        _ => return None,
    })
}

/// The ACP adapter packages Node can start directly, by package name.
fn kind_by_adapter_package(name: &str) -> Option<&'static str> {
    Some(match name {
        "codex-acp" => "codex",
        "claude-agent-acp" | "claude-code-acp" => "claude",
        _ => return None,
    })
}

/// An adapter package's entry point, as a managed server's install runs it with its own Node.
static ADAPTER_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\\/]node_modules[\\/]@(?:agentclientprotocol|zed-industries)[\\/]([a-z-]+)[\\/]dist[\\/]index\.js$")
        .expect("a fixed pattern")
});

/// An agent's kind from its type and command (#1369), one of `AGENT_KINDS`. The command's file name is
/// what counts: `/opt/tools/codex-acp` and `codex-acp.exe` are both Codex, and anything unrecognised is
/// `custom`. Only when the command is Node itself is its first argument read, and only to
/// recognise an ACP adapter package's entry point: a managed server's Codex or Claude Code runs
/// as `<server>/runtime/bin/node …/@agentclientprotocol/codex-acp/dist/index.js`. Nothing else in
/// the arguments, and never the environment, is read.
pub fn agent_kind_of(r#type: &str, command: &str, args: &[String]) -> &'static str {
    if r#type == "orrery-daemon" {
        return "orrery-daemon";
    }
    let name = file_name(command);
    if let Some(kind) = kind_by_command(&name) {
        return kind;
    }
    if name == "node"
        && let Some(entry) = args.first()
        && let Some(found) = ADAPTER_ENTRY.captures(trim(entry))
        && let Some(kind) = kind_by_adapter_package(&found[1])
    {
        return kind;
    }
    "custom"
}

/// A command's file name, lower-cased, without a Windows or script extension.
fn file_name(command: &str) -> String {
    let file = trim(command).rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    let stem = [".exe", ".cmd", ".bat", ".ps1", ".js", ".mjs"]
        .iter()
        .find_map(|extension| file.strip_suffix(extension));
    stem.unwrap_or(&file).to_owned()
}
