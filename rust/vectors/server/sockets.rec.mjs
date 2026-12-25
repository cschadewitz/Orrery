// What a connection of each kind of caller is answered, sent and never sent, over the store of world.mjs:
// subscriptions and their replays, the notifications of what happens meanwhile, and how it ends.
import { setTimeout as sleep } from "node:timers/promises";
import { OrreryEventSchema } from "@orrery/core";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { open } from "./daemon.mjs";
import { FILES } from "./configuration.rec.mjs";
import { CALLERS } from "./world.mjs";

/** Longer than output is held together, or a frame takes to pass the gate. */
const QUIET = 150;
/** Waits for a while in which nothing came or was read, and which itself was on time. */
async function quiet(daemon, connection) {
  for (let attempt = 0; attempt < 20; attempt++) {
    const seen = () => connection.waiting() + daemon.events.count;
    const [before, start] = [seen(), performance.now()];
    await sleep(QUIET);
    const late = performance.now() - start > QUIET + 30;
    await connection.flushed();
    if (!late && seen() === before) return;
  }
}

const workspace = { hostId: "local", cwd: "/work/orrery" };
const append = (runId, type, payload) => {
  // A log holds what the schema takes: a mistake here must not become a vector.
  OrreryEventSchema.parse({ runId, type, payload, id: "evt", seq: 0, at: "2026-03-01T09:01:59.000Z" });
  return { append: { runId, type, payload } };
};
const old = (principalId) => ({ principalId, credentialId: "cred-written-before-365" });
const answered = append("run-alice", "human.answered", {
  stepRunId: "run-alice-gate",
  requestId: "ask-run-alice",
  answer: "ship",
  actor: old("bob"),
});
const produced = (runId) =>
  append(runId, "artifact.recorded", {
    stepRunId: `${runId}-gate`,
    artifact: {
      id: `art-new-${runId}`,
      kind: "spec",
      name: "spec",
      mediaType: "text/markdown",
      contentHash: "0".repeat(64),
      size: 1,
      version: 2,
      producedBy: { runId, stepRunId: `${runId}-gate` },
      parents: [],
      data: {},
      createdAt: "2026-03-01T09:01:59.000Z",
    },
  });
const completed = (runId) =>
  append(runId, "step.completed", {
    stepRunId: `${runId}-gate`,
    result: { artifactIds: [`art-new-${runId}`], data: {}, choice: "ship" },
  });
const cancelled = (runId, by) => append(runId, "run.cancelled", { reason: "enough", actor: old(by) });
const begun = (runId, payload) =>
  append(runId, "run.created", { workflowId: "gated", workflowVersion: "2", workspace, vars: {}, ...payload });
const subscribe = (params) => ({ ask: ["subscribe", params] });

const watching = [
  { ask: ["hello", { client: "app", protocol: PROTOCOL_VERSION }] },
  // The log of before #365, whole but for its first line, which has no cursor before it.
  subscribe({ runId: "run-actors", since: 0, methods: ["event.appended"], protocol: PROTOCOL_VERSION }),
  subscribe({ runId: "run-alice", since: 3, protocol: PROTOCOL_VERSION }),
  subscribe({ runId: "run-bob", since: 0 }),
  subscribe({ runId: "run-memory", since: 5, methods: ["run.changed", "step.changed"] }),
  subscribe({ runId: "run-none", since: 0 }),
  subscribe({ runId: "run-secret" }),
  answered,
  produced("run-alice"),
  completed("run-alice"),
  produced("run-bob"),
  completed("run-bob"),
  cancelled("run-memory", "owner"),
  cancelled("run-secret", "owner"),
  { ask: ["runs.list", { limit: 1 }] },
  { ask: ["config.get", { flatSchema: 1 }] },
  { ask: ["unsubscribe", { subscriptionId: "<subscription 2>" }] },
  { ask: ["unsubscribe", { subscriptionId: "<subscription 2>" }] },
  { ask: ["unsubscribe", { subscriptionId: "<subscription 3>" }] },
  { ask: ["unsubscribe", { subscriptionId: "<subscription 99>" }] },
  cancelled("run-alice", "alice"),
];
const everything = [
  subscribe({ protocol: PROTOCOL_VERSION }),
  begun("run-new", { actor: old("alice") }),
  { record: ["run-new", "alice"] },
  append("run-new", "run.started", {}),
  begun("run-other", { actor: old("bob"), workflowId: "other" }),
  answered,
  produced("run-alice-docs"),
  completed("run-alice-docs"),
  { config: "version: 1\n" },
  { config: "version: 1\nstoreDir: .store\n" },
  // Refused, so nothing changed.
  { config: "version: none\n" },
  { sidecar: '{ "version": 1, "agents": {} }\n' },
  // By the owner: its command is not here, so its health changes.
  { ping: "claude" },
  { ping: "claude" },
  // From here on Alice does not own it.
  { forget: ["run-alice", "alice"] },
  cancelled("run-alice", "alice"),
  { revoke: true },
  cancelled("run-new", "alice"),
  { ask: ["runs.list", { limit: 1 }] },
];
/** Where a saved file is put in force by itself. */
const applied = [
  subscribe({ protocol: PROTOCOL_VERSION }),
  subscribe({ methods: ["workflows.changed"] }),
  subscribe({ runId: "run-alice" }),
  { config: `${FILES["orrery.config.yaml"]}storeDir: .store\n` },
  { apply: true },
  { ask: ["unsubscribe", { subscriptionId: "<subscription 1>" }] },
  { apply: true },
];
const refused = [
  subscribe({ runId: "" }),
  subscribe({ since: 1 }),
  subscribe({ runId: "run-alice", since: -1 }),
  subscribe({ runId: "run-alice", methods: ["no.such.method"] }),
  subscribe("run-alice"),
  { ask: ["unsubscribe", {}] },
  { ask: ["no.such.method", {}] },
  { ask: ["config.set", { document: "config", expectedRevision: "", text: "version: 1\n" }] },
  { ask: ["secrets.list", {}] },
  { ask: ["secrets.check", { id: "key" }] },
  { ask: ["secrets.check", { id: "other" }] },
];
const some = ["owner", "operator", "viewer", "scoped", "alice", "bob", "alice-runs", "alice-artifacts"];
const others = ["runs-only", "agents-only", "config-only", "alice-workflows", "one-secret"];

const SCRIPTS = Object.fromEntries([
  ...[...some, "runs-only", "config-only"].map((caller) => [`${caller} watches runs`, { caller, steps: watching }]),
  ...[...some, ...others].map((caller) => [`${caller} watches everything`, { caller, steps: everything }]),
  ...["owner", "viewer", "scoped", "alice", "config-only", "agents-only"].map((caller) => [
    `${caller} watches the configuration`,
    { caller, workspace: true, steps: applied },
  ]),
  ...[...some, ...others].map((caller) => [`${caller} is refused`, { caller, steps: refused }]),
  [
    "a host of secrets is bound again, and the credential revoked",
    {
      caller: "one-secret",
      steps: [
        { ask: ["secrets.check", { id: "key" }] },
        { rebind: "elsewhere.example" },
        { ask: ["secrets.list", {}] },
        { ask: ["secrets.check", { id: "key" }] },
        { rebind: "box.example" },
        { ask: ["secrets.list", {}] },
        { ask: ["secrets.check", { id: "key" }] },
        { revoke: true },
        { ask: ["secrets.check", { id: "key" }] },
        { ask: ["secrets.check", { id: "key" }] },
      ],
    },
  ],
  [
    "an idle connection's credential is revoked",
    { caller: "viewer", revalidateMs: 40, steps: [subscribe({}), { ask: ["claims.list", {}] }, { revoke: true }] },
  ],
  [
    "one run's subscription hears of nothing else",
    {
      caller: "owner",
      steps: [
        subscribe({ runId: "run-alice" }),
        subscribe({ methods: ["config.changed"] }),
        { config: "version: 1\n" },
        { sidecar: '{ "version": 1, "agents": {} }\n' },
        produced("run-bob"),
      ],
    },
  ],
]);

async function play({ caller, workspace, revalidateMs, steps }) {
  const daemon = await open(caller, { control: true, revalidateMs, ...(workspace ? { workspace: FILES } : {}) });
  try {
    await daemon.issue("owner");
    const connection = await daemon.connect();
    const told = [];
    for (const { ask, config, apply, ping, ...what } of steps) {
      const step = {};
      daemon.events.take();
      if (ask) {
        const answer = await connection.ask(...ask);
        if (answer) Object.assign(step, answer);
      } else if (config) {
        // By someone else, over the revision that is there.
        const { result } = await daemon.call("config.get", { flatSchema: false }, "owner");
        const params = { document: "config", expectedRevision: result.config.revision, text: config };
        const set = await daemon.call("config.set", params, "owner");
        step.written = set.result?.written ?? set.error.code;
      } else if (apply) {
        const { result } = await daemon.call("config.get", { flatSchema: false }, "owner");
        const params = {
          expectedRevision: result.config.revision,
          expectedGeneration: result.generation.activeGeneration,
        };
        step.outcome = (await daemon.call("config.apply", params, "owner")).result.outcome;
      } else if (ping) await daemon.call("agents.ping", { agentId: ping }, "owner");
      else await daemon.happen(what);
      await quiet(daemon, connection);
      const heard = connection.heard();
      if (heard.length) step.heard = heard;
      const ended = connection.ended();
      if (ended) step.ended = ended;
      const audited = daemon.records(ask?.[0]);
      if (audited.length && !config && !apply && !ping) step.audited = audited;
      const read = daemon.events.take();
      if (Object.keys(read).length) step.read = read;
      told.push(step);
    }
    return told;
  } finally {
    await daemon.close();
  }
}

/** Every script at once, each with a daemon of its own: one after the other they would take a minute. */
const passes = [];
const asked = new Map();
async function together(input) {
  const key = JSON.stringify(input);
  const pass = asked.get(key) ?? 0;
  asked.set(key, pass + 1);
  passes[pass] ??= new Map(Object.values(SCRIPTS).map((script) => [JSON.stringify(script), play(script)]));
  return passes[pass].get(key);
}

export default {
  scripts: { run: together, cases: Object.entries(SCRIPTS).map(([name, input]) => ({ name, input })) },
};
if (Object.values(SCRIPTS).some(({ caller }) => !CALLERS[caller])) throw new Error("no such caller");
