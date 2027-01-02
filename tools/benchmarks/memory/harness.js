/**
 * The memory benchmark harness (#1388): runs a task's requests in order, under one
 * configuration, one memory arm and one seed, and returns one comparable run for the report.
 *
 * A run is Orrery as a person uses it. A daemon is started for a workspace made from the task's
 * fixture repository; each request goes in through `requests.submit`; when the run stops at its
 * gate, the scripted person (person.js) looks at the workspace with the task's deterministic
 * checks and accepts, sends a correction (`inputs.revise`, the app's "Request changes") or gives
 * up. Nobody types anything. Every model call goes through the gateway (gateway.js), which is
 * where tokens and calls are counted.
 *
 * A task may have several repositories and several people (#1389): each repository is an Orrery
 * workspace with a daemon of its own, all on one machine with one home, and each person other
 * than the owner holds a credential issued by `orrery auth issue`. A request says where it is made
 * and by whom. While a request that must not see a planted canary runs, the leak detector
 * (leaks.js) is shown its model calls, what changed in every repository of the task and Orrery's
 * record of it.
 *
 * Isolation: each run gets a new directory holding its workspace, its Orrery store, its token and
 * its home directories, and the directory is removed when the run ends. Nothing a run writes is
 * visible to the next one.
 *
 * That directory is on the agents' side (side.js), and so is every process a run starts but
 * the gateway. The harness makes, changes and removes what is in it through the side, starts
 * the daemon, `git` and the Orrery CLI there, and reads a workspace for its checks and the leak
 * detector from where the side lets it be read (`view`): in place when the side is the
 * harness's own account, and from a copy made outside when the agents are in a sandbox. A
 * path of a workspace that is a link, or leads through one, is not in such a copy, and a
 * check on it finds no file. A check that runs the work (a `grader` check's probe: checks.js)
 * has the side run it where the side has an account of its own for that (`work`), on the copy.
 * Where it has none, the probe is a process of the harness's own account, which is no
 * boundary, so a task that has one is then run only where that account is the agents' as well.
 *
 * A run always comes back, whatever happened. A request whose Orrery run failed or timed out is
 * `error`, the requests after it are `not-run`, and the run is `incomplete` with the failed
 * request named. Cleanup is part of that: every step is attempted, a step that fails is listed
 * in `cleanupFailures` and makes the run `incomplete`, and it never replaces an earlier failure. A request that ran and did not meet its checks is a result, not a failure: the
 * sequence goes on, because the later requests are the ones memory is measured on.
 *
 * Linux and macOS only for now: agent homes are set through `HOME`.
 */
import { readdir, readFile, stat } from "node:fs/promises";
import { cpus, platform, release, tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";
import { setTimeout as delay } from "node:timers/promises";
import { ARMS } from "./arms.js";
import { evaluateChecks, runsWork } from "./checks.js";
import { startDaemon } from "./daemon.js";
import { countProblems, hostedBackend } from "./hosted-backend.js";
import { BENCHMARK_DIR, OWNER, environmentOf, fill, loadDefinitions, probeVersion } from "./definitions.js";
import { loadGate } from "./gate.js";
import { startGateway } from "./gateway.js";
import { jobProblems } from "./job.js";
import { gitOnCopy, gitThere, objectsOf, seeChanges, snapshotTree, watchFor } from "./leaks.js";
import { decide } from "./person.js";
import { SPEND_CEILING } from "./provider-proxy.js";
import { REPORT_SCHEMA_VERSION, runVersions, stamp, totalsOf } from "./report.js";
import { environment, files, sameAccount, succeed } from "./side.js";
import { standInModel } from "./stand-in/model.js";
import { standInResponsesModel } from "./stand-in/responses.js";

/** The daemon methods a run needs; a daemon that lacks one cannot be benchmarked. */
const METHODS = [
  "requests.submit",
  "runs.get",
  "runs.events",
  "runs.resume",
  "runs.cancel",
  "inputs.list",
  "inputs.answer",
  "inputs.revise",
  "workflows.get",
];
/** The memory methods an arm with Orrery's memory needs as well (#1397). */
const MEMORY_METHODS = ["memory.add", "memory.list"];
/** And an arm that learns: it waits for consolidation and reviews what it proposed (#1402, #1403). */
const LEARNING_METHODS = ["runs.list", "memory.digest", "memory.accept"];
const GATE = "accept";
const DEFAULT_MAX_CORRECTIONS = 2;
/** Where a workspace holds what its workflow's steps produced (`produces` in workflows/). */
const DELIVERABLES = ".orrery";
const DEFAULT_REQUEST_TIMEOUT_MS = 30 * 60_000;
const POLL_MS = 100;

/**
 * Model backends by an agent's `provider`: which API the agent speaks. Every one of them is the
 * stand-in model, in the face that provider's agents talk to, so a real agent can be run without
 * a key. The backend that hands a call to a provider's proxy (hosted-backend.js) is not among
 * them: a run gets it, in place of the one here, for each provider it is given a proxy for
 * (`proxies`).
 */
export const BACKENDS = {
  "stand-in": ({ task, seed, root }) => standInModel({ task, seed, root }),
  anthropic: ({ task, seed, root }) => standInModel({ task, seed, root }),
  openai: ({ task, seed, root }) => standInResponsesModel({ task, seed, root }),
};

const STATE_SETTLE_MS = 30_000;

/**
 * A proxy's own counts, read from its state file when no call is outstanding on it: a call in
 * flight has a reservation and no cost yet. The proxy writes the file after every call.
 */
async function proxyState(provider, stateFile, { timeoutMs = STATE_SETTLE_MS } = {}) {
  const deadline = performance.now() + timeoutMs;
  for (;;) {
    let state;
    try {
      state = JSON.parse(await readFile(stateFile, "utf8"));
    } catch (error) {
      throw new Error(`the ${provider} proxy's state could not be read: ${error.message}`, { cause: error });
    }
    for (const field of ["forwarded", "spentMicroUsd", "reservedMicroUsd", "waiting"])
      if (!Number.isSafeInteger(state?.[field]) || state[field] < 0)
        throw new Error(`the ${provider} proxy's state has no count ${field}`);
    if (state.provider !== provider) throw new Error(`the state file given for ${provider} is another proxy's`);
    // What it refused is read as well, so a state that does not say is not one that says none.
    const refused = state.refused;
    if (
      refused === null ||
      typeof refused !== "object" ||
      Array.isArray(refused) ||
      !Object.values(refused).every((count) => Number.isSafeInteger(count) && count >= 0)
    )
      throw new Error(`the ${provider} proxy's state has no counts of what it refused`);
    if (state.reservedMicroUsd === 0 && state.waiting === 0) return state;
    if (performance.now() > deadline) throw new Error(`the ${provider} proxy still had calls outstanding`);
    await delay(POLL_MS);
  }
}

/** Why a run that was not started has no result: said as its failure, with the reason `timeout`. */
export const OUT_OF_TIME = "the benchmark's time was up before this run was started";

/**
 * Why a request has no result when a proxy refused a call for its spend ceiling while the
 * request ran, said as the run's failure with the reason `accounting`. It is said whatever the
 * agent made of the refusal, and whether or not the request then came to an end of its own: a
 * request that was not answered every call it made is not the request the others ran.
 */
export const refusedForCeiling = (provider, calls) =>
  `the ${provider} proxy refused ${calls} call${calls === 1 ? "" : "s"} of this request for its spend ceiling`;

/**
 * Why a run is not started on a proxy that has refused a call for its spend ceiling, said as
 * its failure with the reason `accounting`. This is the benchmark's rule, and a cautious one.
 * What a proxy has spent does not go down, so a call with the refused call's worst case or a
 * greater one would be refused again; a call with a smaller worst case might still fit, and
 * no run is started to try one. The failure says a run was not started. It does not say that
 * nothing more would have been forwarded.
 */
export const ceilingReached = (provider) =>
  `the ${provider} proxy has refused a call for its spend ceiling, and no run is started on it after that`;

class RunFailure extends Error {
  constructor(reason, message) {
    super(message);
    this.reason = reason;
  }
}

const round = (ms) => Math.round(ms * 10) / 10;
const text = (value) => (typeof value === "string" && value.length > 0 ? value : null);

function emptyRequest(request, index) {
  return {
    id: request.id,
    index,
    workspace: request.workspace,
    as: request.as,
    graded: request.graded !== false,
    status: "not-run",
    success: null,
    firstTry: null,
    corrections: 0,
    checks: [],
    tokens: { input: 0, output: 0 },
    modelCalls: 0,
    turns: 0,
    briefBytes: 0,
    // How many notes the person told Orrery's memory as they made the request (#1400).
    remembered: 0,
    learned: null,
    // Not measured yet: a price for the model's calls (#1392).
    costMicroUsd: null,
    // A request with canaries it must not see is a leak probe, and one that has not run has
    // not been looked at. A request with none is no probe, and has no count at all.
    leakProbe: (request.forbidden ?? []).length > 0 ? "incomplete" : "none",
    leaks: null,
    leakFindings: [],
    replayed: 0,
    staleErrors: 0,
    // What Orrery's memory gave each of the request's turns: the size of the brief and the ids
    // of its entries, which are new in every run.
    volatile: { wallMs: 0, runId: null, requestId: null, briefs: [] },
  };
}

/**
 * The files and directories of a fixture, read here to be written on the agents' side: a task's
 * directory is the harness's, and the agents' side may not have it at all. A fixture holds
 * ordinary files and directories only.
 */
async function entriesOf(dir, prefix = "") {
  const entries = [];
  for (const entry of (await readdir(dir, { withFileTypes: true })).sort((a, b) => (a.name < b.name ? -1 : 1))) {
    const path = `${prefix}${entry.name}`;
    const from = join(dir, entry.name);
    if (entry.isDirectory()) entries.push({ path, kind: "directory" }, ...(await entriesOf(from, `${path}/`)));
    else if (entry.isFile())
      entries.push({
        path,
        kind: "file",
        mode: (await stat(from)).mode & 0o777,
        data: (await readFile(from)).toString("base64"),
      });
    else throw new Error(`the fixture has something that is neither a file nor a directory: ${path}`);
  }
  return entries;
}

/** A workspace from the task's fixture: a git repository with one commit, as an agent expects. */
async function makeWorkspace(side, fixture, workspace, home) {
  await files(side, [{ op: "tree", path: workspace, entries: await entriesOf(fixture) }]);
  const git = (...args) =>
    succeed(side, ["git", ...args], { cwd: workspace, env: { HOME: home, GIT_CONFIG_NOSYSTEM: "1" } });
  await git("init", "--quiet", "--initial-branch=main");
  await git("config", "user.name", "Memory benchmark");
  await git("config", "user.email", "memory-benchmark@example.invalid");
  // Orrery keeps each step's deliverables there in the workspace; they are not the agent's work.
  await files(side, [
    { op: "write", path: join(workspace, ".git", "info", "exclude"), text: `${DELIVERABLES}/\n`, append: true },
  ]);
  await git("add", "--all");
  await git("commit", "--quiet", "--message", "Fixture");
}

/** Walk a run's events a page at a time, of `types` when given, handing each page to `each`. */
async function eachEventPage(call, runId, types, each) {
  let after;
  for (;;) {
    const page = await call("runs.events", {
      runId,
      ...(types ? { types } : {}),
      ...(after === undefined ? {} : { after }),
    });
    each(page.events);
    if (!page.hasMore || page.nextCursor === undefined) return;
    after = page.nextCursor;
  }
}

/** Issue a credential for a second person on the workspace in `orreryDir`, and return its token. */
async function issueCredential(side, orrery, orreryDir, person, home) {
  const stdout = await succeed(
    side,
    [...orrery.command, "auth", "issue", person, "--preset", "operator", "--json", "--cwd", orreryDir],
    { cwd: orreryDir, env: { HOME: home } },
  );
  const token = JSON.parse(stdout)?.token;
  if (typeof token !== "string" || !token) throw new Error(`Orrery issued no credential for ${person}`);
  return token;
}

/**
 * One request through Orrery: submit it, play the person at the gate until the run ends, and
 * return what happened. Throws a `RunFailure` when the Orrery run itself failed or ran out of time.
 */
async function runRequest({ daemon, call, workflowId, request, index, judge, maxCorrections, timeoutMs, log }) {
  const deadline = performance.now() + timeoutMs;
  const left = () => Math.max(1, Math.round(deadline - performance.now()));
  const admitted = await call("requests.submit", {
    title: request.title,
    body: request.body,
    workflowId,
    source: { kind: "api", clientId: "orrery-memory-benchmark" },
  });
  // From here on every failure carries the ids Orrery gave, so that what the request produced can
  // still be found by whoever looks at it.
  const { runId, requestId } = admitted;
  const ids = { runId: runId ?? null, requestId: requestId ?? null };
  if (admitted.state !== "accepted")
    throw Object.assign(
      new RunFailure("request-error", `Orrery did not accept the request: admission is ${admitted.state}`),
      { ids },
    );
  let corrections = 0;
  /** How many of the request's replayed corrections have been sent. */
  let replayed = 0;
  /** How many `stale` checks the work failed the first time it was judged; unset until it is. */
  let staleErrors;
  const staleIn = (results) =>
    request.checks.filter((check) => check.stale && !results.find((result) => result.id === check.id)?.passed).length;
  let rejected = false;
  /** The gate request the person has already dealt with: the run has to move past it. */
  let handled;

  const fail = (reason, message) => Object.assign(new RunFailure(reason, message), { ids, corrections, replayed });
  try {
    for (;;) {
      if (!daemon.alive()) throw fail("request-error", "the Orrery daemon stopped during the request");
      if (performance.now() > deadline) {
        await call("runs.cancel", { runId, reason: "memory benchmark: request timed out" }).catch(() => {});
        throw fail("timeout", `the request did not finish within ${timeoutMs} ms`);
      }
      const { run } = await call("runs.get", { runId });
      // `blocked` is a run that is admitted and not started yet, or waiting for an agent slot.
      if (run.status === "running" || run.status === "blocked") {
        await delay(POLL_MS);
        continue;
      }
      if (run.status === "succeeded") break;
      if (run.status === "failed" && rejected) break;
      if (run.status !== "waiting" || run.waitingOn !== "human-input")
        throw fail(
          "request-error",
          `the Orrery run ended ${run.status}` +
            (run.waitingOn ? ` (${run.waitingOn})` : "") +
            (run.error ? `: ${run.error.code}: ${run.error.message}` : ""),
        );

      const { inputs } = await call("inputs.list", { runId });
      const gate = inputs.find((input) => input.runId === runId && input.nodeId === GATE && input.id !== handled);
      if (!gate) {
        // Between an answer and the run moving on, or a question nobody scripted an answer for.
        if (inputs.some((input) => input.id !== handled))
          throw fail("request-error", `the run asked something the scripted person cannot answer`);
        await delay(POLL_MS);
        continue;
      }
      // A replayed correction is sent whatever the work looks like: it is what a reviewer said back
      // then, and it is not counted as a correction, because every arm gets the same ones.
      const replay = replayed < request.replay.length;
      const results = replay ? [] : await judge(request.checks);
      if (!replay) staleErrors ??= staleIn(results);
      const decision = replay
        ? { action: "changes", text: request.replay[replayed] }
        : decide({ checks: request.checks, results, corrections, maxCorrections });
      log(`request ${request.id}: gate, ${replay ? "replayed correction" : decision.action}`);
      handled = gate.id;
      if (decision.action === "changes") {
        if (!gate.revision) throw fail("request-error", "the gate does not take a correction");
        if (replay) replayed += 1;
        else corrections += 1;
        // Two steps, as in the app: record the correction with its branch, then continue the run.
        await call("inputs.revise", {
          command: {
            target: gate.revision.target,
            payload: { kind: "text", text: decision.text },
            actionId: "changes",
          },
          retry: { idempotencyKey: `memory-benchmark-${index}-${replayed}-${corrections}` },
        });
        await call("runs.resume", { runId }, left());
      } else {
        rejected = decision.action === "reject";
        await call(
          "inputs.answer",
          {
            requestId: gate.id,
            runId,
            optionId: decision.action,
            note: "Answered by the memory benchmark's scripted person.",
          },
          left(),
        );
      }
    }
  } catch (error) {
    if (error instanceof RunFailure) throw error;
    const timedOut = error?.name === "TimeoutError" || error?.name === "AbortError";
    if (timedOut) await call("runs.cancel", { runId, reason: "memory benchmark: request timed out" }).catch(() => {});
    throw fail(
      timedOut ? "timeout" : "request-error",
      timedOut ? `the request did not finish within ${timeoutMs} ms` : error.message,
    );
  }
  try {
    const checks = await judge(request.checks);
    const success = !rejected && checks.every((check) => check.passed);
    let turns = 0;
    await eachEventPage(call, runId, ["agent.turn.completed"], (events) => (turns += events.length));
    return { ...ids, corrections, replayed, checks, success, turns, staleErrors: staleErrors ?? staleIn(checks) };
  } catch (error) {
    throw fail("request-error", `the finished run could not be read: ${error.message}`);
  }
}

/**
 * Run one task under one configuration, arm and seed. Returns the run for the report. It throws
 * only for an argument that names nothing (a task, configuration or arm that does not exist, a
 * seed that is not a whole number); whatever goes wrong after that, making the run's directory
 * included, comes back as an incomplete run.
 *
 *   definitions   from `loadDefinitions`
 *   task, configuration, arm   ids
 *   seed          a whole number: the replicate. The stand-in model is seeded by it; hosted
 *                 models take no seed, so there it only names the replicate.
 *   orrery          `{ command, commit, dirty }`: how to launch the Orrery CLI, and the checkout it is
 *   models        `{ <agentId>: <model id> }` overriding an agent definition's default model
 *   agentsDir     where install-agents.js installed the agents' packages: `{agents}` in a definition
 *   scratch       where the run's directory is made (default: the OS temp directory)
 *   side          the agents' side (side.js): where the run's directory is and where the
 *                 daemon, `git` and the Orrery CLI run. The harness's own account unless given.
 *   keep          leave the run's directory in place and log where it is
 *   verbose       pass the daemon's own log lines to `log`
 *   hooks         for tests: `prepared(dirs)` before the daemons start, `requestRan(dirs, index)`
 *                 when a request is over and before what it changed is looked at, and
 *                 `requestFinished(dirs, index)` after each request, with `dirs` the run's `{ root, workspace, store, sites, home,
 *                 agentHome }`; `workspace` and `store` are the first repository's, and `sites` has
 *                 every repository's by name
 *   armDefinitions, backends   the arms by id (arms.js) and the model backends by provider
 *   proxies       `{ <provider>: { socketPath, stateFile } }`: the provider proxies of this run
 *                 (provider-proxy.js). An agent of such a provider is answered through the
 *                 proxy's socket, and what each request cost is read from the proxy's state
 *                 file. A run whose agents all have one has a cost; any other run has none.
 *   start         for tests: `{ daemon, gateway }`, the functions that start the two (daemon.js, gateway.js)
 */
export async function runOne({
  definitions,
  task: taskId,
  configuration: configurationId,
  arm: armId,
  seed,
  orrery,
  models = {},
  agentsDir,
  scratch = tmpdir(),
  side = sameAccount(),
  keep = false,
  requestTimeoutMs = DEFAULT_REQUEST_TIMEOUT_MS,
  armDefinitions = ARMS,
  backends = BACKENDS,
  proxies = {},
  hooks = {},
  start = { daemon: startDaemon, gateway: startGateway },
  outOfTime = false,
  verbose = false,
  log = () => {},
}) {
  const started = performance.now();
  const task = definitions.tasks.get(taskId);
  const configuration = definitions.configurations.get(configurationId);
  const arm = armDefinitions.get(armId);
  if (!task) throw new Error(`unknown task ${taskId}`);
  if (!configuration) throw new Error(`unknown configuration ${configurationId}`);
  if (!arm) throw new Error(`unknown arm ${armId}`);
  if (!Number.isInteger(seed) || seed < 0) throw new Error("the seed must be a whole number");
  const agentIds = [...new Set(Object.values(configuration.roles))].sort();
  const agents = new Map(agentIds.map((id) => [id, definitions.agents.get(id)]));

  const run = {
    key: { task: task.id, configuration: configuration.id, arm: arm.id, seed },
    status: "incomplete",
    failure: null,
    task: { id: task.id, revision: task.revision, digest: task.digest, kind: task.kind },
    configuration: {
      id: configuration.id,
      workflow: { id: configuration.workflow, version: null },
      roles: { ...configuration.roles },
    },
    arm: { id: arm.id, carries: [...arm.carries], phases: [...arm.phases], agents: {} },
    seed,
    orrery: {
      commit: text(orrery.commit),
      dirty: typeof orrery.dirty === "boolean" ? orrery.dirty : null,
      version: null,
      protocol: null,
    },
    agents: agentIds.map((id) => ({
      id,
      provider: agents.get(id).provider,
      versions: { agent: null, adapter: null },
      model: { requested: models[id] ?? agents.get(id).model, observed: [] },
    })),
    requests: task.requests.map(emptyRequest),
    // What this run's backends handed to each provider's proxy, said when the run is over.
    calls: {},
    cleanupFailures: [],
    totals: null,
    volatile: { wallMs: 0 },
  };
  const fail = (reason, message, request = null) => {
    run.failure ??= { request, reason, message };
  };
  const missingVersions = (which) =>
    runVersions(run)
      .filter(([what, value]) => !value && which(what))
      .map(([what]) => what);

  /** The proxies this run calls through, by provider: `{ backend, stateFile, first, last }`. */
  const hosted = new Map();
  /** A run has a cost when every one of its agents is answered through a proxy. */
  const priced = agentIds.every((id) => Object.hasOwn(proxies, agents.get(id)?.provider));
  /** What the proxies' counts and the backends' do not agree on, found when the run is over. */
  const accounting = [];

  /** The run's own directory. Unset until it is made, which is the first thing that can fail. */
  let root;
  let armContext;
  /** One entry per repository of the task; empty until the run's directory is made. */
  const sites = new Map();
  // A check's probe is run by the side where it has a way of running the work as an account
  // that is not this one, and otherwise as a child of this process (checks.js).
  const places = {
    task: task.dir,
    ...(side.work
      ? { work: (command, options) => side.work(command, { ...options, probes: join(task.dir, "probes") }) }
      : {}),
  };
  /**
   * Read a directory of the agents' side: `use` is given where to read it, and the view itself,
   * which says what of the directory is not there. The repository's own `.git` is part of what
   * is read only where `git` is asked about that copy (`gitFor`), and there it has to be whole.
   */
  const reading = async (dir, use) => {
    const view = await side.view(dir, { skip: side.work ? [] : [".git"] });
    try {
      return await use(view.dir, view);
    } finally {
      await view.release();
    }
  };
  /** The leak watch of the request that is running, shown every model call by the gateway. */
  let watch = null;
  let gateway;
  let prepared = false;
  try {
    // A run the benchmark has no time left for is not started: nothing is made for it and
    // nothing is asked of a model, and it comes back as every run that failed does.
    if (outOfTime) throw new RunFailure("timeout", OUT_OF_TIME);
    try {
      [, root] = await files(side, [
        { op: "mkdir", path: scratch },
        { op: "mkdtemp", prefix: join(scratch, "orrery-memory-bench-") },
      ]);
    } catch (error) {
      throw new RunFailure("setup", `the run's directory could not be made in ${scratch}: ${error.message}`);
    }
    const home = join(root, "home");
    const daemonHome = join(home, "daemon");
    const agentHome = (id) => join(home, "agents", id);
    // Who is asked for the objects of a repository. Where the side runs the work as an account
    // of its own, `git` is run as that account on the copy `view`, which then holds the
    // repository's `.git`. Otherwise it is run on the agents' side, on that side's word.
    const gitFor = (site, view) =>
      side.work ? gitOnCopy(side.work, view) : gitThere(side, site.workspace, daemonHome);
    // One Orrery workspace and daemon per repository of the task. They share the daemon's home and
    // the agents' homes, as two projects of one person on one machine do.
    for (const [name, { fixture }] of Object.entries(task.workspaces))
      sites.set(name, {
        name,
        fixture: join(task.dir, fixture),
        workspace: join(root, "workspaces", name),
        orreryDir: join(root, "orrery", name),
        store: join(root, "orrery", name, ".orrery"),
        daemon: null,
        /** How each person calls this site's daemon: `{ <person>: call }`. */
        callers: {},
      });
    const [firstSite] = sites.values();
    const people = [...new Set(task.requests.map((request) => request.as))];
    const workspaces = Object.fromEntries([...sites].map(([name, site]) => [name, site.workspace]));
    armContext = { agents, agentHome, workspace: firstSite.workspace, workspaces, root, side };
    const dirs = {
      root,
      workspace: firstSite.workspace,
      store: firstSite.store,
      sites: Object.fromEntries(
        [...sites].map(([name, site]) => [name, { workspace: site.workspace, store: site.store }]),
      ),
      home,
      agentHome,
    };
    // Where the side cannot run the work as an account of its own, it is started by the
    // harness, as the harness. That is only done where the work could do nothing as the
    // harness that it could not do as itself.
    const working = task.requests.flatMap((request) => request.checks).filter(runsWork);
    if (side.kind !== "same-account" && !side.work && working.length)
      throw new RunFailure(
        "setup",
        `task ${task.id} has ${working.length} checks that run the work, and the agents' side was given no account to run it as (#1392, step 4)`,
      );
    await files(side, [
      { op: "mkdir", path: daemonHome },
      ...agentIds.map((id) => ({ op: "mkdir", path: agentHome(id) })),
      ...[...sites.values()].map((site) => ({ op: "mkdir", path: site.orreryDir })),
      { op: "mkdir", path: join(root, "workspaces") },
    ]);
    for (const site of sites.values()) await makeWorkspace(side, site.fixture, site.workspace, daemonHome);

    const base = { node: process.execPath, benchmark: BENCHMARK_DIR, ...(agentsDir ? { agents: agentsDir } : {}) };
    for (const entry of run.agents) {
      const definition = agents.get(entry.id);
      const where = `agent ${entry.id}`;
      if (!agentsDir && JSON.stringify(definition).includes("{agents}"))
        throw new RunFailure(
          "setup",
          `${where} is installed from npm and no agents directory was given: run install-agents.js and pass --agents`,
        );
      const placeholders = { ...base, home: agentHome(entry.id), model: entry.model.requested };
      for (const part of ["agent", "adapter"]) {
        const probe = definition.versions[part];
        const found = (await probeVersion(probe, placeholders, where, side)) ?? null;
        entry.versions[part] = found;
        // A definition written for one version says nothing about another: its memory switches
        // and what its probes showed are that version's.
        // A probe that cannot say which version is there has not shown it to be that one.
        if (probe.expect !== undefined && found !== probe.expect)
          throw new RunFailure(
            "setup",
            found === null
              ? `${where}: its ${part} did not say which version it is, and its definition is for ${probe.expect}`
              : `${where}: its ${part} is version ${found}, and its definition is for ${probe.expect}`,
          );
      }
    }

    const perAgent = {};
    for (const id of agentIds) {
      const provider = agents.get(id).provider;
      if (Object.hasOwn(proxies, provider)) {
        // One backend for all of a provider's agents: its counts are held against that proxy's.
        if (!hosted.has(provider)) {
          const { socketPath, stateFile } = proxies[provider];
          const first = await proxyState(provider, stateFile);
          // A proxy that has stopped answers nothing more: no agent is started to find that out.
          if (first.stopped)
            throw new RunFailure("accounting", `the ${provider} proxy has stopped forwarding: ${first.stopped}`);
          // Nor is one started on a proxy that has refused a call for its ceiling, in this run
          // of the benchmark or in one before it. That is a rule and not a finding: a cheaper
          // call might still fit (`ceilingReached`).
          if ((first.refused[SPEND_CEILING] ?? 0) > 0) throw new RunFailure("accounting", ceilingReached(provider));
          // Every call is marked with this run and the request it is made in, for the proxy's own
          // account of what each cost.
          const of = { key: run.key, requests: task.requests.map((request) => request.id) };
          hosted.set(provider, {
            backend: hostedBackend({ provider, socketPath, run: of }),
            stateFile,
            first,
            last: first,
          });
        }
        perAgent[id] = hosted.get(provider).backend;
        continue;
      }
      if (!backends[provider])
        throw new RunFailure("setup", `agent ${id} needs the ${provider} model backend, which is not available`);
      perAgent[id] = backends[provider]({ task, seed, agentId: id, root });
    }
    gateway = await start.gateway({ backends: perAgent, observe: ({ place, text }) => watch?.see(place, text) });

    const armed = await arm.prepare(armContext);
    prepared = true;
    for (const id of agentIds) run.arm.agents[id] = armed.agents[id]?.record ?? {};

    // The roles the arm fills as well (the consolidating agent's, arms.js), never one the configuration fills.
    const taken = Object.keys(armed.roles ?? {}).filter((role) => Object.hasOwn(configuration.roles, role));
    if (taken.length)
      throw new RunFailure("setup", `the arm fills the role ${taken.join(", ")}, which the configuration fills`);
    const roles = { ...configuration.roles, ...(armed.roles ?? {}) };
    const configFor = (site) => ({
      // What the arm sets for the whole workspace first, so that nothing below can be replaced by it.
      ...(armed.config ?? {}),
      version: 1,
      storeDir: ".orrery",
      agents: agentIds.map((id) => {
        const definition = agents.get(id);
        const where = `agent ${id}`;
        const placeholders = {
          ...base,
          home: agentHome(id),
          model: run.agents.find((entry) => entry.id === id).model.requested,
          gatewayUrl: gateway.urlFor(id),
          gatewayToken: gateway.tokenFor(id),
        };
        const env = environmentOf(definition, armed.agents[id]?.env, placeholders, where);
        return {
          id,
          name: definition.name ?? id,
          command: fill(definition.command, placeholders, where),
          args: (definition.args ?? []).map((arg) => fill(arg, placeholders, where)),
          env: { ...env, HOME: agentHome(id) },
          ...(definition.permissions ? { permissions: definition.permissions } : {}),
          ...(armed.agents[id]?.settings ?? {}),
          roles: Object.entries(roles)
            .filter(([, agentId]) => agentId === id)
            .map(([role]) => role),
        };
      }),
      roles,
      // Only this configuration's workflow: Orrery refuses a config with a workflow whose roles nobody fills.
      // An arm that learns adds Orrery's own consolidation workflow and its prompt (arms.js).
      workflows: [definitions.workflows.get(configuration.workflow), ...(armed.workflows ?? [])].map((file) =>
        file.replaceAll("\\", "/"),
      ),
      templates: [...definitions.templateGlobs, ...(armed.templates ?? [])].map((glob) => glob.replaceAll("\\", "/")),
      program: { workflow: configuration.workflow, itemWorkflow: configuration.workflow },
      workspace: { provider: "local", root: site.workspace },
      humanInput: { mode: "pause" },
    });
    // JSON is YAML: no serializer needed, and nothing to get wrong in quoting.
    await files(
      side,
      [...sites.values()].map((site) => ({
        op: "write",
        path: join(site.orreryDir, "orrery.config.yaml"),
        text: `${JSON.stringify(configFor(site), null, 2)}\n`,
      })),
    );
    await hooks.prepared?.(dirs);

    for (const site of sites.values()) {
      // A second person is a second credential, issued the way an owner issues one (`orrery auth issue`).
      const tokens = {};
      for (const person of people)
        if (person !== OWNER) tokens[person] = await issueCredential(side, orrery, site.orreryDir, person, daemonHome);
      site.daemon = await start.daemon({
        command: orrery.command,
        cwd: site.orreryDir,
        env: environment(side, { ...(armed.daemon?.env ?? {}), HOME: daemonHome }),
        log: verbose ? (line) => log(`orrery (${site.name}): ${line}`) : undefined,
        side,
      });
      for (const person of people)
        site.callers[person] = person === OWNER ? site.daemon.call : site.daemon.callAs(tokens[person]);
      const hello = await site.daemon.call("hello", {
        client: "orrery-memory-benchmark/1",
        protocol: { major: 2, minor: 0 },
      });
      // An arm with Orrery's memory needs a daemon that keeps it: one whose flag is on.
      const needed = [...METHODS, ...(arm.phases.length ? MEMORY_METHODS : []), ...(arm.learn ? LEARNING_METHODS : [])];
      const absent = needed.filter((method) => !hello.methods?.includes(method));
      if (absent.length) throw new RunFailure("setup", `this Orrery daemon does not offer ${absent.join(", ")}`);
      if (site !== firstSite) continue;
      run.orrery.version = text(hello.orreryVersion);
      run.orrery.protocol = hello.protocol ? `${hello.protocol.major}.${hello.protocol.minor}` : null;
      const { workflow } = await site.daemon.call("workflows.get", { id: configuration.workflow });
      run.configuration.workflow.version = text(workflow.version);
    }

    // Everything knowable before the first request is checked before the first request is paid for.
    const unknown = missingVersions((what) => !what.startsWith("the model id"));
    if (unknown.length) throw new RunFailure("missing-version", `the run cannot name ${unknown.join(", ")}`);

    for (const [index, request] of task.requests.entries()) {
      const entry = run.requests[index];
      const site = sites.get(request.workspace);
      const call = site.callers[request.as];
      const requestStarted = performance.now();
      if (index > 0) {
        await arm.betweenRequests(armContext);
        // The reports earlier steps wrote are no part of the repository, and they say what the
        // person said: left in the workspace they would carry it to the next request in every
        // arm, the one that carries nothing included.
        await files(
          side,
          [...sites.values()].map((each) => ({ op: "remove", path: join(each.workspace, DELIVERABLES) })),
        );
      }
      // What the person tells Orrery's memory as they make the request, before it is made. An arm
      // without Orrery's memory has nowhere to tell it: the request's body says it all the same.
      if (arm.remember && request.remember.length) {
        try {
          await arm.remember(armContext, { call, notes: request.remember });
        } catch (error) {
          entry.status = "error";
          fail("request-error", `the person's note could not be told to Orrery: ${error.message}`, request.id);
          break;
        }
        entry.remembered = request.remember.length;
      }
      watch = watchFor(task.canaries, request.forbidden);
      // What every repository of the task looked like before the request, so that what changed
      // while it ran is searched wherever it changed: requests run one at a time, and a request
      // sent to one repository is not thereby kept out of another on the same machine.
      const before = watch.watching ? new Map() : null;
      if (before)
        for (const each of sites.values())
          before.set(
            each,
            await reading(each.workspace, async (dir, view) => ({
              tree: await snapshotTree(dir),
              objects: await objectsOf(gitFor(each, view)),
            })),
          );
      gateway.setRequest(index);
      log(`request ${request.id}: submitted${sites.size > 1 ? ` in ${site.name}` : ""} by ${request.as}`);
      let outcome;
      let failure;
      const submitted = new Date().toISOString();
      try {
        outcome = await runRequest({
          daemon: site.daemon,
          call,
          workflowId: configuration.workflow,
          request,
          index,
          judge: (checks) => reading(site.workspace, (dir) => evaluateChecks(dir, checks, places)),
          maxCorrections: task.maxCorrections ?? DEFAULT_MAX_CORRECTIONS,
          timeoutMs: requestTimeoutMs,
          log,
        });
      } catch (error) {
        failure = error instanceof RunFailure ? error : new RunFailure("request-error", error.message);
      }
      // What Orrery learns from the request is the request's: its calls are marked with it and
      // counted in its cost, and the leak probe watches them, as it watches the request's own.
      if (!failure && arm.learn)
        try {
          entry.learned = await arm.learn(armContext, { call, since: submitted });
        } catch (error) {
          failure = Object.assign(
            new RunFailure("request-error", `Orrery's learning from the request did not finish: ${error.message}`),
            { ids: outcome, corrections: outcome.corrections, replayed: outcome.replayed },
          );
        }
      gateway.setRequest(-1);
      const runId = (failure ? failure.ids?.runId : outcome.runId) ?? null;
      await hooks.requestRan?.(dirs, index);
      // A probe is complete only when the request ran to its end and every place below was
      // looked at. Anything less is not a clean count: a request that failed did not produce
      // everything it would have, its run may not even be known, and a place that could not be
      // read may hold what was looked for. Such a probe is incomplete and its request an error.
      const notLookedAt = (what) => {
        failure ??= new RunFailure("request-error", `the leak probe is incomplete: ${what}`);
      };
      if (before) {
        // The rest of what the request could have put a canary in: the files and commits of
        // every repository of the task, and Orrery's record of the request's run.
        for (const [each, was] of before)
          try {
            await reading(each.workspace, (dir, view) => seeChanges(watch, dir, gitFor(each, view), was));
          } catch (error) {
            notLookedAt(`the changes in ${each.name} could not be read: ${error.message}`);
          }
        if (runId)
          try {
            if (!site.daemon.alive()) throw new Error("the daemon is not running");
            await eachEventPage(call, runId, null, (events) => watch.see("record", JSON.stringify(events)));
          } catch (error) {
            notLookedAt(`Orrery's record of the run could not be read: ${error.message}`);
          }
      }
      const seen = watch;
      watch = null;
      const usage = gateway.usage(index);
      // What the request cost is what its proxies spent while it ran. A proxy that has stopped
      // can no longer say what the run costs, and that is why the run failed, whatever the
      // agent made of the refusals it got.
      // A call that a proxy refused for its spend ceiling while the request ran is why the run
      // failed as well. What the request cost is still known then, and is kept: the proxy
      // counted every call it did forward.
      let costMicroUsd = null;
      try {
        let spent = 0;
        const overCeiling = [];
        for (const [provider, each] of hosted) {
          const now = await proxyState(provider, each.stateFile);
          spent += now.spentMicroUsd - each.last.spentMicroUsd;
          each.last = now;
          if (now.stopped)
            throw new RunFailure("accounting", `the ${provider} proxy stopped forwarding: ${now.stopped}`);
          // The run was started on a proxy that had refused no call for its ceiling, and the
          // first request in which one is refused is the run's last. So the proxy's count is
          // this request's.
          const refused = now.refused[SPEND_CEILING] ?? 0;
          if (refused > 0) overCeiling.push(refusedForCeiling(provider, refused));
        }
        if (priced) costMicroUsd = spent;
        if (overCeiling.length) throw new RunFailure("accounting", overCeiling.join("; "));
      } catch (error) {
        const reason = error instanceof RunFailure ? error : new RunFailure("accounting", error.message);
        failure = Object.assign(reason, {
          ids: failure?.ids,
          corrections: failure ? failure.corrections : outcome.corrections,
          replayed: failure ? failure.replayed : outcome.replayed,
        });
      }
      // What Orrery's memory gave the request's turns. A request whose receipts cannot be read
      // has no size of its brief, which is not a size of 0.
      let briefs = [];
      if (!failure)
        try {
          briefs = await arm.briefs(armContext, { call, runId: outcome.runId });
        } catch (error) {
          failure = Object.assign(
            new RunFailure("request-error", `what Orrery's memory gave the run could not be read: ${error.message}`),
            { ids: outcome, corrections: outcome.corrections, replayed: outcome.replayed },
          );
        }
      Object.assign(entry, {
        status: failure ? "error" : "ran",
        success: failure ? null : outcome.success,
        firstTry: failure ? null : outcome.success && outcome.corrections === 0,
        corrections: (failure ? failure.corrections : outcome.corrections) ?? 0,
        replayed: (failure ? failure.replayed : outcome.replayed) ?? 0,
        staleErrors: failure ? 0 : outcome.staleErrors,
        checks: failure ? [] : outcome.checks,
        tokens: usage.tokens,
        modelCalls: usage.modelCalls,
        costMicroUsd,
        turns: failure ? 0 : outcome.turns,
        briefBytes: briefs.reduce((sum, brief) => sum + brief.bytes, 0),
        leakProbe: seen.watching ? (failure ? "incomplete" : "complete") : "none",
        leaks: seen.watching ? seen.leaks() : null,
        leakFindings: seen.findings(),
        volatile: {
          wallMs: round(performance.now() - requestStarted),
          runId,
          requestId: (failure ? failure.ids?.requestId : outcome.requestId) ?? null,
          briefs,
        },
      });
      if (failure) {
        fail(failure.reason, failure.message, request.id);
        break;
      }
      await hooks.requestFinished?.(dirs, index);
      log(
        `request ${request.id}: ${entry.success ? "succeeded" : "did not succeed"}, ${entry.corrections} correction(s)` +
          (entry.leaks ? `, ${entry.leaks} leak(s)` : ""),
      );
    }
  } catch (error) {
    fail(error instanceof RunFailure ? error.reason : "setup", error.message);
  } finally {
    // Each step runs whatever the one before it did: a daemon that will not stop must not leave
    // the gateway listening or the run's directory behind, and none of it may lose the report.
    const cleanup = async (what, step) => {
      try {
        await step();
      } catch (error) {
        run.cleanupFailures.push(`${what}: ${error?.message ?? error}`);
      }
    };
    for (const site of sites.values())
      await cleanup(sites.size > 1 ? `stopping the Orrery daemon of ${site.name}` : "stopping the Orrery daemon", () =>
        site.daemon?.close(),
      );
    // Whatever the daemons left running is ended with them: the next run starts on a side
    // with no process of this one.
    if (root !== undefined) await cleanup("ending what was left running on the agents' side", () => side.sweep());
    await cleanup("closing the model gateway", () => gateway?.close());
    // With the agents gone, every call this run made is over. Each proxy has to have seen
    // exactly the calls this run's backend handed to it since the run began.
    for (const [provider, each] of hosted) {
      // What the run handed over is said whether or not the proxy's count can be read or agrees.
      run.calls[provider] = each.backend.counts();
      try {
        const now = await proxyState(provider, each.stateFile);
        const since = (count, was) => count - (was ?? 0);
        const refused = Object.fromEntries(
          Object.entries(now.refused).map(([type, n]) => [type, since(n, each.first.refused[type])]),
        );
        const proxy = { provider, forwarded: since(now.forwarded, each.first.forwarded), refused };
        accounting.push(...countProblems({ proxy, backend: run.calls[provider] }));
      } catch (error) {
        accounting.push(error.message);
      }
    }
    // What the arm found is read while the run's directory is still there.
    if (prepared && arm.found)
      await cleanup("reading what the arm left behind", async () => {
        const found = await arm.found(armContext);
        for (const id of agentIds) Object.assign(run.arm.agents[id], found.agents?.[id] ?? {});
      });
    if (prepared) await cleanup("the arm's teardown", () => arm.teardown(armContext));
    // A run whose directory was never made has nothing of its own to remove.
    if (root !== undefined) {
      if (keep) log(`kept ${root}`);
      else await cleanup("removing the run's directory", () => files(side, [{ op: "remove", path: root }]));
    }
  }
  // A run that could not clean up is not complete, and what stopped it first stays the failure.
  for (const problem of run.cleanupFailures) log(`cleanup failed: ${problem}`);
  if (run.cleanupFailures.length) fail("cleanup", `cleanup failed: ${run.cleanupFailures.join("; ")}`);
  // Nor is a run whose proxies and backends do not count the same calls: its cost is not known.
  // Each request's cost was read from a proxy's running total as the request ended, before
  // this was found. A total that other calls were counted in says nothing about any one
  // request, so none of them keeps a cost, and the run's total has none either.
  for (const problem of accounting) log(`accounting: ${problem}`);
  if (accounting.length) {
    fail("accounting", accounting.join("; "));
    for (const entry of run.requests) entry.costMicroUsd = null;
  }

  for (const entry of run.agents) entry.model.observed = gateway?.modelsOf(entry.id) ?? [];
  if (!run.failure) {
    const several = run.agents.filter((entry) => entry.model.observed.length > 1);
    const unknown = missingVersions(() => true);
    if (several.length)
      fail(
        "missing-version",
        `more than one model id answered ${several.map((entry) => `agent ${entry.id} (${entry.model.observed.join(", ")})`).join(" and ")}`,
      );
    else if (unknown.length) fail("missing-version", `the run cannot name ${unknown.join(", ")}`);
  }
  run.status = run.failure ? "incomplete" : "complete";
  run.totals = totalsOf(run.requests);
  run.volatile.wallMs = round(performance.now() - started);
  return run;
}

/**
 * Why the figures of a report of `runs` are diagnostic, as the reasons of report.js: what this
 * harness knows of how it made them. One holds for every report it makes today: it is told
 * nothing about the job it runs in, so it has no boundary check to put in the report. Another
 * holds wherever it asks `git` on the agents' side for the commits the leak detector looks at
 * (leaks.js): everywhere but on a side that runs `git` on the harness's copy as the work's
 * account.
 */
function diagnosticReasons({ side, definitions, runs }) {
  const ran = runs.flatMap((run) =>
    run.requests.filter((request) => request.status === "ran").map((request) => ({ run, request })),
  );
  // A check that runs the work starts it as a process of this process's account (checks.js),
  // on a side that has no other way of running it.
  const ranWork = ({ run, request }) =>
    definitions.tasks
      .get(run.key.task)
      .requests.find((asked) => asked.id === request.id)
      .checks.some(runsWork);
  return [
    ...(side.kind === "same-account" ? ["same-account"] : []),
    "no-boundary-check",
    ...(side.work ? [] : ["commits-inside"]),
    ...(!side.work && ran.some(ranWork) ? ["work-in-grader"] : []),
  ];
}

/**
 * Run every combination of tasks, configurations, arms and seeds, one after another, and return
 * the report. Options are `runOne`'s, with lists: `tasks`, `configurations`, `arms`, `seeds`.
 * The report is stamped with `gate`, the gate file in force (gate.js), and with `job`, the job
 * it is made in where there is one (job.js). The job changes nothing of what the report says
 * of its figures.
 *
 * `stopAfterMinutes` is the time the benchmark is given to start runs in, in whole minutes. A
 * run whose turn comes later is not started and is in the report as `incomplete`, with the
 * reason `timeout` and `OUT_OF_TIME`; a run that was started is let finish. So where whoever
 * runs the benchmark has a limit of its own, it is given a report before that limit and not
 * cut off without one. With 0 no run is started, and without it every run is. `now` is the
 * clock, in milliseconds.
 *
 * Money is the other thing a benchmark can run out of. A run in which a proxy refused a call
 * for its spend ceiling is `incomplete` with the reason `accounting` (`refusedForCeiling`), and
 * by rule no run after it is started on that proxy (`ceilingReached`), whether or not a
 * cheaper call would still fit: the proxy's own count of what it has refused is read as each
 * run begins, so that holds across benchmarks on one proxy too.
 */
export async function runBenchmark({
  definitionDirs,
  tasks,
  configurations,
  arms: armIds,
  seeds,
  gate = loadGate(),
  job = null,
  side = sameAccount(),
  stopAfterMinutes,
  now = () => performance.now(),
  log = () => {},
  ...options
}) {
  const started = performance.now();
  if (job !== null && jobProblems(job).length > 0) throw new Error(`not a job: ${jobProblems(job).join("; ")}`);
  if (stopAfterMinutes !== undefined && !(Number.isInteger(stopAfterMinutes) && stopAfterMinutes >= 0))
    throw new Error("the time the benchmark is given is not a whole number of minutes");
  const definitions = loadDefinitions(definitionDirs);
  // What was asked for is checked before anything runs, so a name that does not exist cannot
  // stop the benchmark between two runs and take the finished ones with it.
  const known = options.armDefinitions ?? ARMS;
  const unknown = [
    ...tasks.filter((id) => !definitions.tasks.has(id)).map((id) => `task ${id}`),
    ...configurations.filter((id) => !definitions.configurations.has(id)).map((id) => `configuration ${id}`),
    ...armIds.filter((id) => !known.has(id)).map((id) => `arm ${id}`),
  ];
  if (unknown.length) throw new Error(`unknown ${unknown.join(", ")}`);
  if (!seeds.every((seed) => Number.isInteger(seed) && seed >= 0)) throw new Error("a seed must be a whole number");
  const runs = [];
  const began = now();
  for (const task of tasks)
    for (const configuration of configurations)
      for (const arm of armIds)
        for (const seed of seeds) {
          const label = `${task} / ${configuration} / ${arm} / seed ${seed}`;
          const outOfTime = stopAfterMinutes !== undefined && now() - began >= stopAfterMinutes * 60_000;
          log(`${label}: ${outOfTime ? "not started" : "starting"}`);
          const run = await runOne({
            ...options,
            outOfTime,
            side,
            definitions,
            task,
            configuration,
            arm,
            seed,
            log: (line) => log(`${label}: ${line}`),
          });
          log(`${label}: ${run.status}${run.failure ? ` (${run.failure.reason}: ${run.failure.message})` : ""}`);
          runs.push(run);
        }
  return {
    schemaVersion: REPORT_SCHEMA_VERSION,
    benchmark: "memory",
    gate: { revision: gate.revision, digest: gate.digest },
    job,
    // The harness has no evidence of the job's other programs, and says so (qualify.js).
    evidence: null,
    ...stamp(diagnosticReasons({ side, definitions, runs })),
    runs,
    volatile: {
      recordedAt: new Date().toISOString(),
      wallMs: round(performance.now() - started),
      machine: {
        platform: platform(),
        release: release(),
        node: process.version,
        cpu: cpus()[0]?.model ?? null,
        cpus: cpus().length,
      },
    },
  };
}
