// A stdio MCP server for the `mcp` hook tests (#1943). It appends one JSON line to the file named by
// its first argument for each thing it sees, and behaves as its second argument (the mode) says.
import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const [log, mode = "ok"] = process.argv.slice(2);
const note = (entry) => appendFileSync(log, `${JSON.stringify(entry)}\n`);
const say = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);

note({ started: process.pid, cwd: process.cwd(), env: process.env });
if (mode === "exit") process.exit(3);
if (mode === "stubborn") process.on("SIGTERM", () => note({ sigterm: true }));
if (mode === "flood-first") process.stdout.write("x".repeat(2 * 1024 * 1024));
process.stdout.write("a banner that is not JSON\n");

createInterface({ input: process.stdin }).on("line", (line) => {
  const message = JSON.parse(line);
  if (message.method === "initialize") {
    if (mode === "silent") return;
    say({ id: "s1", method: "roots/list" });
    say({
      id: message.id,
      result: { protocolVersion: "2025-06-18", capabilities: {}, serverInfo: { name: "f", version: "1" } },
    });
  } else if (message.method === "tools/call") {
    note({ call: message.params });
    if (mode === "die") process.exit(1);
    if (mode === "hang") return;
    if (mode === "flood") return void process.stdout.write("x".repeat(2 * 1024 * 1024));
    if (mode === "refuse") return say({ id: message.id, error: { code: -32602, message: "SYNTHETIC-CANARY" } });
    say({
      id: message.id,
      result: { content: [{ type: "text", text: "SYNTHETIC-CANARY" }], isError: mode === "error" },
    });
  } else if (message.id === "s1") note({ refused: message.error?.code });
});
process.stdin.on("end", () => {
  note({ stdinClosed: true });
  if (mode === "stubborn") setInterval(() => undefined, 1000);
});
