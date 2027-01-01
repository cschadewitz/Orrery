// A process that shrugs off SIGTERM, says so on stderr once it does, and never answers the ACP request
// SILENT names.
import { createInterface } from "node:readline";

process.on("SIGTERM", () => {});
process.stderr.write("sigterm-ignored\n");
setInterval(() => {}, 1000);
createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method !== "initialize" || process.env.SILENT === "initialize") return;
  const result = { protocolVersion: 1, agentCapabilities: {} };
  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, result }) + "\n");
});
