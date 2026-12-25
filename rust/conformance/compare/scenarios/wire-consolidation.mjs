/**
 * What Orrery starts by itself once a request has ended, to learn from it: a run that nobody began, which those who may
 * read the request may read, and which its owner alone may act on. One that was stopped is made up for at the next start.
 */
import { appendFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { configure, hire, line, play, publish } from "./runs-nodes.mjs";
import { HELLO, auditOf, credentialsOf, paused, withWorkflows } from "./wire-auth.mjs";

export const about = "a memory consolidation run: for whom, who sees it, who may act on it, what it keeps, and again";
export const env = everyFeature;

const shipped = (path) => fileURLToPath(new URL(`../../../../${path}`, import.meta.url));
const NOTE = "Zebrafish go first.";
const SHORT = line("wire-short", { note: { type: "set", vars: { fish: "zebra" } }, done: { type: "end" } });
/** As the shipped one, but it waits on its way for as long as it takes to look at it. */
const LEARN = line("wire-learn", {
  evidence: { type: "custom:memory-evidence" },
  wait: { type: "gate", question: "Learn from it?" },
  consolidate: {
    type: "agent",
    agent: { role: "reviewer" },
    template: "memory/consolidate",
    completion: { maxAttempts: 1 },
    produces: [{ kind: "memory-candidates", path: ".orrery/learned/{{ vars.memoryRecord.requestId }}.md" }],
  },
  apply: { type: "custom:memory-consolidate" },
  done: { type: "end", outcome: "success" },
});

/** What the agent answers: the first is right, and something is wrong with each of the others. */
const candidate = (text, { action = "add, kind: convention", event = "{extract}", quote = NOTE, kind = "request" }) =>
  `  - { action: ${action}, text: "${text}", citations: [{ event: "${event}", kind: ${kind}, quote: "${quote}" }] }`;
const ANSWER = [
  "---",
  "candidates:",
  candidate("The zebrafish come before the others.", {}),
  candidate("the ZEBRAFISH come before the others", {}),
  candidate("Not of the record.", { event: "evt_none" }),
  candidate("Of another kind.", { kind: "human.answered" }),
  candidate("Nobody said so.", { quote: "Goldfish go first." }),
  candidate("Of a kind there is not.", { action: "add, kind: rumour" }),
  candidate("Instead of nothing.", { action: "update, entry: mem_none, kind: convention" }),
  '  - { action: confirm, entry: mem_none, citations: [{ event: "{extract}", kind: request }] }',
  "---",
  "The prompt was:",
  "",
  "{prompt}",
  "",
].join("\n");

export function prepare(workspace) {
  withWorkflows(workspace);
  play(workspace, { kinds: { "memory-candidates": [{ extract: "### (\\S+) · request", content: ANSWER }] } });
  configure(workspace, (config) => {
    config.humanInput = { mode: "pause" };
    config.workflows.unshift(
      shipped("workflows/memory-consolidate.yaml"),
      publish(workspace, SHORT),
      publish(workspace, LEARN),
    );
    config.templates = [shipped("templates/memory/*.md"), ...(config.templates ?? [])];
    hire(config, "consolidator");
  });
  const consolidate = { enabled: true, agent: "consolidator", workflow: "wire-learn" };
  const settings = { repo: "git@github.com:Example/Demo.git", consolidate };
  appendFileSync(join(workspace, "orrery.config.yaml"), `\nmemory: ${JSON.stringify(settings)}\n`);
}

export async function session({ start, record }) {
  let daemon = await start();
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const all = { workflows: "*", runs: "all" };
  const own = { workflows: "*", runs: "owned" };
  const reads = ["runs.read", "artifacts.read"];
  const people = {};
  for (const [name, principal, options] of [
    ["carol", "carol", { preset: "owner" }],
    ["carol who reads", "carol", { preset: "client", scope: own }],
    ["alice who asks", "alice", { permissions: ["runs.read", "runs.start", "plan.write"], scope: all }],
    ["bob", "bob", { preset: "client", scope: own }],
    // One may see every run of the kind that learns, the other the request's and no run of that kind.
    ["the operator", "olga", { permissions: reads, scope: { workflows: ["wire-learn"], runs: "all" } }],
    [
      "the controller",
      "carol",
      { permissions: [...reads, "runs.control", "inputs.answer"], scope: { workflows: ["wire-short"], runs: "all" } },
    ],
  ])
    people[name] = await issue(principal, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const readers = ["carol who reads", "bob", "the operator", "the controller", "carol"];
  const sockets = {};
  for (const name of readers) {
    const headers = { authorization: `Bearer ${people[name].token}` };
    sockets[name] = await daemon.socket(`${name} opens a socket`, { headers });
    await sockets[name].request("told", "subscribe", { methods: ["event.appended", "input.opened"] });
    sockets[name].drain(`${name} wants to know`);
  }

  // Only what somebody asked for who is the daemon's owner is learned from, so nothing comes of the first.
  const over = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
  const ask = async (name, title) => {
    const command = { title, body: NOTE, workflowId: "wire-short", vars: {}, idempotencyKey: title };
    return (await as(name, "requests.submit", command)).result;
  };
  const known = [];
  /** The run that learns from what has just ended, once it waits. */
  const waiting = async () => {
    const isNew = ({ runId, runName }) => runName === "wire-learn" && !known.includes(runId);
    const { result } = await daemon.until("inputs.list", {}, ({ inputs }) => inputs.some(isNew));
    const input = result.inputs.find(isNew);
    known.push(input.runId);
    await paused(daemon, input.runId);
    return input;
  };
  const others = await ask("alice who asks", "Order for somebody else");
  await daemon.until("runs.get", { runId: others.runId }, over);
  const request = await ask("carol", "Order the fish");
  const { runId } = request;
  const input = await waiting();
  const learning = input.runId;

  // Read by whoever may read the request, and by nobody else, whatever else they may read.
  for (const name of readers) {
    const { result } = await as(name, "runs.list", { limit: 50 }, { quiet: true });
    record(`whether ${name} finds it among the runs`, {
      request: result.runs.some(({ id }) => id === runId),
      learning: result.runs.some(({ id }) => id === learning),
    });
    for (const [method, params] of [
      ["runs.get", { runId: learning }],
      ["runs.events", { runId: learning, limit: 200 }],
      ["inputs.list", { runId: learning }],
      ["artifacts.list", { runId: learning }],
    ])
      await as(name, method, params);
  }

  // Reading is all that is lent.
  for (const name of ["carol who reads", "the controller", "bob", "the operator"]) {
    await as(name, "runs.cancel", { runId: learning });
    await as(name, "runs.resume", { runId: learning });
    await as(name, "inputs.answer", { requestId: input.id, optionId: "approve" });
    await as(name, "inputs.answer", { requestId: input.id, runId: learning, optionId: "approve" });
  }
  await as("carol", "inputs.answer", { requestId: input.id, optionId: "approve" });
  await daemon.until("runs.get", { runId: learning }, over);
  await as("carol", "runs.events", { runId: learning, limit: 200 });
  const { result: files } = await as("carol who reads", "artifacts.list", { runId: learning });
  const artifactId = files?.artifacts[0]?.id ?? "none";
  for (const name of readers) {
    await as(name, "artifacts.get", { artifactId });
    const { result } = await as(name, "artifacts.list", {}, { quiet: true });
    record(`whether ${name} finds what it wrote`, result?.artifacts.some(({ id }) => id === artifactId) ?? "none");
  }
  for (const name of ["carol", "bob"]) await as(name, "memory.list");

  // One that somebody starts by hand is theirs, learns nothing, and is not shown to whose request it names.
  const consolidation = { requestId: request.requestId, runId };
  const { result: his } = await as("bob", "runs.start", { workflowId: "memory-consolidate", vars: { consolidation } });
  for (const name of ["bob", "carol who reads", "the controller"])
    await as(name, "runs.get", { runId: his?.runId ?? "none" });

  for (const [name, socket] of Object.entries(sockets)) {
    await socket.request("done", "hello", HELLO);
    const told = socket.messages.splice(0).filter(({ params }) => params?.runId === learning);
    record(
      `what ${name} was told of it`,
      told.map(({ method, params }) => [method, params.event?.type]),
    );
    socket.close();
  }

  // The next one is stopped by the owner, who may. It is tried again when the daemon starts, and finds nothing new.
  await ask("carol", "Order more of them");
  const stopped = await waiting();
  await as("carol", "runs.cancel", { runId: stopped.runId, reason: "Not now." });
  await as("carol", "runs.get", { runId: stopped.runId });
  await audit("learning");
  await daemon.stop();
  daemon = await start();
  const again = await waiting();
  await as("carol", "inputs.answer", { requestId: again.id, optionId: "approve" });
  await daemon.until("runs.get", { runId: again.runId }, over);
  await as("carol", "runs.events", { runId: again.runId, limit: 200 });
  await as("carol", "memory.list");
  await daemon.stop();
}
