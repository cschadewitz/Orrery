/** A run that failed: what of it can be used again, and starting anew from there. */
import { begin, hello, launch, line, rest, stage, story } from "./runs-nodes.mjs";

export const about = "what a failed run offers, attempts from its checkpoints, and every reason against one";

const ANOTHER = "00000000-0000-4000-8000-000000000000";
const builder = { role: "builder" };
const written = (kind) => ({
  produces: [{ kind, path: `.orrery/recovery/${kind}.md` }],
  completion: { maxFollowUps: 0 },
});

const FALLING = line(
  "falling",
  {
    first: { type: "agent", agent: builder, prompt: "Write the first.", ...written("first") },
    // It comes by here twice, so its name alone does not say which time is meant.
    count: { type: "set", vars: { count: "=vars.count + 1" } },
    ask: { type: "gate", question: "Go on?", options: ["on", "off"] },
    last: { type: "agent", agent: builder, prompt: "Write the last.", inputs: [{ kind: "first" }], ...written("last") },
    done: { type: "end", outcome: "success" },
  },
  { vars: { count: 0 }, edges: [{ from: "count", to: "count", when: "vars.count < 2" }] },
);

const HOLDING = line("holding", {
  inside: {
    type: "parallel",
    concurrency: 1,
    branches: {
      only: {
        graph: {
          start: "start",
          nodes: {
            start: { type: "start" },
            ask: { type: "gate", question: "Go on inside?" },
            no: { type: "end", outcome: "failure" },
          },
          edges: [
            { from: "start", to: "ask" },
            { from: "ask", to: "no" },
          ],
        },
      },
    },
  },
  done: { type: "end" },
});

const PLAYBOOK = {
  kinds: {
    first: [{ data: { title: "First" }, body: "Occurrence {n}." }],
    // It fails twice, then it is written.
    last: [{ skip: true }, { skip: true }, { data: { title: "Last" }, body: "Occurrence {n}." }],
  },
};

export function prepare(workspace) {
  stage(workspace, { workflows: [FALLING, HOLDING], playbook: PLAYBOOK });
}

export async function run(daemon) {
  const { call } = daemon;
  await hello(daemon);
  const answer = async (runId, optionId) => {
    const { result } = await call("inputs.list", { runId });
    await call("inputs.answer", { requestId: result?.inputs[0]?.id ?? "none", optionId });
  };
  const recovery = (runId, checkpoint) => call("runs.recovery", { runId, ...(checkpoint && { checkpoint }) });
  const recover = (runId, more) => launch(daemon, "runs.recover", { runId, ...more });

  const failed = await begin(daemon, "falling");
  // While it waits there is nothing to recover: it can go on.
  await recovery(failed);
  await recover(failed, { idempotencyKey: "too-early" });
  await answer(failed, "on");
  await story(daemon, failed);

  const { result } = await recovery(failed);
  const steps = result?.assessment.checkpoints ?? [];
  for (const checkpoint of ["first", "count", "ask", "last", "none", ...steps.map(({ stepRunId }) => stepRunId)])
    await recovery(failed, checkpoint);
  await call("runs.resume", { runId: failed });

  // The step that failed may have done something, the others need no review. No agent of this kind keeps files.
  const { result: events } = await call("runs.events", { runId: failed, types: ["step.failed"] });
  const last = events?.events.at(-1)?.payload.stepRunId;
  for (const [runId, stepRunId] of [
    [failed, last],
    [failed, steps[0]?.stepRunId],
    [failed, "none"],
    ["none", last],
  ]) {
    await call("runs.reviewEffect", { runId, stepRunId, decision: "run-again" });
    await call("runs.restoreFiles", { runId, stepRunId });
  }
  await call("runs.reviewEffect", { runId: failed, stepRunId: last, decision: "perhaps" });
  await call("runs.reviewEffect", { runId: failed, stepRunId: last, decision: "abandon", note: "x".repeat(2001) });

  // From where the person had answered. It fails once more, and a second one from the latest place ends well.
  await recover(failed, { checkpoint: "none", idempotencyKey: "none" });
  await recover(failed, { checkpoint: "count", idempotencyKey: "count" });
  await recover(failed, { idempotencyKey: "" });
  await recover(failed, { idempotencyKey: "scope", expectedScope: { workspaceId: ANOTHER, principalId: "none" } });
  const { result: first } = await recover(failed, { checkpoint: "first", idempotencyKey: "first" });
  if (!first?.runId) return;
  await rest(daemon, first.runId);
  await recover(failed, { checkpoint: "first", idempotencyKey: "first" });
  await recover(failed, { checkpoint: "ask", idempotencyKey: "first" });
  // One attempt of a run at a time.
  await recover(failed, { checkpoint: "ask", idempotencyKey: "second" });
  await answer(first.runId, "on");
  await story(daemon, first.runId, { artifacts: true });
  const { result: assessed } = await recovery(first.runId);
  await recover(first.runId, { idempotencyKey: "unreviewed" });
  for (const { stepRunId } of assessed?.assessment.uncertain ?? [])
    await call("runs.reviewEffect", { runId: first.runId, stepRunId, decision: "run-again" });
  const { result: second } = await recover(first.runId, { idempotencyKey: "third" });
  if (second?.runId) await rest(daemon, second.runId);
  await story(daemon, second?.runId ?? "none", { artifacts: true });
  await recovery(second?.runId ?? "none");
  await recover(second?.runId ?? "none", { idempotencyKey: "fourth" });
  await recovery(failed);

  // A run that was cancelled, and one below another.
  const parent = await begin(daemon, "holding");
  const { result: inside } = await call("inputs.list", { runId: parent });
  const child = inside?.inputs[0]?.runId ?? "none";
  await recovery(parent);
  await recovery(child);
  await call("inputs.answer", { requestId: inside?.inputs[0]?.id, optionId: "approve" });
  await recovery(child);
  await recover(child, { idempotencyKey: "child" });
  await recovery(parent);
  const cancelled = await begin(daemon, "holding");
  await call("runs.cancel", { runId: cancelled });
  await recovery(cancelled);
  await recover(cancelled, { idempotencyKey: "cancelled" });
  await call("runs.list", { workflowId: "falling" });
}
