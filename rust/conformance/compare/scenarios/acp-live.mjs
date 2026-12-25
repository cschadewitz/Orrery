/** Agents over ACP that a person talks to, asks to stop, or finds cut off after the daemon was killed. */
import { asking, prepareAgents } from "../acp-agents.mjs";

export const about = "sessions in their turn: live controls, a cancel, long forms, and turns that a kill cut off";

const TOLD = ["stops-when-told", "ends-when-told", "fails-when-told"];
const accepted = (content) => JSON.stringify({ action: "accept", content });

export const prepare = (workspace) =>
  prepareAgents(workspace, [...TOLD, "works-long", "asks-a-long-form", "takes-a-question-back"]);

export async function session({ start }) {
  let daemon = await start();
  const { begin, story, talking, question } = asking(() => daemon);

  // What a person is told of a session in its turn, and what it takes from them.
  for (const id of TOLD) {
    const runId = await begin(id);
    const stepRunId = await talking(runId, id);
    const sessionId = `session-of-${id}`;
    await daemon.call("runs.liveSession", { runId, stepRunId });
    await daemon.call("operator.liveSession", { runId, stepRunId });
    for (const control of [
      { kind: "steer", text: "Go left." },
      { kind: "model", model: "large" },
      { kind: "permission-mode", mode: "plan" },
    ])
      await daemon.call("runs.controlSession", { runId, stepRunId, sessionId, control });
    await daemon.call("runs.cancel", { runId, reason: "Enough." });
    await story(runId);
    await daemon.call("runs.liveSession", { runId, stepRunId });
    const control = { kind: "steer", text: "Too late." };
    await daemon.call("runs.controlSession", { runId, stepRunId, sessionId, control });
  }

  // A form with every kind of field, answered wrongly and then well; and one that is taken back.
  const form = await begin("asks-a-long-form");
  const { id: requestId, live } = await question(form);
  for (const content of [
    { name: "O", size: 9, color: "blue" },
    { name: "Orrery", size: 4, sure: false, color: "g", many: ["b"] },
  ])
    await daemon.call("inputs.answer", { requestId, live: live?.target, optionId: accepted(content) });
  await story(form);
  const back = await begin("takes-a-question-back");
  await question(back);
  await story(back);

  // The daemon is killed in a turn. What the agent did before that nobody knows, so a person has to say, and
  // the step begins again in a session of its own, though the agent could load the one before.
  const runId = await begin("works-long");
  const stepRunId = await talking(runId, "works-long");
  await daemon.stop("SIGKILL");
  daemon = await start();
  await daemon.call("runs.recovery", { runId });
  await daemon.call("runs.resume", { runId });
  await daemon.call("runs.reviewEffect", { runId, stepRunId, decision: "run-again", note: "It did nothing." });
  await daemon.call("runs.resume", { runId });
  await story(runId);
  await daemon.stop();
}
