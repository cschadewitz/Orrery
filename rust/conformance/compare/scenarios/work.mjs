/** Runs from submission to their end with the demo's scripted agent, watched over a socket. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const about = "submitting, watching, answering and cancelling runs";

/** One of each kind of step, in a line, so that events have one possible order. */
const WORKFLOW = {
  id: "compare",
  name: "Compare",
  version: "1",
  inputs: { topic: "What this run is about: { slug, title }." },
  start: "start",
  nodes: {
    start: { type: "start" },
    names: { type: "set", vars: { slug: "=vars.topic.slug", words: ["plain", 1, null, { nested: true }] } },
    write: {
      type: "agent",
      agent: { role: "builder" },
      prompt: "Write about {{ vars.topic.title }}.",
      produces: [{ kind: "note", name: "note", path: ".orrery/compare/{{ vars.topic.slug }}.md" }],
    },
    which: {
      type: "decision",
      source: { kind: "expression", expr: "vars.topic.slug == 'stop' ? 'stop' : 'go'" },
      options: [
        { id: "go", label: "Go" },
        { id: "stop", label: "Stop" },
      ],
    },
    ask: {
      type: "gate",
      question: "Accept {{ vars.topic.title }}?",
      options: [
        { id: "approve", label: "Accept", consequence: "The run ends well." },
        { id: "reject", label: "Refuse", consequence: "The run fails." },
      ],
    },
    done: { type: "end", outcome: "success" },
    refused: { type: "end", outcome: "failure", message: "Refused." },
  },
  edges: [
    { from: "start", to: "names" },
    { from: "names", to: "write" },
    { from: "write", to: "which" },
    { from: "which", to: "ask", when: "choice == 'go'" },
    { from: "which", to: "refused" },
    { from: "ask", to: "done", when: "choice == 'approve'" },
    { from: "ask", to: "refused" },
  ],
};

export function prepare(workspace) {
  writeFileSync(join(workspace, "compare.yaml"), JSON.stringify(WORKFLOW, undefined, 2));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "compare.yaml")}\n`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n"),
  );
}

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("workflows.validateInputs", { workflowId: "compare", vars: {} });
  await call("workflows.validateInputs", { workflowId: "compare", vars: { topic: { slug: "a", title: "A" } } });

  /** Submit a run and wait for the socket to have all of it, by its last event. */
  const submit = async (slug, more = {}) => {
    const answer = await call("requests.submit", {
      title: `Compare ${slug}`,
      body: `The ${slug} run.`,
      labels: ["compare"],
      workflowId: "compare",
      vars: { topic: { slug, title: `the ${slug} one` } },
      ...more,
    });
    return answer.result?.runId;
  };
  const waiting = (runId) => until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  const story = async (runId) => {
    await call("runs.get", { runId, operations: true });
    await call("runs.events", { runId });
    await call("artifacts.list", { runId });
  };

  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", { methods: ["event.appended"] });
  socket.drain("subscribed");

  const accepted = await submit("accepted");
  const question = (await waiting(accepted)).result.inputs[0];
  await call("inputs.answer", { requestId: "none", optionId: "approve" });
  await call("inputs.answer", { requestId: question.id, optionId: "perhaps" });
  await call("inputs.answer", { requestId: question.id, optionId: "approve", note: "Looks right." });
  await until("runs.get", { runId: accepted }, settled);
  await socket.wait(
    ({ params }) => params?.event?.type === "run.finished" || params?.event?.type === "run.ended",
    5_000,
  );
  socket.drain("what the socket saw of the accepted run");
  await call("inputs.answer", { requestId: question.id, optionId: "approve" });
  await story(accepted);

  const refused = await submit("refused");
  await call("inputs.answer", { requestId: (await waiting(refused)).result.inputs[0].id, optionId: "reject" });
  await until("runs.get", { runId: refused }, settled);
  await story(refused);

  const stopped = await submit("stop");
  await until("runs.get", { runId: stopped }, settled);
  await story(stopped);

  const cancelled = await submit("cancelled");
  await waiting(cancelled);
  await call("runs.cancel", { runId: cancelled, reason: "Changed my mind." });
  await until("runs.get", { runId: cancelled }, settled);
  await call("runs.cancel", { runId: cancelled });
  await call("runs.resume", { runId: cancelled });
  await story(cancelled);

  const twice = await submit("twice", { idempotencyKey: "compare-twice" });
  await submit("twice", { idempotencyKey: "compare-twice" });
  await submit("other", { idempotencyKey: "compare-twice" });
  await waiting(twice);
  await call("runs.list", { limit: 5 });
  await call("requests.admissions", {});
  socket.close();
}
