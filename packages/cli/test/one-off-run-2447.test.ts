/**
 * From a plain request to a finished one-off run, after one approval (#2447, step 7 of one-off
 * workflows, #2440). The built `orrery serve` hosts the coordinator and one worker agent, both on
 * the Claude Agent SDK with a real Claude Code. The person asks once and approves once. Then the
 * run has to finish by itself, and the Workflows list, the configuration in use and the files in the
 * workspace's configuration have to be what they were. `docs/one-off-graphs.md` holds the result.
 *
 * Two ways, over the same case, both behind the capped proxy (`live-model-proxy.ts`):
 *
 * - **Stand-in**, with `ORRERY_CLAUDE_SDK_CLAUDE` naming a Claude Code: a scripted local model
 *   writes the graph and plays both steps. No key, no spend. `memory-live-acceptance.yml` runs it
 *   on pull requests.
 * - **Live**, with `ORRERY_ONE_OFF_RUN_LIVE=1` as well: a real model. Without a key file
 *   (`ORRERY_ONE_OFF_RUN_LIVE_KEY_FILE`, read and removed at once) it fails before anything starts.
 *   `_MODEL` names the model (`claude-haiku-5-5`), `_MAX_CALLS` (40) and `_MAX_USD` ($3, the
 *   proxy's own estimate at Claude Opus 5.5's list prices) bound it, `_USAGE_FILE` gets what it
 *   spent and `_RECORD_FILE` what happened, as JSON, passed or not.
 *
 * Only what happened is asserted, never the model's words. Linux only, and it needs `pnpm run build`
 * first, as every `startTestDaemon` suite does.
 */
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { homedir, hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  CoordinatorActionsListResultSchema,
  CoordinatorThreadResultSchema,
  type RunSummaryView,
} from "@orrery/protocol";
import { startTestDaemon } from "@orrery/testing/two-daemons";
import { redactionProblems } from "../../daemon/test/coordinator-views-recording.js";
import { liveProxy, liveUsageLine, readLiveKeyFile, spentUsd } from "./live-model-proxy.js";
import { modelStandIn, type MessagesRequest, type Script } from "./peers-native-stand-in.js";

const CLAUDE = process.env.ORRERY_CLAUDE_SDK_CLAUDE;
const LIVE = process.env.ORRERY_ONE_OFF_RUN_LIVE === "1";
const LIVE_MODEL = process.env.ORRERY_ONE_OFF_RUN_LIVE_MODEL ?? "claude-haiku-5-5";
const LIVE_MAX_CALLS = Number(process.env.ORRERY_ONE_OFF_RUN_LIVE_MAX_CALLS ?? "40");
const LIVE_MAX_USD = Number(process.env.ORRERY_ONE_OFF_RUN_LIVE_MAX_USD ?? "3");
/** A whole graph is one tool call, as in the #2441 test. */
const LIVE_MAX_TOKENS = 8192;
const LIVE_UPSTREAM = process.env.ORRERY_ONE_OFF_RUN_LIVE_UPSTREAM ?? "https://api.anthropic.com";

const RUN_TOOL = "run_one_off_workflow";
const ASK =
  "notes.txt in this workspace holds my meeting notes. Have an agent write a summary of at most three lines to " +
  "summary.md, then have a second step check summary.md against the notes and fix anything that is wrong. " +
  "Do this once, now: don't save it as a workflow, and don't stop to ask me anything on the way.";
const NOTES = [
  "Meeting notes, Tuesday",
  "- The release moves from the 4th to the 11th, because the installer test is not done.",
  "- Sam writes the upgrade guide by Friday.",
  "- We drop the old settings page. Nobody objected.",
  "",
].join("\n");
/** A workflow the person already has: the list must hold it, and only it, before and after. */
const MINE = `id: mine
name: Mine
version: "1"
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges:
  - { from: s, to: e }
`;

const closers: (() => Promise<unknown> | void)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
});

/** The scripted model's graph for `ASK`: `ROLE:` names each step's part for the stand-in. */
const GRAPH = {
  start: "start",
  nodes: {
    start: { type: "start" },
    write: { type: "agent", agent: { id: "worker" }, prompt: "ROLE:writer. Summarize notes.txt in summary.md." },
    check: { type: "agent", agent: { id: "worker" }, prompt: "ROLE:checker. Check summary.md against notes.txt." },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "write" },
    { from: "write", to: "check" },
    { from: "check", to: "done" },
  ],
};

/** The scripted model's parts. `?` is the one no prompt names: the coordinator. */
const scripts = (workspace: () => string): Record<string, Script> => ({
  "?": ({ steps, tools }) => {
    const run = tools.find((t) => t.endsWith(`__${RUN_TOOL}`));
    if (!run || steps.length) return { text: "Approve it and it starts." };
    return { call: run, input: { task: "Summarize the meeting notes", graph: GRAPH } };
  },
  writer: ({ steps }) =>
    steps.length
      ? { text: "Written." }
      : {
          call: "Write",
          input: { file_path: join(workspace(), "summary.md"), content: "The release moves to the 11th.\n" },
        },
  checker: ({ steps }) =>
    steps.length ? { text: "It is right." } : { call: "Read", input: { file_path: join(workspace(), "summary.md") } },
});

/** Every YAML file of the configuration under `dir`, with its text: what a saved workflow would add to. */
async function configurationFiles(dir: string) {
  const files: Record<string, string> = {};
  for (const entry of await readdir(dir, { recursive: true, withFileTypes: true })) {
    const path = join(entry.parentPath, entry.name).slice(dir.length + 1);
    if (entry.isFile() && /\.ya?ml$/.test(path) && !path.startsWith(".orrery/"))
      files[path] = await readFile(join(dir, path), "utf8");
  }
  return files;
}

/** The case itself. The record is filled in as it goes, so a failure leaves what happened so far. */
async function requestToFinishedRun(key: string, upstream: string | ((workspace: () => string) => Promise<string>)) {
  const root = await mkdtemp(join(tmpdir(), "orrery-2447-"));
  closers.push(() => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }));
  let workspace = "";
  const proxy = await liveProxy<MessagesRequest & { max_tokens?: number }>(key, {
    maxCalls: LIVE_MAX_CALLS,
    maxUsd: LIVE_MAX_USD,
    maxTokens: LIVE_MAX_TOKENS,
    upstream: typeof upstream === "string" ? upstream : await upstream(() => workspace),
  });
  closers.push(() => {
    proxy.server.closeAllConnections();
    proxy.server.close();
  });
  /** Claude Code talks only to the proxy, with a placeholder key and its own empty config directory. */
  const claude = async (id: string) => {
    const config = join(root, `claude-config-${id}`);
    await mkdir(config);
    return {
      id,
      driver: "claude-agent-sdk",
      command: CLAUDE,
      env: {
        ANTHROPIC_BASE_URL: proxy.url,
        ANTHROPIC_API_KEY: "sk-orrery-2447-placeholder",
        CLAUDE_CONFIG_DIR: config,
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        ANTHROPIC_MODEL: LIVE_MODEL,
        ANTHROPIC_SMALL_FAST_MODEL: LIVE_MODEL,
      },
    };
  };
  const coordinator = await claude("coord");
  const worker = await claude("worker");
  const daemon = await startTestDaemon({
    name: "one-off-run",
    env: { ORRERY_EXPERIMENTAL: "coordinator", ORRERY_INCUBATING: "one-off-workflows" },
    config: JSON.stringify({
      version: 1,
      workflows: ["mine.yaml"],
      templates: [],
      experimental: { "claude-agent-sdk": true },
      coordinator: { agent: "coord" },
      agents: [
        coordinator,
        {
          ...worker,
          roles: ["builder", "reviewer"],
          // Files in the workspace and nothing else: a shell command is refused, never asked about.
          permissions: {
            default: "deny",
            rules: [
              { match: { kind: "read", scope: "workspace" }, decision: "allow" },
              { match: { kind: "edit", scope: "workspace" }, decision: "allow" },
            ],
          },
        },
      ],
    }),
    prepare: async (dir) => {
      await writeFile(join(dir, "mine.yaml"), MINE);
      await writeFile(join(dir, "notes.txt"), NOTES);
    },
  });
  closers.push(() => daemon.close());
  workspace = daemon.dir;

  const ok = async (method: string, params: unknown = {}) => {
    const answer = await daemon.call(method, params);
    if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
    return answer.result as Record<string, unknown>;
  };
  const runs = async () => (await ok("runs.list")).runs as RunSummaryView[];
  /** What must be the same after the run as before the request. */
  const saved = async () => {
    const { asOf: _, ...config } = await ok("config.get");
    const { workflows } = await ok("workflows.list");
    return { workflows, config, files: await configurationFiles(daemon.dir) };
  };
  const record = {
    issue: 2447,
    recordedAt: new Date().toISOString(),
    model: LIVE_MODEL,
    claudeCode: process.env.CLAUDE_CODE_VERSION,
    ask: ASK,
    cards: [] as { tool: string; args: unknown }[],
    runsBeforeApproval: undefined as number | undefined,
    decisions: 0,
    run: undefined as Record<string, unknown> | undefined,
    summary: undefined as string | undefined,
    unchanged: undefined as boolean | undefined,
  };
  const secrets = { key, proxy: proxy.url, daemon: daemon.url, token: daemon.token, dir: daemon.dir, root };

  const go = async () => {
    const before = await saved();
    const { thread } = (await ok("coordinator.threads.open")) as { thread: { id: string } };
    const threadId = thread.id;
    const idle = () =>
      expect
        .poll(
          async () =>
            CoordinatorThreadResultSchema.parse(await ok("coordinator.threads.get", { threadId })).thread.runningTurn,
          { timeout: 8 * 60_000, interval: 500 },
        )
        .toBeUndefined();
    const actions = async () =>
      CoordinatorActionsListResultSchema.parse(await ok("coordinator.actions.list", { threadId })).actions;

    await ok("coordinator.send", { threadId, text: ASK });
    await idle();
    const cards = await actions();
    record.cards = cards.map(({ tool, args }) => ({ tool, args }));
    record.runsBeforeApproval = (await runs()).length;
    expect(cards.map((c) => c.tool)).toEqual([RUN_TOOL]);
    expect(record.runsBeforeApproval, "runs before the approval").toBe(0);

    const { id: actionId, argsDigest } = cards[0]!;
    record.decisions++;
    await ok("coordinator.actions.decide", { threadId, actionId, decision: "approve", argsDigest });
    // Nobody answers anything from here on. A run parked on a question never finishes and fails here.
    let run: RunSummaryView | undefined;
    await expect
      .poll(
        async () => {
          [run] = await runs();
          if (run) record.run = { id: run.id, status: run.status, outcome: run.outcome, waitingOn: run.waitingOn };
          return run?.finishedAt !== undefined || run?.waitingOn === "human-input";
        },
        { timeout: 10 * 60_000, interval: 500 },
      )
      .toBe(true);
    record.run = {
      ...record.run,
      link: `orrery://run/${encodeURIComponent(run!.id)}`,
      oneOff: run!.oneOff,
      turnLimit: run!.turnLimit,
      durationMs: run!.durationMs,
      error: run!.error,
    };
    await idle();
    record.summary = await readFile(join(daemon.dir, "summary.md"), "utf8").catch(() => undefined);
    const after = await saved();
    record.unchanged = JSON.stringify(after) === JSON.stringify(before);

    expect(run, JSON.stringify(record.run)).toMatchObject({
      status: "succeeded",
      coordinator: { threadId, actionId },
      oneOff: expect.anything(),
      turnLimit: { max: expect.any(Number) },
    });
    expect(await runs(), "one approval starts one run").toHaveLength(1);
    expect(await actions(), "no second card").toHaveLength(1);
    expect(after).toEqual(before);
    expect(record.summary?.trim(), "the file the person asked for").toBeTruthy();
  };
  return { go, record, usage: proxy.usage, secrets, output: () => daemon.output };
}

const hasClaude = CLAUDE !== undefined && process.platform === "linux";

describe.runIf(hasClaude && !LIVE)("a one-off request on Claude Code with a stand-in model (#2447)", () => {
  it("finishes the run after one approval and saves nothing", { timeout: 5 * 60_000 }, async () => {
    const { go, record, usage, output } = await requestToFinishedRun("stand-in", async (workspace) => {
      const model = await modelStandIn(scripts(workspace));
      closers.push(() => model.close());
      return model.url;
    });
    await go().catch((error: unknown) => {
      console.warn(JSON.stringify({ ...record, cards: record.cards.length }, null, 2), output());
      throw error;
    });
    expect(record.summary).toBe("The release moves to the 11th.\n");
    expect([usage.refusals, usage.breaches]).toEqual([[], []]);
    console.warn(liveUsageLine(LIVE_MODEL, usage));
  });
});

describe.runIf(LIVE)("a one-off request with a real Claude (#2447, opt-in)", () => {
  it("finishes the run after one approval and saves nothing", { timeout: 25 * 60_000 }, async () => {
    let key: string | undefined;
    try {
      key = readLiveKeyFile(process.env.ORRERY_ONE_OFF_RUN_LIVE_KEY_FILE);
    } catch {
      // Said below, without the file's path or contents.
    }
    if (key === undefined) throw new Error("the live case runs only behind its capped proxy: it needs a key file");
    if (!hasClaude) throw new Error("ORRERY_CLAUDE_SDK_CLAUDE must name a Claude Code, on Linux");
    const { go, record, usage, secrets } = await requestToFinishedRun(key, LIVE_UPSTREAM);
    const failure = await go().then(
      () => undefined,
      (error: unknown) => error as Error,
    );
    const usageFile = process.env.ORRERY_ONE_OFF_RUN_LIVE_USAGE_FILE;
    if (usageFile) await writeFile(usageFile, liveUsageLine(LIVE_MODEL, usage));
    const spent = { calls: usage.calls, refused: usage.refused, usd: spentUsd(usage) };
    // The daemon's directory is a temporary one; its path says nothing and may be in a prompt.
    const text = `${JSON.stringify({ ...record, passed: failure === undefined, usage: spent }, null, 2)}\n`
      .replaceAll(secrets.dir, "<workspace>")
      .replaceAll(secrets.root, "<temp>");
    const leaks = redactionProblems(text, { ...secrets, home: homedir(), host: hostname() });
    expect(leaks, "what the record would give away").toEqual([]);
    const recordFile = process.env.ORRERY_ONE_OFF_RUN_LIVE_RECORD_FILE;
    if (recordFile) await writeFile(recordFile, text);
    console.warn(text);
    // A refused or failed call says nothing about the model, so it is said first.
    expect([usage.refusals, usage.breaches], liveUsageLine(LIVE_MODEL, usage)).toEqual([[], []]);
    if (failure !== undefined) throw failure;
  });
});
