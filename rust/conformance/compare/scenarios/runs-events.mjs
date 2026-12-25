/** Reading the events of a run in every way there is, and hearing them as they are added. */
import { graph, hello, launch, line, stage } from "./runs-nodes.mjs";

export const about = "pages of a run's events, filters of the run list, and subscriptions to one run or to several";

const TALE = line("tale", {
  first: { type: "set", vars: { a: 1 } },
  second: { type: "decision", source: { kind: "expression", expr: "vars.a" }, options: ["1", "2"] },
  below: {
    type: "parallel",
    concurrency: 1,
    branches: {
      one: { graph: graph({ inside: { type: "set", vars: { b: 2 } }, done: { type: "end" } }) },
      two: { graph: graph({ ask: { type: "gate", question: "Go on inside?" }, done: { type: "end" } }) },
    },
  },
  done: { type: "end" },
});

export function prepare(workspace) {
  stage(workspace, { workflows: [TALE] });
}

export async function run(daemon) {
  const { call } = daemon;
  await hello(daemon);
  const start = async (vars) => (await launch(daemon, "runs.start", { workflowId: "tale", vars })).result;
  const answer = async (runId) => {
    const { result } = await call("inputs.list", { runId });
    return call("inputs.answer", { requestId: result?.inputs[0]?.id ?? "none", optionId: "approve" });
  };

  const { runId } = await start({ n: 1 });
  const events = (more) => call("runs.events", { runId, ...more });
  const { result: all } = await events({});
  const last = all?.lastSeq ?? 0;
  for (const more of [
    { limit: 3 },
    { limit: 3, after: 2 },
    { limit: 3, before: 5 },
    { limit: 2, before: 1 },
    { before: 0 },
    { after: last - 1 },
    { after: last },
    { after: last + 10 },
    { before: last + 10, limit: 1 },
    { after: -1, limit: 1 },
    { after: -2 },
    { after: 1.5 },
    { after: 1, before: 5 },
    { limit: 0 },
    { limit: 500 },
    { limit: 501 },
    { types: ["step.completed"] },
    { types: ["step.completed"], limit: 1 },
    { types: ["step.completed"], limit: 1, after: 5 },
    { types: ["step.completed", "run.paused"], limit: 2, before: last },
    { types: ["no.such.type"] },
    { types: [] },
    { stepRunId: all?.events.find(({ payload }) => payload.nodeId === "second")?.payload.stepRunId },
    { stepRunId: "none" },
    { protocol: { major: 2, minor: 0 }, limit: 5 },
    { protocol: { major: 1, minor: 0 }, limit: 5 },
    { protocol: "2.0" },
  ])
    await events(more);

  // What may be heard, by whom, and not over a plain request.
  await call("subscribe", { runId });
  await call("unsubscribe", { subscriptionId: "none" });
  const socket = await daemon.socket("a socket", {});
  const METHODS = ["run.changed", "step.changed", "input.opened", "input.answered", "event.appended"];
  let id = 0;
  const send = async (step, method, params) => {
    const answer = await socket.request(++id, method, params);
    socket.drain(step);
    return answer;
  };
  for (const params of [
    {},
    { methods: [] },
    { methods: ["no.such"] },
    { runId: "none", methods: ["event.appended"] },
    { since: 3, methods: ["event.appended"] },
    { runId, since: -5, methods: ["event.appended"] },
  ])
    await send(`subscribe ${JSON.stringify(params)}`, "subscribe", params);
  // Everything since an event that was seen, then everything new. Another run is not heard of.
  await send("subscribed since the fourth event", "subscribe", { runId, since: 3, methods: ["event.appended"] });
  await send("subscribed to the run", "subscribe", { runId, methods: METHODS });
  await start({ n: 2 });
  await answer(runId);
  // The last subscription is told last.
  await socket.wait(
    ({ params }) => params?.subscriptionId === "sub-5" && params.event?.type === "run.completed",
    10_000,
  );
  socket.drain("the end of the run");
  await send("unsubscribed", "unsubscribe", { subscriptionId: "sub-1" });
  await send("unsubscribed again", "unsubscribe", { subscriptionId: "sub-1" });
  socket.close();

  await call("runs.list", { limit: 1 });
}
