/** Runs admitted under a retry key, their receipts, and who may see and settle them. */
import { prepare as gated } from "./work.mjs";

export const about = "admitting a run once for a key, its receipt, a fence, and another caller's key";
export const prepare = gated;

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const PRINCIPALS = [
  ["alice", "--preset", "client", "--runs-scope", "owned"],
  ["narrow", "--preset", "client", "--workflow-scope", "demo"],
  ["reader", "--preset", "viewer"],
];
const UNKNOWN = "00000000-0000-4000-8000-000000000001";

export async function session({ start, cli }) {
  const [tokens, ids] = [{}, {}];
  for (const [name, ...options] of PRINCIPALS) {
    const issued = JSON.parse(await cli(["auth", "issue", name, ...options, "--json"]));
    [tokens[name], ids[name]] = [issued.token, issued.credential.id];
  }
  const daemon = await start();
  const { call, must, until } = daemon;
  const { identity } = (await call("hello", HELLO)).result;
  const scope = { workspaceId: identity.workspaceId, principalId: "local-owner" };
  const command = (slug, more = {}) => ({
    workflowId: "compare",
    vars: { topic: { slug, title: `the ${slug} one` } },
    ...more,
  });

  // One run at a time, so that the order of what the daemon logs does not depend on speed.
  const waits = (runId) => until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);

  // The same key and command is the same run; the same key with another command is refused.
  const once = await must("runs.admit", command("once", { idempotencyKey: "once", expectedScope: scope }));
  await waits(once.runId);
  await call("runs.admit", command("once", { idempotencyKey: "once" }));
  await call("runs.admit", command("twice", { idempotencyKey: "once" }));
  await call("runs.start", command("once", { idempotencyKey: "once" }));
  await call("runs.start", command("twice", { idempotencyKey: "once" }));
  const socket = await daemon.socket("a socket");
  await socket.request(1, "runs.admit", command("once", { idempotencyKey: "once" }));
  await socket.request(2, "runs.admit", command("twice", { idempotencyKey: "once" }));
  socket.drain("the same run over a socket");
  socket.close();
  const receipt = await call("admissions.get", { operationId: once.operationId, expectedScope: scope });
  await call("admissions.find", { idempotencyKey: "once" });
  await call("admissions.reconcile", { operationId: once.operationId });
  await call("admissions.reconcile", { operationId: once.operationId, kind: "run.recover" });
  await call("runs.events", { runId: once.runId, limit: 1 });

  // Without a key every call is its own admission.
  const unkeyed = await must(
    "runs.admit",
    command("unkeyed", { origin: { workspaceId: UNKNOWN, runId: `run_${UNKNOWN}`, stepRunId: `step_${UNKNOWN}` } }),
  );
  await waits(unkeyed.runId);
  await call("runs.events", { runId: unkeyed.runId, limit: 1 });

  // A command past the bounds of one: refused with a key, and without one admitted halfway.
  let deep = "the end";
  for (let depth = 0; depth < 40; depth++) deep = [deep];
  for (const topic of [{ deep }, { long: "x".repeat(300_000) }]) {
    const vars = { topic: { slug: "large", title: "Large", ...topic } };
    await call("runs.admit", { workflowId: "compare", vars, idempotencyKey: "large" });
    const { result } = await call("runs.admit", { workflowId: "compare", vars });
    await call("admissions.reconcile", { operationId: result?.operationId });
  }

  // What is not admitted.
  await call("runs.admit", {});
  await call("runs.admit", { workflowId: "none" });
  await call("runs.admit", { workflowId: "none", idempotencyKey: "none" });
  await call("runs.admit", command("refused", { idempotencyKey: "" }));
  await call("runs.admit", command("refused", { workflowVersion: "2" }));
  await call("runs.admit", command("refused", { expectedWorkflowRevision: "0".repeat(64) }));
  await call("runs.admit", command("refused", { expectedConfigGeneration: "none" }));
  await call("runs.admit", command("refused", { gitRef: "main" }));
  await call("runs.admit", command("refused", { gitRef: "refs/heads/none", idempotencyKey: "git" }));
  await call("runs.admit", command("refused", { expectedScope: { ...scope, principalId: "alice" } }));
  await call("runs.admit", command("refused", { expectedScope: { ...scope, workspaceId: UNKNOWN } }));
  const unknown = await must("runs.admit", command("odd", { sensitiveVars: ["missing"], idempotencyKey: "sensitive" }));
  await waits(unknown.runId);
  const statement = { workspaceId: UNKNOWN, threadId: "thread_1", actionId: "action_1" };
  await call("runs.admit", command("refused", { coordinator: statement }));
  const group = { group: "build", workspaceId: UNKNOWN, scopeId: "scope_1" };
  await call("runs.admit", command("refused", { collaboration: group }));
  const bare = await must("runs.admit", { workflowId: "compare", vars: {}, idempotencyKey: "no topic" });
  await waits(bare.runId);

  // A fence takes a key before a run does.
  await call("admissions.find", { idempotencyKey: "never" });
  await call("admissions.fence", { idempotencyKey: "never", workflowId: "compare" });
  await call("admissions.fence", { idempotencyKey: "never", workflowId: "compare", expectedScope: scope });
  await call("admissions.fence", { idempotencyKey: "never", workflowId: "compare", expectedScope: scope });
  await call("runs.admit", command("never", { idempotencyKey: "never" }));
  await call("admissions.fence", { idempotencyKey: "once", workflowId: "compare", expectedScope: scope });
  await call("admissions.get", { operationId: "none" });
  await call("runs.recover", { runId: once.runId });
  await call("runs.recover", { runId: "run_none", idempotencyKey: "recover" });

  // Another caller has its own keys and never sees this one's receipts.
  for (const [name] of PRINCIPALS) {
    const as = { as: tokens[name] };
    await call("admissions.get", { operationId: receipt.result.operationId }, as);
    await call("admissions.reconcile", { operationId: receipt.result.operationId }, as);
    await call("admissions.find", { idempotencyKey: "once" }, as);
    await call("admissions.fence", { idempotencyKey: "x", workflowId: "compare", expectedScope: scope }, as);
  }
  const hers = await must("runs.admit", command("hers", { idempotencyKey: "once" }), { as: tokens.alice });
  await waits(hers.runId);
  for (const name of ["narrow", "reader"])
    await call("runs.admit", command(name, { idempotencyKey: "once" }), { as: tokens[name] });
  await call("runs.admit", command("nobody"), { as: null });

  // A receipt outlives the run, and the daemon, and not the credential of who asks for it.
  await call("runs.cancel", { runId: once.runId, reason: "Enough." });
  await call("admissions.get", { operationId: once.operationId });
  await daemon.stop();
  const again = await start();
  await again.call("admissions.get", { operationId: once.operationId });
  await again.call("admissions.reconcile", { operationId: once.operationId });
  await again.call("runs.admit", command("once", { idempotencyKey: "once" }));
  await again.call("runs.admit", command("never", { idempotencyKey: "never" }));
  await again.call("admissions.get", { operationId: hers.operationId }, { as: tokens.alice });
  await cli(["auth", "revoke", ids.alice]);
  await again.call("admissions.get", { operationId: hers.operationId }, { as: tokens.alice });
  await again.stop();
}
