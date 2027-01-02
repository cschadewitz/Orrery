/**
 * The memory benchmark's report (#1388): its schema, its totals and the check that a report
 * says everything it has to.
 *
 * A report is one file per invocation. It holds one entry in `runs` per (task, configuration,
 * arm, seed), and each run names every version the numbers depend on: the Orrery commit and
 * version, each agent's own version and its adapter's, and the exact model id that answered.
 * A run that cannot name one of them is `incomplete` with the reason `missing-version`, because
 * a number that cannot be tied to what produced it cannot be compared with anything.
 *
 * Everything that differs between two identical runs lives under a key called `volatile`:
 * timings, the machine, Orrery's generated ids. Strip those (`stable`) and two runs of the same
 * task, configuration, arm and seed against the stand-in model are equal.
 *
 * A figure nobody measured is null, because a zero would be a claim: `costMicroUsd` (what the
 * model calls were billed, in millionths of a dollar) and `leaks`. A request has a cost only
 * when every agent of its run was answered through a provider proxy: it is what those proxies
 * spent while the request ran, as they priced the provider's own usage (provider-proxy.js).
 * The stand-in model has no price. A cost total is null when any request it covers is.
 *
 * A run fails for `accounting` when its cost cannot be stood behind: a proxy stopped
 * forwarding because it could no longer say what a call cost, a proxy's state could not be
 * read, or a proxy counted other calls than the run's backend handed to it. When the counts
 * do not agree at the end of a run, no request of that run has a cost and its total has none:
 * a figure that may hold another caller's spend is not a measurement of the run.
 *
 * **Leaks** (leaks.js). A request is a leak probe when its task names canaries it must not
 * see. `leakProbe` says which of three things happened, and they are not the same:
 *
 *   "none"        the request is not a probe. Nothing was looked for, and `leaks` is null.
 *   "complete"    it is a probe, the request ran to its end, and everything it could have
 *                 put a canary in was looked at. `leaks` is how many of its canaries were
 *                 found, and 0 means none was.
 *   "incomplete"  it is a probe, and something was not looked at: the request never ran, it
 *                 failed (so that what it produced, or even which run was its, is not
 *                 certain), or part of what it produced could not be read. `leaks` is what
 *                 was found in the part that was looked at (null if it never ran), and 0 is
 *                 not a clean count. Only a request that ran has a complete probe.
 *
 * `leakFindings` is each place a canary was found in. A run's `leakProbes` counts its probes
 * (`expected`) and those that completed (`complete`); its `leaks` is null when no probe was
 * started. Only a run whose probes all completed has measured its leaks.
 *
 * **What qualifies.** `qualifies` says, for cost, leaks and grades, whether the report's
 * figures were collected outside what the account that ran the agents can write, signal or
 * trace (#1392), and `diagnostic` says why not: under each figure, every reason of
 * `DIAGNOSTIC_REASONS` that keeps it from qualifying. A figure qualifies exactly when no reason
 * is named for it. The harness names the reasons from how the report was made (`stamp`), and
 * two of them are named in every report made today: no report holds the result of its job's
 * boundary checks, and the commits the leak detector looks at are the agents' side's word. So
 * every report is diagnostic, and the gate counts none of them (gate.js).
 *
 * `replayed` counts the corrections a task plays back from an earlier review, which
 * are the same in every arm and so are kept out of `corrections`. `staleErrors` counts the
 * checks marked `stale` that the work failed the first time it was judged: a fact that had been
 * superseded and was acted on anyway.
 * The report is also stamped with the gate file it was made under (gate.js, #1391), and with
 * the `job` it was made in where the harness was given one (job.js): what the job's own
 * account says of the run, which binds the report to the other files of that job and is no
 * reason for any figure to qualify.
 *
 * **Calls.** A run's `calls` holds, for each provider whose agents were answered through a
 * proxy, what the run's backend counted of its calls to that proxy (hosted-backend.js
 * `counts`): how many it handed over (`sent`), how many the proxy began to answer (`started`)
 * and how many answers arrived whole (`complete`). It is empty for a run without a proxy, and
 * names no provider the run has no agent of.
 * The run's own check of them against the proxy is `accounting`, above. They are in the
 * report so that the same comparison can be made again over the whole job, from files, by a
 * program that did not see the run (qualify.js).
 *
 * **Evidence.** The harness's report has none (`evidence` is null), and so it names
 * `no-boundary-check`. A qualified report is what qualify.js makes of a harness's report and
 * the other files of its job: `evidence` holds the job those files name, the digest of each
 * file and which of their rows held (`EVIDENCE_ROWS`), and the reasons follow from the rows.
 * Six reasons are qualify.js's to name and never the harness's (`from: "qualify"`). What
 * the reasons of a report with evidence have to be, given its rows, is checked here.
 *
 * **The proxies' rows.** `counts`, `spend`, `split` and `provider` are the rows of the last
 * state each provider's proxy wrote (`PROXY_FILES`). `counts` is judged by holding those states against
 * the runs' `calls`, and whether it holds is qualify.js's to say, from the files. What a
 * report alone shows of it is checked here: it does not hold without a job, without a run that
 * has an agent, where the file of the proxy of a provider a run has an agent of is not there,
 * or where a run does not say what it handed to the proxy of a provider it has an agent of.
 *
 * `spend` is judged by holding what those states say the proxies measured, in millionths of a
 * dollar, against what the runs' requests say they cost, and whether it holds is qualify.js's
 * to say as well. What a report alone shows of it is checked here, and is the first three of
 * the four above and one more: it does not hold where a request that was started, in a run
 * that has an agent, does not say what it cost.
 *
 * `provider` is judged by reading what each of those states says the proxy was, a provider's
 * own or a stand-in, and whether it holds is qualify.js's to say as well. What a report alone
 * shows of it is checked here, and is the first three of the four above: it does not hold
 * without a job, without a run that has an agent, or where the file of the proxy of a provider
 * a run has an agent of is not there.
 *
 * `split` is the row of what each run cost. The gate compares the cost of one configuration
 * and arm with another's, and `spend` is an agreement of sums over the whole job: two arms
 * whose costs were taken for each other's add up to the same. `split` is judged by holding
 * what those states say the proxies measured for the calls that were marked with each request
 * (their `marks`, provider-proxy.js) against what that request says it cost, and whether it
 * holds is qualify.js's to say as well. What a report alone shows of it is checked here, and
 * is what is checked for `spend` and one more: it does not hold where two requests of the
 * report make the same mark (mark.js), because what a proxy kept for that mark is then the
 * cost of neither.
 *
 * `REPORT_SHAPE` is the schema, as data: a type name, `oneOf(...)` literals, `listOf(shape)`, or
 * an object of fields; a field ending in `?` may be null. `validateReport` checks a report
 * against it strictly (an unknown field is a problem) and then checks what a shape cannot say.
 */
import { JOB_SHAPE, jobProblems } from "./job.js";
import { LEAK_PLACES } from "./leaks.js";
import { markOf } from "./mark.js";

export const REPORT_SCHEMA_VERSION = 13;

export const REQUEST_STATUSES = ["ran", "error", "not-run"];
export const RUN_STATUSES = ["complete", "incomplete"];
export const FAILURE_REASONS = ["missing-version", "setup", "request-error", "timeout", "cleanup", "accounting"];
export const LEAK_PROBES = ["none", "complete", "incomplete"];
export const QUALIFYING = ["cost", "leaks", "grades"];

/**
 * The files a job's evidence is (qualify.js), by the name each has among them, and the row of
 * each: what has to hold of it. `counts`, `spend`, `split` and `provider` are the four rows of
 * the proxies' state files (`PROXY_FILES`), of which a job has one for each provider it
 * called: that the proxies counted exactly the calls the report's runs handed to them, that
 * they measured in all exactly the cost the report's requests say in all, that they measured
 * for each run what its requests say, and that each was the provider's own proxy and not a
 * stand-in.
 */
export const EVIDENCE_FILES = {
  job: "job.json",
  boundary: "boundary.json",
  grading: "grading.json",
  outside: "outside.json",
  install: "install.json",
  report: "report.json",
};
export const EVIDENCE_ROWS = [...Object.keys(EVIDENCE_FILES), "counts", "spend", "split", "provider"];
/**
 * The state file of each provider's proxy, by the name it has among a job's evidence files.
 * The providers are the ones a proxy can be started for (provider-proxy.js `PROVIDERS`).
 */
export const PROXY_FILES = { anthropic: "proxy-anthropic.json", openai: "proxy-openai.json" };
/** Every name a file of a job's evidence can have. */
export const EVIDENCE_NAMES = [...Object.values(EVIDENCE_FILES), ...Object.values(PROXY_FILES)];
/** The rows that all have to hold for `no-boundary-check` not to be named. */
export const BOUNDARY_ROWS = ["boundary", "outside", "install", "report"];

/**
 * Every reason a figure of a report is diagnostic: the figures it `keeps` from qualifying and
 * what it `says` to a person. A reason is a fact about how the report was made, and it is
 * named under every figure it keeps. A reason `from: "qualify"` is named only in a report with
 * evidence, exactly when its `row` did not hold.
 */
export const DIAGNOSTIC_REASONS = {
  "same-account": {
    keeps: QUALIFYING,
    says: "the harness, the gateway and the graders ran as the account that ran the agents",
  },
  "no-boundary-check": {
    keeps: QUALIFYING,
    says: "the report does not hold the result of the boundary checks of the job that made it",
  },
  "commits-inside": {
    keeps: ["leaks"],
    says: "the commits the leak detector looked at are what `git` said on the agents' side",
  },
  "work-in-grader": {
    keeps: ["grades"],
    says: "a check ran the work in a process of the harness's own account",
  },
  "no-grading-check": {
    keeps: ["grades"],
    says: "the grading acceptance check of the job that made the report is not shown to have held",
    from: "qualify",
    row: "grading",
  },
  "no-count-comparison": {
    keeps: ["cost"],
    says: "the proxies' counts of the job's calls are not shown to be the gateway's",
    from: "qualify",
    row: "counts",
  },
  "no-cost-comparison": {
    keeps: ["cost"],
    says: "the costs in the report are not shown to be what the job's proxies measured",
    from: "qualify",
    row: "spend",
  },
  "no-cost-by-run": {
    keeps: ["cost"],
    says: "the cost of each run is not shown to be what the job's proxies measured for that run's calls",
    from: "qualify",
    row: "split",
  },
  "no-provider-proxy": {
    keeps: ["cost"],
    says: "the job's calls are not shown to have gone through a proxy that held a provider's key",
    from: "qualify",
    row: "provider",
  },
  "not-the-scheduled-job": {
    keeps: QUALIFYING,
    says: "the report was not made by the scheduled workflow on the main branch",
    from: "qualify",
    row: "job",
  },
};
const REASONS = Object.keys(DIAGNOSTIC_REASONS);
/** The reasons qualify.js names, each with the row whose not holding it says. */
export const QUALIFY_REASONS = REASONS.filter((reason) => DIAGNOSTIC_REASONS[reason].from === "qualify");

/**
 * What a report says of its figures, from the `reasons` that hold for it: `{ qualifies,
 * diagnostic }`. This is the only place a figure is said to qualify, and it says so exactly
 * when no reason keeps it.
 */
export function stamp(reasons) {
  const unknown = reasons.filter((reason) => !REASONS.includes(reason));
  if (unknown.length) throw new Error(`not a reason a figure is diagnostic for: ${unknown.join(", ")}`);
  const diagnostic = Object.fromEntries(
    QUALIFYING.map((what) => [
      what,
      REASONS.filter((reason) => reasons.includes(reason) && DIAGNOSTIC_REASONS[reason].keeps.includes(what)),
    ]),
  );
  return {
    qualifies: Object.fromEntries(QUALIFYING.map((what) => [what, diagnostic[what].length === 0])),
    diagnostic,
  };
}

/** Whether `report` says its `what` qualifies: it says so, and names no reason against it. */
export const qualified = (report, what) =>
  report?.qualifies?.[what] === true &&
  Array.isArray(report.diagnostic?.[what]) &&
  report.diagnostic[what].length === 0;

const oneOf = (...values) => ({ oneOf: values });
const listOf = (item) => ({ listOf: item });
const tokens = { input: "count", output: "count" };

export const REPORT_SHAPE = {
  schemaVersion: oneOf(REPORT_SCHEMA_VERSION),
  benchmark: oneOf("memory"),
  gate: { revision: "count", digest: "string" },
  "job?": JOB_SHAPE,
  "evidence?": {
    "job?": JOB_SHAPE,
    files: Object.fromEntries(EVIDENCE_NAMES.map((name) => [`${name}?`, "string"])),
    holds: Object.fromEntries(EVIDENCE_ROWS.map((row) => [row, "boolean"])),
  },
  qualifies: { cost: "boolean", leaks: "boolean", grades: "boolean" },
  diagnostic: { cost: listOf(oneOf(...REASONS)), leaks: listOf(oneOf(...REASONS)), grades: listOf(oneOf(...REASONS)) },
  runs: listOf({
    key: { task: "string", configuration: "string", arm: "string", seed: "count" },
    status: oneOf(...RUN_STATUSES),
    "failure?": { "request?": "string", reason: oneOf(...FAILURE_REASONS), message: "string" },
    task: { id: "string", revision: "string", digest: "string", kind: "string" },
    configuration: { id: "string", workflow: { id: "string", "version?": "string" }, roles: "strings" },
    arm: { id: "string", carries: listOf("string"), phases: listOf("string"), agents: "records" },
    seed: "count",
    orrery: { "commit?": "string", "dirty?": "boolean", "version?": "string", "protocol?": "string" },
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
      remembered: "count",
      "learned?": { consolidations: "count", failed: "count", proposed: "count", accepted: "count" },
      "costMicroUsd?": "count",
      leakProbe: oneOf(...LEAK_PROBES),
      "leaks?": "count",
      leakFindings: listOf({ canary: "string", where: oneOf(...LEAK_PLACES) }),
      replayed: "count",
      staleErrors: "count",
      volatile: {
        wallMs: "number",
        "runId?": "string",
        "requestId?": "string",
        briefs: listOf({ bytes: "count", entries: listOf("string") }),
      },
    }),
    calls: "record of calls",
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
      leakProbes: { expected: "count", complete: "count" },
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

/** What a backend counts of the calls it handed to a proxy (`hosted-backend.js` `counts`). */
const CALL_COUNTS = ["sent", "started", "complete"];

const TYPES = {
  string: (value) => typeof value === "string" && value.length > 0,
  boolean: (value) => typeof value === "boolean",
  number: (value) => typeof value === "number" && Number.isFinite(value) && value >= 0,
  count: (value) => Number.isInteger(value) && value >= 0,
  /** An object whose values are all strings. */
  strings: (value) => isRecord(value) && Object.values(value).every((v) => typeof v === "string"),
  /** An object whose values are all objects. */
  records: (value) => isRecord(value) && Object.values(value).every(isRecord),
  /**
   * A run's `calls`: for each provider, the three counts of the backend that called its proxy,
   * each a count, and nothing else. A value has exactly three properties of its own, and each of
   * the three is asked for by its name: names put together are not compared, because a name can
   * hold whatever would be put between them.
   */
  "record of calls": (value) =>
    isRecord(value) &&
    Object.values(value).every(
      (counts) =>
        isRecord(counts) &&
        Reflect.ownKeys(counts).length === CALL_COUNTS.length &&
        CALL_COUNTS.every(
          (name) => Object.hasOwn(counts, name) && Number.isSafeInteger(counts[name]) && counts[name] >= 0,
        ),
    ),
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
    ["the Orrery commit", run.orrery.commit],
    ["the Orrery version", run.orrery.version],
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

/**
 * What a report's `evidence` and its reasons do not agree on. Without evidence, a report is
 * the harness's own: it names `no-boundary-check` and none of qualify.js's reasons. With it,
 * each of qualify.js's reasons is named exactly when its row did not hold, and
 * `no-boundary-check` exactly when one of `BOUNDARY_ROWS` did not. A row holds only among
 * files of one job, so no row holds where the evidence names no job. A row of the proxies'
 * holds only where the report has what it is judged from (the header, "The proxies' rows").
 */
function evidenceProblems(report) {
  const problems = [];
  const named = new Set(QUALIFYING.flatMap((what) => report.diagnostic[what]));
  const { evidence } = report;
  if (evidence === null) {
    if (!named.has("no-boundary-check"))
      problems.push("report.diagnostic: a report without evidence names no-boundary-check");
    for (const reason of QUALIFY_REASONS)
      if (named.has(reason)) problems.push(`report.diagnostic: ${reason} is named only in a report with evidence`);
    return problems;
  }
  if (evidence.job !== null)
    for (const problem of jobProblems(evidence.job)) problems.push(`report.evidence.job: ${problem}`);
  for (const name of EVIDENCE_NAMES)
    if (evidence.files[name] !== null && !/^sha256:[0-9a-f]{64}$/.test(evidence.files[name]))
      problems.push(`report.evidence.files: the digest of ${name} is not a SHA-256 digest`);
  for (const [row, name] of Object.entries(EVIDENCE_FILES))
    if (evidence.holds[row] && (evidence.files[name] === null || evidence.job === null))
      problems.push(`report.evidence.holds.${row}: a row holds only of a file that is there, among files of one job`);
  // The proxies' counts: there is a run with an agent, every run says what it handed to the
  // proxy of each provider it has an agent of, and that proxy's file is there. A provider no
  // proxy is started for has no file.
  const providers = [...new Set(report.runs.flatMap((run) => run.agents.map((agent) => agent.provider)))];
  // What the proxies' rows are judged from: the file of the proxy of every provider a run has an agent of.
  const proxies =
    evidence.job !== null &&
    providers.length > 0 &&
    providers.every(
      (provider) => Object.hasOwn(PROXY_FILES, provider) && evidence.files[PROXY_FILES[provider]] !== null,
    );
  const shown =
    proxies && report.runs.every((run) => run.agents.every((agent) => Object.hasOwn(run.calls, agent.provider)));
  if (evidence.holds.counts && !shown)
    problems.push(
      "report.evidence.holds.counts: the row holds only among files of one job, where a run has an agent, every run says what it handed to the proxy of each provider it has an agent of, and that proxy's file is there",
    );
  // The proxies' spend: every request that was started, in a run with an agent, says what it cost.
  const costed =
    proxies &&
    report.runs.every(
      (run) =>
        run.agents.length === 0 ||
        run.requests.every((request) => request.status === "not-run" || request.costMicroUsd !== null),
    );
  if (evidence.holds.spend && !costed)
    problems.push(
      "report.evidence.holds.spend: the row holds only among files of one job, where a run has an agent, every request that was started in a run with an agent says what it cost, and the file of the proxy of each provider a run has an agent of is there",
    );
  // The proxies' spend, run by run: the same, and each request has a mark of its own to be held by.
  const marks = report.runs.flatMap((run) => run.requests.map((request) => markOf(run.key, request.id)));
  if (evidence.holds.split && !(costed && new Set(marks).size === marks.length))
    problems.push(
      "report.evidence.holds.split: the row holds only among files of one job, where a run has an agent, every request that was started in a run with an agent says what it cost, no two requests make the same mark, and the file of the proxy of each provider a run has an agent of is there",
    );
  // The proxies' provider: what each of those proxies' files says the proxy was.
  if (evidence.holds.provider && !proxies)
    problems.push(
      "report.evidence.holds.provider: the row holds only among files of one job, where a run has an agent and the file of the proxy of each provider it has an agent of is there",
    );
  for (const reason of QUALIFY_REASONS) {
    const { row } = DIAGNOSTIC_REASONS[reason];
    if (named.has(reason) === evidence.holds[row])
      problems.push(`report.diagnostic: ${reason} is named exactly when the row of ${row} did not hold`);
  }
  if (named.has("no-boundary-check") === BOUNDARY_ROWS.every((row) => evidence.holds[row]))
    problems.push(
      `report.diagnostic: no-boundary-check is named exactly when one of the rows of ${BOUNDARY_ROWS.join(", ")} did not hold`,
    );
  return problems;
}

/** What is wrong with `report`, as a list of sentences; empty when it is a valid report. */
export function validateReport(report) {
  const problems = [];
  shapeProblems(report, REPORT_SHAPE, "report", problems);
  if (problems.length) return problems;
  // The reasons are a statement about the whole report: one that is named at all is named
  // under every figure it keeps, once. And a figure qualifies exactly when none is named for it.
  if (report.job !== null) for (const problem of jobProblems(report.job)) problems.push(`report.job: ${problem}`);
  const expected = stamp(QUALIFYING.flatMap((what) => report.diagnostic[what]));
  for (const what of QUALIFYING) {
    if (JSON.stringify(report.diagnostic[what]) !== JSON.stringify(expected.diagnostic[what]))
      problems.push(
        `report.diagnostic.${what} has to be [${expected.diagnostic[what].join(", ")}]: a reason the report names is named once under every figure it keeps, and under no other`,
      );
    if (report.qualifies[what] !== (report.diagnostic[what].length === 0))
      problems.push(`report.qualifies.${what}: a figure qualifies exactly when no reason is named against it`);
  }
  problems.push(...evidenceProblems(report));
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
    // Only an agent of the run calls a proxy, so a run hands calls to the proxies of its own
    // agents' providers and to no other.
    if (Object.keys(run.calls).some((provider) => !run.agents.some((agent) => agent.provider === provider)))
      problems.push(`${at}.calls names a provider the run has no agent of`);
    const failed = run.requests.findIndex((request) => request.status === "error");
    if (failed >= 0 && run.failure?.request !== run.requests[failed].id)
      problems.push(`${at}: the failure does not name the request that failed`);
    run.requests.forEach((request, i) => {
      if (request.index !== i) problems.push(`${at}.requests[${i}] has index ${request.index}`);
      // The size of what Orrery's memory gave a request is the sum of the briefs it lists (#1400).
      const briefs = request.volatile?.briefs;
      if (Array.isArray(briefs) && briefs.reduce((sum, brief) => sum + (brief?.bytes ?? 0), 0) !== request.briefBytes)
        problems.push(`${at}.requests[${i}]: briefBytes is not the sum of its briefs`);
      if ((request.status === "ran") !== (request.success !== null))
        problems.push(`${at}.requests[${i}]: only a request that ran has a success value`);
      if (failed >= 0 && i > failed && request.status !== "not-run")
        problems.push(`${at}.requests[${i}] ran after a request failed`);
      const counted = request.leakProbe !== "none" && request.status !== "not-run";
      if (counted !== (request.leaks !== null))
        problems.push(
          `${at}.requests[${i}]: a request has a leak count exactly when it is a leak probe that was started`,
        );
      if (request.status !== "ran" && request.leakProbe === "complete")
        problems.push(`${at}.requests[${i}]: only a request that ran has a complete leak probe`);
      if ((request.leaks ?? 0) !== new Set(request.leakFindings.map((f) => f.canary)).size)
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
 * over every leak probe that was started, and null when none was; `leakProbes` says how many of
 * the run's probes completed, which is what makes a count of 0 mean none.
 */
export function totalsOf(requests) {
  const ran = requests.filter((request) => request.status === "ran");
  const graded = ran.filter((request) => request.graded);
  const sum = (pick) => requests.reduce((n, request) => n + pick(request), 0);
  const probes = requests.filter((request) => request.leakProbe !== "none");
  /** Every probe the leak detector watched: the ones that ran, and one that failed part-way. */
  const started = probes.filter((request) => request.leaks !== null);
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
    leakProbes: {
      expected: probes.length,
      complete: probes.filter((request) => request.leakProbe === "complete").length,
    },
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
