/**
 * What agents and people leave with a daemon beside their runs, when the daemon changes: messages between
 * agents that work together, project memory and what is learned from a request, and saved views. Each case is
 * as those of cases.mjs.
 */
import { cpSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../compare/features.mjs";
import { ask, ends, goOn, reaches, start, story, wait } from "./cases.mjs";
import { configure } from "./workspace.mjs";

const repository = (path) => fileURLToPath(new URL(`../../../${path}`, import.meta.url));

/** An agent with a playbook of its own, beside the one of runs-takeover's workspace. */
const standIn = (workspace, id, more) => ({
  id,
  type: "acp",
  command: process.execPath,
  args: [
    repository("packages/testing/dist/scripted-agent/main.js"),
    ...["--playbook", join(workspace, `${id}.json`), "--log", join(workspace, "agent", `${id}.jsonl`)],
  ],
  ...more,
});

// ------------------------------------------------------- two agents that work together

const PAIR = {
  id: "pair",
  name: "pair",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    both: {
      type: "parallel",
      // One at a time, and a branch that waits for a person gives way: the second listens before the first begins.
      concurrency: 1,
      branches: {
        first: branch({ ready: { type: "gate", question: "Begin?" }, asks: member("asks") }),
        second: branch({ answers: member("answers") }),
      },
    },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "both" },
    { from: "both", to: "done" },
  ],
};

function branch(steps) {
  const names = ["start", ...Object.keys(steps), "done"];
  return {
    graph: {
      start: "start",
      nodes: { start: { type: "start" }, ...steps, done: { type: "end" } },
      edges: names.slice(1).map((to, i) => ({ from: names[i], to })),
    },
  };
}

function member(id) {
  return {
    type: "agent",
    name: id,
    agent: { id },
    prompt: "Work with your peer.",
    produces: [{ kind: "note", name: "note", path: `.orrery/together/${id}.md` }],
    collaboration: { group: "pair", can: ["discover", "send", "receive"], inboxTurns: 0 },
  };
}

const listen = { tool: "inbox_wait", arguments: { timeout_ms: 60_000 }, stopOnError: true };
const read = { tool: "inbox_read", stopOnError: true };
const acknowledge = {
  tool: "inbox_ack",
  arguments: { message_ids: "{received}", receipt: "{receipt}" },
  stopOnError: true,
};
const find = (label) => ({ tool: "peers_list", untilPeer: label, stopOnError: true });
/** A message sent before a peer's turn began would go with its prompt, and it would listen in vain. */
const findListening = (label) => ({ ...find(label), untilPresence: "listening" });
const send = (label, body, more = {}) => ({
  tool: "peer_send",
  arguments: { to: [`{peer:${label}}`], body, ...more },
});

/** What each of the two does in its turn from now on; one that is in its turn goes on as it was told, and rests. */
function tell(workspace, turns, delayMs = 500) {
  for (const [id, calls] of Object.entries(turns))
    writeFileSync(
      join(workspace, `${id}.json`),
      JSON.stringify({
        mcpOverAcp: true,
        mcpTrace: "full",
        turnCalls: [calls],
        // Time for the notes of its calls to reach the run's log before the step ends.
        kinds: { note: [{ delayMs, body: `What ${id} has.` }] },
      }),
    );
}

function together(workspace) {
  writeFileSync(join(workspace, "workflows/pair.yaml"), JSON.stringify(PAIR, undefined, 2));
  configure(workspace, (config) => {
    config.collaboration = { groups: { pair: { maxParticipants: 4 } } };
    for (const id of ["asks", "answers"])
      config.agents.push(standIn(workspace, id, { permissions: { default: "allow" } }));
  });
}

const listening = ({ participants }) =>
  participants.some(({ label, presence }) => label === "answers" && presence === "listening");
const mailbox = async (daemon, runId) => {
  await daemon.call("peers.participants.list", { runId });
  await daemon.call("peers.messages.list", { runId });
};
const states = async (daemon, runId) => {
  const { messages } = await ask(daemon, "peers.messages.list", { runId });
  return messages.map(({ deliveries }) => deliveries[0].state).join(" ");
};

const listens = (daemon, runId) =>
  wait("one that listens", async () => listening(await ask(daemon, "peers.participants.list", { runId })));
/** Let the first agent begin. The answer comes when its run rests, or never, if the daemon ends before. */
async function begin(daemon, runId) {
  const { inputs } = await ask(daemon, "inputs.list", { runId });
  await daemon.call("inputs.answer", { requestId: inputs[0].id, optionId: "approve" }, { quiet: true });
}

// ------------------------------------------------------------------------ the memory

const LEARNED = `---
candidates:
  - action: add
    kind: lesson
    text: "Try it twice."
    citations:
      - { event: "{extract}", kind: request, quote: "Try it twice." }
---
One lesson.
`;

/** The agent that reads the record of a request. It takes its time until `finishing`. */
function learning(workspace, finishing = false) {
  const entry = { extract: "\\b(req_[0-9A-Za-z]+)", content: LEARNED, ...(!finishing && { delayMs: 600_000 }) };
  writeFileSync(join(workspace, "learner.json"), JSON.stringify({ kinds: { "memory-candidates": [entry] } }));
}

function withLearner(workspace) {
  for (const path of ["workflows/memory-consolidate.yaml", "templates/memory"])
    cpSync(repository(path), join(workspace, path), { recursive: true });
  learning(workspace);
  configure(workspace, (config) => {
    config.memory = { consolidate: { enabled: true, agent: "learner" } };
    config.agents.push(standIn(workspace, "learner", { roles: ["reviewer"] }));
  });
}

const note = async (daemon, params) => (await ask(daemon, "memory.add", params)).entry.id;
const memory = async (daemon) => {
  await daemon.call("memory.list", {});
  await daemon.call("memory.digest", { since: "2026-01-01T00:00:00.000Z" });
};

export const cases = {
  "an agent that listens": {
    about: "an agent that waits for a message of another, which has not begun",
    env: everyFeature,
    prepare(workspace) {
      together(workspace);
      tell(workspace, { asks: [], answers: [listen] });
    },
    async play({ daemon, change, workspace }) {
      const runId = await start(daemon, "pair");
      await listens(daemon, runId);
      await reaches(daemon, runId, "child.spawned", "child.spawned");
      tell(workspace, {
        asks: [
          findListening("answers"),
          send("answers", "Which port?", { kind: "question" }),
          listen,
          read,
          acknowledge,
        ],
        answers: [listen, read, acknowledge, find("asks"), send("asks", "Port 8080.")],
      });
      const next = await change();
      await mailbox(next, runId);
      await story(next, runId);
      // The run waits while the branch with the question does, and goes on by itself once that has ended (#2599).
      // Which of the two an answer still sees is a matter of a moment; the story below tells of both.
      const goesOn = goOn(next, runId, async () => {
        const answer = await next.call("runs.resume", { runId }, { quiet: true });
        next.record("runs.resume", answer.ok ? { ok: true, runId: answer.result.run.id } : answer);
        return answer;
      });
      await listens(next, runId);
      await begin(next, runId);
      await goesOn;
      await ends(next, runId);
      await mailbox(next, runId);
      await story(next, runId);
    },
  },
  "messages half read": {
    about: "a message that an agent has read and not acknowledged, one that nobody has read, and one taken back",
    env: everyFeature,
    prepare(workspace) {
      together(workspace);
      const asks = [
        findListening("answers"),
        send("answers", "Which port?", { kind: "question", priority: "high" }),
        listen,
        send("answers", "Quickly, please."),
        send("answers", "Never mind the hurry."),
      ];
      tell(workspace, { asks, answers: [listen, read, find("asks"), send("asks", "One moment.")] }, 600_000);
    },
    async play({ daemon, change, workspace }) {
      const runId = await start(daemon, "pair");
      await listens(daemon, runId);
      const begun = begin(daemon, runId);
      await wait("four messages", async () => (await states(daemon, runId)).split(" ").length === 4);
      await reaches(daemon, runId);
      tell(workspace, {
        asks: [read, acknowledge],
        answers: [read, acknowledge, find("asks"), send("asks", "Port 8080.")],
      });
      const next = await change();
      await begun;
      await mailbox(next, runId);
      const { messages } = await ask(next, "peers.messages.list", { runId, state: "pending" });
      if (messages.length > 0) await next.call("peers.messages.cancel", { runId, messageId: messages[0].messageId });
      await goOn(next, runId);
      await ends(next, runId);
      await mailbox(next, runId);
      await story(next, runId);
      const last = await change();
      await mailbox(last, runId);
      for (const { messageId } of (await ask(last, "peers.messages.list", { runId })).messages)
        await last.call("peers.messages.get", { runId, messageId });
    },
  },
  "notes in memory": {
    about: "notes written, replaced, pinned and forgotten by one daemon after another, and an agent that is told them",
    env: everyFeature,
    async play({ daemon, change }) {
      const shown = { visibility: "shareable" };
      const tabs = await note(daemon, { kind: "convention", text: "Tabs, never spaces.", ...shown });
      const twice = await note(daemon, { kind: "lesson", text: "Try it twice.", topic: "care", ...shown });
      const own = await note(daemon, {
        kind: "preference",
        text: "Short answers.",
        owner: "user",
        place: "everywhere",
      });
      await ask(daemon, "memory.pin", { id: twice, reason: "It matters." });
      const runId = await start(daemon, "turn", { topic: "what is known" });
      await reaches(daemon, runId, "step.completed", "agent.turn.started", "step.completed", "agent.turn.started");
      const next = await change();
      await memory(next);
      const spaces = { kind: "convention", text: "Spaces, never tabs.", ...shown };
      await next.call("memory.supersede", { id: tabs, ...spaces });
      await next.call("memory.unpin", { id: twice });
      await next.call("memory.forget", { id: own });
      await goOn(next, runId);
      await ends(next, runId);
      await story(next, runId);
      const last = await change();
      await memory(last);
      await last.call("memory.get", { id: tabs });
      await last.call("memory.forget", { id: tabs });
      await last.call("memory.forget", { id: own });
      await last.call("memory.pin", { id: twice });
      await memory(last);
    },
  },
  "a request to learn from": {
    about: "an ended request whose record an agent reads for what is worth remembering",
    env: everyFeature,
    prepare: withLearner,
    async play({ daemon, change, workspace }) {
      const request = (title) => ({ title, body: "Try it twice.", labels: [], workflowId: "quick" });
      /** The run that learns from a request: the newest after `count` others. */
      const learns = (of, count) =>
        wait("one that learns", async () => {
          const { runs } = await ask(of, "runs.list", { limit: 20 });
          const found = runs.filter(({ workflowId }) => workflowId === "memory-consolidate");
          return found.length > count && found[0].id;
        });
      await ends(daemon, (await ask(daemon, "requests.submit", request("Try"))).runId);
      const cutOff = await learns(daemon, 0);
      await reaches(daemon, cutOff, "agent.turn.started");
      learning(workspace, true);
      const next = await change();
      await memory(next);
      await story(next, cutOff);
      // It is Orrery's own run, and still one that a person may let go on.
      await goOn(next, cutOff);
      await reaches(next, cutOff);
      await story(next, cutOff);
      await memory(next);
      const { runId } = await ask(next, "requests.submit", request("Try again"));
      await ends(next, runId);
      const second = await learns(next, 1);
      await ends(next, second);
      await story(next, second);
      await memory(next);
      const { waiting } = await ask(next, "memory.digest", {});
      if (waiting.length > 0) await next.call("memory.accept", { id: waiting[0].id, text: "Try everything twice." });
      const last = await change();
      await memory(last);
      await last.call("runs.list", { limit: 20 });
    },
  },
  "saved views": {
    about: "views saved, revised, shown and commented on by one daemon after another",
    env: everyFeature,
    async play({ daemon, change }) {
      const { UI_EXAMPLE_SPEC: spec } = await import("../../../packages/protocol/dist/agent-ui-example.js");
      const save = async (more) => (await ask(daemon, "ui.views.save", { spec, ...more })).view.id;
      const viewId = await save({ note: "The first one." });
      const other = await save({});
      await ask(daemon, "ui.views.save", { viewId, expectedRevision: 1, spec: { ...spec, title: "Second" } });
      await ask(daemon, "ui.feedback.add", { viewId, revision: 1, nodeId: "root", text: "Wider, please." });
      await ask(daemon, "ui.views.pin", { viewId: other });
      const next = await change();
      const all = async (daemon) => {
        await daemon.call("ui.views.list", {});
        for (const id of [viewId, other]) {
          await daemon.call("ui.views.get", { viewId: id });
          await daemon.call("ui.feedback.list", { viewId: id });
        }
      };
      await all(next);
      await next.call("ui.views.activate", { viewId, revision: 2 });
      const { feedback } = await ask(next, "ui.feedback.list", { viewId });
      const third = { viewId, expectedRevision: 2, spec: { ...spec, title: "Third" }, addresses: [feedback[0].id] };
      await next.call("ui.views.save", third);
      await next.call("ui.views.delete", { viewId: other });
      const last = await change();
      await all(last);
      await last.call("ui.views.rename", { viewId, title: "Renamed" });
      await last.call("ui.feedback.resolve", { viewId, feedbackId: feedback[0].id });
      await last.call("ui.views.delete", { viewId });
      await all(last);
    },
  },
};
