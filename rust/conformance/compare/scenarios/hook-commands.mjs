/** `orrery hooks` as a client of a running daemon. The hooks are those of the `hooks` scenario. */
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { ask, askWithout, blur, clientOf, inTurn, MILLISECONDS } from "../command-line.mjs";
import { everyFeature } from "../features.mjs";
import { prepare as withHooks } from "./hooks.mjs";

export const about = "the command hooks against a daemon: review, trust, test, logs and revoke";
export const env = everyFeature;

async function hooks(session, daemon) {
  const { must, until, workspace } = daemon;
  const command = clientOf(session, daemon)("hooks");
  const lines = inTurn(command);
  await lines("list", "list --json", "list --event run.finished", "list --scope workflow --workflow compare");
  await lines("list --event nothing", "show daemon/note", "show daemon/note --json", "show daemon/none", "pending");
  await lines("trust daemon/note", "trust daemon/none");
  for (const hookRef of ["daemon/note", "daemon/fail", "daemon/talk"]) {
    const { review } = JSON.parse(await command(`trust ${hookRef} --json`));
    const { definitionDigest, programDigest, interpreterPath } = review;
    const trust = `trust ${hookRef} --program ${programDigest} --interpreter ${interpreterPath} --definition`;
    if (hookRef === "daemon/note") await command(`${trust} sha256:${"0".repeat(64)}`);
    await command(`${trust} ${definitionDigest}`);
  }
  await lines("list", "show daemon/note");

  const payload = { status: "completed", outcome: "success", durationMs: 12 };
  const event = { version: 1, name: "run.finished", at: "2026-12-11T00:00:00.000Z", runId: "run-fixture", payload };
  const run = { id: "run-fixture", rootRunId: "run-fixture", workflowId: "compare", workflowVersion: "1" };
  writeFileSync(join(workspace, "finished.json"), JSON.stringify({ event, run }));
  writeFileSync(join(workspace, "unfinished.json"), JSON.stringify({ event: { ...event, payload: {} }, run }));
  const test = async (line) => {
    await command(`test ${line}`);
    blur(session, MILLISECONDS, "some ms");
  };
  await test("daemon/note --fixture finished.json");
  for (const id of ["note", "fail", "untrusted", "none"]) await test(`daemon/${id} --fixture finished.json --yes`);
  await test("daemon/note --fixture finished.json --yes --json");
  await test("daemon/note --fixture unfinished.json --yes");

  const vars = { topic: { slug: "hooked", title: "hooked" } };
  const { runId } = await must("runs.start", { workflowId: "compare", vars });
  const { result: asked } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await must("inputs.answer", { requestId: asked.inputs[0].id, optionId: "approve" });
  await until("runs.get", { runId }, ({ run }) => run.status === "succeeded");
  // A delivery that failed is tried again after 1, 4 and 16 seconds: after three it rests a while.
  const rests = ({ state, attempts }) => state !== "running" && (state !== "pending" || attempts === 3);
  const logs = async (line) => {
    await command(`logs --run ${runId} ${line}`);
    blur(session, MILLISECONDS, "some ms");
  };
  // One hook at a time: the program that is done first is a matter of speed.
  for (const [id, count] of Object.entries({ note: 2, talk: 1, fail: 1 })) {
    const all = ({ deliveries }) => deliveries.length === count && deliveries.every(rests);
    await until("hooks.deliveries.list", { runId, hookRef: `daemon/${id}` }, all, 20_000);
    await logs(`--hook daemon/${id}`);
  }
  await logs("--hook daemon/note --limit 1 --json");
  await logs("--state skipped --json");
  await lines("revoke daemon/fail");
  // Its fourth try comes after 16 seconds, and finds it no longer trusted.
  const over = ({ deliveries }) => deliveries.every(({ state }) => state !== "pending" && state !== "running");
  await until("hooks.deliveries.list", { runId, hookRef: "daemon/fail" }, over, 30_000);
  await lines("logs --state nothing", "logs --run none");
  const { events } = await must("runs.events", { runId }, { quiet: true });
  const { seq } = events.find(({ type }) => type === "run.finished") ?? events.at(-1);
  await test(`daemon/note --from-run ${runId} --seq ${seq} --yes`);
  await test(`daemon/note --from-run ${runId} --seq 9999 --yes`);

  // A program that has changed since it was trusted.
  writeFileSync(join(daemon.home, "hooks", "note.sh"), "#!/bin/sh\necho changed\n");
  await lines("list", "revoke daemon/note", "revoke daemon/note", "revoke daemon/talk --json", "revoke daemon/none");
  await lines("list", "validate", "nothing");
}

export async function session(session) {
  const lines = ["hooks list", "hooks revoke daemon/note"];
  await askWithout(session, lines);
  withHooks(session.workspace, session.home);
  const daemon = await session.start();
  try {
    await hooks(session, daemon);
  } finally {
    await daemon.stop();
  }
  await ask(session, { args: ["--read-only"] }, lines);
}
