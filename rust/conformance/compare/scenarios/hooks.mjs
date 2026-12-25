/** Hooks (the `hooks` flag): trusting one, testing it, what a run delivers, and taking trust back. */
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "hooks from review and trust to their deliveries for a run";
export const env = everyFeature;

const script = (dir, name, text) => {
  writeFileSync(join(dir, name), `#!/bin/sh\n${text}\n`);
  chmodSync(join(dir, name), 0o755);
};

export function prepare(workspace, home) {
  needsPosix("its hooks are shell scripts");
  gated(workspace);
  // Outside the workspace, where an agent could change them.
  const dir = join(home, "hooks");
  mkdirSync(dir);
  script(dir, "note.sh", 'cat >/dev/null; echo \'{"decision":"continue"}\'');
  script(dir, "fail.sh", "echo broken >&2; exit 3");
  script(dir, "talk.sh", "echo not json");
  const hook = (id, event, program, more = {}) => ({
    id,
    event,
    command: { program: join(dir, program), interpreter: "/bin/sh" },
    ...more,
  });
  const list = [
    hook("note", ["run.started", "run.finished"], "note.sh"),
    hook("fail", "run.finished", "fail.sh"),
    hook("talk", "input.opened", "talk.sh"),
    hook("never", "run.finished", "note.sh", { enabled: false }),
    hook("untrusted", "run.finished", "note.sh"),
  ];
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    `${readFileSync(config, "utf8").replace("version: 1", "version: 3")}\nhooks: ${JSON.stringify({ list })}\n`,
  );
}

export async function run(daemon) {
  const { call, must, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("config.get", { flatSchema: false });
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", { methods: ["hooks.changed"] });
  const { hooks } = await must("hooks.list", {});
  await call("hooks.list", { event: "run.finished" });
  await call("hooks.list", { scope: "workflow", workflowId: "compare" });
  for (const hookRef of ["daemon/note", "daemon/none", "nothing"]) await call("hooks.get", { hookRef });
  const refs = hooks.map(({ hookRef }) => hookRef).filter((ref) => !/never|untrusted/.test(ref));
  for (const hookRef of refs) {
    const { review } = await must("hooks.trust", { hookRef });
    const { definitionDigest, programDigest, interpreterPath } = review;
    const wrong = `sha256:${"0".repeat(64)}`;
    await call("hooks.trust", { hookRef, reviewed: { definitionDigest: wrong, programDigest, interpreterPath } });
    await must("hooks.trust", { hookRef, reviewed: { definitionDigest, programDigest, interpreterPath } });
    await call("hooks.get", { hookRef });
  }
  const at = "2026-12-11T00:00:00.000Z";
  const event = (name, payload, more = {}) => ({ version: 1, name, at, runId: "run-fixture", payload, ...more });
  const finished = event("run.finished", { status: "completed", outcome: "success", durationMs: 12 });
  const about = { id: "run-fixture", rootRunId: "run-fixture", workflowId: "compare", workflowVersion: "1" };
  for (const { hookRef } of hooks) {
    await call("hooks.test", { hookRef, fixture: { event: finished } });
    await call("hooks.test", { hookRef, fixture: { event: finished, run: about } });
  }
  await call("hooks.test", { hookRef: "daemon/note", fixture: { event: event("run.finished", {}), run: about } });

  const topic = { slug: "hooked", title: "hooked" };
  const { runId } = await must("runs.start", { workflowId: "compare", vars: { topic } });
  const waiting = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await call("inputs.answer", { requestId: waiting.result.inputs[0].id, optionId: "approve" });
  await until("runs.get", { runId }, ({ run }) => run.status === "succeeded");
  // A delivery that failed is tried again after 1, 4 and 16 seconds: after three it rests a while.
  const rests = ({ state, attempts }) => state !== "running" && (state !== "pending" || attempts === 3);
  const delivered = ({ deliveries }) => deliveries.length > 0 && deliveries.every(rests);
  for (const hookRef of refs) {
    const { result } = await until("hooks.deliveries.list", { runId, hookRef }, delivered, 20_000);
    for (const { deliveryId } of result.deliveries) await call("hooks.deliveries.retry", { deliveryId });
  }
  await call("hooks.deliveries.retry", { deliveryId: "none" });
  for (const state of ["failed", "succeeded", "skipped"]) await call("hooks.deliveries.list", { runId, state });
  await call("runs.events", { runId, limit: 200 });

  // Each of these acts has the daemon look at one hook after the other. What it says of them depends on what is
  // changed while it looks, so each change waits until the look before it is over.
  const looked = () => new Promise((resolve) => setTimeout(resolve, 700));
  await looked();
  writeFileSync(join(daemon.home, "hooks", "note.sh"), "#!/bin/sh\necho changed\n");
  await call("hooks.get", { hookRef: refs[0] });
  for (const hookRef of [...refs, ...refs.slice(0, 1)]) {
    await call("hooks.revoke", { hookRef });
    await looked();
  }
  await call("hooks.list", {});
  socket.drain("what the socket saw");
  socket.close();
}
