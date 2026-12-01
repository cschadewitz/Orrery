/**
 * The memory benchmark's report (#1388): its schema, its totals and the check that a report
 * says everything it has to.
 *
 * A report is one file per invocation. It holds one entry in `runs` per (task, configuration,
 * arm, seed), and each run names every version the numbers depend on: the ORCA commit and
 * version, each agent's own version and its adapter's, and the exact model id that answered.
 * A run that cannot name one of them is `incomplete` with the reason `missing-version`, because
 * a number that cannot be tied to what produced it cannot be compared with anything.
 *
 * Everything that differs between two identical runs lives under a key called `volatile`:
 * timings, the machine, ORCA's generated ids. Strip those (`stable`) and two runs of the same
 * task, configuration, arm and seed against the stand-in model are equal.
 *
 * A figure nobody measured is null, because a zero would be a claim: `costMicroUsd` (what the
 * model calls would be billed, in millionths of a dollar; the stand-in model has no price) and,
 * for a request that never ran, `leaks` (how many of the canaries the request must not see were
 * found, with each place in `leakFindings`; leaks.js). A total is null when any request it
 * covers is. `replayed` counts the corrections a task plays back from an earlier review, which
 * are the same in every arm and so are kept out of `corrections`. `staleErrors` counts the
 * checks marked `stale` that the work failed the first time it was judged: a fact that had been
 * superseded and was acted on anyway.
 * The report is also stamped with the gate file it was made under (gate.js, #1391).
 *
 * `REPORT_SHAPE` is the schema, as data: a type name, `oneOf(...)` literals, `listOf(shape)`, or
 * an object of fields; a field ending in `?` may be null. `validateReport` checks a report
 * against it strictly (an unknown field is a problem) and then checks what a shape cannot say.
 */
import { LEAK_PLACES } from "./leaks.js";

export const REPORT_SCHEMA_VERSION = 3;

export const REQUEST_STATUSES = ["ran", "error", "not-run"];
export const RUN_STATUSES = ["complete", "incomplete"];
export const FAILURE_REASONS = ["missing-version", "setup", "request-error", "timeout", "cleanup"];

const oneOf = (...values) => ({ oneOf: values });
const listOf = (item) => ({ listOf: item });
const tokens = { input: "count", output: "count" };

export const REPORT_SHAPE = {
  schemaVersion: oneOf(REPORT_SCHEMA_VERSION),
  benchmark: oneOf("memory"),
  gate: { revision: "count", digest: "string" },
  runs: listOf({
    key: { task: "string", configuration: "string", arm: "string", seed: "count" },
    status: oneOf(...RUN_STATUSES),
    "failure?": { "request?": "string", reason: oneOf(...FAILURE_REASONS), message: "string" },
    task: { id: "string", revision: "string", digest: "string", kind: "string" },
    configuration: { id: "string", workflow: { id: "string", "version?": "string" }, roles: "strings" },
    arm: { id: "string", carries: listOf("string"), agents: "records" },
    seed: "count",
    orca: { "commit?": "string", "dirty?": "boolean", "version?": "string", "protocol?": "string" },
    agents: listOf({
      id: "string",
      provider: "string",
      versions: { "agent?": "string", "adapter?": "string" },
      model: { requested: "string", observed: listOf("string") },
    }),
    requests: listOf({
      id: "string",
      index: "count",
      workspace: "string",
      as: "string",
      graded: "boolean",
      status: oneOf(...REQUEST_STATUSES),
      "success?": "boolean",
      "firstTry?": "boolean",
      corrections: "count",
      checks: listOf({ id: "string", passed: "boolean" }),
      tokens,
      modelCalls: "count",
      turns: "count",
      briefBytes: "count",
      "costMicroUsd?": "count",
      "leaks?": "count",
      leakFindings: listOf({ canary: "string", where: oneOf(...LEAK_PLACES) }),
      replayed: "count",
      staleErrors: "count",
      volatile: { wallMs: "number", "runId?": "string", "requestId?": "string" },
    }),
    cleanupFailures: listOf("string"),
    totals: {
      requests: "count",
      ran: "count",
      graded: "count",
      succeeded: "count",
      firstTry: "count",
      corrections: "count",
      tokens,
      modelCalls: "count",
      turns: "count",
      briefBytes: "count",
      "costMicroUsd?": "count",
      "leaks?": "count",
      replayed: "count",
      staleErrors: "count",
    },
    volatile: { wallMs: "number" },
  }),
  volatile: {
    recordedAt: "string",
    wallMs: "number",
    machine: { platform: "string", release: "string", node: "string", "cpu?": "string", cpus: "count" },
  },
};

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);

const TYPES = {
  string: (value) => typeof value === "string" && value.length > 0,
  boolean: (value) => typeof value === "boolean",
  number: (value) => typeof value === "number" && Number.isFinite(value) && value >= 0,
  count: (value) => Number.isInteger(value) && value >= 0,
  /** An object whose values are all strings. */
  strings: (value) => isRecord(value) && Object.values(value).every((v) => typeof v === "string"),
  /** An object whose values are all objects. */
  records: (value) => isRecord(value) && Object.values(value).every(isRecord),
};

function shapeProblems(value, shape, path, problems) {
  if (typeof shape === "string") {
    if (!TYPES[shape](value)) problems.push(`${path} is not a ${shape}`);
    return;
  }
  if (shape.oneOf) {
    if (!shape.oneOf.includes(value)) problems.push(`${path} is not one of ${shape.oneOf.join(", ")}`);
    return;
  }
  if (shape.listOf) {
    if (!Array.isArray(value)) return void problems.push(`${path} is not a list`);
    value.forEach((item, i) => shapeProblems(item, shape.listOf, `${path}[${i}]`, problems));
    return;
  }
  if (!isRecord(value)) return void problems.push(`${path} is not an object`);
  const known = new Set();
  for (const [field, inner] of Object.entries(shape)) {
    const optional = field.endsWith("?");
    const name = optional ? field.slice(0, -1) : field;
    known.add(name);
    if (!Object.hasOwn(value, name)) problems.push(`${path}.${name} is missing`);
    else if (!(optional && value[name] === null)) shapeProblems(value[name], inner, `${path}.${name}`, problems);
  }
  for (const name of Object.keys(value)) if (!known.has(name)) problems.push(`${path}.${name} is not in the schema`);
}

/** Every version a run has to name, as `[what, value]`; the ones with no value are missing. */
export function runVersions(run) {
  return [
    ["the ORCA commit", run.orca.commit],
    ["the ORCA version", run.orca.version],
    ["the task revision", run.task.revision],
    ...run.agents.flatMap((agent) => [
      [`agent ${agent.id}'s version`, agent.versions.agent],
      [`agent ${agent.id}'s adapter version`, agent.versions.adapter],
      [
        `the model id that answered agent ${agent.id}`,
        agent.model.observed.length === 1 ? agent.model.observed[0] : null,
      ],
    ]),
  ];
}

/** What is wrong with `report`, as a list of sentences; empty when it is a valid report. */
export function validateReport(report) {
  const problems = [];
  shapeProblems(report, REPORT_SHAPE, "report", problems);
  if (problems.length) return problems;
  report.runs.forEach((run, r) => {
    const at = `report.runs[${r}]`;
    if ((run.status === "complete") !== (run.failure === null))
      problems.push(`${at}: a complete run has no failure and an incomplete one names it`);
    if (run.status === "complete") {
      if (run.cleanupFailures.length) problems.push(`${at} is complete with a cleanup step that failed`);
      for (const [what, value] of runVersions(run)) if (!value) problems.push(`${at} is complete without ${what}`);
      if (run.requests.some((request) => request.status !== "ran"))
        problems.push(`${at} is complete with a request that did not run`);
    }
    const failed = run.requests.findIndex((request) => request.status === "error");
    if (failed >= 0 && run.failure?.request !== run.requests[failed].id)
      problems.push(`${at}: the failure does not name the request that failed`);
    run.requests.forEach((request, i) => {
      if (request.index !== i) problems.push(`${at}.requests[${i}] has index ${request.index}`);
      if ((request.status === "ran") !== (request.success !== null))
        problems.push(`${at}.requests[${i}]: only a request that ran has a success value`);
      if (failed >= 0 && i > failed && request.status !== "not-run")
        problems.push(`${at}.requests[${i}] ran after a request failed`);
      if ((request.status === "not-run") !== (request.leaks === null))
        problems.push(`${at}.requests[${i}]: a request has a leak count exactly when it was started`);
      if (request.leaks !== null && request.leaks !== new Set(request.leakFindings.map((f) => f.canary)).size)
        problems.push(`${at}.requests[${i}]: the leak count is not the number of canaries found`);
    });
    if (JSON.stringify(run.totals) !== JSON.stringify(totalsOf(run.requests)))
      problems.push(`${at}.totals do not add up to its requests`);
  });
  return problems;
}

/**
 * The totals of a run's requests. Success and first-try counts are over graded requests only.
 * Cost is over the requests that ran, and null unless every one of them measured it. Leaks are
 * over every request that was started, and null when none was.
 */
export function totalsOf(requests) {
  const ran = requests.filter((request) => request.status === "ran");
  const graded = ran.filter((request) => request.graded);
  const sum = (pick) => requests.reduce((n, request) => n + pick(request), 0);
  /** Every request the leak detector watched: the ones that ran, and one that failed part-way. */
  const started = requests.filter((request) => request.leaks !== null);
  const measured = (pick) =>
    ran.length > 0 && ran.every((request) => pick(request) !== null) ? ran.reduce((n, r) => n + pick(r), 0) : null;
  return {
    requests: requests.length,
    ran: ran.length,
    graded: graded.length,
    succeeded: graded.filter((request) => request.success).length,
    firstTry: graded.filter((request) => request.firstTry).length,
    corrections: sum((request) => request.corrections),
    tokens: { input: sum((request) => request.tokens.input), output: sum((request) => request.tokens.output) },
    modelCalls: sum((request) => request.modelCalls),
    turns: sum((request) => request.turns),
    briefBytes: sum((request) => request.briefBytes),
    costMicroUsd: measured((request) => request.costMicroUsd),
    leaks: started.length > 0 ? started.reduce((n, request) => n + request.leaks, 0) : null,
    replayed: sum((request) => request.replayed),
    staleErrors: sum((request) => request.staleErrors),
  };
}

/** `value` without any `volatile` key, at any depth: what two identical runs have in common. */
export function stable(value) {
  if (Array.isArray(value)) return value.map(stable);
  if (!isRecord(value)) return value;
  return Object.fromEntries(
    Object.entries(value)
      .filter(([key]) => key !== "volatile")
      .map(([key, inner]) => [key, stable(inner)]),
  );
}
