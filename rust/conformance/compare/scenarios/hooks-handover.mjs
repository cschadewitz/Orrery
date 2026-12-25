/**
 * Hooks (the `hooks` flag) across the switch from one daemon to the other. Each daemon leaves the next one
 * watchers that never answered, or failed and wait to be told again, a gate that was asked, a question whose
 * answer is watched, and what is trusted. Every second daemon is the one under comparison.
 */
import { chmodSync, existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  hangs,
  hooked,
  hookedEnv,
  http,
  program,
  runToItsEnd,
  says,
  set,
  trustHooks,
  withWeb,
  writeHooks,
} from "../hooked.mjs";

export const about = "hooks that one daemon began, and trust that it gave, and the other goes on with";
export const env = hookedEnv;

const TURNS = [
  { by: "node", end: "SIGKILL" },
  { by: undefined, end: "SIGKILL" },
  { by: "node", end: "SIGTERM" },
  { by: undefined, end: "SIGTERM" },
  { by: "node", end: "SIGTERM" },
];

const workflows = (home) => [
  hooked("watched", { it: set }, [
    { id: "hangs", event: "run.finished", http: http("hangs", { signingKey: { secret: "hook-key" } }) },
    { id: "fails", event: "run.finished", http: http("fails") },
    { id: "program-fails", event: "run.finished", command: program(home, "fails") },
  ]),
  hooked("gated", { it: set }, [{ id: "gate", event: "step.pre", match: { node: "it" }, http: http("hangs") }]),
  hooked("asked", { ask: { type: "gate", question: "Go on?" }, it: set }, [
    { id: "people", event: ["run.paused", "run.resumed", "input.opened", "input.answered"], http: http("fine") },
    { id: "after", event: "step.pre", match: { node: "it" }, http: http("fine") },
  ]),
  hooked("trusted", { it: set }, [
    { id: "changes", event: "run.finished", command: program(home, "changes") },
    { id: "revoked", event: "step.pre", match: { node: "it" }, onFailure: "continue", http: http("fine") },
  ]),
];

export function prepare(workspace, home) {
  const told = join(home, "told");
  mkdirSync(told);
  // It fails for as long as the daemon serves that told it of this run first.
  const fails = `run="${told}/$(sed 's/.*"run":{"id":"\\([^"]*\\)".*/\\1/')"
[ -e "$run" ] || cp ${told}/turn "$run"
! cmp -s ${told}/turn "$run"`;
  const hooks = [{ id: "daemon", event: ["daemon.started", "daemon.stopping"], http: http("fine") }];
  writeHooks(workspace, home, { workflows: workflows(home), programs: { fails, changes: "exit 0" }, hooks });
}

const settled = ({ state }) => state !== "pending" && state !== "running";
const succeeded = ({ run }) => run.status === "succeeded";
async function soon(holds, ms = 20_000) {
  for (const end = Date.now() + ms; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 20)))
    if (holds()) return true;
  return false;
}

export function session(opened) {
  const { home, record } = opened;
  let turn = 0;
  /** The web, too, answers well only to a later daemon than the one that first told it of a run. */
  const known = new Map();
  const later =
    (early) =>
    (answer, asked, { run }) => {
      if (!known.has(run.id)) known.set(run.id, turn);
      (known.get(run.id) === turn ? early : says({}))(answer);
    };
  const answers = { fine: says({}), hangs: later(hangs), fails: later(says("", 503)) };

  return withWeb(opened, workflows(home), answers, async (web) => {
    let left;
    for (const { by, end } of TURNS) {
      writeFileSync(join(home, "told", "turn"), `${++turn}`);
      const daemon = await opened.start({ by });
      const { call, must, until } = daemon;
      const deliveries = (runId, hookRef, done = settled) =>
        until(
          "hooks.deliveries.list",
          { runId, hookRef },
          (answer) => answer.deliveries.length > 0 && answer.deliveries.every(done),
          30_000,
        );
      const ends = async (runId) => {
        await until("runs.get", { runId }, succeeded, 20_000);
        await call("runs.events", { runId });
        await call("hooks.deliveries.list", { runId });
      };

      // What the one before left. The first look at the hooks waits for what they are told at this start, too.
      const started = ({ event }) => event === "daemon.started";
      await until(
        "hooks.deliveries.list",
        { hookRef: "daemon/daemon" },
        ({ deliveries: all }) => all.filter(started).length === turn && all.every(settled),
        30_000,
      );
      if (left) {
        for (const id of ["hangs", "fails", "program-fails"]) await deliveries(left.watched, `workflow/watched/${id}`);
        await call("runs.get", { runId: left.gated });
        await call("runs.resume", { runId: left.gated });
        await ends(left.gated);
        const [{ id: requestId }] = (await must("inputs.list", { runId: left.asked })).inputs;
        await call("inputs.answer", { requestId, optionId: "approve" });
        await call("runs.resume", { runId: left.asked });
        await deliveries(left.asked, "workflow/asked/people");
        await ends(left.asked);
        web.tell(`what turn ${turn - 1} left`);
      }
      await call("hooks.list", {});
      if (!left) await trustHooks(daemon);

      // A program that changed since it was trusted, and a hook that is trusted in every second turn alone.
      const { program: file } = program(home, "changes");
      writeFileSync(file, `#!/bin/sh\n: ${turn}\n`);
      chmodSync(file, 0o755);
      await call("hooks.list", {});
      const before = await runToItsEnd(daemon, "trusted", { key: `trusted-before-${turn}` });
      await deliveries(before, "workflow/trusted/changes");
      await trustHooks(daemon);
      const after = await runToItsEnd(daemon, "trusted", { key: `trusted-after-${turn}` });
      await deliveries(after, "workflow/trusted/changes");
      if (turn % 2 === 1) await call("hooks.revoke", { hookRef: "workflow/trusted/revoked" });
      web.tell(`trust in turn ${turn}`);

      if (turn === TURNS.length) {
        await daemon.stop(end);
        break;
      }
      // What this one leaves.
      const begin = async (workflowId) => {
        const { runId } = await must("runs.admit", { workflowId, idempotencyKey: `${workflowId}-${turn}` });
        return runId;
      };
      const asked = await begin("asked");
      await until("inputs.list", { runId: asked }, ({ inputs }) => inputs.length > 0);
      await deliveries(asked, "workflow/asked/people");
      const hanging = web.count("hangs");
      const gated = await begin("gated");
      record("the gate is asked", await soon(() => web.count("hangs") === hanging + 1));
      const watched = await begin("watched");
      record("the watcher is told", await soon(() => web.count("hangs") === hanging + 2));
      const twice = ({ state, attempts }) => state === "pending" && attempts === 2;
      for (const id of ["fails", "program-fails"]) await deliveries(watched, `workflow/watched/${id}`, twice);
      left = { asked, gated, watched };
      await daemon.stop(end);
      record("programs told of a run", existsSync(join(home, "told", watched)));
      web.tell(`what turn ${turn} did`);
    }
  });
}
