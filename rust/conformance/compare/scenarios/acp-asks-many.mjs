/**
 * An agent over ACP that has eighteen questions open at the same time, permissions and forms: whichever way they are
 * answered, taken back, or left open when the turn or the daemon ends, each has to get its own answer.
 */
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { asking, line, prepareAgents, step } from "../acp-agents.mjs";
import { wait } from "../agents.mjs";

export const about = "eighteen questions of one agent open at once: answered in any order, twice, taken back, cut off";

const AGENT = "asks-eighteen-things";
const WAYS = ["backwards", "taken-back", "cancelled", "stopped", "killed", "always", "allowed"];
const flow = (way) => ({
  id: `acp-${way}`,
  name: way,
  version: "1",
  ...line({ works: step(AGENT, { prompt: way === "taken-back" ? "Take five back." : "Ask." }) }),
});

export const prepare = (workspace) =>
  prepareAgents(workspace, [{ id: AGENT, permissions: { default: "ask", rules: [] } }], WAYS.map(flow));

const accepted = (n) => JSON.stringify({ action: "accept", content: { n } });

export async function session({ start, workspace, record }) {
  let daemon = await start();
  const { begin, story } = asking(() => daemon);
  /** Those that can be answered, once there are so many. One that was taken back stays in the list, as expired. */
  const open = async (runId, count = 18) => {
    const answerable = ({ inputs }) => inputs.filter(({ live }) => live?.state !== "expired");
    const { result } = await daemon.until("inputs.list", { runId }, (now) => answerable(now).length === count);
    return result ? answerable(result) : [];
  };
  const answer = ({ id: requestId, live }, optionId, more = {}) =>
    daemon.call("inputs.answer", { requestId, live: live?.target, optionId, ...more });
  /** One of three answers, by the place of a question: no, too much for its form, or yes. */
  const answerIt = async (input, i) => {
    if (input.kind === "permission") return answer(input, i % 3 ? "allow_once" : "reject_once");
    if (i % 4 === 0) await answer(input, accepted(21));
    return answer(input, i % 5 ? accepted(i) : JSON.stringify({ action: "decline" }));
  };

  const backwards = await begin("backwards");
  const all = await open(backwards);
  for (const [i, input] of [...all.entries()].reverse()) {
    if (i === 9) {
      // Two people at the same moment, of the same mind.
      const both = await Promise.all([1, 2].map(() => answerQuietly(daemon, input)));
      record("two answers at once", both.toSorted());
    } else await answerIt(input, i);
    if (i === 4) await answerIt(all[12], 12);
  }
  await story(backwards);

  const back = await begin("taken-back");
  const five = await open(back);
  writeFileSync(join(workspace, "acp", "take-back"), "");
  const others = await open(back, 13);
  await answerIt(five[4], 4);
  for (const [i, input] of others.entries()) await answerIt(input, i);
  await story(back);

  const cancelled = await begin("cancelled");
  const some = await open(cancelled);
  for (const i of [3, 0, 17]) await answerIt(some[i], i);
  await daemon.call("runs.cancel", { runId: cancelled, reason: "Too many questions." });
  await answerIt(some[5], 5);
  await story(cancelled);

  for (const [way, signal] of [
    ["stopped", "SIGTERM"],
    ["killed", "SIGKILL"],
  ]) {
    const runId = await begin(way);
    const asked = await open(runId);
    await answerIt(asked[2], 2);
    await wait(1_000);
    await daemon.stop(signal);
    daemon = await start();
    await daemon.call("inputs.list", { runId });
    await answerIt(asked[1], 1);
    await daemon.call("runs.recovery", { runId });
    await daemon.call("runs.cancel", { runId, reason: "Not again." });
    await story(runId);
  }

  // One of four that ask for the same is always allowed: the other three still wait, and the next run asks for none.
  const always = await begin("always");
  const waiting = await open(always);
  const fetch = waiting.find(({ question }) => question?.startsWith("Fetch"));
  const previewRef = fetch?.standing?.allow?.ref;
  if (fetch) await answer(fetch, "allow_once", { always: { decision: "allow", previewRef } });
  for (const [i, input] of (await open(always, 17)).entries()) await answerIt(input, i);
  await story(always);
  const allowed = await begin("allowed");
  const rest = await open(allowed, 14);
  // The last of the eighteen is one that is allowed.
  await wait(1_000);
  for (const [i, input] of rest.entries()) await answerIt(input, i);
  await story(allowed);
  await daemon.stop();
}

/** Answer without a record of its own, and say how that went. */
async function answerQuietly(daemon, { id: requestId, live, kind }) {
  const optionId = kind === "permission" ? "allow_once" : accepted(3);
  const { result, error } = await daemon.call(
    "inputs.answer",
    { requestId, live: live?.target, optionId },
    { quiet: true },
  );
  return JSON.stringify(result ? Object.keys(result) : error?.code);
}
