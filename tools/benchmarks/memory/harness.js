/**
 * The memory benchmark harness (#1388): runs a task's requests in order on one workspace, under
 * one configuration, one memory arm and one seed, and returns one comparable run for the report.
 *
 * A run is ORCA as a person uses it. A daemon is started for a workspace made from the task's
 * fixture repository; each request goes in through `requests.submit`; when the run stops at its
 * gate, the scripted person (person.js) looks at the workspace with the task's deterministic
 * checks and accepts, sends a correction (`inputs.revise`, the app's "Request changes") or gives
 * up. Nobody types anything. Every model call goes through the gateway (gateway.js), which is
 * where tokens and calls are counted.
 *
 * Isolation: each run gets a new directory holding its workspace, its ORCA store, its token and
 * its home directories, and the directory is removed when the run ends. Nothing a run writes is
 * visible to the next one.
 *
 * A run always comes back, whatever happened. A request whose ORCA run failed or timed out is
 * `error`, the requests after it are `not-run`, and the run is `incomplete` with the failed
 * request named. Cleanup is part of that: every step is attempted, a step that fails is listed
 * in `cleanupFailures` and makes the run `incomplete`, and it never replaces an earlier failure. A request that ran and did not meet its checks is a result, not a failure: the
 * sequence goes on, because the later requests are the ones memory is measured on.
 *
 * Linux and macOS only for now: agent homes are set through `HOME`.
 */
import { execFile } from "node:child_process";
import { cp, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { cpus, platform, release, tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";
import { ARMS } from "./arms.js";
import { evaluateChecks } from "./checks.js";
import { startDaemon } from "./daemon.js";
import { BENCHMARK_DIR, fill, loadDefinitions, probeVersion } from "./definitions.js";
import { loadGate } from "./gate.js";
import { startGateway } from "./gateway.js";
import { decide } from "./person.js";
import { REPORT_SCHEMA_VERSION, runVersions, totalsOf } from "./report.js";
import { standInModel } from "./stand-in/model.js";

const exec = promisify(execFile);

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
const GATE = "accept";
const DEFAULT_MAX_CORRECTIONS = 2;
const DEFAULT_REQUEST_TIMEOUT_MS = 30 * 60_000;
const POLL_MS = 100;

/** Model backends by an agent's `provider`. Only the stand-in ships with the harness (#1390 adds the hosted ones). */
export const BACKENDS = {
  "stand-in": ({ task, seed, root }) => standInModel({ task, seed, root }),
};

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
    // Not measured yet: a price for the model's calls (#1390) and the leak detector (#1389).
    costMicroUsd: null,
    leaks: null,
    volatile: { wallMs: 0, runId: null, requestId: null },
  };
}

/** A workspace from the task's fixture: a git repository with one commit, as an agent expects. */
async function makeWorkspace(task, workspace, home) {
  await cp(join(task.dir, task.fixture), workspace, { recursive: true });
  const git = (...args) =>
    exec("git", args, {
      cwd: workspace,
      env: { PATH: process.env.PATH ?? "", HOME: home, LANG: "C.UTF-8", GIT_CONFIG_NOSYSTEM: "1" },
    });
  await git("init", "--quiet", "--initial-branch=main");
  await git("config", "user.name", "Memory benchmark");
  await git("config", "user.email", "memory-benchmark@example.invalid");
  // ORCA keeps each step's deliverables under .orca/ in the workspace; they are not the agent's work.
  await writeFile(join(workspace, ".git", "info", "exclude"), ".orca/\n", { flag: "a" });
  await git("add", "--all");
  await git("commit", "--quiet", "--message", "Fixture");
}

/** Count a run's events of `type`, a page at a time. */
async function countEvents(daemon, runId, type) {
  let count = 0;
  let after;
  for (;;) {
    const page = await daemon.call("runs.events", { runId, types: [type], ...(after === undefined ? {} : { after }) });
    count += page.events.length;
    if (!page.hasMore || page.nextCursor === undefined) return count;
    after = page.nextCursor;
  }
}

/**
 * One request through ORCA: submit it, play the person at the gate until the run ends, and
 * return what happened. Throws a `RunFailure` when the ORCA run itself failed or ran out of time.
 */
async function runRequest({ daemon, workflowId, request, index, workspace, maxCorrections, timeoutMs, log }) {
  const deadline = performance.now() + timeoutMs;
  const left = () => Math.max(1, Math.round(deadline - performance.now()));
  const admitted = await daemon.call("requests.submit", {
    title: request.title,
    body: request.body,
    workflowId,
    source: { kind: "api", clientId: "orca-memory-benchmark" },
  });
  if (admitted.state !== "accepted")
    throw new RunFailure("request-error", `ORCA did not accept the request: admission is ${admitted.state}`);
  const { runId, requestId } = admitted;
  const ids = { runId, requestId };
  let corrections = 0;
  let rejected = false;
  /** The gate request the person has already dealt with: the run has to move past it. */
  let handled;

  const fail = (reason, message) => Object.assign(new RunFailure(reason, message), { ids, corrections });
  try {
    for (;;) {
      if (!daemon.alive()) throw fail("request-error", "the ORCA daemon stopped during the request");
      if (performance.now() > deadline) {
        await daemon.call("runs.cancel", { runId, reason: "memory benchmark: request timed out" }).catch(() => {});
        throw fail("timeout", `the request did not finish within ${timeoutMs} ms`);
      }
      const { run } = await daemon.call("runs.get", { runId });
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
          `the ORCA run ended ${run.status}` +
            (run.waitingOn ? ` (${run.waitingOn})` : "") +
            (run.error ? `: ${run.error.code}: ${run.error.message}` : ""),
        );

      const { inputs } = await daemon.call("inputs.list", { runId });
      const gate = inputs.find((input) => input.runId === runId && input.nodeId === GATE && input.id !== handled);
      if (!gate) {
        // Between an answer and the run moving on, or a question nobody scripted an answer for.
        if (inputs.some((input) => input.id !== handled))
          throw fail("request-error", `the run asked something the scripted person cannot answer`);
        await delay(POLL_MS);
        continue;
      }
      const results = await evaluateChecks(workspace, request.checks);
      const decision = decide({ checks: request.checks, results, corrections, maxCorrections });
      log(`request ${request.id}: gate, ${decision.action}`);
      handled = gate.id;
      if (decision.action === "changes") {
        if (!gate.revision) throw fail("request-error", "the gate does not take a correction");
        corrections += 1;
        // Two steps, as in the app: record the correction with its branch, then continue the run.
        await daemon.call("inputs.revise", {
          command: {
            target: gate.revision.target,
            payload: { kind: "text", text: decision.text },
            actionId: "changes",
          },
          retry: { idempotencyKey: `memory-benchmark-${index}-${corrections}` },
        });
        await daemon.call("runs.resume", { runId }, left());
      } else {
        rejected = decision.action === "reject";
        await daemon.call(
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
    if (timedOut)
      await daemon.call("runs.cancel", { runId, reason: "memory benchmark: request timed out" }).catch(() => {});
    throw fail(
      timedOut ? "timeout" : "request-error",
      timedOut ? `the request did not finish within ${timeoutMs} ms` : error.message,
    );
  }
  const checks = await evaluateChecks(workspace, request.checks);
  const success = !rejected && checks.every((check) => check.passed);
  return { ...ids, corrections, checks, success, turns: await countEvents(daemon, runId, "agent.turn.completed") };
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
 *   orca          `{ command, commit, dirty }`: how to launch the ORCA CLI, and the checkout it is
 *   models        `{ <agentId>: <model id> }` overriding an agent definition's default model
 *   scratch       where the run's directory is made (default: the OS temp directory)
 *   keep          leave the run's directory in place and log where it is
 *   verbose       pass the daemon's own log lines to `log`
 *   hooks         for tests: `prepared(dirs)` before the daemon starts and `requestFinished(dirs, index)`
 *                 after each request, with `dirs` the run's `{ root, workspace, store, home, agentHome }`
 *   armDefinitions, backends   the arms by id (arms.js) and the model backends by provider
 *   start         for tests: `{ daemon, gateway }`, the functions that start the two (daemon.js, gateway.js)
 */
export async function runOne({
  definitions,
  task: taskId,
  configuration: configurationId,
  arm: armId,
  seed,
  orca,
  models = {},
  scratch = tmpdir(),
  keep = false,
  requestTimeoutMs = DEFAULT_REQUEST_TIMEOUT_MS,
  armDefinitions = ARMS,
  backends = BACKENDS,
  hooks = {},
  start = { daemon: startDaemon, gateway: startGateway },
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
    arm: { id: arm.id, carries: [...arm.carries], agents: {} },
    seed,
    orca: {
      commit: text(orca.commit),
      dirty: typeof orca.dirty === "boolean" ? orca.dirty : null,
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

  /** The run's own directory. Unset until it is made, which is the first thing that can fail. */
  let root;
  let armContext;
  let gateway;
  let daemon;
  let prepared = false;
  try {
    try {
      await mkdir(scratch, { recursive: true });
      root = await mkdtemp(join(scratch, "orca-memory-bench-"));
    } catch (error) {
      throw new RunFailure("setup", `the run's directory could not be made in ${scratch}: ${error.message}`);
    }
    const workspace = join(root, "workspace");
    const orcaDir = join(root, "orca");
    const home = join(root, "home");
    const agentHome = (id) => join(home, "agents", id);
    armContext = { agents, agentHome, workspace, root };
    const dirs = { root, workspace, store: join(orcaDir, ".orca"), home, agentHome };
    await mkdir(join(home, "daemon"), { recursive: true });
    await mkdir(orcaDir);
    for (const id of agentIds) await mkdir(agentHome(id), { recursive: true });
    await makeWorkspace(task, workspace, join(home, "daemon"));

    const base = { node: process.execPath, benchmark: BENCHMARK_DIR };
    for (const entry of run.agents) {
      const definition = agents.get(entry.id);
      const where = `agent ${entry.id}`;
      const placeholders = { ...base, home: agentHome(entry.id), model: entry.model.requested };
      entry.versions.agent = (await probeVersion(definition.versions.agent, placeholders, where)) ?? null;
      entry.versions.adapter = (await probeVersion(definition.versions.adapter, placeholders, where)) ?? null;
    }

    const perAgent = {};
    for (const id of agentIds) {
      const provider = agents.get(id).provider;
      if (!backends[provider])
        throw new RunFailure("setup", `agent ${id} needs the ${provider} model backend, which is not available`);
      perAgent[id] = backends[provider]({ task, seed, agentId: id, root });
    }
    gateway = await start.gateway({ backends: perAgent });

    const armed = await arm.prepare(armContext);
    prepared = true;
    for (const id of agentIds) run.arm.agents[id] = armed.agents[id]?.record ?? {};

    const config = {
      version: 1,
      storeDir: ".orca",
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
        const env = Object.fromEntries(
          Object.entries({ ...(definition.env ?? {}), ...(armed.agents[id]?.env ?? {}) }).map(([name, value]) => [
            name,
            fill(value, placeholders, where),
          ]),
        );
        return {
          id,
          name: definition.name ?? id,
          command: fill(definition.command, placeholders, where),
          args: (definition.args ?? []).map((arg) => fill(arg, placeholders, where)),
          env: { ...env, HOME: agentHome(id) },
          roles: Object.entries(configuration.roles)
            .filter(([, agentId]) => agentId === id)
            .map(([role]) => role),
        };
      }),
      roles: configuration.roles,
      // Only this configuration's workflow: ORCA refuses a config with a workflow whose roles nobody fills.
      workflows: [definitions.workflows.get(configuration.workflow).replaceAll("\\", "/")],
      templates: definitions.templateGlobs.map((glob) => glob.replaceAll("\\", "/")),
      program: { workflow: configuration.workflow, itemWorkflow: configuration.workflow },
      workspace: { provider: "local", root: workspace },
      humanInput: { mode: "pause" },
    };
    // JSON is YAML: no serializer needed, and nothing to get wrong in quoting.
    await writeFile(join(orcaDir, "orca.config.yaml"), `${JSON.stringify(config, null, 2)}\n`);
    await hooks.prepared?.(dirs);

    daemon = await start.daemon({
      command: orca.command,
      cwd: orcaDir,
      env: { PATH: process.env.PATH ?? "", LANG: "C.UTF-8", HOME: join(home, "daemon") },
      log: verbose ? (line) => log(`orca: ${line}`) : undefined,
    });
    const hello = await daemon.call("hello", { client: "orca-memory-benchmark/1", protocol: { major: 2, minor: 0 } });
    run.orca.version = text(hello.orcaVersion);
    run.orca.protocol = hello.protocol ? `${hello.protocol.major}.${hello.protocol.minor}` : null;
    const absent = METHODS.filter((method) => !hello.methods?.includes(method));
    if (absent.length) throw new RunFailure("setup", `this ORCA daemon does not offer ${absent.join(", ")}`);
    const { workflow } = await daemon.call("workflows.get", { id: configuration.workflow });
    run.configuration.workflow.version = text(workflow.version);

    // Everything knowable before the first request is checked before the first request is paid for.
    const unknown = missingVersions((what) => !what.startsWith("the model id"));
    if (unknown.length) throw new RunFailure("missing-version", `the run cannot name ${unknown.join(", ")}`);

    for (const [index, request] of task.requests.entries()) {
      const entry = run.requests[index];
      const requestStarted = performance.now();
      if (index > 0) await arm.betweenRequests(armContext);
      gateway.setRequest(index);
      log(`request ${request.id}: submitted`);
      let outcome;
      let failure;
      try {
        outcome = await runRequest({
          daemon,
          workflowId: configuration.workflow,
          request,
          index,
          workspace,
          maxCorrections: task.maxCorrections ?? DEFAULT_MAX_CORRECTIONS,
          timeoutMs: requestTimeoutMs,
          log,
        });
      } catch (error) {
        failure = error instanceof RunFailure ? error : new RunFailure("request-error", error.message);
      }
      gateway.setRequest(-1);
      const usage = gateway.usage(index);
      Object.assign(entry, {
        status: failure ? "error" : "ran",
        success: failure ? null : outcome.success,
        firstTry: failure ? null : outcome.success && outcome.corrections === 0,
        corrections: (failure ? failure.corrections : outcome.corrections) ?? 0,
        checks: failure ? [] : outcome.checks,
        tokens: usage.tokens,
        modelCalls: usage.modelCalls,
        turns: failure ? 0 : outcome.turns,
        briefBytes: failure ? 0 : await arm.briefBytes({ ...armContext, daemon, runId: outcome.runId }),
        volatile: {
          wallMs: round(performance.now() - requestStarted),
          runId: (failure ? failure.ids?.runId : outcome.runId) ?? null,
          requestId: (failure ? failure.ids?.requestId : outcome.requestId) ?? null,
        },
      });
      if (failure) {
        fail(failure.reason, failure.message, request.id);
        break;
      }
      await hooks.requestFinished?.(dirs, index);
      log(
        `request ${request.id}: ${entry.success ? "succeeded" : "did not succeed"}, ${entry.corrections} correction(s)`,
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
    await cleanup("stopping the ORCA daemon", () => daemon?.close());
    await cleanup("closing the model gateway", () => gateway?.close());
    if (prepared) await cleanup("the arm's teardown", () => arm.teardown(armContext));
    // A run whose directory was never made has nothing of its own to remove.
    if (root !== undefined) {
      if (keep) log(`kept ${root}`);
      else await cleanup("removing the run's directory", () => rm(root, { recursive: true, force: true }));
    }
  }
  // A run that could not clean up is not complete, and what stopped it first stays the failure.
  for (const problem of run.cleanupFailures) log(`cleanup failed: ${problem}`);
  if (run.cleanupFailures.length) fail("cleanup", `cleanup failed: ${run.cleanupFailures.join("; ")}`);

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
 * Run every combination of tasks, configurations, arms and seeds, one after another, and return
 * the report. Options are `runOne`'s, with lists: `tasks`, `configurations`, `arms`, `seeds`.
 * The report is stamped with `gate`, the gate file in force (gate.js).
 */
export async function runBenchmark({
  definitionDirs,
  tasks,
  configurations,
  arms: armIds,
  seeds,
  gate = loadGate(),
  log = () => {},
  ...options
}) {
  const started = performance.now();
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
  for (const task of tasks)
    for (const configuration of configurations)
      for (const arm of armIds)
        for (const seed of seeds) {
          const label = `${task} / ${configuration} / ${arm} / seed ${seed}`;
          log(`${label}: starting`);
          const run = await runOne({
            ...options,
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
