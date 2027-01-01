// Evals: what a suite's file says and what is wrong with it, what an experiment's journal folds into, how
// sure its report is, and what its graders say. `MORE_CASES=20` makes that many times the made-up ones.
import { readFileSync } from "node:fs";
import {
  chanceOfNoDifference,
  describeEvalComparison,
  EVAL_GIVEN_VAR,
  evalCaseFromRun,
  evalCaseVars,
  EvalEventSchema,
  evalGivenKind,
  EvalGraderSchema,
  evalJudgeQuestion,
  evalPromptWorkflow,
  evalReport,
  evalSuiteRevision,
  ExperimentFold,
  experimentRefusal,
  gradeWithBuiltInChecks,
  OrreryEventSchema,
  parseEvalSuite,
  parseWorkflow,
  parseWorkflowDocument,
  passRateDifference,
  passRateDifferenceInterval,
  passRateInterval,
  planEvalTrials,
  readEvalJudgeAnswer,
  sha256,
  TemplateRegistry,
  validateEvalSuite,
} from "@orrery/core";
import { edited, paths } from "./edits.mjs";

const times = (count) => count * Number(process.env.MORE_CASES ?? 1);
const root = new URL("../../../", import.meta.url);
const read = (file) => readFileSync(new URL(file, root), "utf8");
const EVERY = parseWorkflowDocument(read("rust/vectors/core/evals-every.yaml"), "every.yaml");
const DIGEST = `sha256:${"0".repeat(64)}`;
const ID = "exp_01ARZ3NDEKTSV4RRFFQ69G5FAV";
const AT = "2026-12-25T00:00:00.000Z";

const suiteOf = (edits) => parseEvalSuite(JSON.stringify(edited(EVERY, edits)), "every.json");
const accepted = (parse) => {
  try {
    return parse();
  } catch {
    return undefined;
  }
};
const maker = (random) => {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const upTo = (n) => Math.floor(random() * n);
  return { pick, upTo, maybe: (value, chance = 0.4) => (random() < chance ? value() : undefined) };
};
const VALUES = [
  null, true, 0, -1, 1, 1.5, 9, 5001, 1e9, "", "x", "ship", "First", "a.b", "two\nlines", "no such", "1 +", "(", "é".repeat(300),
  [], ["x"], [1, "x"], {}, { x: 1 }, { id: "x" }, { workflow: "every" }, { template: "review", agent: "claude" }, "refs/tags/v1",
]; // prettier-ignore

/** One or two changes to the suite with every field, or a field of it that is put elsewhere. */
function changes(random) {
  const { pick } = maker(random);
  const all = paths(EVERY);
  const change = () => {
    const path = pick(all);
    if (random() < 0.3) return [path];
    if (random() < 0.75) return [path, structuredClone(pick(VALUES))];
    return [path, structuredClone(pick(all).reduce((node, key) => node[key], EVERY))];
  };
  return Array.from({ length: random() < 0.6 ? 1 : 2 }, change);
}

// ------------------------------------------------------------------------------- a suite and its workspace

const workflows = new Map(
  ["rust/vectors/core/workflow-every.yaml", "workflows/ai-sdlc.yaml", "workflows/program.yaml"].map((file) => {
    const definition = parseWorkflow(read(file), file);
    return [definition.id, definition];
  }),
);
const WORKSPACE = {
  workflow: (id, version) => {
    const found = workflows.get(id);
    return version === undefined || found?.version === version ? found : undefined;
  },
  hasTemplate: (id) => id === "review",
  hasTemplatePack: (pack) => pack === "strict",
  hasAgent: (agent) => ["claude", "planner"].includes(typeof agent === "string" ? agent : (agent.id ?? agent.role)),
};

// ------------------------------------------------------------------------------- a finished run

const FROM_RUN = "run_01JABCDEFGHJKMNPQRST5M579G";
const RAN = {
  id: "quick-review",
  name: "Quick review",
  version: "3",
  start: "start",
  vars: { style: "brief" },
  inputSchema: {
    fields: {
      diff: { type: "string", required: true },
      depth: { type: "integer", default: 2 },
      token: { type: "string", sensitive: true },
      key: { type: "secret", sensitive: true },
    },
  },
  nodes: {
    start: { type: "start" },
    Verdict_Check: {
      type: "decision",
      source: { kind: "artifact", artifact: "review", field: "verdict" },
      options: ["approve", "changes-requested", "true", "2", "0.1"],
    },
    asks: {
      type: "decision",
      source: { kind: "agent", agent: "claude", prompt: "Which?" },
      options: ["approve", "changes-requested"],
    },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "Verdict_Check" },
    { from: "Verdict_Check", to: "asks" },
    { from: "asks", to: "done" },
  ],
};

/** A run that ended, most often one a case can be made from, the definition it ran, and the suite it is for. */
function finishedRun({ pick, upTo, maybe }) {
  const many = (most, make) => Array.from({ length: upTo(most + 1) }, make);
  const prompt = upTo(8) === 0;
  const definition = structuredClone(RAN);
  if (prompt) definition.id = `orrery-eval-prompt-${"0a".repeat(16)}`;
  const { fields } = definition.inputSchema;
  maybe(() => (fields.token.required = true), 0.3);
  maybe(() => (fields.token.default = "own"), 0.2);
  maybe(() => delete definition.inputSchema, 0.1);
  const { asks, Verdict_Check: check } = definition.nodes;
  maybe(() => (asks.source.produces = { kind: "choice", path: "c.json", name: maybe(() => "picked") }));
  maybe(() => (asks.source.field = "answers.which"), 0.3);
  maybe(() => (check.source.field = pick(["verdict.of", "a.b", "é"])), 0.2);
  const plain = ["d", 2, 1.5, null, true, "brief", ["x", { y: 1 }], { b: 1, 2: "two" }, "2026-01-01", "a\nb"];
  const marked = ["[REDACTED]", "use [REDACTED] here", ["x", ["[REDACTED]"]], { "[REDACTED]": 1 }];
  const value = () => (upTo(5) ? pick(plain) : pick(marked));
  const vars = { diff: value(), depth: pick([2, 2, 3, "[REDACTED]"]), style: pick(["brief", "long"]) };
  maybe(() => (vars.token = upTo(12) ? "[REDACTED]" : "hunter2"));
  maybe(() => (vars.key = "[REDACTED]"));
  for (const name of many(2, () => pick(["more", "7", "two\nlines", "x [REDACTED]"]))) vars[name] = value();
  if (prompt)
    vars[EVAL_GIVEN_VAR] = pick([{ spec: "one", plan: "a [REDACTED]" }, { spec: 1 }, "none", { "[REDACTED]": "x" }]);
  const root = { runId: FROM_RUN, baseCommit: pick(["a".repeat(40), "b".repeat(64), "abc", "A".repeat(40)]) };
  const ref = maybe(() => pick(["refs/heads/main", "refs/tags/v1", "refs/heads/[REDACTED]", ""]), 0.7);
  const created = {
    workflowId: upTo(25) ? definition.id : "other",
    workflowVersion: upTo(25) ? "3" : "2",
    workspace: { hostId: "local", cwd: "/w", rootProvisioning: maybe(() => ({ ...root, ref }), 0.8) },
    vars,
    requestId: maybe(() => pick(["req_1", ""]), 0.2),
    workItemId: maybe(() => "wi_1", 0.1),
    parentRunId: maybe(() => pick(["run_parent", ""]), 0.08),
    dryRun: maybe(() => ({ definitionRevision: "r", fixtures: "f", capabilities: "c" }), 0.03),
    origin: maybe(() => ({ workspaceId: "0b0e7a3c-1111-4222-8333-444455556666", runId: "run_01JABCDEFGHJKMNPQRSTVWXYZ0" }), 0.03),
    overrides: maybe(() => ({ model: { claude: "m" } }), 0.15),
    provenance: maybe(() => ({
      configGeneration: "g",
      workflow: { id: "quick-review", version: "3", revision: "r" },
      inputs: Object.keys(vars).map((name) => ({ name, source: pick(["caller", "caller", "workflow"]), value: "[REDACTED]" })),
      selections: [],
    })),
  }; // prettier-ignore
  const chosen = () =>
    pick([
      "approve",
      "approve",
      "changes-requested",
      true,
      2,
      0.1,
      null,
      "maybe",
      "[REDACTED]",
      ["approve"],
      undefined,
    ]);
  const steps = many(4, () => {
    const [nodeId, raw, stepRunId] = [
      pick(["Verdict_Check", "asks", "asks", "start", "gone"]),
      chosen(),
      `step_${upTo(4)}`,
    ];
    const choice = upTo(5) ? String(raw) : "approve";
    return [
      { type: "step.scheduled", payload: { stepRunId, nodeId, nodeType: "decision", attempt: 1 } },
      { type: "decision.resolved", payload: { stepRunId, choice, source: "x", raw } },
    ];
  });
  const artifacts = many(4, () => {
    const kind = pick(["review", "decision", "choice"]);
    const seen = chosen();
    const data = pick([
      { verdict: seen },
      { choice: seen },
      { answers: { which: seen } },
      { "a.b": seen, a: { b: 1 } },
      {},
    ]);
    const [version, name] = [1 + upTo(3), pick([kind, kind, "review", "picked"])];
    const createdAt = `2026-12-25T00:00:0${upTo(3)}.000Z`;
    const artifact = { id: `art_${upTo(9)}`, kind, name, contentHash: "x", size: 1, version, producedBy: { runId: FROM_RUN }, data, createdAt }; // prettier-ignore
    return [{ type: "artifact.recorded", payload: { stepRunId: "step_1", artifact } }];
  });
  const between = [...steps, ...artifacts].flatMap((part) => (upTo(2) ? part : [part, []])).flat();
  maybe(() => between.push({ type: "vars.set", payload: { vars: { diff: "later" } } }), 0.2);
  const ends = [
    ["run.failed", { error: { code: "X", message: "boom" } }],
    ["run.cancelled", {}],
    ["run.paused", {}],
  ];
  const outcome = pick(["success", "success", "failure"]);
  const [type, payload] = upTo(5) ? ["run.completed", { outcome }] : pick(ends);
  const graders = [
    { id: "o", type: "outcome", required: true },
    { id: "decision-verdict-check", type: "text", artifact: "x", contains: "y", required: upTo(2) === 0 },
    { id: "f", type: "field", artifact: pick(["review", "decision", "picked"]), field: pick(["verdict", "choice"]), equals: 1, required: false },
    { id: "decision-asks", type: "outcome", required: false },
  ].filter(() => upTo(3) === 0); // prettier-ignore
  const suite = maybe(() => ({
    cases: many(3, () => ({ id: pick(["run-5m579g", "run-5m579g-2", "a"]), vars: {}, graders: [], answers: {} })),
    graders,
    workspace: pick(["isolated", "isolated", "shared"]),
  }));
  return { definition, parts: [{ type: "run.created", payload: created }, ...between, { type, payload }], suite };
}

// ------------------------------------------------------------------------------- prompts

const registry = (sources) => {
  const templates = new TemplateRegistry();
  for (const source of sources) templates.registerSource(source);
  return templates;
};
const NAMES = [
  "vars.a", "vars.b", "vars.a.b", "vars.a.b.c", "vars.list", "vars.list[0]", "vars.list[0].x", "vars.on", "vars.off", "vars",
  "workItem", "workItem.title", "workItem.slug", "run.id", "run.parent", "run.parent.id", "step.attempt", "workspace.branch",
  "memory", "now", "artifacts", "artifacts.spec", "artifacts.spec.content", "request.title", "deliverables", "nothing",
  "x", "x.y", "i", "vars[run.id]", "vars[x]", "run[vars.a]", "vars.list[i]", "'text'", "1", "true", "null",
  "artifacts.spec", "artifacts.spec.content", "artifacts.spec.data.risk", "artifacts.spec.path", "artifacts.spec.size",
  "artifacts.testReport.content", "artifacts.plan.data.items[0]", "artifacts[x]", "artifacts[x].kind", "artifacts[run.id]",
  "inputs", "inputs.spec.content", "inputs.spec.data", "inputs.testReport", "inputs.testReport.data.a.b", "inputs.review.version",
  "artifactsByKind", "artifactsByKind.spec.content", "artifactsByKind['test-report'].content", "artifactsByKind.generic.name",
  "artifactsByKind.review.data.risk", "artifactsByKind.spec.nothing", "x.content", "x.data.risk",
]; // prettier-ignore
const FUNCTIONS = [
  "default",
  "len",
  "join",
  "upper",
  "json",
  "keys",
  "exists",
  "empty",
  "values",
  "range",
  "str",
  "nofn",
];

function expression({ pick, upTo }, names, depth = 0) {
  const next = () => expression({ pick, upTo }, names, depth + 1);
  switch (depth > 2 ? 0 : upTo(12)) {
    case 1:
      return `(${next()} ${pick(["&&", "||", "==", "!=", "<", ">=", "+", "-", "in"])} ${next()})`;
    case 2:
      return `(${next()} || ${next()})`;
    case 3:
      return `(${next()} ? ${next()} : ${next()})`;
    case 4:
      return `!${next()}`;
    case 5:
      return `default(${next()}, ${next()})`;
    case 6:
    case 7:
      return `${pick(FUNCTIONS)}(${Array.from({ length: 1 + upTo(2) }, next).join(", ")})`;
    case 8:
      return `[${next()}, ${next()}]`;
    default:
      return pick(names);
  }
}

function body(make, depth = 0) {
  const { pick, upTo } = make;
  const inside = () => body(make, depth + 1);
  const value = () => expression(make, NAMES);
  const piece = () => {
    switch (depth > 2 ? upTo(3) : upTo(8)) {
      case 3:
        return `{{#if ${value()}}}${inside()}{{/if}}`;
      case 4:
        return `{{#if ${value()}}}${inside()}{{else}}${inside()}{{/if}}`;
      case 5:
        return `{{#each ${value()} as x${pick(["", ", i"])}}}${inside()}{{/each}}`;
      case 6:
        return `{{#each ${pick(["vars.list", "vars.a", "deliverables", "keys(vars)", "values(artifacts)", "keys(inputs)", "range(2)"])} as x, i}}${inside()}{{/each}}`;
      case 7:
        return `{{> ${pick(["part", "part", "other", "nowhere"])} }}`;
      default:
        return `{{ ${value()} }}`;
    }
  };
  return Array.from({ length: 1 + upTo(3) }, piece).join(pick(["", " ", "\n"]));
}

const ITEM = { slug: "one", title: "One", description: "Do it" };
const caseVars = ({ pick, maybe }) => {
  const some = () => pick(["text", "", 0, 3, null, true, false, [], {}, { b: "x" }, { b: { c: 1 } }, ["p", "q"]]);
  const vars = {
    a: maybe(some, 0.6),
    b: maybe(some, 0.6),
    list: maybe(() => pick([[], [1], [{ x: 1 }], [{ x: 0, y: 2 }, {}], "ab", null]), 0.6),
    on: maybe(() => true),
    off: maybe(() => pick([false, 0, ""])),
    workItem: maybe(() => pick([ITEM, ITEM, { ...ITEM, slug: "" }, { title: "One" }, "x", null]), 0.3),
    [EVAL_GIVEN_VAR]: maybe(() => pick([{}, { spec: "x" }, null]), 0.03),
  };
  return Object.fromEntries(Object.entries(vars).filter(([, value]) => value !== undefined));
};
/** What a case gives: names whose kind is another's too, and front matter that is none, or not to be read. */
const GIVEN_TEXTS = [
  "Do it", "", "---\nrisk: low\n---\nDo it", "---\nrisk: null\nitems: [one, 2]\na: { b: .nan }\n---\n", '{ "risk": "high", "items": [] }',
  "{ not: json", "---\nrisk: [\n---\nx", "---\n- 1\n---\n", "---\r\nrisk: é\r\n---\r\nürgent", "---\nd: 2026-12-29\n---\n{{ vars.a }}",
]; // prettier-ignore
const GIVEN_NAMES = [
  "spec",
  "spec",
  "testReport",
  "test-report",
  "test_report",
  "plan",
  "review",
  "Review",
  "result",
  "a",
  "B-",
  "x1Y2z",
];
const caseArtifacts = ({ pick, upTo, maybe }) =>
  maybe(() => Object.fromEntries(Array.from({ length: upTo(4) }, () => [pick(GIVEN_NAMES), pick(GIVEN_TEXTS)])), 0.6);

// ------------------------------------------------------------------------------- journals and reports

const CURRENCIES = ["USD", "EUR", "credits"];
const usage = ({ pick, upTo, maybe }) => ({
  turns: maybe(() => upTo(9)),
  costs: Array.from({ length: upTo(3) }, () => ({ currency: pick(CURRENCIES), amount: pick([0, 0.1, 0.2, 1, 2.5]) })),
  costComplete: upTo(2) === 0,
});
const STATUSES = ["finished", "finished", "finished", "timed-out", "needs-person", "not-run", "cancelled", "unknown"];
const ended = ({ pick }, status) =>
  status === "finished" ? { outcome: pick(["success", "success", "success", "failure", "cancelled"]) } : {};
const grade = (make, graderId) => ({
  graderId,
  verdict: make.pick(["pass", "pass", "fail", "ungraded"]),
  reason: "because",
  judge: make.maybe(
    () => ({ agentId: "claude", rubricRevision: DIGEST, usage: make.maybe(() => usage(make), 0.7) }),
    0.3,
  ),
});

/** What is asked of a journal, most of it in order. A `seq` of its own makes a gap. */
function events(make) {
  const { pick, upTo, maybe } = make;
  const suite = parseEvalSuite(
    JSON.stringify({
      id: "s",
      target: { workflow: "w" },
      cases: [{ id: "a", graders: [{ id: "own", type: "outcome" }] }, { id: "b" }],
      variants: [{ id: "x" }, { id: "y" }].slice(0, 1 + upTo(2)),
      repeats: 1,
      graders: [{ id: "g", type: "outcome" }],
    }),
  );
  const plan = planEvalTrials(suite);
  const trials = [...plan];
  if (upTo(12) === 0) trials.splice(upTo(trials.length), 1);
  if (upTo(12) === 0)
    trials[0] = { ...trials[0], ...pick([{ trialId: "a.x.2" }, { caseId: "b" }, { variantId: "z" }]) };
  const trial = () => (upTo(20) === 0 ? "z.x.1" : pick(plan).trialId);
  const runs = ["r1", "r2", "r3", "r4", "r5", "r6"];
  const actor = () => ({ principalId: pick(["alice", "bob"]) });
  const event = (type) => {
    switch (type) {
      case "experiment.created":
        return { type, actor: maybe(actor), suite, pins: { suiteRevision: DIGEST, workflows: {} }, trials };
      case "trial.started":
        return { type, trialId: trial(), attempt: pick([1, 1, 1, 2]), runId: runs.length ? runs.shift() : "r1" };
      case "trial.finished": {
        const status = pick(STATUSES);
        const more = {
          durationMs: maybe(() => upTo(900)),
          usage: maybe(() => usage(make)),
          reason: maybe(() => "why"),
        };
        return { type, trialId: trial(), attempt: pick([1, 1, 1, 2]), status, ...ended(make, status), ...more };
      }
      case "trial.graded": {
        const graders = pick([["g"], ["g"], ["g", "own"], ["own"], ["g", "g"], ["none"]]);
        const grades = graders.map((id) => grade(make, id));
        return { type, trialId: trial(), attempt: pick([1, 1, 1, 2]), round: pick([1, 1, 2, 3]), grades };
      }
      case "experiment.cancelling":
        return { type, actor: actor() };
      default:
        return { type, outcome: pick(["completed", "cancelled", "cost-limit", "failed"]), reason: maybe(() => "why") };
    }
  };
  const types = [
    ...Array(8).fill("trial.started"),
    ...Array(10).fill("trial.finished"),
    ...Array(8).fill("trial.graded"),
    ...["experiment.cancelling", "experiment.ended", "experiment.created"],
  ];
  const first = upTo(20) === 0 ? [] : [event("experiment.created")];
  const all = [...first, ...Array.from({ length: 6 + upTo(18) }, () => event(pick(types)))];
  return all.map((input) => (upTo(60) === 0 ? { ...input, seq: 40 } : input));
}

/** An experiment as its journal left it, with trials that ended in every way. */
function experiment(make) {
  const { pick, upTo, maybe } = make;
  const suite = parseEvalSuite(
    JSON.stringify({
      id: "s",
      target: { workflow: "w" },
      cases: Array.from({ length: 1 + upTo(5) }, (_, i) => ({ id: `c${i}` })),
      variants: Array.from({ length: 1 + upTo(4) }, (_, i) => ({ id: `v${i}` })),
      repeats: 1 + upTo(6),
      graders: [{ id: "g", ...pick([{ type: "outcome" }, { type: "expression", when: "true" }]) }],
      workspace: pick(["isolated", "isolated", "isolated", "shared"]),
    }),
  );
  const chance = suite.variants.map(() => pick([0, 0.2, 0.5, 0.8, 1]));
  const decided = pick([1, 1, 0.9, 0.5]);
  const trials = planEvalTrials(suite).map((plan) => {
    const passes = upTo(1000) / 1000 < chance[Number(plan.variantId.slice(1))];
    if (upTo(1000) / 1000 < decided) {
      const verdict = passes ? "pass" : "fail";
      const ran = { attempt: 1, status: "finished", outcome: "success", durationMs: maybe(() => upTo(5000), 0.9) };
      const grades = [{ ...grade(make, "g"), verdict }];
      return { plan, ...ran, usage: maybe(() => usage(make)), round: 1, grades };
    }
    const status = maybe(() => pick(STATUSES), 0.8);
    const attempt = status ? 1 + upTo(2) : upTo(2);
    const what = { durationMs: maybe(() => upTo(5000)), usage: maybe(() => usage(make)) };
    const given = { ...(status ? { status, ...ended(make, status), ...what } : {}), round: upTo(3) };
    return { plan, attempt, ...given, grades: given.round && status === "finished" ? [grade(make, "g")] : [] };
  });
  const outcome = pick(["completed", "completed", "completed", "cancelled", "cost-limit", "failed", undefined]);
  return JSON.parse(
    JSON.stringify({
      experimentId: ID,
      createdAt: AT,
      suite,
      pins: { suiteRevision: DIGEST, workflows: {} },
      trials,
      ...(outcome ? { ended: { at: AT, outcome } } : {}),
      spent: usage(make).costs.slice(0, 1),
      seq: 9,
    }),
  );
}

// ------------------------------------------------------------------------------- graders

const by = { runId: "run_1", stepRunId: "s1", nodeId: "review" };
const artifact = (name, more = {}) => ({
  id: `art_${name}_${more.version ?? 1}`,
  kind: "doc",
  name,
  mediaType: "text/markdown",
  contentHash: "x",
  size: 1,
  version: 1,
  producedBy: by,
  parents: [],
  data: {},
  createdAt: AT,
  content: "",
  ...more,
});
const ARTIFACTS = [
  artifact("review", {
    content: "Line 3: a NULL dereference.\nPlease fix. İstanbul, straße, hunter2.",
    data: {
      verdict: "changes", score: 7, words: "12", big: 1e21, half: 0.5, yes: true, no: false, none: null, empty: "",
      list: [1, "a"], nested: { risk: "high", list: [{ x: 1 }] }, "a.b": "exact", a: { b: "path" }, long: "x".repeat(600), blank: " ",
    }, // prettier-ignore
  }),
  artifact("notes", { version: 2, content: "second" }),
  artifact("notes", { version: 3, content: "third", data: { n: 3 } }),
  artifact("unread", { content: undefined, data: { ok: true } }),
  artifact("odd name", { kind: "plan", content: "hunter2 plan" }),
];
const step = (id, nodeId, more) => ({
  id, runId: "run_1", nodeId, nodeType: "agent", attempt: 1, inputArtifactIds: [], childRunIds: [], children: [], parked: false,
  dispatched: true, skippedBranches: [], scheduledAt: AT, status: "completed", ...more,
}); // prettier-ignore
const STATE = {
  run: {
    id: "run_1", workflowId: "w", workflowVersion: "1", status: "completed", outcome: "success",
    workspace: { hostId: "local", cwd: "/w" }, vars: { diff: "d", list: [1, 2], none: null }, createdAt: AT,
  },
  steps: {
    s1: step("s1", "review", { result: { outcome: "success", choice: "ship", artifactIds: [], data: { k: 1 } } }),
    s2: step("s2", "again", { status: "failed", error: { code: "X", message: "no" } }),
    s3: step("s3", "again", { attempt: 2, result: { outcome: "failure", message: "hunter2", artifactIds: [], data: {} } }),
  },
  stepOrder: ["s1", "s2", "s3"],
  artifacts: {},
  humanInputs: {},
  lastSeq: 1,
}; // prettier-ignore
const CASE = {
  id: "one",
  vars: { diff: "d", n: 2 },
  expected: { finds: ["null"], score: 7 },
  graders: [],
  answers: {},
};
const READS = [
  "artifacts", "artifacts.review", "artifacts.review.content", "artifacts.review.data", "artifacts.review.data.verdict",
  "artifacts.review.data.score", "artifacts.review.data.list", "artifacts.review.data.nested.risk", "artifacts.review.data.gone",
  "artifacts.review.version", "artifacts.review.name", "artifacts.notes.content", "artifacts.notes.data.n", "artifacts.unread",
  "artifacts.unread.content", "artifacts.unread.data.ok", "artifacts.gone", "artifacts.gone.content", "artifacts.gone.data.x",
  "artifacts['odd name'].content", "artifacts.plan.content", "artifacts[vars.diff]", "artifacts[case.expected.finds[0]]",
  "steps", "steps.review.outcome", "steps.review.choice", "steps.again.message", "steps.again.attempt", "steps.gone", "steps.gone.x",
  "vars.diff", "vars.list", "vars.none", "vars.gone", "case", "case.id", "case.vars.n", "case.expected.finds", "case.expected.score",
  "case.expected.gone", "run", "run.outcome", "run.status", "run.id", "nothing", "'review'", "'gone'", "'null'", "7", "0", "''", "null",
  "true", "false",
]; // prettier-ignore

const TEXTS = [
  { contains: "null" }, { contains: ["Line", "fix"] }, { contains: ["Line", "gone", "never"] }, { notContains: "password" },
  { notContains: ["a", "z"] }, { matches: "^Line \\d+" }, { matches: "fix\\.$" }, { matches: "(" }, { matches: "[" },
  { matches: "stra(ss|ß)e" }, { matches: "\\u{1F600}" }, { matches: "(?<=a )NULL" }, { matches: "(?<n>L)\\k<n>" },
  { contains: "Line", notContains: "Line", matches: "x" }, { contains: "i̇stanbul" }, { contains: "STRASSE" }, { contains: "hunter2" },
  { notContains: "hunter2" }, { contains: "x".repeat(700) }, { matches: `(${"x".repeat(700)})` }, { contains: "two\nlines" },
]; // prettier-ignore
const FIELDS = [
  "verdict", "score", "words", "big", "half", "yes", "no", "none", "empty", "list", "list.0", "list[0]", "nested", "nested.risk",
  "nested.list.0.x", "a.b", "gone", "gone.x", "long", "blank", "constructor", "__proto__", "length", "verdict.length", "",
]; // prettier-ignore
const SCALARS = [
  "changes",
  7,
  "7",
  12,
  "12",
  0.5,
  true,
  false,
  null,
  "",
  "exact",
  "path",
  1,
  1e21,
  "hunter2",
  "x".repeat(300),
];

const redact = (text) => text.replaceAll("hunter2", "[redacted]");
const known = (grader) => EvalGraderSchema.safeParse(grader).success;

function builtIn(make) {
  const { pick, upTo, maybe } = make;
  const name = () =>
    pick(["review", "review", "review", "notes", "unread", "odd name", "plan", "doc", "gone", "hunter2"]);
  switch (upTo(9)) {
    case 0:
      return { type: "outcome", expect: maybe(() => pick(["success", "failure", "cancelled"])) };
    case 1:
      return { type: "field", artifact: name(), field: pick(FIELDS), equals: pick(SCALARS) };
    case 2:
      return { type: "field", artifact: name(), field: pick(FIELDS), oneOf: [pick(SCALARS), pick(SCALARS)] };
    case 3:
      return { type: "field", artifact: name(), field: pick(FIELDS), min: maybe(() => pick([0, 7, 0.5]), 0.7), max: maybe(() => pick([7, 6.5, 100])) }; // prettier-ignore
    case 4:
    case 5:
      return { type: "text", artifact: name(), ...pick(TEXTS), ignoreCase: maybe(() => upTo(2) === 0) };
    case 6:
      return { type: "usage", maxTurns: maybe(() => 1 + upTo(9), 0.6), maxDurationMs: maybe(() => pick([1, 500, 90061001])), maxCostUsd: maybe(() => pick([0.1, 0.3, 5])) }; // prettier-ignore
    default:
      return { type: "expression", when: expression(make, READS) };
  }
}

// ------------------------------------------------------------------------------- the judge

const JUDGED = [
  { name: "review", kind: "doc", version: 1, createdAt: AT, text: "old hunter2" },
  { name: "review", kind: "doc", version: 2, createdAt: AT, text: 'new "quoted"\u2028\u0007 é 😀' },
  { name: "plan", kind: "plan", version: 1, createdAt: "2026-12-24T00:00:00.000Z", text: "first plan" },
  { name: "other", kind: "plan", version: 1, createdAt: AT, text: "later plan" },
  { name: "picture", kind: "image", version: 1, createdAt: AT },
];
const ANSWERS = [
  '{"reason":"ok","verdict":"pass","score":null}',
  '{"reason":"ok","verdict":"pass","score":0.5}',
  '{"reason":"ok","verdict":"fail","score":1}',
  '{"reason":"hm","verdict":"unsure","score":0.2}',
  '{"reason":"ok","score":0.7}',
  '{"reason":"ok","score":null}',
  '{"reason":"ok","score":0.69999}',
  '{"reason":"ok","score":1.1}',
  '{"reason":"ok","score":"1"}',
  '{"reason":"","score":1}',
  '{"reason":" \\n ","score":1}',
  '{"reason":"a\\n b\\u0007\\u00a0c","score":1}',
  '{"reason":"says hunter2","score":1}',
  '{"reason":"ok","score":1,"more":1}',
  '{"score":1}',
  `{"reason":"${"é".repeat(1200)}","score":1}`,
  `{"reason":"${"a".repeat(998)}😀😀","score":1}`,
  `{"reason":"${"a".repeat(1100)}hunter2","score":1}`,
  '{"score":1,"reason":"twice","score":0}',
  "[]",
  "pass",
  "",
  "null",
];

export default {
  suite: {
    run: ({ edits, whole }) => {
      const suite = suiteOf(edits);
      return {
        revision: evalSuiteRevision(suite),
        // The order of its keys too: an experiment keeps the suite as it is here.
        written: whole ? suite : sha256(JSON.stringify(suite)),
        trials:
          suite.repeats > 9
            ? planEvalTrials(suite).length
            : planEvalTrials(suite)
                .map((t) => t.trialId)
                .join(" "),
      };
    },
    *cases({ random }) {
      yield { name: "every field", input: { edits: [], whole: true } };
      for (const path of paths(EVERY)) yield { input: { edits: [[path]] } };
      for (let i = 0; i < times(300); i++) yield { input: { edits: changes(random) } };
    },
  },
  text: {
    run: ({ text, name }) => evalSuiteRevision(parseEvalSuite(text, name)),
    cases: [
      ["", "a.yaml"],
      ["null", "a.yaml"],
      ["[]", "a.yaml"],
      ["{}", "a.yaml"],
      ["{ id: a, target: { workflow: w }, cases: [{ id: one }] }", "a.yaml"],
      ['{ "id": "a", "target": { "workflow": "w" }, "cases": [{ "id": "one" }] }', "a.json"],
      ["{ id: a, target: { workflow: w }, cases: [{ id: one }] }", "a.json"],
      ["id: a\ncases: ]\n", "a.yaml"],
      ["id: a\nid: b\n", "a.yaml"],
      ["id: a\nvars: *secret\n", "a.yaml"],
      ["id: a\n---\nid: b\n", "a.yaml"],
      ["id: a\n\tb: c\n", "a.yml"],
      ['id: "a\n', "a.yaml"],
      ["a: !!binary x\n", "a.yaml"],
      ['{ "id": "a", }', "a.json"],
      ['{ "id": "a"\n "b" }', "a.json"],
      ["{", "a.json"],
    ].map(([text, name]) => ({ input: { text, name } })),
  },
  check: {
    run: ({ edits, alone }) => validateEvalSuite(suiteOf(edits), alone ? {} : WORKSPACE),
    *cases({ random }) {
      yield { input: { edits: [] } };
      yield { input: { edits: [], alone: true } };
      const usable = (edits) => accepted(() => suiteOf(edits));
      for (const path of paths(EVERY)) if (usable([[path]])) yield { input: { edits: [[path]] } };
      for (let left = times(250); left > 0;) {
        const edits = changes(random);
        if (!usable(edits)) continue;
        left--;
        yield { input: { edits, ...(random() < 0.1 ? { alone: true } : {}) } };
      }
    },
  },
  prompt: {
    run: ({ suite, templates }) => {
      const parsed = parseEvalSuite(JSON.stringify(suite));
      const known = registry(templates);
      return {
        // Its id is a digest of all of it, as written.
        workflow: evalPromptWorkflow(parsed.target, parsed, known).id,
        vars: parsed.cases.map(evalCaseVars),
        ...validateEvalSuite(parsed, { templates: known }),
      };
    },
    *cases({ random }) {
      const make = maker(random);
      const { pick, upTo, maybe } = make;
      for (let i = 0; i < times(300); i++) {
        const head = (id, more = "") => `---\nid: ${id}\n${more}---\n`;
        const produces = () => pick(["", "", "produces: review\n", "produces: plan\n"]);
        const templates = [
          head("review", produces()) + body(make),
          head("part") + body(make, 2),
          head("other") + pick(["{{> part }}", "{{> other }}", "plain", "{{ vars.a }}"]),
          ...(upTo(3) === 0 ? [head("strict/review", produces()) + body(make)] : []),
          ...(upTo(5) === 0 ? [head("strict/part") + body(make, 2)] : []),
        ];
        const suite = {
          id: "s",
          target: { template: "review", agent: pick(["claude", { role: "reviewer" }, { id: "claude" }]) },
          cases: Array.from({ length: 1 + upTo(2) }, (_, n) => ({
            id: `c${n}`,
            vars: caseVars(make),
            artifacts: caseArtifacts(make),
          })),
          variants: [
            { id: "a" },
            ...(upTo(2) ? [{ id: "b", overrides: { templatePack: pick(["strict", "none"]) } }] : []),
          ],
          graders: [{ id: "g", type: "text", artifact: pick(["review", "result", "spec"]), contains: "x" }],
          answers: maybe(() => ({ ok: "go" }), 0.05),
        };
        yield { input: JSON.parse(JSON.stringify({ suite, templates })) };
      }
    },
  },
  given: {
    run: (name) => evalGivenKind(name),
    *cases({ random }) {
      const { pick, upTo } = maker(random);
      const parts = ["a", "b", "Z", "Q", "test", "Report", "HTML", "1", "20", "_", "-", "__", "x".repeat(40)];
      for (const name of GIVEN_NAMES) yield { input: name };
      for (let i = 0; i < times(200); i++)
        yield { input: pick(["a", "Z", "spec"]) + Array.from({ length: upTo(6) }, () => pick(parts)).join("") };
    },
  },
  fold: {
    run: (inputs) => {
      const fold = new ExperimentFold(ID);
      const told = inputs.map((input) => {
        const event = EvalEventSchema.parse({ seq: fold.nextSeq, ...input, v: 1, experimentId: ID, at: AT });
        try {
          fold.apply(event);
        } catch (error) {
          return `${experimentRefusal(error)}: ${error.message}`;
        }
        return "applied";
      });
      return { told, state: fold.state && { ...fold.state, suite: undefined } };
    },
    *cases({ random }) {
      const make = maker(random);
      for (let i = 0; i < times(60); i++) yield { input: JSON.parse(JSON.stringify(events(make))) };
    },
  },
  // Numbers here are compared closely, not as text: the last digit of a cosine is each system's own.
  statistics: {
    run: ({ cases, comparisons }) => ({
      rates: cases.map((c) => passRateInterval(c.passes, c.trials)),
      difference: passRateDifference(cases) ?? null,
      interval: passRateDifferenceInterval(cases, comparisons),
      chance: chanceOfNoDifference(cases),
    }),
    *cases({ random }) {
      const { pick, upTo } = maker(random);
      yield { input: { cases: [], comparisons: 1 } };
      for (let i = 0; i < times(200); i++) {
        const most = pick([1, 3, 5, 20, 50]);
        const cases = Array.from({ length: 1 + upTo(pick([1, 4, 12])) }, () => {
          const [trials, baseTrials] = [1 + upTo(most), 1 + upTo(most)];
          return { passes: upTo(trials + 1), trials, basePasses: upTo(baseTrials + 1), baseTrials };
        });
        yield { input: { cases, comparisons: 1 + upTo(pick([1, 9])) } };
      }
    },
  },
  report: {
    run: (state) => {
      const report = evalReport(state);
      return { report, words: report.comparisons.map(describeEvalComparison) };
    },
    *cases({ random }) {
      const make = maker(random);
      for (let i = 0; i < times(30); i++) yield { input: experiment(make) };
    },
  },
  grade: {
    run: ({ graders, trial }) =>
      gradeWithBuiltInChecks(
        graders.map((g, i) => EvalGraderSchema.parse({ id: `g${i}`, ...g })),
        { case: CASE, state: STATE, artifacts: ARTIFACTS, redact, ...trial },
      ),
    *cases({ random }) {
      const make = maker(random);
      const { pick, upTo, maybe } = make;
      for (let i = 0; i < times(200); i++) {
        const graders = Array.from({ length: 6 }, () => builtIn(make)).filter((g, n) => known({ id: `g${n}`, ...g }));
        const trial = {
          outcome: maybe(() => pick(["success", "failure", "cancelled"]), 0.8),
          durationMs: maybe(() => pick([0, 1, 499, 500, 501, 90061001]), 0.8),
          usage: maybe(() => usage({ pick, upTo, maybe }), 0.8),
        };
        yield { input: JSON.parse(JSON.stringify({ graders, trial })) };
      }
    },
  },
  // A case made from the public log of a run, which stands here as the parts that differ. The text of the case
  // is the CLI's alone, and so is why an input is missing other than in words.
  "from-run": {
    run: ({ definition, parts, suite }) => {
      const events = parts.map((part, seq) => ({ ...part, id: `evt_${seq}`, runId: FROM_RUN, seq, at: AT }));
      const made = evalCaseFromRun({
        events: events.map((event) => OrreryEventSchema.parse(event)),
        definition: parseWorkflow(JSON.stringify(definition)),
        ...(suite ? { suite } : {}),
      });
      return {
        case: made.case,
        missing: made.missing.map(({ name, message }) => ({ name, message })),
        notes: made.notes,
      };
    },
    *cases({ random }) {
      for (let i = 0; i < times(120); i++) yield { input: JSON.parse(JSON.stringify(finishedRun(maker(random)))) };
    },
  },
  // What the graders above read, for the test to have the same.
  trial: { run: () => ({ case: CASE, state: STATE, artifacts: ARTIFACTS }), cases: [{ input: null }] },
  question: {
    run: ({ grader, material, size }) => {
      const big = { name: "big", kind: "doc", version: 1, createdAt: AT, text: "x".repeat(size) };
      return evalJudgeQuestion(grader, { artifacts: size ? [big] : JUDGED, ...material });
    },
    *cases({ random }) {
      const { pick, maybe } = maker(random);
      const names = ["review", "doc", "plan", "other", "picture", "gone", "two\nlines"];
      for (let i = 0; i < 40; i++) {
        const grader = {
          rubric: pick(["Be good.\n", " \n a\n b \n"]),
          artifacts: [pick(names), pick(names)],
          passAt: maybe(() => 0.5),
        };
        const material = {
          case: { id: "one", description: maybe(() => "hunter2 case"), vars: { b: 1, 2: "two", 1: ["hunter2"] }, expected: maybe(() => pick([null, "x", { hunter2: 1 }])) },
          secrets: maybe(() => pick([["hunter2"], ["hunter2", ""], ["one"]]), 0.7),
        }; // prettier-ignore
        yield { input: JSON.parse(JSON.stringify({ grader, material })) };
      }
      for (const size of [262_144, 1_100_000])
        yield {
          input: { grader: { rubric: "r", artifacts: ["big"] }, material: { case: { id: "a", vars: {} } }, size },
        };
    },
  },
  answer: {
    run: ({ passAt, answer, secrets }) => readEvalJudgeAnswer({ passAt }, answer, secrets),
    *cases() {
      const fenced = (text) => [
        "```json\n" + text + "\n```",
        "```\r\n" + text + "```",
        "```js\n" + text + "\n```",
        ` ${text}\n`,
      ];
      for (const answer of ANSWERS)
        for (const passAt of [undefined, 0.7]) yield { input: { passAt, answer, secrets: ["hunter2"] } };
      for (const answer of [...fenced(ANSWERS[4]), "``````", "```\n```", `"${"x".repeat(20_001)}"`])
        yield { input: { passAt: 0.7, answer, secrets: [] } };
    },
  },
};
