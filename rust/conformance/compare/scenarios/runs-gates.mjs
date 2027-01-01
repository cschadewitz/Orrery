/** Runs that wait for a person: gates and human decisions answered well, badly, twice, late and all at once. */
import { graph, hello, launch, line, stage, story } from "./runs-nodes.mjs";

export const about = "gates and human decisions, their answers, and going on or stopping while one waits";

const ASKS = line(
  "asks",
  {
    // Its condition does not hold, so a person is asked after all.
    first: {
      type: "gate",
      name: "The first question",
      question: "Take {{ vars.what }}?",
      options: [
        "yes",
        { id: "no", label: "No, thank you", consequence: "The run ends here.", destructive: true },
        { id: "later", label: "Later" },
      ],
      autoApproveWhen: "vars.what == 'nothing'",
    },
    second: {
      type: "decision",
      name: "The second question",
      source: { kind: "human", question: "Which way, after {{ steps.first.result.choice }}?" },
      options: [{ id: "left", label: "Left" }, "right"],
      defaultOption: "right",
    },
    kept: { type: "set", vars: { first: "=steps.first.result.choice", second: "=choice" } },
    done: { type: "end", outcome: "success", message: "Went {{ vars.second }}." },
    refused: { type: "end", outcome: "failure", message: "Not taken." },
  },
  { vars: { what: "it" }, edges: [{ from: "first", to: "refused", when: "choice == 'no'" }] },
);

const alone = (question) => ({
  graph: graph({ ask: { type: "gate", question }, no: { type: "end", outcome: "failure" }, done: { type: "end" } }, [
    { from: "ask", to: "done", when: "choice == 'approve'" },
  ]),
});

/** One branch at a time, so the questions always come in this order. */
const SEVERAL = line("several", {
  all: {
    type: "parallel",
    concurrency: 1,
    branches: { one: alone("The first of three?"), two: alone("The second?"), three: alone("The third?") },
  },
  done: { type: "end" },
});

export function prepare(workspace) {
  stage(workspace, { workflows: [ASKS, SEVERAL] });
}

export async function run(daemon) {
  const { call } = daemon;
  await hello(daemon);
  const start = async (workflowId, vars = {}) =>
    (await launch(daemon, "runs.start", { workflowId, vars })).result?.runId;
  const open = async (runId, more) => (await call("inputs.list", { runId, ...more })).result?.inputs ?? [];
  const answer = (requestId, optionId, more) => call("inputs.answer", { requestId, optionId, ...more });

  const good = await start("asks");
  const [first] = await open(good);
  await open(good, { kind: ["decision"] });
  await open(good, { kind: ["permission", "question"] });
  await call("inputs.list", { runId: good, kind: ["gate"] });
  await call("runs.get", { runId: good });
  // Everything that is no answer to it.
  await answer(first.id, "Yes");
  await answer(first.id, "");
  await answer(first.id, "yes", { runId: "none" });
  await answer(first.id, "yes", { note: 7 });
  await answer(first.id, "yes", { always: { decision: "allow", previewRef: "none" } });
  await answer(first.id, "yes", {
    live: {
      instanceId: "none",
      sessionId: "none",
      turnId: "none",
      invocationId: "none",
      runId: good,
      stepRunId: first.stepRunId,
      requestId: first.id,
    },
  });
  // With a note, and once more: the same answer and another one.
  await answer(first.id, "yes", { runId: good, note: "Because {{ vars.what }} is good.\n\nAnd *cheap*." });
  await answer(first.id, "yes");
  await answer(first.id, "no");
  // Answered without going on: the run waits, though nothing is asked any more.
  const [second] = await open(good);
  await answer(second.id, "left", { resume: false });
  await open(good);
  await call("runs.get", { runId: good });
  await answer(second.id, "right");
  await call("runs.resume", { runId: good });
  await story(daemon, good);

  // Going on without an answer asks again, and the first question can no longer be answered.
  const again = await start("asks", { what: "that" });
  const [old] = await open(again);
  await call("runs.resume", { runId: again });
  const [now] = await open(again);
  await answer(old.id, "yes");
  await answer(now?.id ?? "none", "no", { note: "" });
  await story(daemon, again);

  // Cancelled while it waits, then everything that comes too late.
  const stopped = await start("asks", { what: "neither" });
  const [never] = await open(stopped);
  await call("runs.cancel", { runId: stopped, reason: "Nobody is there." });
  await open(stopped);
  await answer(never.id, "yes");
  await call("runs.cancel", { runId: stopped, reason: "Really." });
  await call("runs.resume", { runId: stopped });
  await story(daemon, stopped);

  // Three questions of one run, and those of the other runs beside them.
  const several = await start("several");
  const three = await open(several);
  await call("inputs.list", {});
  await call("runs.list", { parentRunId: several });
  await answer(three[1]?.id ?? "none", "approve", { note: "The middle one first." });
  await open(several);
  // The run went on and stopped again, which asks the others anew.
  await answer(three[0]?.id ?? "none", "approve", { runId: several });
  const two = await open(several);
  await answer(two[0]?.id ?? "none", "approve");
  const [last] = await open(several);
  await answer(last?.id ?? "none", "approve");
  await story(daemon, several);
  const { result } = await call("runs.list", { parentRunId: several });
  for (const child of result?.runs ?? []) await story(daemon, child.id);
}
