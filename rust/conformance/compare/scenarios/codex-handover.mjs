/**
 * Runs with the real Codex that go from one daemon to the other, both ways round: through its app-server and through the
 * Codex ACP adapter. The first daemon is killed between two steps of a session, while Codex asks for something, in a turn,
 * in a review and in a command that Codex runs for a step.
 */
import { runs, step, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { QUESTION, ROUTES, escalated, letGo, script, setUp, shell, startModel } from "../real-codex.mjs";

export { needs } from "../real-codex.mjs";
export const about = "runs with the real Codex that one daemon starts and the other goes on with";
export const env = everyFeature;

let model;

/** What a daemon needs to note what it has just seen. */
const NOTED_MS = 500;

const only = (id, node) => workflowOf(id, { work: node });
const asks = (route) => step(route, { prompt: script(escalated("echo well >> asked.txt")) });
const own = (more) => ({ type: "agent", agent: "app", ...more });

/** What Codex asks in, and what it is in the middle of, when the first daemon is killed. */
const ASKING = ["app-asks", "acp-asks", "app-question", "app-command"];
const BUSY = ["app-turn", "acp-turn", "app-review"];

const workflows = () => [
  ...ROUTES.flatMap((route) => [
    only(`${route}-asks`, asks(route)),
    only(`${route}-turn`, step(route, { prompt: script(shell("echo done >> turn.txt")) })),
    workflowOf(`${route}-between`, {
      one: step(`${route}-pooled`, { prompt: "Before." }),
      gate: { type: "decision", source: { kind: "human", question: "Go on?" }, options: ["on"] },
      two: step(`${route}-pooled`, { prompt: "After." }),
    }),
  ]),
  only("app-question", step("app", { prompt: script(QUESTION) })),
  only("app-review", own({ review: { target: "uncommitted-changes" } })),
  only("app-command", own({ command: { run: ["sh", "-c", "echo well"] } })),
  only("app-running", own({ command: { run: ["sh", "-c", "echo yes; sleep 4; echo over"] } })),
];

export async function prepare(workspace, home) {
  model = await startModel();
  setUp({ model, workspace, home, workflows });
}

export async function session({ start, home, record, transcript }) {
  let daemon;
  const { begin, story, asked, answer, working, runAgain } = runs({
    daemon: () => daemon,
    record,
    admission: (id) => ({ workflowId: id }),
  });
  const told = (what) => record(`the model at ${what}`, model.sent());
  /** Allows what is asked, or does not answer a question. */
  const yes = (input) => answer(input, { optionId: input.options[0]?.id ?? JSON.stringify({ action: "decline" }) });

  for (const [first, second] of [
    ["node", undefined],
    [undefined, "node"],
  ]) {
    daemon = await start({ by: first });
    const gates = [];
    for (const route of ROUTES) gates.push(await asked(await begin(`${route}-between`)));
    const cut = [];
    for (const id of ASKING) cut.push(await asked(await begin(id)));
    const busy = [];
    for (const id of BUSY) {
      const held = model.holds();
      busy.push({ runId: await begin(id), goOn: await held });
    }
    const running = await begin("app-running");
    await working(running);
    await wait(NOTED_MS);
    told("the first daemon");
    await daemon.stop("SIGKILL");
    for (const { goOn } of busy) goOn();
    await wait(NOTED_MS);

    daemon = await start({ by: second });
    await daemon.call("inputs.list", {});
    for (const input of gates) {
      await answer(input, { optionId: "on" });
      await daemon.call("runs.resume", { runId: input.runId });
      await story(input.runId);
      told("a run that waited");
    }
    for (const { runId } of [...busy, { runId: running }]) {
      await daemon.call("runs.recovery", { runId });
      await runAgain(runId);
      told("a run that was cut off in its work");
    }
    for (const input of cut) {
      await yes(input);
      await runAgain(input.runId, async () => yes(await asked(input.runId, input)));
      told("a run that was cut off with a question");
    }
    await daemon.call("agents.list", {});
    await daemon.stop();
  }
  letGo({ home, record, transcript });
}
