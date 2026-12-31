/**
 * A daemon that dies between the two events with which a run asks a person: the question is in the log, and that the
 * run waits for it is not. A kill rarely meets that moment, so the log is cut there once the daemon is dead.
 */
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { command, player, prepare as asking, settled } from "./permissions.mjs";
import { configure, line, publish } from "./runs-nodes.mjs";

export const about = "a daemon killed when a question was written and that the run waits for it was not";
/** It cuts the log of a run, which is a file. */
export const inFiles = true;

const gate = line("gated", { ask: { type: "gate", question: "Go on?" }, end: { type: "end" } });

export function prepare(workspace, home) {
  asking(workspace, home, () => ({ one: [{ ask: command("make one") }] }));
  configure(workspace, (config) => config.workflows.push(publish(workspace, gate)));
}

/** Take out of the log all that came after the question. */
function cut(store, runId, requestId) {
  const log = join(store, "runs", `${runId}.jsonl`);
  const events = readFileSync(log, "utf8").split("\n").filter(Boolean);
  const asked = events.findIndex((text) => {
    const { type, payload } = JSON.parse(text);
    return type === "human.requested" && payload.requestId === requestId;
  });
  for (const text of events.slice(asked + 1))
    rmSync(join(store, "private-execution", `${JSON.parse(text).executionPayloadRef}.payload.json`), { force: true });
  writeFileSync(log, `${events.slice(0, asked + 1).join("\n")}\n`);
  return events.slice(asked + 1).map((text) => JSON.parse(text).type);
}

export async function session({ start: serve, workspace }) {
  const store = join(workspace, ".orrery");
  const isWaiting = ({ events }) => events.some(({ type }) => type === "step.waiting");
  /** Ask with the first daemon, kill it, cut the log, and serve again. */
  const interrupted = async (name, admit) => {
    const first = await serve();
    const { result } = await first.until(
      "inputs.list",
      { runId: await admit(first) },
      ({ inputs }) => inputs.length > 0,
    );
    const [open] = result.inputs;
    await first.until("runs.events", { runId: open.runId }, isWaiting);
    await first.stop("SIGKILL");
    first.record(`${name}: cut off`, cut(store, open.runId, open.id));
    const daemon = await serve();
    await daemon.call("runs.get", { runId: open.runId });
    await daemon.call("inputs.list", { runId: open.runId });
    return { daemon, open, runId: open.runId };
  };
  const answer = (daemon, { id, live }, optionId) =>
    daemon.call("inputs.answer", { requestId: id, ...(live && { live: live.target }), optionId });
  /** The question that comes instead of `open`, and no other. */
  const again = async (daemon, { runId, id: old }) => {
    const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) =>
      inputs.some(({ id }) => id !== old),
    );
    return result.inputs.find(({ id }) => id !== old);
  };
  /** How often it was asked and answered, and how it ended. */
  const ends = async (daemon, runId) => {
    await daemon.until("runs.get", { runId }, settled);
    const { events } = await daemon.must("runs.events", { runId }, { quiet: true });
    const count = (wanted) => events.filter(({ type }) => type === wanted).length;
    daemon.record("in the log", { asked: count("human.requested"), answered: count("human.answered") });
    await daemon.stop();
  };

  // What an agent may do: the turn that asked is gone, so nobody can answer it, and a person says that it may run again.
  {
    const { daemon, open, runId } = await interrupted("a permission", (first) => player(first).begin("asking", "one"));
    await answer(daemon, open, "allow");
    await daemon.call("runs.resume", { runId });
    await daemon.call("inputs.list", { runId });
    await daemon.call("runs.reviewEffect", { runId, stepRunId: open.stepRunId, decision: "run-again" });
    const resumed = daemon.call("runs.resume", { runId }, { quiet: true });
    await answer(daemon, await again(daemon, open), "allow");
    await resumed;
    await answer(daemon, open, "allow");
    await ends(daemon, runId);
  }
  // A gate: until the run goes on nobody can answer it, and then it asks once more.
  {
    const { daemon, open, runId } = await interrupted(
      "a gate",
      async (first) => (await first.must("runs.admit", { workflowId: "gated", idempotencyKey: "gated" })).runId,
    );
    await answer(daemon, open, "approve");
    await daemon.call("runs.resume", { runId });
    const next = await again(daemon, open);
    await answer(daemon, open, "approve");
    await answer(daemon, next, "approve");
    await ends(daemon, runId);
  }
}
