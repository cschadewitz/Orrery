import { expect, it } from "vitest";
import type { ResponseMessage } from "@orrery/protocol";
import { readinessRpcResult, stableApprovals, ToolRefusal } from "./mcp-operator-production-fixture.js";

const refused = (code: string, message: string, details?: Record<string, unknown>): ResponseMessage => ({
  kind: "response",
  id: "read",
  ok: false,
  error: { code, message, ...(details === undefined ? {} : { details }) },
});
it("keeps a known changed snapshot distinct from a successful empty result", () => {
  expect(readinessRpcResult(refused("RUN_STATE", "Event observation history changed"))).toEqual({ changed: true });
  const result = { inputs: [], waiting: 0 };
  expect(readinessRpcResult({ kind: "response", id: "read", ok: true, result })).toEqual({ changed: false, result });
});
it.each([
  ["RUN_STATE", "protected execution record or key is missing, invalid or unreadable"],
  ["RUN_STATE", "Event observation requires complete records"],
  ["RUN_STATE", "Event observation exceeds its byte limit"],
  ["RUN_STATE", "Continuation durability could not be verified"],
  ["RUN_STATE", "Revision observation changed or is incomplete; refresh before acting"],
  ["AUTH_INVALID", "Event observation history changed"],
  ["AUTH_FORBIDDEN", "Operation is not authorized"],
  ["STORE_LOCK_TIMEOUT", "Event observation history changed"],
  ["PROTOCOL_MESSAGE", "This collection requires runId"],
])("does not conceal %s: %s", (code, message) => {
  expect(() => readinessRpcResult(refused(code, message))).toThrow(`Backing RPC refused: ${code}`);
});
it("fails closed if a future refusal changes the known error shape", () => {
  expect(() =>
    readinessRpcResult(refused("RUN_STATE", "Event observation history changed", { unknown: true })),
  ).toThrow();
});

const generic = "Orrery refused the operation; refresh authority, target and current state before retrying";
const refusal = (tool: string, code: string, message = generic) =>
  new ToolRefusal(tool, [{ type: "text", text: JSON.stringify({ error: { code, message } }) }]);

it("reads approvals again after a changed snapshot, and returns the page that answered", async () => {
  const page = { items: [] };
  let reads = 0;
  const read = () => (++reads < 3 ? Promise.reject(refusal("list_approvals", "RUN_STATE")) : Promise.resolve(page));
  expect(await stableApprovals(read)).toBe(page);
  expect(reads).toBe(3);
});
it("throws a changed snapshot that outlasts the limit", async () => {
  const error = refusal("list_approvals", "RUN_STATE");
  let reads = 0;
  const read = () => (reads++, Promise.reject(error));
  await expect(stableApprovals(read, 60)).rejects.toBe(error);
  expect(reads).toBeGreaterThan(1);
});
it.each([
  ["a refused mutation", refusal("answer_request", "RUN_STATE")],
  ["another read", refusal("list_runs", "RUN_STATE")],
  ["an authorization refusal", refusal("list_approvals", "AUTH_FORBIDDEN")],
  ["another message", refusal("list_approvals", "RUN_STATE", "Target changed; discover Orrery and reselect")],
  ["an ordinary failure", new Error("MCP refused list_approvals")],
])("does not read again after %s", async (_name, error) => {
  let reads = 0;
  const read = () => (reads++, Promise.reject(error));
  await expect(stableApprovals(read)).rejects.toBe(error);
  expect(reads).toBe(1);
});
