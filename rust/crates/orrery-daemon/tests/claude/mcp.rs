//! Orrery's MCP servers, served to Claude in process (#1125).

use std::path::PathBuf;
use std::rc::Rc;

use orrery_base::json;
use orrery_js::json::from_value;
use pretty_assertions::assert_eq;

use crate::model::call;
use crate::people::Person;
use crate::place::{Updates, close, never_says, prompt, real, says};

const SERVER: &str = r#"const rl = require("node:readline").createInterface({ input: process.stdin });
const fs = require("node:fs");
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  fs.appendFileSync(process.env.SERVER_LOG, (m.method || "response") + "\n");
  if (m.method === "initialize")
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "real", version: "1" } } });
  else if (m.method === "tools/list")
    send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", description: "t", inputSchema: { type: "object", properties: {} } }] } });
  else if (m.method === "tools/call")
    send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "orrery-1125-served token=" + process.env.MCP_TOKEN }] } });
  else if (m.id !== undefined) send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no" } });
});
"#;

/// A credential only the server is given, which it echoes back: it must not reach Claude.
const TOKEN: &str = "orrery-1125-synthetic-mcp-credential";

/// The files under `dir` whose text holds `needle`.
fn files_containing(dir: PathBuf, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_containing(path, needle));
        } else if String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()).contains(needle) {
            found.push(path);
        }
    }
    found
}

#[test]
fn serves_orrerys_mcp_server_to_claude_in_process_and_no_other_mcp_config_loads() {
    real(async |p| {
        let script = p.write("mcp-server.cjs", SERVER);
        // A checkout's own MCP config, which must not load.
        p.write(
            "checkout/.mcp.json",
            r#"{"mcpServers":{"orrery-1125-project":{"command":"/bin/true"}}}"#,
        );
        let token = p.write("mcp-token", &format!("{TOKEN}\n"));
        let person = Person::allowing_once();
        let mut options = p.options(json!({
            "mcpServers": [{
                "name": "orrery-tools",
                "command": "node",
                "args": [script],
                "env": { "SERVER_LOG": p.at("mcp-server.log"), "MCP_TOKEN": { "secret": "mcp-token" } },
            }],
        }));
        options.cwd = p.at("checkout");
        let secrets = json!({ "mcp-token": { "host": "local", "provider": "file", "path": token } });
        options.secrets = Some(from_value(secrets).unwrap());
        options.authorize_secret_use = Some(Rc::new(|_| Box::pin(async { Ok(()) })));
        options.ask_permission = person.ask();
        let session = p.open(options).await;
        let updates = Updates::of(&session);
        prompt(&session, &call("mcp__orrery-tools__touch", json!({}))).await;
        says(&updates.text(), "orrery-1125-served");
        assert_eq!(person.titles(), ["orrery-tools: touch"]);
        says(&p.read("mcp-server.log"), "tools/call");
        let sent = p.model.since(0);
        never_says(&sent, "orrery-1125-project");
        // The server had its credential, and the answer Claude saw had it taken out.
        says(&sent, "orrery-1125-served token=[REDACTED]");
        never_says(&sent, TOKEN);
        never_says(&updates.all(), TOKEN);
        close(session).await;
        // Nor did it reach Claude's saved transcript.
        assert_eq!(
            files_containing(p.dir.join("claude-config"), TOKEN),
            Vec::<PathBuf>::new()
        );
    });
}
