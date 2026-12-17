#!/usr/bin/env node
/**
 * The linked daemon's row for the tailnet manual run (#1902, `tailnet-manual.sh`): reads the JSON of
 * `orrery coordinator daemons --json` on stdin and prints that daemon's row as `field=value` lines,
 * without its route, so only what the record may hold.
 *
 *   orrery coordinator daemons --json | node tools/coordinator-topology/daemon-row.mjs <remote-id>
 *
 * `readOnly=true` is proof, not an absence of evidence: the daemon advertises at least the read the
 * matrix needs (`REQUIRED_READ_TOOLS`), and every tool it advertises is in `READ_ONLY_INVENTORY`, the
 * reviewed list of read tools a linked daemon may offer. A missing, empty or malformed tool list,
 * a missing required read or any tool outside the inventory is `readOnly=false`, with the reason in
 * `toolsProblem`. tools/test/coordinator-topology-daemon-row-1902.test.js keeps the inventory equal
 * to what the daemon's `linkedDaemonTools` can offer, all of them `effect: "read"` in the shared
 * registry (packages/protocol/src/operator-tools.ts), so a tool added there is reviewed here first.
 */
import { pathToFileURL } from "node:url";

/**
 * Every tool a linked daemon may offer the coordinator in this release: the registry's `read` tools
 * for the coordinator, within the coordinator credential's reads, without `list_daemons`.
 * `ack_peer_messages` is a `read` in the registry: it moves only this thread's own inbox cursor.
 */
export const READ_ONLY_INVENTORY = Object.freeze([
  "discover_orrery",
  "list_runs",
  "list_steps",
  "list_children",
  "get_events",
  "list_approvals",
  "list_artifacts",
  "list_workflows",
  "get_workflow_graph",
  "list_requests",
  "list_work_items",
  "get_run_provenance",
  "list_agents",
  "get_plan",
  "get_schedule",
  "get_artifact",
  "get_dry_run_report",
  "get_agent_session",
  "get_continuation",
  // The keyed-command lookup (#474): reads a receipt by its retry key, never applies or retries.
  "get_command_status",
  "read_peer_inbox",
  "ack_peer_messages",
]);

/** What the row must offer for the matrix's reads: the remote's runs. */
export const REQUIRED_READ_TOOLS = Object.freeze(["list_runs"]);

/** A tool name as it may appear in a message: the registry's characters only, and short. */
const shown = (name) =>
  typeof name === "string" ? name.replace(/[^A-Za-z0-9_-]/g, "?").slice(0, 64) : `(${typeof name})`;

/**
 * Whether `tools` (a row's advertised tools, as listed) proves the link offers read tools only.
 * @param {unknown} tools
 * @returns {{ readOnly: boolean, problem: string }}
 */
export function assessTools(tools) {
  if (tools === undefined || tools === null) return { readOnly: false, problem: "no tool list" };
  if (!Array.isArray(tools)) return { readOnly: false, problem: "tool list is not a list" };
  if (tools.length === 0) return { readOnly: false, problem: "no tools advertised" };
  const unknown = tools.filter((t) => typeof t !== "string" || !READ_ONLY_INVENTORY.includes(t));
  if (unknown.length > 0)
    return { readOnly: false, problem: `not in the read-only inventory: ${unknown.slice(0, 8).map(shown).join(",")}` };
  const missing = REQUIRED_READ_TOOLS.filter((t) => !tools.includes(t));
  if (missing.length > 0) return { readOnly: false, problem: `required read missing: ${missing.join(",")}` };
  return { readOnly: true, problem: "none" };
}

/**
 * The row for `remoteId` in `coordinator daemons --json` output, as `field=value` lines.
 * @param {string} text
 * @param {string} remoteId
 * @returns {string}
 */
export function daemonRow(text, remoteId) {
  const row = (JSON.parse(text).daemons ?? []).find((d) => d.id === remoteId);
  if (!row) return "listed=no";
  const tools = assessTools(row.tools);
  return [
    "listed=yes",
    `link=${row.link}`,
    `reachable=${row.reachable}`,
    `lastHeardAt=${row.lastHeardAt ?? "never"}`,
    `checkedAt=${row.checkedAt ?? ""}`,
    `protocol=${row.protocol ? row.protocol.major + "." + row.protocol.minor : "unknown"}`,
    `credentialExpiresAt=${row.credentialExpiresAt ?? "none"}`,
    `tools=${Array.isArray(row.tools) ? row.tools.length : 0}`,
    `readOnly=${tools.readOnly}`,
    `toolsProblem=${tools.problem}`,
    `problem=${row.problem ? row.problem.reason : "none"}`,
  ].join("\n");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const remoteId = process.argv[2];
  if (!remoteId) {
    console.error("usage: daemon-row.mjs <remote-id> < coordinator-daemons.json");
    process.exit(2);
  }
  let text = "";
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (chunk) => (text += chunk));
  process.stdin.on("end", () => process.stdout.write(`${daemonRow(text, remoteId)}\n`));
}
