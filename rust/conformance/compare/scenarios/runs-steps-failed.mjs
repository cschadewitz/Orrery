/** Agent steps whose turn does not end as it should: nothing written, not in time, or never. */
import { begin, choose, hello, stage, story } from "./runs-nodes.mjs";

export const about = "agent steps that write nothing, refuse, take too long or never stop";

const builder = { role: "builder" };
const note = (kind, more) => ({ kind, path: `.orrery/failed/${kind}.md`, ...more });
const agent = (prompt, more) => ({ type: "agent", agent: builder, prompt, ...more });
const once = { maxFollowUps: 0 };

/** One step for each case. `then` decides on what the step before it wrote. */
const CASES = {
  // The turn ends well or badly and the file is not there.
  never: agent("Write nothing.", { produces: [note("never")], completion: once }),
  refusal: agent("Refuse.", { produces: [note("refusal")], completion: once }),
  // It was cut off, but what it had to write is there.
  tokens: agent("Write, then run out of tokens.", { produces: [note("tokens")] }),
  // Tried again only while no agent acted, so not here.
  acted: agent("Write nothing, and do not come back.", {
    produces: [note("acted")],
    completion: { maxFollowUps: 0, maxAttempts: 3 },
    maxAttempts: 3,
  }),
  broken: agent("Write what cannot be parsed.", { produces: [note("broken")], completion: once }),
  tooLong: agent("Take too long.", { produces: [note("slow")], completion: { maxFollowUps: 0, timeoutMs: 2_000 } }),
  // Nothing it has to write says that the work was done, or what does is there (#2671).
  unfinished: agent("Take too long over what may be left out.", {
    produces: [note("extra", { required: false })],
    completion: { maxFollowUps: 1, timeoutMs: 2_000 },
  }),
  inTime: agent("Write, then take too long.", {
    produces: [note("early"), note("more", { required: false })],
    completion: { maxFollowUps: 0, timeoutMs: 2_000 },
  }),
  // It does not even stop when it is told to, so its process is ended.
  wedged: agent("Never stop.", {
    agent: "wedged",
    produces: [note("wedged")],
    completion: { maxFollowUps: 0, timeoutMs: 2_000 },
  }),
  // What it must write is there long before its turn would end.
  present: agent("Write, then go on for a long time.", {
    produces: [note("present"), note("late", { required: false })],
    completion: { mode: "artifact-present" },
  }),

  // An agent that never says which of the options it is.
  undecided: {
    type: "decision",
    source: { kind: "agent", agent: builder, prompt: "Choose.", field: "answer.word" },
    options: ["a", "b"],
  },
};

const FAILING = choose("failing", CASES, { done: { type: "end", outcome: "success" } });

const PLAYBOOK = {
  kinds: {
    never: [{ skip: true }],
    refusal: [{ skip: true, stopReason: "refusal", say: "I would rather not." }],
    tokens: [{ data: { title: "Cut off" }, stopReason: "max_tokens" }],
    acted: [{ skip: true }],
    broken: [{ content: "---\ntitle: [\n---\nBroken.\n" }],
    slow: [{ delayMs: 120_000 }],
    extra: [{ delayMs: 120_000 }],
    early: [{ data: { title: "In time" } }],
    more: [{ delayMs: 120_000 }],
    wedged: [{ hang: true }],
    present: [{ data: { title: "Early" } }],
    late: [{ delayMs: 120_000 }],
    decision: [{ data: { answer: { word: "c" } } }, { data: { answer: "a" } }],
  },
};

export function prepare(workspace) {
  stage(workspace, {
    workflows: [FAILING],
    playbook: PLAYBOOK,
    edit(config) {
      const [scripted] = config.agents;
      config.agents.push({ ...scripted, id: "wedged", name: "Wedged", roles: [], cancelGraceMs: 500 });
    },
  });
}

export async function run(daemon) {
  await hello(daemon);
  for (const name of Object.keys(CASES)) await story(daemon, await begin(daemon, "failing", { case: name }));
}
