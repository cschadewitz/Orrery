// What a caller is told while things move: a run changes hands, a credential ends or an answer comes in
// between the reads that make one list, or between one call and the next. Over the store of world.mjs.
import { open } from "./daemon.mjs";

const workspace = { hostId: "local", cwd: "/work/orrery" };
const created = (runId, payload) => ({
  append: {
    type: "run.created",
    runId,
    payload: { workflowId: "gated", workflowVersion: "2", workspace, vars: {}, ...payload },
  },
});
/** An open question of a run, as its log has it. */
const asks = (runId, nodeId = "gate") =>
  [
    { type: "run.started", payload: {} },
    { type: "step.scheduled", payload: { stepRunId: `${runId}-gate`, nodeId, nodeType: "gate", attempt: 1 } },
    { type: "step.started", payload: { stepRunId: `${runId}-gate`, inputArtifactIds: [] } },
    {
      type: "human.requested",
      payload: {
        stepRunId: `${runId}-gate`,
        requestId: `ask-${runId}`,
        kind: "decision",
        question: "Ship it?",
        options: [
          { id: "ship", label: "Ship it" },
          { id: "hold", label: "Hold" },
        ],
        context: {},
      },
    },
    { type: "step.waiting", payload: { stepRunId: `${runId}-gate`, on: "human-input", detail: `ask-${runId}` } },
  ].map((event) => ({ append: { runId, ...event } }));
const answered = {
  append: {
    type: "human.answered",
    runId: "run-alice",
    payload: { stepRunId: "run-alice-gate", requestId: "ask-run-alice", answer: "ship" },
  },
};

const forget = (runId, owner = "alice") => ({ forget: [runId, owner] });
/** All that alice sees and that does not hang on `run-alice`. */
const besides = ["run-secret", "run-legacy", "run-actors", "run-dry"];
const at = (runId, letter, what) => ({ at: [runId, letter], ...what });
/** In each attempt at a list, which begins with the list of all runs, one run is taken from the caller. */
const attempts = (runIds, letter) => runIds.flatMap((runId) => [at("*", "i", {}), at(runId, letter, forget(runId))]);
const LISTS = [
  ["runs.list", { limit: 3 }],
  ["inputs.list", {}],
  ["claims.list", {}],
  ["artifacts.list", { limit: 3 }],
];
const lists = LISTS.map((call) => ({ call }));

/** The searches a restricted caller may make: each is of one run, and `hidden` is in none of them. */
const looks = [
  { query: "needle", runId: "run-alice" },
  { query: "needle", runId: "run-alice", limit: 1 },
  { query: "needle", runId: "run-alice", kinds: ["artifact"] },
  { query: "hidden", runId: "run-alice" },
].map((params) => ({ call: ["search", params] }));

const dryRuns = ["exclude", "include", "only"];
/** The runs a restricted caller sees, by offset, by cursor and at once, beside the owner's of the same store. */
const pages = [
  { crowd: 120 },
  { issue: "owner" },
  ...dryRuns.flatMap((dryRuns) => [
    { call: ["runs.list", { limit: 500, dryRuns }], as: "owner", ids: true },
    { call: ["runs.list", { limit: 500, dryRuns }] },
    ...[0, 1, 2, 5, 6, 7, 8, 9, 200].map((offset) => ({
      call: ["runs.list", { limit: 1, offset, dryRuns }],
      ids: true,
    })),
    { walk: ["runs.list", { limit: 1, dryRuns }] },
    { walk: ["runs.list", { limit: 3, dryRuns, operations: true }] },
  ]),
  { walk: ["runs.list", { limit: 100 }], as: "owner" },
];

/** Each script is played by a daemon of its own: calls, what happens between them and `during` the next. */
const SCRIPTS = {
  "the pages of alice among many runs of others": { caller: "alice", steps: pages },
  "the pages of bob among many runs of others": { caller: "bob", steps: pages },
  "the pages of a workflow's caller among many runs of others": { caller: "scoped", steps: pages },
  "what a list costs among many runs of others": {
    caller: "alice",
    steps: [
      { crowd: 120 },
      ...lists,
      ...lists,
      { call: ["runs.list", { limit: 1, operations: true }] },
      { call: ["runs.list", { workflowId: "other" }] },
      { call: ["runs.list", { runIds: ["run-hidden-001", "run-alice"] }] },
      { call: ["runs.list", { parentRunId: "run-alice" }] },
      { call: ["runs.list", { parentRunId: "run-bob" }] },
      { call: ["artifacts.list", { limit: 500 }] },
      { call: ["artifacts.list", { limit: 1, offset: 1 }] },
      { call: ["artifacts.list", { runId: "run-hidden-001" }] },
      { call: ["inputs.list", { runId: "run-bob" }] },
      { call: ["inputs.list", { runId: "run-hidden-001" }] },
      // One more run, and nothing is learned again but that one.
      { crowd: 121 },
      ...lists,
    ],
  },
  "what a list costs the owner": {
    caller: "owner",
    steps: [{ crowd: 120 }, ...lists, { call: ["artifacts.list", { limit: 1 }] }],
  },
  "a run changes hands while runs.list is read": {
    caller: "alice",
    steps: [{ during: [at("run-alice", "t", forget("run-alice"))] }, { call: LISTS[0] }, { call: LISTS[0] }],
  },
  "a run changes hands while inputs.list is read": {
    caller: "alice",
    steps: [{ during: [at("run-alice", "a", forget("run-alice"))] }, { call: LISTS[1] }, { call: LISTS[1] }],
  },
  "a run changes hands while claims.list is read": {
    caller: "alice",
    steps: [{ during: [at("run-alice", "t", forget("run-alice"))] }, { call: LISTS[2] }, { call: LISTS[2] }],
  },
  "a run changes hands while artifacts.list is read": {
    caller: "alice",
    steps: [{ during: [at("run-memory", "f", forget("run-alice"))] }, { call: LISTS[3] }, { call: LISTS[3] }],
  },
  // The one run the caller sees, and its children, are taken away: there is no row, no total and no cursor
  // left of what was read before that.
  "the last run of a caller changes hands": {
    caller: "alice",
    steps: [
      ...besides.map((runId) => forget(runId)),
      { call: ["runs.list", { limit: 1 }] },
      { during: [at("run-alice", "t", forget("run-alice"))] },
      { call: ["runs.list", { limit: 1 }] },
      { record: ["run-alice", "alice"] },
      { during: [at("run-alice", "a", forget("run-alice"))] },
      { call: LISTS[1] },
      { record: ["run-alice", "alice"] },
      { during: [at("run-alice", "t", forget("run-alice"))] },
      { call: LISTS[2] },
      { record: ["run-alice", "alice"] },
      // Looked up again each time, and after the runs with an owner.
      { during: [at("run-none", "f", forget("run-alice"))] },
      { call: ["artifacts.list", { limit: 1 }] },
      ...lists,
    ],
  },
  // Three attempts, and nothing of any of them is shown.
  "a run changes hands under every attempt of runs.list": {
    caller: "alice",
    steps: [
      { during: attempts(["run-alice", "run-secret", "run-legacy"], "t") },
      { call: LISTS[0] },
      { call: LISTS[0] },
      // Whose runs nobody took is answered.
      { issue: "bob" },
      { call: LISTS[0], as: "bob" },
    ],
  },
  "a run changes hands under every attempt of inputs.list": {
    caller: "alice",
    steps: [
      { during: attempts(["run-alice", "run-secret", "run-legacy"], "a") },
      { call: LISTS[1] },
      { call: LISTS[1] },
    ],
  },
  "a run changes hands under every attempt of artifacts.list": {
    caller: "alice",
    // `run-none` is looked up again each time, since what is not there may be a moment from now. That
    // is three first lines, and after the runs with an owner.
    steps: [
      {
        during: ["run-alice", "run-secret", "run-legacy"].flatMap((runId) => [
          at("run-none", "f", forget(runId)),
          at("run-none", "f", {}),
          at("run-none", "f", {}),
        ]),
      },
      { call: LISTS[3] },
      { call: LISTS[3] },
    ],
  },
  "a run changes hands under two attempts of runs.list": {
    caller: "alice",
    steps: [{ during: attempts(["run-alice", "run-secret"], "t") }, { call: LISTS[0] }],
  },
  "another caller's run changes hands": {
    caller: "alice",
    steps: [{ during: [at("run-alice", "t", forget("run-bob", "bob"))] }, { call: LISTS[0] }],
  },
  "a run is given to the caller": {
    caller: "alice",
    steps: [
      { during: [at("run-alice", "t", { record: ["run-unfiled", "alice"] })] },
      { call: LISTS[0] },
      ...lists,
      { record: ["run-nobody", "alice"] },
      { record: ["run-bob", "alice"] },
      ...lists,
      { call: ["runs.get", { runId: "run-nobody" }] },
    ],
  },
  // The pins of a question's workflow are read once the list is there: a refusal there is of all of it.
  "a run changes hands while its questions are described": {
    caller: "alice",
    steps: [
      { call: LISTS[1] },
      // The first two whole reads of the run are the list's own, the next two are of the pin.
      {
        during: [at("run-alice", "a", {}), at("run-alice", "a", {}), at("run-alice", "a", forget("run-alice"))],
      },
      { call: LISTS[1] },
      { call: LISTS[1] },
    ],
  },
  "a credential is revoked while the questions are described": {
    caller: "alice",
    steps: [
      { during: [at("run-alice", "a", {}), at("run-alice", "a", {}), at("run-alice", "a", { revoke: true })] },
      { call: LISTS[1] },
      { call: LISTS[1] },
    ],
  },
  "the owner's credential is revoked while the questions are described": {
    caller: "owner",
    steps: [
      { during: [at("run-alice", "a", {}), at("run-alice", "a", {}), at("run-alice", "a", { revoke: true })] },
      { call: LISTS[1] },
      { call: LISTS[1] },
    ],
  },
  "a question is answered while it is described": {
    caller: "alice",
    steps: [
      { during: [at("run-alice", "a", {}), at("run-alice", "a", {}), at("run-alice", "a", answered)] },
      { call: ["inputs.list", { runId: "run-alice" }] },
      { call: ["inputs.list", { runId: "run-alice" }] },
    ],
  },
  "a question of a workflow that nothing pinned": {
    caller: "alice",
    steps: [
      created("run-unpinned", { actor: { principalId: "bob" } }),
      ...asks("run-unpinned"),
      { record: ["run-unpinned", "bob"] },
      // Hidden, so not looked at.
      { call: LISTS[1] },
      { issue: "owner" },
      { call: LISTS[1], as: "owner" },
      { call: ["inputs.list", { runId: "run-unpinned" }], as: "owner" },
      { call: ["inputs.list", { runId: "run-bob" }], as: "owner" },
      { call: ["inputs.list", { runId: "run-unpinned" }] },
    ],
  },
  "a question of a version that is not stored": {
    caller: "owner",
    steps: [
      created("run-lost", { workflowStored: true, workflowVersion: "9" }),
      ...asks("run-lost"),
      { call: ["inputs.list", { runId: "run-lost" }] },
      created("run-elsewhere", { workflowStored: true }),
      ...asks("run-elsewhere", "build"),
      { call: ["inputs.list", { runId: "run-elsewhere" }] },
    ],
  },
  "a parent appears after its child was hidden": {
    caller: "alice",
    steps: [
      { call: ["runs.get", { runId: "run-orphan" }] },
      ...lists,
      created("run-none", { actor: { principalId: "alice" } }),
      { call: ["runs.get", { runId: "run-orphan" }] },
      { record: ["run-none", "alice"] },
      { call: ["runs.get", { runId: "run-orphan" }] },
      { call: ["runs.get", { runId: "run-memory-lost" }] },
      ...lists,
    ],
  },
  "a chain of parents that never ends": {
    caller: "alice",
    steps: [
      created("run-loop-a", { parentRunId: "run-loop-b" }),
      created("run-loop-b", { parentRunId: "run-loop-a" }),
      ...lists,
      { call: ["runs.get", { runId: "run-loop-a" }] },
      { call: ["artifacts.list", { runId: "run-loop-a" }] },
      { issue: "owner" },
      ...lists.map((step) => ({ ...step, as: "owner" })),
      { call: ["runs.get", { runId: "run-loop-a" }], as: "owner" },
    ],
  },
  "a log that does not begin with its run": {
    caller: "alice",
    steps: [
      { append: { type: "run.started", runId: "run-headless", payload: {} } },
      { record: ["run-headless", "alice"] },
      { call: ["runs.get", { runId: "run-headless" }] },
      { call: ["runs.events", { runId: "run-headless" }] },
      ...lists,
      { issue: "owner" },
      { call: ["runs.get", { runId: "run-headless" }], as: "owner" },
      { call: ["runs.events", { runId: "run-headless" }], as: "owner" },
      { call: LISTS[0], as: "owner" },
      { call: LISTS[1], as: "owner" },
    ],
  },
  "events come in between two reads": {
    caller: "alice",
    steps: [
      { call: ["runs.get", { runId: "run-alice" }] },
      { call: ["search", { query: "a new word", runId: "run-alice" }] },
      answered,
      {
        append: {
          type: "agent.update",
          runId: "run-alice",
          payload: {
            stepRunId: "run-alice-build",
            sessionId: "sess-alice",
            update: { kind: "agent_message_chunk", text: "A new word." },
          },
        },
      },
      {
        append: {
          type: "agent.update",
          runId: "run-alice",
          payload: {
            stepRunId: "run-alice-build",
            sessionId: "sess-alice",
            update: { kind: "usage_update", cost: { amount: 0.75, currency: "USD" } },
          },
        },
      },
      { call: ["runs.get", { runId: "run-alice" }] },
      { call: ["runs.list", { operations: true }] },
      { call: ["search", { query: "a new word", runId: "run-alice" }] },
      { call: LISTS[1] },
      { append: { type: "run.cancelled", runId: "run-alice", payload: { reason: "enough" } } },
      { call: ["runs.get", { runId: "run-alice" }] },
      { call: LISTS[1] },
      { call: LISTS[2] },
    ],
  },
  // What others do later is not in the answer, in how far the search got, or in what was read for it.
  "a search beside newer runs of others": {
    caller: "alice",
    steps: [
      ...looks,
      { crowd: 12 },
      created("run-newest", { actor: { principalId: "bob" }, vars: { needle: "hidden" } }),
      { record: ["run-newest", "bob"] },
      ...Array.from({ length: 50 }, (_, i) => ({
        append: {
          type: "run.failed",
          runId: "run-newest",
          payload: { error: { code: "X", message: `hidden needle ${i}` } },
        },
      })),
      ...looks,
      // Named, a hidden run answers as one that is not there.
      ...["run-newest", "run-hidden-001", "run-nowhere"].map((runId) => ({
        call: ["search", { query: "hidden", runId }],
      })),
      { call: ["search", { query: "needle" }] },
      { issue: "bob" },
      { call: ["search", { query: "needle", runId: "run-newest", limit: 2 }], as: "bob" },
      { issue: "owner" },
      { call: ["search", { query: "needle", limit: 2 }], as: "owner" },
      { call: ["search", { query: "hidden", kinds: ["artifact"], limit: 2 }], as: "owner" },
    ],
  },
  // The two leases of the store end, one after the other.
  "time goes by": {
    caller: "owner",
    steps: [
      { call: ["runs.list", { runIds: ["run-alice", "run-bob"] }] },
      { advance: 480_000 },
      { call: ["runs.list", { runIds: ["run-alice", "run-bob"] }] },
      { call: LISTS[2] },
      { call: ["inputs.list", { runId: "run-alice" }] },
      { advance: 60_000 },
      { call: ["runs.list", { runIds: ["run-alice", "run-bob"] }] },
      { call: LISTS[2] },
    ],
  },
  "credentials that are none": {
    caller: "alice",
    steps: [
      { call: LISTS[0], as: "nobody" },
      { call: ["hello", {}], as: "nobody" },
      { call: LISTS[0], as: "not-a-token" },
      { call: LISTS[0], as: "orr_cred-AAAAAAAAAAAAAAAA_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" },
      { issue: "viewer", ttlMs: 1000 },
      { call: ["workflows.list", {}], as: "viewer" },
      { advance: 1000 },
      { call: ["workflows.list", {}], as: "viewer" },
      { call: ["runs.nothing", {}], as: "viewer" },
      { revoke: true },
      { call: ["workflows.list", {}] },
    ],
  },
};

/** Which runs a page has, where the rows themselves are told elsewhere. */
const page = ({ runs, total, nextCursor }) => [
  runs.map((run) => run.id).join(" "),
  total,
  ...(nextCursor ? [nextCursor] : []),
];

async function play({ caller, steps }) {
  const daemon = await open(caller);
  let waiting = [];
  try {
    const told = [];
    for (const { call, as, ids, walk, crowd, during, issue, ttlMs, ...what } of steps) {
      if (during) waiting = daemon.arrange([...during]);
      else if (issue) await daemon.issue(issue, ttlMs);
      else if (crowd) await daemon.crowd(crowd);
      else if (walk) {
        const [method, params] = walk;
        for (let cursor, first = true; first || cursor; first = false) {
          const { result } = await daemon.call(method, { ...params, ...(cursor ? { cursor } : {}) }, as);
          told.push(page(result));
          cursor = result.nextCursor;
        }
      } else if (call) {
        const answer = await daemon.call(...call, as);
        told.push(ids ? page(answer.result) : answer);
      } else daemon.happen(what);
      if (call && waiting.length) throw new Error(`never came to ${JSON.stringify(waiting)}`);
    }
    return told;
  } finally {
    await daemon.close();
  }
}

export default {
  scripts: {
    run: play,
    cases: Object.entries(SCRIPTS).map(([name, input]) => ({ name, input })),
  },
};
